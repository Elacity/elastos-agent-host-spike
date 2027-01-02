use elastos_server::binaries::checked_native_provider_with_data_dir;
use elastos_server::local_apps::RefusingLocalhostProvider;
use elastos_server::provider_claims::{self as claims, ClaimOwner};
use std::fs;
use std::io::ErrorKind;
#[cfg(all(unix, test))]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
#[cfg(all(test, unix))]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use elastos_common::localhost::{ensure_file_backed_roots, file_backed_prefixes};
use elastos_runtime::provider::{
    ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
};
use elastos_runtime::{capability, content, namespace, primitives, provider, session};
use elastos_server::api::browser_engine_protocol::{
    BROWSER_ENGINE_PROTOCOL_VERSION, BROWSER_ENGINE_PROVIDER_ID,
};
use elastos_server::binaries;
use elastos_server::carrier::configured_carrier_bind_addr;
use elastos_server::content::ContentProvider;
use elastos_server::documents::DocumentsProvider;
use elastos_server::sources::{default_data_dir, local_session_owner};
use elastos_server::speed::start_part;
use elastos_server::{api, collaboration_startup, fetcher, library, local_apps, ownership};
use elastos_wallet_contract::WALLET_PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};

mod home_startup;
mod second_start;

pub(crate) struct ServerInfrastructure {
    pub(crate) audit_log: Arc<primitives::audit::AuditLog>,
    pub(crate) session_registry: Arc<session::SessionRegistry>,
    pub(crate) capability_manager: Arc<capability::CapabilityManager>,
    pub(crate) capability_store: Arc<capability::CapabilityStore>,
    pub(crate) pending_store: Arc<capability::pending::PendingRequestStore>,
    pub(crate) provider_registry: Arc<provider::ProviderRegistry>,
    pub(crate) namespace_store: Arc<namespace::NamespaceStore>,
    pub(crate) identity_state: Option<api::handlers::identity::IdentityState>,
    pub(crate) tls_config: Option<axum_server::tls_rustls::RustlsConfig>,
    pub(crate) provider_cid: String,
    pub(crate) host_helpers: Vec<api::server::HostHelperProcess>,
    pub(crate) carrier_service: Option<elastos_server::carrier::CarrierRuntimeService>,
    pub(crate) collaboration_context: api::gateway::GatewayCollaborationContext,
    pub(crate) collaboration_service:
        Option<elastos_server::collaboration_startup::CollaborationRuntimeService>,
    /// Runtime that starts approved providers and shuts them down with Home.
    /// Always built on the gateway Home path (even with no grant file yet) so
    /// the first Inbox approval can start while Home is running. `elastos
    /// serve` keeps its own Runtime and leaves this empty.
    pub(crate) approved_provider_runtime: Option<Arc<elastos_server::runtime::Runtime>>,
}

const CONTENT_REPAIR_SCHEDULER_ENV: &str = "ELASTOS_CONTENT_REPAIR_SCHEDULER";
const CONTENT_REPAIR_SCHEDULER_INTERVAL_ENV: &str = "ELASTOS_CONTENT_REPAIR_INTERVAL_SECS";
const CONTENT_REPAIR_SCHEDULER_LIMIT_ENV: &str = "ELASTOS_CONTENT_REPAIR_LIMIT";
const CONTENT_REPAIR_SCHEDULER_MAX_ATTEMPTS_ENV: &str = "ELASTOS_CONTENT_REPAIR_MAX_ATTEMPTS";
const CONTENT_REPAIR_SCHEDULER_FAILURE_BUDGET_ENV: &str = "ELASTOS_CONTENT_REPAIR_FAILURE_BUDGET";
const CONTENT_REPAIR_SCHEDULER_INCLUDE_HEALTHY_ENV: &str = "ELASTOS_CONTENT_REPAIR_INCLUDE_HEALTHY";
const CONTENT_REPAIR_SCHEDULER_MIN_INTERVAL_SECS: u64 = 60;
const CONTENT_REPAIR_SCHEDULER_DEFAULT_INTERVAL_SECS: u64 = 15 * 60;
const CONTENT_REPAIR_SCHEDULER_DEFAULT_LIMIT: u64 = 10;
const CONTENT_REPAIR_SCHEDULER_DEFAULT_MAX_ATTEMPTS: u64 = 3;
const CONTENT_REPAIR_SCHEDULER_DEFAULT_FAILURE_BUDGET: u64 = 5;
const BROWSER_ENGINE_PROVIDER_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const MODEL_PROVIDER_ID: &str = "model-provider";
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
static MODEL_PROVIDER_SPAWNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
const MODEL_PROVIDER_PROTOCOL_VERSION: &str = "elastos.model-provider/v1";
const MODEL_PROVIDER_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(all(test, unix))]
const MODEL_PROVIDER_CONFIG_FILE_NAME: &str = "config.json";
#[cfg(all(test, unix))]
const MODEL_PROVIDER_CONFIG_MAX_BYTES: usize = 256 * 1024;
const MEDIA_PROVIDER_ID: &str = "media-provider";
const MEDIA_PROVIDER_ROUTE: &str = "media";
#[cfg(all(test, unix))]
const MEDIA_PROVIDER_PROTOCOL_VERSION: &str = "elastos.media-provider/v1";
const MEDIA_PROVIDER_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const WALLET_PROVIDER_STATUS_TIMEOUT: Duration = Duration::from_secs(5);

fn report_missing_home_provider(data_dir: &Path, name: &str, consequence: &str) {
    let required = match std::fs::read(data_dir.join("components.json")) {
        Ok(bytes) => serde_json::from_slice::<elastos_server::setup::ComponentsManifest>(&bytes)
            .map(|manifest| {
                manifest.profiles.get("home").is_some_and(|profile| {
                    profile.components.iter().any(|component| component == name)
                })
            })
            .unwrap_or(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    };
    if required {
        tracing::warn!("{name} binary is not installed; {consequence}");
    } else {
        tracing::debug!("{name} binary is not installed; {consequence}");
    }
}

#[cfg(all(test, unix))]
use api::model_provider_bridge_config;
use api::model_provider_config as model_provider_startup_config;
#[cfg(all(test, unix))]
fn model_provider_root_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("providers").join(MODEL_PROVIDER_ID)
}

#[cfg(all(test, unix))]
fn model_provider_config_path(data_dir: &Path) -> PathBuf {
    model_provider_root_dir(data_dir).join(MODEL_PROVIDER_CONFIG_FILE_NAME)
}

#[cfg(all(test, unix))]
fn model_provider_journal_dir(data_dir: &Path) -> PathBuf {
    model_provider_root_dir(data_dir).join("journal")
}

#[cfg(unix)]
use elastos_server::key_keeper::Helper;
#[cfg(test)]
use elastos_server::protected_content_runtime::derive_protected_content_runtime_issuer;
use elastos_server::protected_content_runtime::runtime_operation_issuer;

fn chain_provider_bridge_config_without_protected_network(
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> provider::BridgeProviderConfig {
    provider::BridgeProviderConfig {
        extra: serde_json::json!({
            "protected_content_runtime_issuer": format!(
                "0x{}",
                hex::encode(runtime_operation_issuer.as_bytes())
            )
        }),
        ..Default::default()
    }
}

fn chain_provider_bridge_config(
    data_dir: &Path,
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> anyhow::Result<provider::BridgeProviderConfig> {
    let protected_content_config =
        elastos_server::protected_content_runtime::load_runtime_protected_content_chain_provider_config(
            data_dir,
        )?;
    let mut config =
        chain_provider_bridge_config_without_protected_network(runtime_operation_issuer);
    if let Some(protected_content_config) = protected_content_config {
        config.extra["protected_content_network"] =
            protected_content_config.protected_content_network().clone();
    }
    Ok(config)
}

fn chain_provider_protected_startup_config(
    data_dir: &Path,
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> Option<provider::BridgeProviderConfig> {
    match chain_provider_bridge_config(data_dir, runtime_operation_issuer) {
        Ok(config) if config.extra.get("protected_content_network").is_some() => Some(config),
        Ok(_) => None,
        Err(_) => {
            tracing::warn!(
                "Protected-content Chain configuration is invalid; protected operations remain unavailable"
            );
            None
        }
    }
}

#[cfg(all(test, unix))]
fn media_provider_root_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("protected-content").join(MEDIA_PROVIDER_ID)
}

#[cfg(all(test, unix))]
fn media_provider_config_path(data_dir: &Path) -> PathBuf {
    media_provider_root_dir(data_dir).join("config.json")
}

fn media_provider_bridge_config(
    data_dir: &Path,
) -> anyhow::Result<Option<provider::BridgeProviderConfig>> {
    elastos_server::protected_content_runtime::load_runtime_media_provider_bridge_config(data_dir)
}

/// The model provider starts only under an OS confinement backend. The launcher
/// refuses startup on any other OS instead of running the model unconfined.
const MODEL_PROVIDER_CONFINEMENT_UNAVAILABLE: &str = "provider confinement unavailable on this OS";

fn model_provider_confinement(os: &str) -> Result<(), provider::bridge::BridgeError> {
    match os {
        "macos" | "linux" => Ok(()),
        _ => Err(provider::bridge::BridgeError::InitFailed(
            MODEL_PROVIDER_CONFINEMENT_UNAVAILABLE.to_owned(),
        )),
    }
}

async fn request_browser_engine_provider_status(
    bridge: &provider::ProviderBridge,
    status_timeout: Duration,
) -> anyhow::Result<serde_json::Value> {
    tokio::time::timeout(
        status_timeout,
        bridge.send_raw(&serde_json::json!({"op": "status"})),
    )
    .await
    .map_err(|_| anyhow::anyhow!("browser-engine-adapter status request timed out"))?
    .map_err(|err| anyhow::anyhow!("browser-engine-adapter status request failed: {err}"))
}

async fn start_browser_engine_provider(
    registry: &provider::ProviderRegistry,
    bridge: Arc<provider::ProviderBridge>,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let startup = async {
        let status = request_browser_engine_provider_status(&bridge, status_timeout).await?;
        require_browser_engine_provider_status(&status)?;
        let browser_engine_provider: Arc<dyn provider::Provider> = Arc::new(
            provider::CapsuleProvider::with_scheme(bridge.clone(), "browser-engine"),
        );
        register_browser_engine_provider(registry, browser_engine_provider).await
    }
    .await;
    if let Err(startup_error) = startup {
        if let Err(shutdown_error) = bridge.shutdown().await {
            return Err(anyhow::anyhow!(
                "{startup_error}; browser-engine-adapter shutdown/reap also failed: {shutdown_error}"
            ));
        }
        return Err(startup_error);
    }
    Ok(())
}

fn require_browser_engine_provider_status(status: &serde_json::Value) -> anyhow::Result<()> {
    if status.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        anyhow::bail!("browser-engine-adapter status request did not succeed");
    }
    let data = status
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("browser-engine-adapter status is missing data"))?;
    if data.get("provider").and_then(serde_json::Value::as_str) != Some(BROWSER_ENGINE_PROVIDER_ID)
    {
        anyhow::bail!("browser-engine-adapter status has an unsupported provider identity");
    }
    if data
        .get("protocol_version")
        .and_then(serde_json::Value::as_str)
        != Some(BROWSER_ENGINE_PROTOCOL_VERSION)
    {
        anyhow::bail!("browser-engine-adapter status has an unsupported protocol version");
    }
    Ok(())
}

async fn register_browser_engine_provider(
    registry: &provider::ProviderRegistry,
    browser_engine_provider: Arc<dyn provider::Provider>,
) -> anyhow::Result<()> {
    if registry
        .registration_for_uri("localhost://browser-engine/status")
        .await
        .is_some()
    {
        anyhow::bail!("failed to register Browser Engine provider: route already registered");
    }
    registry
        .register_sub_provider("browser-engine", browser_engine_provider)
        .await
        .map_err(|err| anyhow::anyhow!("failed to register Browser Engine provider: {err}"))
}

async fn request_wallet_provider_v2_status(
    bridge: &provider::ProviderBridge,
    status_timeout: Duration,
) -> anyhow::Result<serde_json::Value> {
    tokio::time::timeout(
        status_timeout,
        bridge.send_raw(&serde_json::json!({"op": "status"})),
    )
    .await
    .map_err(|_| anyhow::anyhow!("wallet-provider status request timed out"))?
    .map_err(|err| anyhow::anyhow!("wallet-provider status request failed: {err}"))
}

async fn check_wallet_provider_v2_status(
    bridge: &provider::ProviderBridge,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let status = request_wallet_provider_v2_status(bridge, status_timeout).await?;
    require_wallet_provider_v2_status(&status)
}

async fn start_wallet_provider_v2(
    data_dir: &Path,
    registry: &provider::ProviderRegistry,
    confined: provider::Confined,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let bridge = Arc::clone(confined.bridge());
    let wallet_provider: Arc<dyn provider::Provider> =
        Arc::new(provider::CapsuleProvider::from_confined(confined, "wallet"));
    check_and_register_wallet_provider_v2(
        data_dir,
        registry,
        bridge,
        wallet_provider,
        status_timeout,
    )
    .await
}

/// Check the bounded status, then register the provider. A status or
/// registration failure sends Shutdown, reaps the child, and reports both
/// errors when the shutdown also fails.
async fn check_and_register_wallet_provider_v2(
    data_dir: &Path,
    registry: &provider::ProviderRegistry,
    bridge: Arc<provider::ProviderBridge>,
    wallet_provider: Arc<dyn provider::Provider>,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let startup = async {
        check_wallet_provider_v2_status(&bridge, status_timeout).await?;
        #[cfg(unix)]
        elastos_server::deliver_unlocked_home_key(data_dir, &bridge).await?;
        #[cfg(not(unix))]
        let _ = data_dir;
        register_wallet_provider_v2(registry, wallet_provider).await
    }
    .await;
    if let Err(startup_error) = startup {
        if let Err(shutdown_error) = bridge.shutdown().await {
            return Err(anyhow::anyhow!(
                "{startup_error}; wallet-provider shutdown/reap also failed: {shutdown_error}"
            ));
        }
        return Err(startup_error);
    }
    Ok(())
}

#[cfg(any(
    test,
    elastos_unsupported_os_check,
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))
))]
const WALLET_UNSUPPORTED_OS: &str = "provider start is refused: this operating system has no confinement, so the provider binary does not start";

/// Return the Runtime's confined-start refusal before creating `SystemServices`.
/// The row below checks these texts against the Runtime's private OS entry.
fn wallet_confinement_refusal() -> Option<&'static str> {
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        None
    }
    #[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
    {
        // The Runtime starts the wallet under its Seatbelt profile here.
        None
    }
    #[cfg(any(
        elastos_unsupported_os_check,
        not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    {
        Some(WALLET_UNSUPPORTED_OS)
    }
}

/// Create the wallet storage parent at 0700 when missing, or tighten an
/// existing directory of ours so the confined entry accepts it.
///
/// `spawn_confined` creates `Wallet` at 0700 and opens its parent only when that
/// parent is our non-symlink directory with no group or other write permission.
/// A fresh source Home creates only `ElastOS`, while other services create
/// `SystemServices` under the umask (0775 under umask 002), so the Runtime fills
/// a missing level at 0700 and removes group and other write bits from an
/// existing one. Inspect and tighten the same opened directory, after checking
/// its owner. The confined entry checks the storage root again at launch.
#[cfg(unix)]
fn tighten_wallet_parent(directory: &std::fs::File, effective_uid: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let metadata = directory.metadata()?;
    if metadata.uid() != effective_uid {
        anyhow::bail!("wallet storage parent has a foreign owner");
    }
    let mode = metadata.permissions().mode();
    if mode & 0o022 != 0 {
        directory.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777 & !0o022))?;
    }
    Ok(())
}

/// Windows has no owner-checked, no-follow wallet storage parent yet; the wallet
/// start refuses there before this point, and this refuses as well.
#[cfg(windows)]
fn prepare_wallet_storage_parent(_wallet_root: &Path) -> anyhow::Result<()> {
    anyhow::bail!("wallet storage is unsupported on Windows")
}

#[cfg(unix)]
fn prepare_wallet_storage_parent(wallet_root: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};

    let parent = wallet_root
        .parent()
        .ok_or_else(|| anyhow::anyhow!("wallet storage root has no parent directory"))?;
    let open_parent = || {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent)
    };
    let directory = match open_parent() {
        Ok(directory) => directory,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(parent)
                .map_err(|err| {
                    anyhow::anyhow!(
                        "cannot prepare wallet storage parent {}: {err}",
                        parent.display()
                    )
                })?;
            open_parent().map_err(|err| {
                anyhow::anyhow!(
                    "cannot open wallet storage parent {}: {err}",
                    parent.display()
                )
            })?
        }
        Err(err) if err.raw_os_error() == Some(libc::ENOTDIR) => {
            anyhow::bail!(
                "wallet storage parent is not a directory: {}",
                parent.display()
            )
        }
        Err(err) => {
            return Err(anyhow::anyhow!(
                "cannot open wallet storage parent {}: {err}",
                parent.display()
            ))
        }
    };
    tighten_wallet_parent(&directory, unsafe { libc::geteuid() }).map_err(|err| {
        anyhow::anyhow!(
            "cannot tighten wallet storage parent {}: {err}",
            parent.display()
        )
    })?;
    Ok(())
}

/// Object-provider init config. The encryption field is empty.
///
/// `init` reads `base_path` and the public runtime DID in `extra.runtime_did`.
/// Existing object bytes are not encrypted under Home's device key. The child
/// is confined to its file roots, so it cannot open `identity/device.key`.
/// Home passes that public DID in the init config. There is no runtime-did file.
/// The helper receives no signing key. A missing DID refuses the spawn.
fn object_provider_bridge_config(
    data_dir: &Path,
    did: &str,
) -> anyhow::Result<provider::BridgeProviderConfig> {
    if elastos_identity::decode_did_key(did).is_err() {
        anyhow::bail!("no public runtime DID");
    }
    Ok(provider::BridgeProviderConfig {
        base_path: data_dir.to_string_lossy().to_string(),
        allowed_paths: file_backed_prefixes(),
        read_only: false,
        encryption_key: String::new(),
        extra: elastos_server::library::object_helper_init_extra(data_dir, did)?,
    })
}

/// Wallet-provider init config. The encryption field is empty.
///
/// Wallet files use the random `wallet-key.hex` in the wallet directory.
/// They were never encrypted under Home's device key. The local below is
/// empty. It is not a device key. Its name is the authority-census needle
/// for the row `elastos-server/src/server_infra.rs` /
/// `wallet_provider_bridge_config` / `encryption_key: device_key_hex`
/// in `home_held_authority`.
fn wallet_provider_bridge_config(data_dir: &Path) -> provider::BridgeProviderConfig {
    let device_key_hex = String::new();
    provider::BridgeProviderConfig {
        base_path: data_dir.to_string_lossy().to_string(),
        allowed_paths: file_backed_prefixes(),
        read_only: false,
        encryption_key: device_key_hex,
        ..Default::default()
    }
}

async fn start_wallet_provider(
    data_dir: &Path,
    provider_registry: &provider::ProviderRegistry,
    status_timeout: Duration,
) -> anyhow::Result<Option<Arc<provider::ProviderBridge>>> {
    #[cfg(unix)]
    if let Some(bridge) = kept::helper(data_dir, Helper::Wallet).await {
        let bridge = bridge?;
        kept::start_wallet(
            data_dir,
            Arc::clone(&bridge),
            provider_registry,
            status_timeout,
        )
        .await?;
        return Ok(Some(bridge));
    }
    let Some((admitted, confined)) = spawn_wallet_provider(data_dir).await? else {
        return Ok(None);
    };
    let bridge = Arc::clone(confined.bridge());
    start_wallet_provider_v2(data_dir, provider_registry, confined, status_timeout).await?;
    #[cfg(unix)]
    elastos_server::remember_wallet_bridge(data_dir, Arc::clone(&bridge));
    tracing::info!(
        "wallet-provider v2 capsule from {}",
        admitted.path().display()
    );
    Ok(Some(bridge))
}

/// The admitted Wallet, started closed.
async fn spawn_wallet_provider(
    data_dir: &Path,
) -> anyhow::Result<Option<(binaries::AdmittedProvider, provider::Confined)>> {
    let Some(admitted) = binaries::AdmittedProvider::admit(data_dir, "wallet-provider")? else {
        return Ok(None);
    };
    if let Some(refusal) = wallet_confinement_refusal() {
        anyhow::bail!(refusal);
    }
    // The bridge re-checks the admitted signed digest at spawn and starts the
    // bytes it checked; check before the Home's storage is touched.
    let checked = admitted
        .checked_executable(data_dir)
        .map_err(anyhow::Error::msg)?;
    let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
    prepare_wallet_storage_parent(&wallet_root)?;
    let wallet_config = wallet_provider_bridge_config(data_dir);
    let confined = provider::ProviderBridge::spawn_confined(
        admitted.key(),
        admitted.authority(),
        &checked,
        &wallet_root,
        wallet_config,
    )
    .await
    .map_err(|err| anyhow::anyhow!(say!("cli.failed_to_spawn_wallet_provider_err"), err = err))?;
    Ok(Some((admitted, confined)))
}

async fn request_model_provider_status(
    bridge: &provider::ProviderBridge,
    status_timeout: Duration,
) -> anyhow::Result<serde_json::Value> {
    tokio::time::timeout(
        status_timeout,
        bridge.send_raw(&serde_json::json!({"op": "status"})),
    )
    .await
    .map_err(|_| anyhow::anyhow!("model-provider status request timed out"))?
    .map_err(|err| anyhow::anyhow!("model-provider status request failed: {err}"))
}

/// Start localhost, object, or chain on that provider's path allow-list.
///
/// Unix-like systems other than Linux and macOS refuse in the OS entry before
/// a process exists.
#[cfg(unix)]
async fn spawn_allow_listed_provider(
    component_key: &str,
    binary: &provider::CheckedExecutable,
    data_dir: &Path,
    config: provider::BridgeProviderConfig,
) -> Result<Arc<provider::ProviderBridge>, provider::bridge::BridgeError> {
    if component_key == "object-provider" {
        let did = config
            .extra
            .get("runtime_did")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if elastos_identity::decode_did_key(did.trim()).is_err() {
            return Err(provider::bridge::BridgeError::NoPublicRuntimeDid);
        }
    }
    let authority = binaries::AdmittedProvider::admit(data_dir, component_key)
        .map_err(|err| provider::bridge::BridgeError::Refused(err.to_string()))?
        .ok_or_else(|| {
            provider::bridge::BridgeError::Refused(format!(
                "provider start is refused: {component_key} has no admitted authority"
            ))
        })?;
    let confined = provider::ProviderBridge::spawn_path_allow(
        component_key,
        authority.authority(),
        binary,
        data_dir,
        config,
    )
    .await?;
    if component_key == "object-provider" {
        elastos_server::library::bind_object_bridge(confined.bridge(), data_dir)?;
    }
    Ok(Arc::clone(confined.bridge()))
}

/// Windows fences are P2-11, parked. The bridge there refuses this start
/// before a process (`bridge_windows`). Localhost calls this arm from the
/// file-key bringup. A missing localhost binary still stops Home.
/// A spawn refusal becomes the bringup sentence, and local apps stay off.
#[cfg(not(unix))]
async fn spawn_allow_listed_provider(
    _component_key: &str,
    binary: &provider::CheckedExecutable,
    _data_dir: &Path,
    config: provider::BridgeProviderConfig,
) -> Result<Arc<provider::ProviderBridge>, provider::bridge::BridgeError> {
    Ok(Arc::new(
        provider::ProviderBridge::spawn_stdio(binary, config).await?,
    ))
}

/// Why the AI helper did not start, for the log. An answer that Home could not
/// read, or that names an error, can repeat the person's private settings.
fn why_no_model_provider(error: &provider::bridge::BridgeError) -> String {
    use provider::bridge::BridgeError::{InitFailed, Provider, Refused, Serde};
    match error {
        InitFailed(reason) | Refused(reason) => reason.clone(),
        Serde(_) => "serialization error".into(),
        Provider { code, .. } => format!("provider error [{code}]"),
        other => other.to_string(),
    }
}

async fn start_model_provider(
    registry: &provider::ProviderRegistry,
    bridge: Arc<provider::ProviderBridge>,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let startup = async {
        let status = request_model_provider_status(&bridge, status_timeout).await?;
        require_model_provider_status(&status)?;
        let model_provider: Arc<dyn provider::Provider> = Arc::new(
            provider::CapsuleProvider::with_scheme(bridge.clone(), "model"),
        );
        register_model_provider(registry, model_provider).await
    }
    .await;
    if let Err(startup_error) = startup {
        if let Err(shutdown_error) = bridge.shutdown().await {
            return Err(anyhow::anyhow!(
                "{startup_error}; model-provider shutdown/reap also failed: {shutdown_error}"
            ));
        }
        return Err(startup_error);
    }
    Ok(())
}

async fn settle_model_startup(
    bridge: &provider::ProviderBridge,
    registry: &provider::ProviderRegistry,
    startup: impl std::future::Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let result = startup.await;
    if result.is_err() {
        let _ = bridge.shutdown().await;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        registry.clear_local_model_ownership().await;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = registry;
    }
    result
}

async fn request_media_provider_status(
    bridge: &provider::ProviderBridge,
    status_timeout: Duration,
) -> anyhow::Result<serde_json::Value> {
    tokio::time::timeout(
        status_timeout,
        bridge.send_raw(&serde_json::json!({"op": "status"})),
    )
    .await
    .map_err(|_| anyhow::anyhow!("media-provider status request timed out"))?
    .map_err(|_| anyhow::anyhow!("media-provider status request failed"))
}

/// `others_started` ends when no other helper of this start is under way.
async fn register_installed_home_media(
    registry: &provider::ProviderRegistry,
    data_dir: &Path,
    others_started: impl std::future::Future,
) -> anyhow::Result<()> {
    if binaries::resolve_verified_native_provider_binary(MEDIA_PROVIDER_ID)?.is_none() {
        return Ok(());
    }
    elastos_server::setup::prepare_installed_home_media(data_dir).await?;
    others_started.await;
    if elastos_server::protected_content_runtime::protected_content_enabled(data_dir) {
        if let (Some(path), Some(config)) = (
            binaries::resolve_verified_native_provider_binary(MEDIA_PROVIDER_ID)?,
            media_provider_bridge_config(data_dir)?,
        ) {
            let bridge = Arc::new(provider::ProviderBridge::spawn_media(&path, config).await?);
            start_media_provider(registry, bridge, MEDIA_PROVIDER_STATUS_TIMEOUT).await?;
            tracing::info!("media-provider capsule from verified install");
        }
    }
    Ok(())
}

async fn start_media_provider(
    registry: &provider::ProviderRegistry,
    bridge: Arc<provider::ProviderBridge>,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let startup = async {
        let status = request_media_provider_status(&bridge, status_timeout).await?;
        elastos_server::protected_content_runtime::require_media_provider_status(&status)?;
        let media_provider: Arc<dyn provider::Provider> = Arc::new(
            provider::CapsuleProvider::with_scheme(bridge.clone(), MEDIA_PROVIDER_ROUTE),
        );
        register_media_provider(registry, media_provider).await
    }
    .await;
    if let Err(startup_error) = startup {
        if let Err(shutdown_error) = bridge.shutdown().await {
            return Err(anyhow::anyhow!(
                "{startup_error}; media-provider shutdown/reap also failed: {shutdown_error}"
            ));
        }
        return Err(startup_error);
    }
    Ok(())
}

fn require_wallet_provider_v2_status(status: &serde_json::Value) -> anyhow::Result<()> {
    if status.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        anyhow::bail!("wallet-provider status request did not succeed");
    }
    let data = status
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("wallet-provider status is missing data"))?;
    if data.get("provider").and_then(serde_json::Value::as_str) != Some("wallet-provider") {
        anyhow::bail!("wallet-provider status has an unsupported provider identity");
    }
    if data
        .get("protocol_version")
        .and_then(serde_json::Value::as_str)
        != Some(WALLET_PROTOCOL_VERSION)
    {
        anyhow::bail!("wallet-provider status has an unsupported protocol version");
    }
    Ok(())
}

fn require_model_provider_status(status: &serde_json::Value) -> anyhow::Result<()> {
    if status.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        anyhow::bail!("model-provider status request did not succeed");
    }
    let data = status
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("model-provider status is missing data"))?;
    if data.get("provider").and_then(serde_json::Value::as_str) != Some(MODEL_PROVIDER_ID) {
        anyhow::bail!("model-provider status has an unsupported provider identity");
    }
    if data
        .get("protocol_version")
        .and_then(serde_json::Value::as_str)
        != Some(MODEL_PROVIDER_PROTOCOL_VERSION)
    {
        anyhow::bail!("model-provider status has an unsupported protocol version");
    }
    Ok(())
}

async fn register_wallet_provider_v2(
    registry: &provider::ProviderRegistry,
    wallet_provider: Arc<dyn provider::Provider>,
) -> anyhow::Result<()> {
    registry
        .register_sub_provider("wallet", wallet_provider)
        .await
        .map_err(|err| anyhow::anyhow!("failed to register Wallet provider v2: {err}"))
}

async fn register_model_provider(
    registry: &provider::ProviderRegistry,
    model_provider: Arc<dyn provider::Provider>,
) -> anyhow::Result<()> {
    if registry
        .registration_for_uri("localhost://model/offers")
        .await
        .is_some()
    {
        anyhow::bail!("failed to register model provider: route already registered");
    }
    registry
        .register_sub_provider("model", model_provider)
        .await
        .map_err(|err| anyhow::anyhow!("failed to register model provider: {err}"))
}

async fn register_media_provider(
    registry: &provider::ProviderRegistry,
    media_provider: Arc<dyn provider::Provider>,
) -> anyhow::Result<()> {
    if registry
        .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
        .await
    {
        anyhow::bail!("failed to register media provider: route already registered");
    }
    registry
        .register_runtime_provider_target(MEDIA_PROVIDER_ROUTE, media_provider)
        .await
        .map_err(|err| anyhow::anyhow!("failed to register media provider: {err}"))
}

/// While an update is in progress and files need moving, each tick reads that state again.
const LOCALHOST_UPDATE_TICK: Duration = Duration::from_secs(1);

// Each test runtime owns its observer; parallel Homes keep separate signals.
#[cfg(all(test, unix))]
thread_local! {
    static LOCALHOST_CHECK_TASK: std::cell::RefCell<Option<LocalhostCheckTask>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
struct LocalhostCheckTask {
    waiting: tokio::sync::mpsc::UnboundedReceiver<()>,
    task: tokio::task::JoinHandle<()>,
}

/// Without a key the key keeper of this Home does the steps that need one.
async fn lc_check(
    registry: &Arc<provider::ProviderRegistry>,
    data_dir: &Path,
    device_key: impl Into<Option<&[u8; 32]>>,
    helper: Option<provider::CheckedExecutable>,
) {
    refuse_localhost(
        registry,
        data_dir,
        device_key.into(),
        crate::localhost_file_migration::LOCALHOST_FILES_CHECKING.to_string(),
        helper,
    )
    .await;
}

async fn refuse_localhost(
    registry: &Arc<provider::ProviderRegistry>,
    data_dir: &Path,
    device_key: Option<&[u8; 32]>,
    sentence: String,
    helper: Option<provider::CheckedExecutable>,
) {
    use crate::localhost_file_migration::{
        localhost_bringup, LocalhostBringup as Bringup, LOCALHOST_FILES_CHECKING,
        LOCALHOST_FILES_PENDING_UPDATE,
    };
    let checking = sentence == LOCALHOST_FILES_CHECKING;
    if checking {
        tracing::info!(target: "elastos", "{sentence}");
    } else {
        tracing::error!(target: "elastos", "{sentence}");
    }
    elastos_server::local_apps::set_local_apps_refusal(data_dir, Some(sentence.clone()));
    claims::register_builtin(
        registry,
        "localhost",
        Arc::new(RefusingLocalhostProvider::new(sentence)),
    )
    .await
    .expect("built-in provider claim");
    if !checking {
        return;
    }
    let (registry, data_dir) = (registry.clone(), data_dir.to_path_buf());
    let kept = device_key.is_none();
    let device_key = device_key.map(|key| zeroize::Zeroizing::new(*key));
    #[cfg(all(test, unix))]
    let (waiting_tx, waiting) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        async fn say(
            registry: &Arc<provider::ProviderRegistry>,
            data_dir: &Path,
            sentence: String,
        ) {
            elastos_server::local_apps::set_local_apps_refusal(data_dir, Some(sentence.clone()));
            claims::replace_builtin(
                registry,
                "localhost",
                Arc::new(RefusingLocalhostProvider::new(sentence.clone())),
            )
            .await
            .expect("built-in provider claim");
            tracing::error!(target: "elastos", "{sentence}");
            println!(
                "{}",
                elastos_server::local_apps::local_apps_health_line(&sentence)
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
        async fn apply(
            registry: &Arc<provider::ProviderRegistry>,
            data_dir: &Path,
            helper: &Option<provider::CheckedExecutable>,
            bringup: Bringup,
        ) {
            let sentence = match (bringup, helper) {
                (Bringup::Start(_), None) => {
                    claims::unregister(registry, &ClaimOwner::Builtin("localhost"), "localhost")
                        .await
                        .expect("localhost claim withdrawal");
                    elastos_server::local_apps::set_local_apps_refusal(data_dir, None);
                    tracing::info!(target: "elastos", "local apps on");
                    return;
                }
                (Bringup::Start(config), Some(_)) => {
                    // The executable admitted at process start keeps that
                    // refusal. Admit again now: the update journal that
                    // refused it may already be gone.
                    let admitted = match binaries::resolve_verified_native_provider_binary(
                        "localhost-provider",
                    ) {
                        Ok(Some(fresh)) => fresh,
                        Ok(None) => {
                            say(
                                registry,
                                data_dir,
                                format!(
                                    say!("cli.localhost_provider_did_not_start_value"),
                                    value = say!("cli.home_does_not_start_without_localhost_2")
                                ),
                            )
                            .await;
                            return;
                        }
                        Err(err) => {
                            say(
                                registry,
                                data_dir,
                                format!(
                                    say!("cli.localhost_provider_did_not_start_err_restart"),
                                    err = err
                                ),
                            )
                            .await;
                            return;
                        }
                    };
                    let helper = &admitted;
                    elastos_server::local_apps::set_local_apps_refusal(
                        data_dir,
                        Some(LOCALHOST_FILES_CHECKING.to_string()),
                    );
                    #[cfg(unix)]
                    let kept = kept::helper(data_dir, Helper::LocalApps).await;
                    #[cfg(not(unix))]
                    let kept: Option<
                        anyhow::Result<Arc<provider::ProviderBridge>>,
                    > = None;
                    let own =
                        spawn_allow_listed_provider("localhost-provider", helper, data_dir, config);
                    let started = match kept {
                        Some(started) => started,
                        None => own.await.map_err(Into::into),
                    };
                    match started {
                        Ok(bridge) => {
                            claims::replace_builtin(
                                registry,
                                "localhost",
                                Arc::new(provider::CapsuleProvider::new(bridge)),
                            )
                            .await
                            .expect("built-in provider claim");
                            elastos_server::local_apps::set_local_apps_refusal(data_dir, None);
                            tracing::info!(target: "elastos", "local apps on");
                            return;
                        }
                        Err(err) => {
                            format!(
                                say!("cli.localhost_provider_did_not_start_err_restart"),
                                err = err
                            )
                        }
                    }
                }
                (Bringup::Refuse(sentence), _) => sentence,
            };
            say(registry, data_dir, sentence).await;
        }
        let mut said = false;
        // The first check uses the key this start already loaded. A later tick
        // reads identity/device.key. The task does not keep the key while it sleeps.
        let mut passed_key = device_key;
        loop {
            let key = match passed_key.take() {
                Some(key) => Some(key),
                None if kept => None,
                None => match elastos_identity::load_or_create_device_key(&data_dir) {
                    Ok(key) => Some(key),
                    Err(_) => {
                        apply(
                            &registry,
                            &data_dir,
                            &helper,
                            Bringup::Refuse(
                                "identity/device.key cannot be read. Make it readable, or restore it with the identity/credentials.json it belongs to, then restart."
                                    .to_string(),
                            ),
                        )
                        .await;
                        return;
                    }
                },
            };
            let dir = data_dir.clone();
            let bringup = match tokio::task::spawn_blocking(move || match key {
                Some(key) => localhost_bringup(&dir, &key),
                None => crate::localhost_file_migration::kept_bringup(&dir),
            })
            .await
            {
                Ok(b) => b,
                Err(err) => Bringup::Refuse(format!(
                    say!("cli.the_local_app_file_move_stopped_err_restart"),
                    err = err
                )),
            };
            if !matches!(&bringup, Bringup::Refuse(s) if s == LOCALHOST_FILES_PENDING_UPDATE) {
                let starting = matches!(bringup, Bringup::Start(_));
                if starting {
                    drop(ensure_file_backed_roots(&data_dir));
                }
                apply(&registry, &data_dir, &helper, bringup).await;
                return;
            }
            if !std::mem::replace(&mut said, true) {
                apply(&registry, &data_dir, &helper, bringup).await;
            }
            #[cfg(all(test, unix))]
            let _ = waiting_tx.send(());
            tokio::time::sleep(LOCALHOST_UPDATE_TICK).await;
        }
    });
    #[cfg(all(test, unix))]
    LOCALHOST_CHECK_TASK.with(|slot| {
        *slot.borrow_mut() = Some(LocalhostCheckTask { waiting, task });
    });
    #[cfg(not(all(test, unix)))]
    drop(task);
}

#[cfg(all(test, unix))]
thread_local! {
    static STARTUP_DATA_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
fn set_startup_data_dir(path: Option<PathBuf>) {
    STARTUP_DATA_DIR.with(|slot| *slot.borrow_mut() = path);
}

fn startup_data_dir() -> PathBuf {
    #[cfg(all(test, unix))]
    {
        if let Some(path) = STARTUP_DATA_DIR.with(|slot| slot.borrow().clone()) {
            return path;
        }
    }
    default_data_dir()
}

// Only the fixture supplies a verified endpoint until the installer handoff exists.
#[cfg(all(test, unix))]
mod managed;
#[cfg(all(test, unix))]
mod managed_tests;

#[cfg(unix)]
pub(crate) mod kept;

// Each composition exposes a small Send future. The startup implementation,
// including model refresh settlement, proves Send once at this boundary.
type InfrastructureSetup<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = anyhow::Result<ServerInfrastructure>> + Send + 'a>,
>;

pub(crate) fn setup_server_infrastructure(
    runtime: &elastos_server::runtime::Runtime,
) -> InfrastructureSetup<'_> {
    Box::pin(setup_server_infrastructure_impl(
        true,
        elastos_server::ipfs::IpfsHostRole::User,
        Some(runtime),
    ))
}

pub(crate) fn setup_control_plane_infrastructure() -> InfrastructureSetup<'static> {
    Box::pin(setup_server_infrastructure_impl(
        false,
        elastos_server::ipfs::IpfsHostRole::User,
        None,
    ))
}

pub(crate) fn setup_gateway_infrastructure() -> InfrastructureSetup<'static> {
    Box::pin(setup_server_infrastructure_impl(
        false,
        elastos_server::ipfs::IpfsHostRole::Gateway,
        None,
    ))
}

// ---------------------------------------------------------------------------
// Core planes shared by every composition profile — the full runtime host
// (`setup_server_infrastructure`), the control plane, and the standalone
// provider host (`provider_host`). Each returns `Result` so a profile that
// must fail closed can, while the runtime host keeps warning and degrading.
// ---------------------------------------------------------------------------

/// Register the in-process content plane: the `content` scheme provider and
/// the `elastos://content` sub-provider a Carrier replica receive dispatches
/// to for `import_exact`.
pub(crate) async fn register_content_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    data_dir: &Path,
) -> anyhow::Result<Arc<ContentProvider>> {
    elastos_server::content::mend_content_lists(data_dir);
    let content_provider = Arc::new(ContentProvider::new(
        data_dir.to_path_buf(),
        Arc::downgrade(provider_registry),
    ));
    claims::register_builtin(provider_registry, "content", content_provider.clone()).await?;
    provider_registry
        .register_sub_provider("content", content_provider.clone())
        .await
        .map_err(|err| {
            anyhow::anyhow!("failed to register elastos://content sub-provider: {err}")
        })?;
    Ok(content_provider)
}

/// One kubo node this host's own kubo must stay peered with.
///
/// Wire-identical to one element of the ipfs-provider's `extra.peering`
/// array, so a list built here needs no translation on the way out.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IpfsPeeringEntry {
    /// kubo libp2p PeerID (`12D3Koo…` / `Qm…`).
    id: String,
    /// Dialable swarm multiaddrs. Empty is meaningful, not a mistake:
    /// peering by peer id alone still protects an *inbound* connection, and
    /// that is all a host behind a Docker bridge it cannot dial can offer.
    #[serde(default)]
    addrs: Vec<String>,
}

/// An optional peering list a deployment drops into the data root.
///
/// Two sources feed the same list because the two sides of a deployment know
/// different halves of it. A gateway knows its custody peers, because it
/// registered them (`elastos node peer add --ipfs-peer-id …`), so its half
/// comes from the operator peer store. A container knows nothing about the
/// gateway that will publish to it — it has no operator peer store at all —
/// so its half is handed to it as a file, synced from `/shared` on every
/// boot exactly the way `chain-provider.json` already is.
const IPFS_PEERING_FILE_NAME: &str = "ipfs-peering.json";

/// Where the optional peering list lives. Next to `ipfs-repo/`, which is the
/// state it configures.
fn ipfs_peering_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(IPFS_PEERING_FILE_NAME)
}

/// Read `<data_dir>/ipfs-peering.json`, a JSON array of `{id, addrs}`.
///
/// Absent is fine and means "no file-supplied peers". Malformed is not: a
/// peer silently dropped from this list looks exactly like the discovery
/// failure peering exists to prevent, so it fails closed naming the file.
fn load_ipfs_peering_file(data_dir: &Path) -> anyhow::Result<Vec<IpfsPeeringEntry>> {
    let path = ipfs_peering_file_path(data_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    serde_json::from_slice(&bytes).with_context(|| {
        format!(
            "{} must be a JSON array of {{\"id\": \"12D3Koo…\", \"addrs\": [\"/ip4/…\"]}} objects",
            path.display()
        )
    })
}

/// The union of both peering sources, deduplicated by peer id (addrs unioned,
/// first-seen order kept within a peer) and ordered by peer id so the config
/// handed to kubo is stable across restarts.
///
/// Both sources absent or empty yields no operator entries. The IPFS provider
/// adds its default Elacity peer when it initializes.
fn ipfs_peering_list(data_dir: &Path) -> anyhow::Result<Vec<IpfsPeeringEntry>> {
    let mut by_id: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut merge = |entry: IpfsPeeringEntry| {
        let addrs = by_id.entry(entry.id).or_default();
        for addr in entry.addrs {
            if !addrs.contains(&addr) {
                addrs.push(addr);
            }
        }
    };

    // The operator peer store is already normalised and validated on load
    // (`normalize_ipfs_peer`); a malformed one is a config error here too.
    let operator_config = elastos_server::operator_control::load_operator_control(data_dir)
        .with_context(|| {
            format!(
                "operator peer store under {} is invalid, so the ipfs peering list cannot be built",
                data_dir.display()
            )
        })?;
    for peer in operator_config.peers {
        if let Some(ipfs_peer) = peer.ipfs_peer {
            merge(IpfsPeeringEntry {
                id: ipfs_peer.id,
                addrs: ipfs_peer.addrs,
            });
        }
    }

    for entry in load_ipfs_peering_file(data_dir)? {
        merge(entry);
    }

    Ok(by_id
        .into_iter()
        .map(|(id, addrs)| IpfsPeeringEntry { id, addrs })
        .collect())
}

/// Spawn the ipfs-provider capsule and register `localhost://ipfs`, the block
/// backend the content plane pins imported objects through.
///
/// The capsule is handed this host's peering list at init so kubo comes up
/// with `Peering.Peers` already written. Stock kubo drops an untagged
/// connection within seconds of crossing its ConnMgr high-water mark, and a
/// peer that has never met the publisher cannot find a freshly published CID
/// whose DHT provider record has not propagated — which is how a mint that
/// requires remote replicas wedges on a cold node.
#[cfg(unix)]
pub(crate) async fn register_ipfs_provider_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    binary_path: &Path,
    data_dir: &Path,
) -> anyhow::Result<()> {
    register_ipfs_provider_plane_with_role(
        provider_registry,
        binary_path,
        elastos_server::ipfs::IpfsHostRole::User,
        data_dir,
    )
    .await
}

/// `data_dir` is the Home this plane serves; the provider executable is
/// admitted against that Home's signed release.
async fn register_ipfs_provider_plane_with_role(
    provider_registry: &Arc<provider::ProviderRegistry>,
    binary_path: &Path,
    role: elastos_server::ipfs::IpfsHostRole,
    data_dir: &Path,
) -> anyhow::Result<()> {
    elastos_server::ipfs::clear_exchange(data_dir)?;
    #[cfg(unix)]
    if let Err(error) = elastos_server::api::ensure_model_preparation_inventory(data_dir) {
        tracing::warn!(
            ?error,
            "model downloads cannot be checked until Home starts again"
        );
    }
    let peering = ipfs_peering_list(data_dir)?;
    let peering_is_empty = peering.is_empty();
    let mut config = elastos_server::ipfs::ipfs_provider_config(role);
    if !peering_is_empty {
        tracing::info!(
            peers = peering.len(),
            "ipfs-provider peering list built from the operator peer store and {}",
            IPFS_PEERING_FILE_NAME
        );
        config.extra["peering"] = serde_json::json!(peering);
    }
    let bridge = provider::ProviderBridge::spawn_ipfs(
        &checked_native_provider_with_data_dir(data_dir, binary_path),
        config,
        data_dir,
    )
    .await
    .map_err(|err| anyhow::anyhow!("failed to spawn ipfs-provider: {err}"))?;
    let ipfs_provider: Arc<dyn provider::Provider> = Arc::new(
        provider::CapsuleProvider::with_scheme(Arc::new(bridge), "ipfs"),
    );
    provider_registry
        .register_sub_provider("ipfs", ipfs_provider)
        .await
        .map_err(|err| {
            anyhow::anyhow!(
                say!("cli.failed_to_register_elastos_ipfs_sub_provider"),
                value = err
            )
        })?;
    if !peering_is_empty {
        ensure_ipfs_started(provider_registry).await;
    }
    Ok(())
}

/// Bring kubo up now rather than on the first content operation.
///
/// Writing `Peering.Peers` at init is only half the cure. The peers are dialed
/// when the daemon starts, and on this host the daemon starts lazily — so
/// without this the first publish is also the cold start, and the fan-out asks
/// the custody nodes for a CID over connections that are still being
/// established. This host is the *publisher*: it holds the only copy of the
/// blocks the nodes are being asked to fetch, which is why its cold start
/// matters more than a replica's.
///
/// Called only when a peering list exists, so a deployment with no peers keeps
/// the previous lazy behaviour and pays no daemon it never uses.
///
/// Non-fatal, for the same reason it is non-fatal in `provider_host`: a
/// gateway whose kubo will not start still serves every other plane, and
/// taking the whole gateway down over a warm-up would turn a slow first
/// publish into no gateway at all.
///
/// Returns the kubo peer id on success, `None` on every failure. The caller
/// discards it — the value exists so the outcome is observable to a test
/// rather than only to a log reader.
async fn ensure_ipfs_started(
    provider_registry: &Arc<provider::ProviderRegistry>,
) -> Option<String> {
    let response = provider_registry
        .invoke_provider(ProviderInvocation {
            source: "gateway".to_string(),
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
                "ipfs plane did not start eagerly; the first content operation pays the kubo \
                 cold start and its peers are dialed only then: {err}"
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
            "ipfs plane refused ensure_started; the first content operation pays the kubo cold \
             start: {}",
            response
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("no message")
        );
        return None;
    }
    // The identity rides under `data`, the same envelope `provider_host`
    // reads. `ensure_started` never reports success with an absent identity,
    // so nothing here is protocol drift rather than a cold daemon.
    let peer_id = response
        .get("data")
        .and_then(|data| data.get("peer_id"))
        .and_then(serde_json::Value::as_str)
        .filter(|peer_id| !peer_id.is_empty());
    let Some(peer_id) = peer_id else {
        tracing::warn!(
            "ipfs plane reported ensure_started ok without a peer id; the daemon is up but its \
             identity is unknown to this gateway"
        );
        return None;
    };
    tracing::info!(
        peer_id = %peer_id,
        "ipfs plane started eagerly; peering dials are already in flight"
    );
    Some(peer_id.to_string())
}

/// Spawn the availability-provider capsule and register `elastos://availability`.
/// `data_dir` is the Home this plane serves; the provider executable is
/// admitted against that Home's signed release.
pub(crate) async fn register_availability_provider_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    binary_path: &Path,
    config: serde_json::Value,
    data_dir: &Path,
) -> anyhow::Result<()> {
    let bridge = provider::ProviderBridge::spawn_availability(
        &checked_native_provider_with_data_dir(data_dir, binary_path),
        provider::BridgeProviderConfig {
            extra: config,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| anyhow::anyhow!("failed to spawn availability-provider: {err}"))?;
    let availability_provider: Arc<dyn provider::Provider> = Arc::new(
        provider::CapsuleProvider::with_scheme(Arc::new(bridge), "availability"),
    );
    provider_registry
        .register_sub_provider("availability", availability_provider)
        .await
        .map_err(|err| {
            anyhow::anyhow!("failed to register elastos://availability sub-provider: {err}")
        })
}

/// Spawn the chain-provider capsule with this data dir's protected-content
/// network configuration applied and register `elastos://chain`.
///
/// A standalone custody host needs this plane: a committee member settles
/// every release through its own `protected_content_rights_evidence` call,
/// so the configuration is required here (the full Home profile tolerates its
/// absence because it degrades protected operations, not the whole host).
/// The startup Init that carries protected-content settings. On Unix a
/// resolver change between spawn and this Init is tried once more. A second
/// change is the name `chain_resolver_changed`.
async fn apply_following_chain_init(
    bridge: &provider::ProviderBridge,
    config: provider::BridgeProviderConfig,
) -> Result<provider::bridge::ProviderResponse, provider::bridge::BridgeError> {
    #[cfg(unix)]
    {
        bridge.accept_following_init(config).await
    }
    #[cfg(not(unix))]
    {
        bridge
            .request(provider::bridge::ProviderRequest::Init { config })
            .await
    }
}

#[cfg(unix)]
pub(crate) async fn register_chain_provider_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    binary_path: &Path,
    data_dir: &Path,
) -> anyhow::Result<()> {
    let runtime_issuer =
        elastos_server::protected_content_runtime::chain_plane_runtime_issuer(data_dir)?;
    tracing::info!(
        issuer = %format!("0x{}", hex::encode(runtime_issuer.as_bytes())),
        "chain plane trusts this Runtime issuer"
    );
    let config = chain_provider_bridge_config(data_dir, &runtime_issuer)
        .context("protected-content chain configuration is invalid")?;
    if config.extra.get("protected_content_network").is_none() {
        anyhow::bail!("protected-content chain configuration names no protected_content_network");
    }
    let generic_config = chain_provider_bridge_config_without_protected_network(&runtime_issuer);
    // Admit the exact binary this plane was given against the Home it serves.
    // The chain process starts inside its own path allow-list.
    let authority = binaries::AdmittedProvider::admit_path(data_dir, "chain-provider", binary_path)
        .map_err(|err| anyhow::anyhow!("failed to admit chain-provider: {err}"))?
        .ok_or_else(|| anyhow::anyhow!("failed to admit chain-provider: no signed authority"))?;
    let checked = authority
        .checked_executable(data_dir)
        .map_err(|err| anyhow::anyhow!("failed to admit chain-provider: {err}"))?;
    let confined = provider::ProviderBridge::spawn_path_allow(
        "chain-provider",
        authority.authority(),
        &checked,
        data_dir,
        generic_config,
    )
    .await
    .map_err(|err| anyhow::anyhow!("failed to spawn chain-provider: {err}"))?;
    let bridge = std::sync::Arc::clone(confined.bridge());
    match apply_following_chain_init(&bridge, config).await {
        Ok(provider::bridge::ProviderResponse::Ok { .. }) => {}
        Ok(provider::bridge::ProviderResponse::Error { code, message, .. }) => {
            let _ = bridge.shutdown().await;
            anyhow::bail!(
                "chain-provider rejected the protected-content chain configuration: {code}: {message}"
            );
        }
        Err(err) => {
            let _ = bridge.shutdown().await;
            if err.to_string() == "chain_resolver_changed" {
                anyhow::bail!("chain_resolver_changed");
            }
            anyhow::bail!("chain-provider transport failed while applying configuration: {err}");
        }
    }
    let chain_provider: Arc<dyn provider::Provider> =
        Arc::new(provider::CapsuleProvider::with_scheme(bridge, "chain"));
    provider_registry
        .register_sub_provider("chain", chain_provider)
        .await
        .map_err(|err| anyhow::anyhow!("failed to register elastos://chain sub-provider: {err}"))
}

/// Start the Carrier node and wire it as the registry's provider invoker, so
/// inbound `provider_invoke` frames dispatch into this registry and outbound
/// invocations can route over Carrier.
pub(crate) async fn start_carrier_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    signing_key: impl Into<elastos_identity::DidSigner>,
    did: &str,
    data_dir: &Path,
    bind_addr: Option<std::net::SocketAddr>,
    community_bootstrap_node_ids: &[String],
    module: Option<Arc<elastos_server::carrier::module_link::ModuleLink>>,
) -> anyhow::Result<elastos_server::carrier::CarrierNode> {
    let registry = Some(Arc::downgrade(provider_registry));
    let home = data_dir.to_path_buf();
    let carrier_node = match module {
        Some(link) => {
            elastos_server::carrier::start_carrier_node_over_module(
                signing_key,
                did,
                home,
                registry,
                link,
                community_bootstrap_node_ids,
            )
            .await?
        }
        None => {
            elastos_server::carrier::start_carrier_node_with_registry_bound(
                signing_key,
                did,
                home,
                registry,
                bind_addr,
                community_bootstrap_node_ids,
            )
            .await?
        }
    };
    provider_registry
        .set_carrier_invoker(Arc::new(
            elastos_server::carrier::CarrierProviderInvoker::with_carrier_node_and_registry(
                &carrier_node,
                Arc::downgrade(provider_registry),
            ),
        ))
        .await;
    Ok(carrier_node)
}

async fn serve_capability_store(
    data_dir: &Path,
) -> anyhow::Result<Arc<capability::CapabilityStore>> {
    api::handlers::settle::open_capability_store(data_dir)
        .await
        .map(Arc::new)
        .map_err(|err| anyhow::anyhow!("capability store unavailable: {err}"))
}

/// DID-provider init config.
///
/// The child receives the device signing seed and the existing
/// `elastos-did-storage` key. It does not receive the raw device key.
/// The local below is the storage-key hex. It is not the raw device key.
/// Its name is the authority-census needle for the row
/// `elastos-server/src/server_infra.rs` / `did_provider_bridge_config` /
/// `encryption_key: device_key_hex` in `home_held_authority`.
pub(crate) fn did_provider_bridge_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> provider::BridgeProviderConfig {
    let signing_seed = elastos_identity::derive_did_seed(device_key);
    let storage_key = elastos_identity::derive_storage_key(device_key);
    let device_key_hex = hex::encode(storage_key);
    provider::BridgeProviderConfig {
        base_path: data_dir.to_string_lossy().to_string(),
        allowed_paths: file_backed_prefixes(),
        read_only: false,
        encryption_key: device_key_hex,
        extra: serde_json::json!({
            "signing_seed": hex::encode(signing_seed),
        }),
    }
}

async fn start_did_provider(
    data_dir: &Path,
    provider_registry: &provider::ProviderRegistry,
    device_key: &[u8; 32],
) -> anyhow::Result<Option<Arc<provider::ProviderBridge>>> {
    let Some((admitted, confined)) = spawn_did_provider(data_dir, device_key).await? else {
        return Ok(None);
    };
    let bridge = Arc::clone(confined.bridge());
    let provider: Arc<dyn provider::Provider> =
        Arc::new(provider::CapsuleProvider::from_confined(confined, "did"));
    if let Err(registration_error) = provider_registry
        .register_sub_provider("did", provider)
        .await
    {
        let shutdown_error = bridge.shutdown().await.err();
        if let Some(shutdown_error) = shutdown_error {
            anyhow::bail!(
                say!("cli.failed_to_register_elastos_did_sub_provider"),
                registration_error = registration_error,
                shutdown_error = shutdown_error
            );
        }
        anyhow::bail!(
            say!("cli.failed_to_register_elastos_did_sub_provider_2"),
            registration_error = registration_error
        );
    }
    tracing::info!("did-provider capsule from {}", admitted.path().display());
    Ok(Some(bridge))
}

/// The admitted DID helper, with this Home's signing seed.
async fn spawn_did_provider(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> anyhow::Result<Option<(binaries::AdmittedProvider, provider::Confined)>> {
    // Refuse a symlink root before admission reads the signed release through it.
    if std::fs::symlink_metadata(data_dir).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        anyhow::bail!("provider start is refused: the storage root's parent is a symlink");
    }
    let Some(admitted) = binaries::AdmittedProvider::admit(data_dir, "did-provider")? else {
        return Ok(None);
    };
    let data_dir_metadata = std::fs::symlink_metadata(data_dir).with_context(|| {
        format!(
            "failed to inspect DID provider data root {}",
            data_dir.display()
        )
    })?;
    if data_dir_metadata.file_type().is_symlink() {
        anyhow::bail!("provider start is refused: the storage root's parent is a symlink");
    }
    let confined_data_dir = std::fs::canonicalize(data_dir).with_context(|| {
        format!(
            "failed to resolve DID provider data root {}",
            data_dir.display()
        )
    })?;
    let did_config = did_provider_bridge_config(&confined_data_dir, device_key);
    // The bridge re-checks the admitted signed digest at spawn and starts the
    // bytes it checked.
    let checked = admitted
        .checked_executable(data_dir)
        .map_err(anyhow::Error::msg)?;
    let confined = provider::ProviderBridge::spawn_confined(
        admitted.key(),
        admitted.authority(),
        &checked,
        &confined_data_dir.join("did"),
        did_config,
    )
    .await
    .map_err(|err| anyhow::anyhow!(say!("cli.failed_to_spawn_did_provider_err"), err = err))?;
    Ok(Some((admitted, confined)))
}

async fn start_did_provider_for_server(
    data_dir: &Path,
    provider_registry: &provider::ProviderRegistry,
    device_key: &[u8; 32],
) -> anyhow::Result<()> {
    if let Err(err) = start_did_provider(data_dir, provider_registry, device_key).await {
        tracing::warn!("Skipping did-provider: {}", err);
        return Err(err);
    }
    Ok(())
}

/// Home's chain helper answers apps, so it stays inside the owner's web access
/// list. No system but macOS and Linux starts this helper.
fn owner_allowed_chain(
    bridge: Arc<provider::ProviderBridge>,
    data_dir: &Path,
    protected_network: Option<&serde_json::Value>,
) -> Arc<dyn provider::Provider> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return Arc::new(elastos_server::chain_web_access::OwnerAllowedChain::new(
        bridge,
        data_dir,
        protected_network,
    ));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (data_dir, protected_network);
        Arc::new(provider::CapsuleProvider::with_scheme(bridge, "chain"))
    }
}

/// Checking a helper reads all of its program. Each check has a thread of its
/// own, so that helpers that start side by side do not stand in line for it.
async fn checked_beside<T: Send + 'static>(
    check: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    match tokio::task::spawn_blocking(check).await {
        Ok(checked) => checked,
        Err(error) => Err(anyhow::anyhow!("the check of its program stopped: {error}")),
    }
}

fn localhost_provider_cid(mut program: impl std::io::Read) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    std::io::copy(&mut program, &mut digest)?;
    Ok(format!("sha256:{}", hex::encode(digest.finalize())))
}

async fn setup_server_infrastructure_impl(
    spawn_host_providers: bool,
    ipfs_role: elastos_server::ipfs::IpfsHostRole,
    runtime: Option<&elastos_server::runtime::Runtime>,
) -> anyhow::Result<ServerInfrastructure> {
    let data_dir = startup_data_dir();
    // With a key keeper this process signs through it, and the keeper starts the
    // helpers that work with a key.
    #[cfg(unix)]
    let kept = elastos_identity::key_holder(&data_dir).is_some();
    #[cfg(not(unix))]
    let kept = false;
    let device_key = (!kept)
        .then(|| elastos_identity::load_or_create_device_key(&data_dir))
        .transpose()
        .map_err(|_| anyhow::anyhow!(say!("cli.identity_device_key_cannot_be_read_make_it")))?;
    let home_signer = elastos_identity::runtime_signer(&data_dir)?;
    // Before ensure_file_backed_roots recreates AppCapsules, ElastOS, Local,
    // Users, and UsersAI. Gateway calls the same function before its auth lock.
    crate::localhost_file_migration::prepare_localhost_files(&data_dir)?;
    let carrier_bind_addr = configured_carrier_bind_addr(&data_dir)?;
    let _ = ownership::repair_path_recursive(&data_dir);
    // #388 A1 (A388-I1): the host trust setting is captured here, before any
    // request is served and whether or not a custody provider registers, so
    // an edit while running takes effect only at the next clean start.
    elastos_server::capture_host_trust_at_startup(&data_dir);
    let collaboration_configuration =
        elastos_server::collaboration_startup::load_and_accept_collaboration_startup_configuration(
            &data_dir,
        )?;

    let audit_log = Arc::new(primitives::audit::AuditLog::new());
    let session_registry = Arc::new(session::SessionRegistry::new(audit_log.clone()));
    session_registry
        .set_default_owner(local_session_owner(&data_dir)?)
        .await;
    let metrics = Arc::new(primitives::metrics::MetricsManager::new());
    let capability_store = serve_capability_store(&data_dir).await?;
    let (store, audit, measured) = (capability_store.clone(), audit_log.clone(), metrics.clone());
    // With a key keeper it has this key too, and signs each permission.
    #[cfg(unix)]
    let by_keeper = elastos_server::key_keeper::permissions(
        &data_dir,
        store.clone(),
        audit.clone(),
        measured.clone(),
    );
    #[cfg(not(unix))]
    let by_keeper: Option<anyhow::Result<capability::CapabilityManager>> = None;
    let capability_manager = match by_keeper {
        Some(manager) => manager?,
        None => capability::CapabilityManager::load_or_generate(&data_dir, store, audit, measured)?,
    };
    let capability_manager = Arc::new(capability_manager);
    let pending_store = Arc::new(capability::pending::PendingRequestStore::new(
        audit_log.clone(),
    ));

    let tls_config = match elastos_tls::load_or_create_tls_config(
        &data_dir,
        elastos_server::tls_provider::process_provider(),
    )
    .await
    {
        Ok(config) => {
            tracing::info!("TLS enabled (self-signed CA)");
            Some(config)
        }
        Err(e) => {
            tracing::warn!("TLS disabled: {}. Running without HTTPS.", e);
            None
        }
    };

    // A pending file move defers only that move. Roots still start, as they do
    // when nothing is deferred, unless the marker is for another Home. Those
    // five roots stay unmade until the update finishes and the marker is
    // rewritten. A hard refusal still leaves them unmade.
    let startup_refusal = elastos_server::local_apps::local_apps_refusal(&data_dir);
    let pending_file_move = startup_refusal.as_deref()
        == Some(crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE);
    let mismatched_marker = pending_file_move
        && crate::localhost_file_migration::localhost_marker_mismatches(&data_dir);
    if (startup_refusal.is_none() || pending_file_move) && !mismatched_marker {
        ensure_file_backed_roots(&data_dir).ok();
    }
    // A hard refusal left ElastOS unmade, so the check below skips Auth.
    // A pending file move creates the roots, so Auth starts and the audit
    // chain is verified. A mismatched marker keeps those roots unmade, and
    // the same check skips Auth until the marker is rewritten.
    elastos_server::gateway_cmd::verify_auth_audit_after_prepare(&data_dir)?;
    elastos_server::protected_content_runtime::log_unresolved_runtime_releases(&data_dir);
    elastos_server::speed::start_step("own records");
    let provider_registry = Arc::new(provider::ProviderRegistry::new());
    let mut managed_host_processes = Vec::new();
    let mut external_availability_registered = false;
    let mut carrier_service = None;
    let content_plane = match register_content_plane(&provider_registry, &data_dir).await {
        Ok(provider) => Some(provider),
        Err(err) => {
            tracing::warn!("{}", err);
            None
        }
    };
    claims::register_builtin(
        &provider_registry,
        "documents",
        Arc::new(DocumentsProvider::new(
            data_dir.clone(),
            Arc::downgrade(&provider_registry),
        )),
    )
    .await
    .expect("built-in provider claim");
    let inspect_source: Arc<dyn elastos_server::inspect_provider::InspectSource> = Arc::new(
        elastos_server::inspect_provider::AggregateInspectSource::new(vec![
            Arc::new(elastos_server::inspect_provider::CatalogInspectSource::new(
                data_dir.join("capsules"),
                Arc::downgrade(&provider_registry),
                data_dir.clone(),
            )),
            Arc::new(
                elastos_server::inspect_provider::RegistryInspectSource::new(
                    Arc::downgrade(&provider_registry),
                    data_dir.clone(),
                ),
            ),
        ]),
    );
    let inspect_provider: Arc<dyn provider::Provider> = Arc::new(
        elastos_server::inspect_provider::InspectProvider::with_registry(
            inspect_source,
            Arc::downgrade(&provider_registry),
        ),
    );
    claims::register_builtin(&provider_registry, "inspect", inspect_provider.clone())
        .await
        .expect("built-in provider claim");
    if let Err(err) = provider_registry
        .register_sub_provider("inspect", inspect_provider)
        .await
    {
        tracing::warn!("Failed to register elastos://inspect sub-provider: {}", err);
    }
    let protected_content_runtime_issuer = runtime_operation_issuer(home_signer.did())?;
    let mut provider_cid = "sha256:unavailable".to_string();
    let verify_provider_binary = |name: &str, path: &std::path::Path| -> anyhow::Result<()> {
        let checksum = crate::setup::verify_installed_component_binary(&data_dir, name, path)?;
        tracing::info!(
            "{} binary verified against installed manifest ({})",
            name,
            checksum
        );
        Ok(())
    };

    elastos_server::speed::start_step("content plane");
    match &device_key {
        Some(device_key) => {
            let _ = start_did_provider_for_server(&data_dir, &provider_registry, device_key).await;
        }
        #[cfg(unix)]
        None => kept::start_did(&data_dir, &provider_registry).await,
        #[cfg(not(unix))]
        None => {}
    }
    elastos_server::speed::start_step("did-provider");

    if spawn_host_providers {
        let binary_path = binaries::resolve_verified_native_provider_binary("localhost-provider")?
            .ok_or_else(|| anyhow::anyhow!(say!("cli.home_does_not_start_without_localhost_2")))?;

        provider_cid = localhost_provider_cid(fs::File::open(binary_path.path())?)?;

        lc_check(
            &provider_registry,
            &data_dir,
            device_key.as_deref(),
            Some(binary_path),
        )
        .await;
        tracing::info!("localhost-provider capsule {provider_cid}");

        if let Some(availability_config) = availability_provider_config_from_env() {
            if let Some(path) = crate::find_installed_provider_binary("availability-provider") {
                if let Err(e) = verify_provider_binary("availability-provider", &path) {
                    tracing::warn!(
                        "Skipping availability-provider due to verification failure: {}",
                        e
                    );
                } else {
                    match register_availability_provider_plane(
                        &provider_registry,
                        &path,
                        availability_config,
                        &data_dir,
                    )
                    .await
                    {
                        Ok(()) => {
                            external_availability_registered = true;
                            tracing::info!("availability-provider capsule from {}", path.display());
                        }
                        Err(e) => tracing::warn!("{}", e),
                    }
                }
            } else {
                tracing::warn!(
                    "Availability provider configured but availability-provider binary is not installed"
                );
            }
        }
    } else {
        lc_check(&provider_registry, &data_dir, device_key.as_deref(), None).await;
    }

    elastos_server::speed::start_step("localhost-provider");

    // Each of these helpers is a program of its own, and none asks another one
    // while it starts. So they start side by side, and Home is ready after the
    // slowest of them instead of after all of them in a row. What needs an
    // order keeps it: the exits come before the Browser engine, and the model
    // helper reuses the registered IPFS one.
    //
    // The IPFS helper comes after all these, and the media helper after the last
    // one of all. They run beside programs of their own from copies that are
    // written for their start, and Linux runs no file that a program still has open for writing. A
    // child that is just being started has everything open that Home has, so
    // nothing else may start while such a copy is written.
    let block_graph = start_part("content-block-graph-provider", async {
        match checked_beside(|| {
            binaries::resolve_verified_native_provider_binary("content-block-graph-provider")
        })
        .await
        {
            Ok(Some(path)) => {
                let block_graph_config = provider::BridgeProviderConfig {
                    base_path: data_dir.to_string_lossy().to_string(),
                    extra: serde_json::json!({
                        "backend": "kubo_coord"
                    }),
                    ..Default::default()
                };
                match provider::ProviderBridge::spawn_content_block_graph(&path, block_graph_config)
                    .await
                {
                    Ok(bridge) => {
                        let block_graph_provider =
                            provider::CapsuleProvider::with_scheme(Arc::new(bridge), "block-graph");
                        let block_graph_provider =
                            elastos_server::graph_storage::GraphWithStorage::new(
                                Arc::new(block_graph_provider),
                                &provider_registry,
                            );
                        if let Err(e) = provider_registry
                            .register_sub_provider("block-graph", Arc::new(block_graph_provider))
                            .await
                        {
                            tracing::warn!(
                                "Failed to register elastos://block-graph sub-provider: {}",
                                e
                            );
                        }
                        tracing::info!(
                            "content-block-graph-provider capsule from {}",
                            path.display()
                        );
                    }
                    Err(e) => tracing::warn!("Failed to spawn content-block-graph-provider: {}", e),
                }
            }
            Ok(None) => {
                tracing::debug!(
                    "content-block-graph-provider binary is not installed; arbitrary DAG repair will fail closed"
                );
            }
            Err(e) => tracing::warn!(
                "Skipping content-block-graph-provider due to verification failure: {}",
                e
            ),
        }
    });
    let object = start_part("object-provider", async {
        if elastos_server::local_apps::refusal_leaves_elastos_unmade(&data_dir) {
            tracing::info!(
                "object-provider stays stopped while a refused prepare left ElastOS unmade"
            );
        } else {
            elastos_server::library::clear_cut_saves_at_start(&data_dir);
            match checked_beside(|| {
                binaries::resolve_verified_native_provider_binary("object-provider")
            })
            .await
            {
                #[cfg(unix)]
                Ok(Some(path)) if kept => {
                    kept::start_files(&data_dir, &provider_registry).await;
                    tracing::info!("object-provider capsule from {}", path.display());
                }
                Ok(Some(path)) => match object_provider_bridge_config(&data_dir, home_signer.did())
                {
                    Err(err) => tracing::error!("object helper spawn refused: {err}"),
                    Ok(object_config) => {
                        let start_again = object_helper_start(&data_dir, &object_config);
                        // The loader census names this call.
                        let object_bridge = spawn_allow_listed_provider(
                            "object-provider",
                            &path,
                            &data_dir,
                            object_config,
                        );
                        let first = match object_bridge.await {
                            Ok(bridge) => {
                                tracing::info!("object-provider capsule from {}", path.display());
                                Some(Some(bridge))
                            }
                            Err(provider::bridge::BridgeError::NoPublicRuntimeDid) => {
                                tracing::error!(
                                    "object helper spawn refused: no public runtime DID"
                                );
                                None
                            }
                            Err(e) => {
                                tracing::warn!("Failed to spawn object-provider: {e}");
                                // It did not come up in time. Only a refusal is final.
                                matches!(e, provider::bridge::BridgeError::InitFailed(_))
                                    .then_some(None)
                            }
                        };
                        if let Some(first) = first {
                            let helper = elastos_server::own_helper::OwnHelper::new(
                                "object",
                                first,
                                start_again,
                            );
                            let object_provider =
                                elastos_server::library::installed_object_provider_through(
                                    Arc::new(helper.await),
                                    &data_dir,
                                );
                            if let Err(e) = provider_registry
                                .register_sub_provider("object", object_provider)
                                .await
                            {
                                tracing::warn!(
                                    "Failed to register elastos://object sub-provider: {}",
                                    e
                                );
                            }
                        }
                    }
                },
                Ok(None) => {
                    report_missing_home_provider(
                        &data_dir,
                        "object-provider",
                        "Library object operations will fail closed",
                    );
                }
                Err(e) => tracing::warn!(
                    "Skipping object-provider due to verification failure: {}",
                    e
                ),
            }
        }
    });
    let webspace = start_part("webspace-provider", async {
        if elastos_server::local_apps::refusal_leaves_elastos_unmade(&data_dir) {
            tracing::info!(
                "webspace-provider stays stopped while a refused prepare left ElastOS unmade"
            );
            return;
        }
        match checked_beside(|| {
            binaries::resolve_verified_native_provider_binary("webspace-provider")
        })
        .await
        {
            Ok(Some(path)) => {
                let webspace_config = provider::BridgeProviderConfig {
                    base_path: data_dir.to_string_lossy().to_string(),
                    read_only: false,
                    ..Default::default()
                };
                match provider::ProviderBridge::spawn_webspace(&path, webspace_config).await {
                    Ok(bridge) => {
                        let provider: Arc<dyn provider::Provider> = Arc::new(
                            provider::CapsuleProvider::with_scheme(Arc::new(bridge), "webspace"),
                        );
                        claims::register_builtin(&provider_registry, "webspace", provider)
                            .await
                            .expect("built-in provider claim");
                        tracing::info!("webspace-provider capsule from {}", path.display());
                    }
                    Err(e) => tracing::warn!("Failed to spawn webspace-provider: {}", e),
                }
            }
            Ok(None) => {
                report_missing_home_provider(
                    &data_dir,
                    "webspace-provider",
                    "WebSpace roots will fail closed",
                );
            }
            Err(e) => tracing::warn!(
                "Skipping webspace-provider due to verification failure: {}",
                e
            ),
        }
    });
    // Goes with the end of this function, however it ends.
    let (_others_start, others_started) = tokio::sync::oneshot::channel::<()>();
    if elastos_server::protected_content_runtime::protected_content_enabled(&data_dir) {
        let registry = provider_registry.clone();
        let data_dir = data_dir.clone();
        // A restart controller keeps the installation writer until Home is ready,
        // so nobody here waits for the media helper.
        tokio::spawn(async move {
            let media = register_installed_home_media(&registry, &data_dir, others_started);
            if let Err(error) = media.await {
                tracing::warn!("Could not prepare media-provider: {error}");
            }
        });
    }
    let ipfs_and_model = async {
        start_part("ipfs-provider", async {
            match checked_beside(|| binaries::resolve_verified_native_provider_binary("ipfs-provider")).await {
                Ok(Some(path)) => {
                    match register_ipfs_provider_plane_with_role(
                        &provider_registry,
                        &path,
                        ipfs_role,
                        &data_dir,
                    )
                    .await
                    {
                        Ok(()) => tracing::info!("ipfs-provider capsule from {}", path.display()),
                        Err(e) => tracing::warn!("ipfs-provider unavailable: {}", e),
                    }
                }
                Ok(None) => {
                    tracing::warn!(
                        "ipfs-provider binary is not installed; elastos://content publish/fetch will fail closed"
                    );
                }
                Err(e) => tracing::warn!("Skipping ipfs-provider due to verification failure: {}", e),
            }
        }).await;
        start_part("model-provider", async {
            // `true`: it did not start, and another start may go better.
            let start = || async {
            // Admitted model startup reuses the registered native IPFS verifier.
            match checked_beside(|| binaries::resolve_verified_native_provider_binary("model-provider")).await {
                Ok(Some(path)) => {
                    match model_provider_startup_config(&data_dir, &provider_registry).await {
                        Ok((mut model_config, worker)) => {
                            // Refuse before any spawn when this OS has no confinement backend.
                            let confinement =
                                model_provider_confinement(std::env::consts::OS).and_then(|()| {
                                    let admitted =
                                        binaries::AdmittedProvider::admit(&data_dir, "model-provider")
                                            .map_err(|error| {
                                                tracing::warn!("The signed release does not admit the installed model-provider: {error:#}");
                                                provider::bridge::BridgeError::Refused(error.to_string())
                                            })?
                                            .ok_or_else(|| {
                                                provider::bridge::BridgeError::Refused(
                                                    "model signed authority unavailable".into(),
                                                )
                                            })?;
                                    model_config.extra["runtime_provider_authority"] =
                                        serde_json::to_value(admitted.authority()).map_err(|error| {
                                            provider::bridge::BridgeError::Refused(error.to_string())
                                        })?;
                                    Ok(())
                                });
                            let admitted = confinement.is_ok();
                            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                            let bridge_result: Result<
                                (provider::ProviderBridge, (), (), provider::BridgeProviderConfig, ()),
                                provider::bridge::BridgeError,
                            > = match confinement {
                                Ok(()) => unreachable!(
                                    "model_provider_confinement refuses every OS without a confinement backend"
                                ),
                                Err(refusal) => Err(refusal),
                            };
                            #[cfg(any(target_os = "macos", target_os = "linux"))]
                            let bridge_result = match confinement {
                                Ok(()) => {
                                    provider::ProviderBridge::spawn_confined_model(
                                        &path,
                                        model_config.clone(),
                                    )
                                    .await
                                }
                                Err(refusal) => Err(refusal),
                            };
                            let again = match bridge_result {
                                Ok((bridge, sockets, vacant, confined_config, hosted_listener)) => {
                                    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
                                    MODEL_PROVIDER_SPAWNS
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    #[cfg(unix)]
                                    let projection_changed =
                                        model_config.extra["offers"] != confined_config.extra["offers"];
                                    model_config = confined_config;
                                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                                    let _ = (sockets, vacant, hosted_listener);
                                    #[cfg(not(unix))]
                                    let _ = model_config;
                                    let bridge = Arc::new(bridge);
                                    let startup =
                                        settle_model_startup(&bridge, &provider_registry, async {
                                            #[cfg(any(target_os = "macos", target_os = "linux"))]
                                            {
                                                provider_registry
                                                    .set_local_model_sockets(sockets, vacant)
                                                    .await;
                                                bridge
                                                    .register_local_model_ownership(&provider_registry)
                                                    .await;
                                                let socket = model_config.extra["runtime_hosted_socket"]
                                                    .as_str()
                                                    .context("hosted socket unavailable")?;
                                                provider_registry
                                                    .set_hosted_model_socket(socket.to_owned())
                                                    .await;
                                                // Without it online models stay off, and local ones go on.
                                                if let Err(error) = api::model_provider_egress::start(
                                                    hosted_listener,
                                                    bridge.clone(),
                                                    data_dir.clone(),
                                                ) {
                                                    tracing::warn!(%error, "model hosted egress broker unavailable");
                                                }
                                            }
                                            #[cfg(unix)]
                                            if projection_changed {
                                                api::publish_model_offer_projection(
                                                    &data_dir,
                                                    model_config.extra["offers"].as_array().ok_or_else(
                                                        || anyhow::anyhow!("model offers unavailable"),
                                                    )?,
                                                )?;
                                            }

                                            #[cfg(unix)]
                                            api::settle_pending_model_startup(
                                                &data_dir,
                                                &bridge,
                                                &provider_registry,
                                                &model_config,
                                                worker.as_ref(),
                                            )
                                            .await?;
                                            start_model_provider(
                                                &provider_registry,
                                                bridge.clone(),
                                                MODEL_PROVIDER_STATUS_TIMEOUT,
                                            )
                                            .await
                                        })
                                        .await;
                                    match startup {
                                        Ok(()) => {
                                            #[cfg(unix)]
                                            if let Err(error) = api::complete_admitted_model_startup(
                                                &data_dir,
                                                &provider_registry,
                                                worker.as_ref(),
                                            )
                                            .await
                                            {
                                                tracing::warn!(%error, "model startup activation receipt pending");
                                            }
                                            tracing::info!("model-provider capsule from {}", path.display());
                                            false
                                        }
                                        Err(error) => {
                                            tracing::warn!("Skipping model-provider because startup failed: {error:#}");
                                            second_start::did_not_hang(&format!("{error:#}"))
                                        }
                                    }
                                }
                                Err(error) => {
                                    // System says it where this computer has no closed box.
                                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                                    let admitted = !api::model_provider_egress::provider_refused(
                                        &data_dir,
                                        &error.to_string(),
                                    ) && admitted;
                                    let why = why_no_model_provider(&error);
                                    tracing::warn!("Skipping model-provider: {why}");
                                    admitted && second_start::did_not_hang(&why)
                                }
                            };
                            drop(worker);
                            again
                        }
                        Err(_) => {
                            tracing::warn!(
                                "Skipping model-provider due to invalid private model configuration"
                            );
                            false
                        }
                    }
                }
                Ok(None) => false,
                Err(e) => {
                    tracing::warn!("Skipping model-provider due to verification failure: {}", e);
                    false
                }
            }
            };
            second_start::start_or_once_more(start).await;
        }).await;
    };
    let chain = start_part("chain-provider", async {
        match checked_beside(|| binaries::resolve_verified_native_provider_binary("chain-provider"))
            .await
        {
            Ok(Some(path)) => {
                match elastos_server::protected_content_config::ensure_default_chain_provider_config(
                    &data_dir,
                ) {
                    Ok(true) => tracing::info!(
                        "Installed the default Base protected-content Chain configuration"
                    ),
                    Ok(false) => {}
                    Err(error) => tracing::warn!(
                        error = %error,
                        "Default protected-content Chain configuration could not be installed; protected operations remain unavailable"
                    ),
                }
                // A Home that serves a pool owner as its custody node settles that
                // owner's releases, so its Chain plane trusts the owner's issuer.
                let chain_runtime_issuer =
                    elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&data_dir)
                        .unwrap_or_else(|error| {
                            tracing::warn!(
                                error = %format!("{error:#}"),
                                "Chain plane trusts this Home's own issuer; its custody state is unreadable"
                            );
                            protected_content_runtime_issuer
                        });
                let protected_chain_config =
                    chain_provider_protected_startup_config(&data_dir, &chain_runtime_issuer);
                let generic_chain_config =
                    chain_provider_bridge_config_without_protected_network(&chain_runtime_issuer);
                // The chain provider starts only inside its path-allow fence, and
                // the protected config follows through the fenced bridge (provider
                // read 1: never an unfenced bridge start here).
                let chain_config = generic_chain_config;
                match spawn_allow_listed_provider("chain-provider", &path, &data_dir, chain_config)
                    .await
                {
                    Ok(bridge) => {
                        let mut transport_ready = true;
                        let protected_network = protected_chain_config
                            .as_ref()
                            .map(|config| config.extra["protected_content_network"].clone());
                        if let Some(config) = protected_chain_config {
                            match apply_following_chain_init(&bridge, config).await {
                                Ok(provider::bridge::ProviderResponse::Ok { .. }) => {}
                                Ok(provider::bridge::ProviderResponse::Error { .. }) => {
                                    tracing::warn!(
                                        "Protected-content Chain configuration was rejected; protected operations remain unavailable"
                                    );
                                }
                                Err(err) => {
                                    if err.to_string() == "chain_resolver_changed" {
                                        tracing::warn!("chain_resolver_changed");
                                    } else {
                                        tracing::warn!(
                                            "Chain provider transport failed while applying protected-content configuration"
                                        );
                                    }
                                    let _ = bridge.shutdown().await;
                                    transport_ready = false;
                                }
                            }
                        }
                        if transport_ready {
                            let chain_provider =
                                owner_allowed_chain(bridge, &data_dir, protected_network.as_ref());
                            if let Err(e) = provider_registry
                                .register_sub_provider("chain", chain_provider)
                                .await
                            {
                                tracing::warn!(
                                    "Failed to register elastos://chain sub-provider: {}",
                                    e
                                );
                            }
                            tracing::info!("chain-provider capsule from {}", path.display());
                        }
                    }
                    Err(e) => tracing::warn!("Failed to spawn chain-provider: {}", e),
                }
            }
            Ok(None) => {
                report_missing_home_provider(
                    &data_dir,
                    "chain-provider",
                    "Chain operations will fail closed",
                );
            }
            Err(e) => tracing::warn!("Skipping chain-provider due to verification failure: {}", e),
        }
    });
    let net = start_part("net-provider", async {
        match checked_beside(|| binaries::resolve_verified_native_provider_binary("net-provider"))
            .await
        {
            Ok(Some(path)) => {
                match provider::ProviderBridge::spawn_stdio(&path, Default::default()).await {
                    Ok(bridge) => {
                        let net_provider: Arc<dyn provider::Provider> = Arc::new(
                            provider::CapsuleProvider::with_scheme(Arc::new(bridge), "net"),
                        );
                        if let Err(e) = provider_registry
                            .register_sub_provider("net", net_provider)
                            .await
                        {
                            tracing::warn!("Failed to register elastos://net sub-provider: {}", e);
                        }
                        tracing::info!("net-provider capsule from {}", path.display());
                    }
                    Err(e) => tracing::warn!("Failed to spawn net-provider: {}", e),
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("Skipping net-provider due to verification failure: {}", e),
        }
    });
    let exits_and_browser = start_part("exits and Browser engine", async {
        // Retained Browser helpers from an earlier release stay stopped where
        // Browser is unavailable.
        let platform = elastos_server::setup::detect_platform();
        let browser_available = elastos_server::setup::browser_available(&platform);
        // Reading every file of Browser's tools takes a moment. It goes on while the
        // helpers just before the adapter start, so that Home does not wait for it.
        let browser_tools = browser_available.then(|| {
            let (data_dir, platform) = (data_dir.clone(), platform.clone());
            tokio::task::spawn_blocking(move || {
                elastos_server::setup::admit_browser_host_programs(
                    &data_dir,
                    &platform,
                    &Default::default(),
                )
            })
        });
        let walletconnect_exit =
            elastos_server::setup::walletconnect::local_exit_async(&data_dir, &platform).await;
        let browser_exit = browser_available
            .then(|| browser_local_exit_config_from_env(&data_dir))
            .flatten();
        let mut browser_exit_running = false;
        for (name, config) in [
            ("browser-local-exit", browser_exit),
            (
                "walletconnect-local-exit",
                walletconnect_exit
                    .as_ref()
                    .map(|(helper, _)| helper.clone()),
            ),
        ] {
            let Some(local_exit_config) = config else {
                continue;
            };
            // Both helpers run the browser-local-exit binary. Each start holds
            // its own checked executable: the signed digest is checked again at
            // spawn and the helper runs the checked bytes (provider read 2).
            if let Some(path) = crate::find_installed_provider_binary("browser-local-exit") {
                if let Err(e) = verify_provider_binary("browser-local-exit", &path) {
                    tracing::warn!(
                        "Skipping browser-local-exit due to verification failure: {}",
                        e
                    );
                } else {
                    let executable = checked_native_provider_with_data_dir(&data_dir, &path);
                    match spawn_browser_local_exit(&executable, &local_exit_config, &data_dir) {
                        Ok(child) => {
                            if name == "browser-local-exit" {
                                browser_exit_running = true;
                            }
                            tracing::info!("{name} helper from {}", path.display());
                            managed_host_processes
                                .push(api::server::HostHelperProcess { name, child });
                        }
                        Err(e) => tracing::warn!("Failed to spawn {name}: {}", e),
                    }
                }
            } else {
                tracing::warn!(
                    "Browser local Exit configured but browser-local-exit binary is not installed"
                );
            }
        }

        match checked_beside(|| binaries::resolve_verified_native_provider_binary("exit-provider"))
            .await
        {
            Ok(Some(path)) => {
                let existing_exit =
                    exit_provider_config_from_env(&data_dir).unwrap_or(serde_json::Value::Null);
                match elastos_server::setup::walletconnect::runtime_exit_config(
                    &data_dir,
                    existing_exit,
                    walletconnect_exit.as_ref().map(|(_, provider)| provider),
                    browser_exit_running,
                ) {
                    Ok(extra) => {
                        let exit_config = provider::BridgeProviderConfig {
                            extra,
                            ..Default::default()
                        };
                        match provider::ProviderBridge::spawn_exit(&path, exit_config).await {
                            Ok(bridge) => {
                                let exit_provider: Arc<dyn provider::Provider> =
                                    Arc::new(provider::CapsuleProvider::with_scheme(
                                        Arc::new(bridge),
                                        "exit",
                                    ));
                                if let Err(e) = provider_registry
                                    .register_sub_provider("exit", exit_provider)
                                    .await
                                {
                                    tracing::warn!(
                                        "Failed to register elastos://exit sub-provider: {}",
                                        e
                                    );
                                }
                                tracing::info!("exit-provider capsule from {}", path.display());
                            }
                            Err(e) => tracing::warn!("Failed to spawn exit-provider: {}", e),
                        }
                    }
                    Err(error) => tracing::warn!(
                        "Skipping exit-provider because its configuration was refused: {}",
                        error
                    ),
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("Skipping exit-provider due to verification failure: {}", e),
        }

        let browser_engine_adapter = match browser_tools {
            None => Ok(None),
            Some(checked) => {
                match binaries::resolve_verified_native_provider_binary("browser-engine-adapter") {
                    // Init starts the Browser control service from the installed
                    // files, with the selection checked here.
                    Ok(Some(adapter)) => checked
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|checked| checked)
                        .map(|selection| Some((adapter, selection))),
                    Ok(None) => Ok(None),
                    Err(error) => Err(error),
                }
            }
        };
        match browser_engine_adapter {
            Ok(Some((path, selection))) => {
                let mut selection = selection.unwrap_or(serde_json::Value::Null);
                elastos_server::setup::upgrade_vm_control_paths(&data_dir, &mut selection);
                let browser_engine_config = provider::BridgeProviderConfig {
                    extra: selection,
                    ..Default::default()
                };
                match provider::ProviderBridge::spawn_browser_engine(&path, browser_engine_config)
                    .await
                {
                    Ok(bridge) => {
                        let bridge = Arc::new(bridge);
                        match start_browser_engine_provider(
                            &provider_registry,
                            bridge,
                            BROWSER_ENGINE_PROVIDER_STATUS_TIMEOUT,
                        )
                        .await
                        {
                            Ok(()) => {
                                tracing::info!(
                                    "browser-engine-adapter capsule from {}",
                                    path.display()
                                )
                            }
                            Err(e) => {
                                tracing::warn!("Failed to start browser-engine-adapter: {}", e)
                            }
                        }
                    }
                    Err(e) => tracing::warn!("Failed to spawn browser-engine-adapter: {}", e),
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(
                "Skipping browser-engine-adapter due to verification failure: {:#}",
                e
            ),
        }
    });
    let wallet = start_part("wallet-provider", async {
        if let Err(err) = start_wallet_provider(
            &data_dir,
            &provider_registry,
            WALLET_PROVIDER_STATUS_TIMEOUT,
        )
        .await
        {
            tracing::warn!("Skipping wallet-provider: {}", err);
        }
    });
    tokio::join!(
        block_graph,
        object,
        webspace,
        chain,
        net,
        exits_and_browser,
        wallet,
    );
    ipfs_and_model.await;
    elastos_server::speed::start_step("helpers");
    // A stop part way through Remove or Include is finished before this
    // Home's custody provider starts. Cleanup stays available when protected
    // content is off. The providers below do not start.
    elastos_server::custody_pool_setup::finish_interrupted_local_node_changes(&data_dir).await;
    if let Err(error) = elastos_server::finish_in_progress_custody_rollover(
        &data_dir,
        elastos_server::auth::now_ts(),
    ) {
        tracing::warn!(
            error = %format!("{error:#}"),
            "interrupted custody pool rollover recovery did not finish"
        );
    }
    // STAB-50: before Carrier starts, so no member copy is being staged.
    elastos_server::custody_pool_setup::remove_stale_member_copy_staging(&data_dir);
    if elastos_server::protected_content_runtime::protected_content_enabled(&data_dir) {
        // Plan B T4.5: pool viewer records settle at every boot, whether or not
        // a decrypt target registers below; their delivery secrets did not
        // survive the restart.
        elastos_server::protected_content_runtime::reconcile_runtime_custody_pool_viewers_at_boot(
            &data_dir,
            provider_registry.clone(),
        )
        .await;
        elastos_server::carrier::spawn_catchup_worker(
            data_dir.clone(),
            Arc::downgrade(&provider_registry),
        );

        if let Some(path) =
            crate::find_installed_provider_binary("protected-content-decrypt-provider")
        {
            if let Err(e) = verify_provider_binary("protected-content-decrypt-provider", &path) {
            tracing::warn!(
                "Skipping protected-content-decrypt-provider due to verification failure: {}",
                e
            );
        } else if let Err(e) =
            elastos_server::protected_content_runtime::register_protected_content_decrypt_provider(
                &provider_registry,
                &path,
                protected_content_runtime_issuer,
            )
            .await
        {
            tracing::warn!(
                "Failed to register Runtime-only protected-content decrypt provider: {}",
                e
            );
        } else {
            tracing::info!(
                "protected-content-decrypt-provider registered on Runtime-only target protected-content-decrypt"
            );
            elastos_server::protected_content_runtime::reconcile_runtime_custody_viewers_after_decrypt_boot(
                &data_dir,
                provider_registry.clone(),
            )
            .await;
        }
        } else {
            tracing::debug!(
            "protected-content-decrypt-provider binary is not installed; protected-content open and play will fail closed"
        );
        }

        if let Some(path) =
            crate::find_installed_provider_binary("protected-content-protect-provider")
        {
            if let Err(e) = verify_provider_binary("protected-content-protect-provider", &path) {
                tracing::warn!(
                    "Skipping protected-content-protect-provider due to verification failure: {}",
                    e
                );
            } else if let Err(e) =
                elastos_server::protected_content_runtime::register_protect_provider(
                    &provider_registry,
                    &path,
                )
                .await
            {
                tracing::warn!("Failed to register Runtime-only protect provider: {}", e);
            } else {
                tracing::info!(
                    "protected-content-protect-provider capsule from {}",
                    path.display()
                );
            }
        } else {
            tracing::debug!(
            "protected-content-protect-provider binary is not installed; protected-content mint will fail closed"
        );
        }

        let custody_binary = crate::find_installed_provider_binary("custody-provider");
        if custody_binary.is_none() {
            report_missing_home_provider(
                &data_dir,
                "custody-provider",
                "the inactive Runtime custody route will be unavailable",
            );
        }
        let custody_binary =
            custody_binary.filter(
                |path| match verify_provider_binary("custody-provider", path) {
                    Ok(()) => true,
                    Err(error) => {
                        tracing::warn!(%error, "Skipping unverified custody-provider");
                        false
                    }
                },
            );
        // A Home whose pool is installed serves the pool without a share of its own,
        // so this runs also when the program is missing.
        match elastos_server::protected_content_runtime::start_custody_provider_at_boot(
            &provider_registry,
            custody_binary.as_deref(),
            &data_dir,
        )
        .await
        {
            Ok(elastos_server::protected_content_runtime::CustodyProviderStartup::Registered) => {
                tracing::info!("custody-provider registered on the Runtime-only custody target");
            }
            Ok(
                elastos_server::protected_content_runtime::CustodyProviderStartup::NotProvisioned,
            ) => {
                tracing::info!(
                    "custody-provider not started: this Home holds no custody root yet; it starts when a pool creates one"
                );
            }
            Err(error) => tracing::warn!(%error, "Failed to start custody services"),
        }
    }

    // Built-in Carrier node — ALWAYS starts, not conditional on spawn_host_providers.
    // Carrier is fundamental infrastructure: gossip, content, identity.
    // Identity is DID (derived from device_key), not raw device_key.
    elastos_server::speed::start_step("custody");
    let bootstrap_node_ids = collaboration_configuration.community_bootstrap_node_ids();
    let start_carrier = async {
        let mut collaboration_carrier_provider: Option<Arc<dyn provider::Provider>> = None;
        // The owner's own choice, or the built-in connection. Never both.
        tracing::info!("collaboration startup: starting Carrier");
        let start = |module| {
            start_carrier_plane(
                &provider_registry,
                home_signer.clone(),
                home_signer.did(),
                &data_dir,
                carrier_bind_addr,
                &bootstrap_node_ids,
                module,
            )
        };
        let started = if elastos_server::connection_module::is_chosen(&data_dir) {
            let own = home_signer.verifying_key().to_bytes();
            let made;
            let runtime = match runtime {
                Some(runtime) => Ok(runtime),
                None => {
                    made = crate::create_runtime(data_dir.join("storage")).await;
                    made.as_ref().map_err(|error| {
                        anyhow::anyhow!(
                            say!("cli.home_cannot_check_the_module_error"),
                            error = error
                        )
                    })
                }
            };
            elastos_server::connection_module::connect_chosen(runtime, &data_dir, own, |link| {
                start(Some(link))
            })
            .await
        } else {
            start(None).await
        };
        match started {
            Ok(mut carrier_node) => {
                if elastos_server::connection_lines::is_on(&data_dir) {
                    let lines = elastos_server::connection_lines::start(
                        &mut carrier_node,
                        home_signer.clone(),
                        &data_dir,
                        &provider_registry,
                    );
                    if let Err(error) = lines.await {
                        tracing::warn!("Home uses one connection: {error:#}");
                    }
                }
                let gossip_provider: Arc<dyn provider::Provider> =
                    Arc::new(elastos_server::carrier::CarrierGossipProvider::new(
                        carrier_node.gossip_state.clone(),
                    ));
                collaboration_carrier_provider = Some(gossip_provider.clone());
                if let Err(e) = provider_registry
                    .register_sub_provider("peer", gossip_provider)
                    .await
                {
                    tracing::warn!("Failed to register Carrier gossip provider: {}", e);
                }
                let availability_state = carrier_node.gossip_state.clone();
                let mut service = elastos_server::carrier::CarrierRuntimeService::new(carrier_node);
                if !external_availability_registered {
                    let availability_provider = Arc::new(
                            elastos_server::carrier::CarrierAvailabilityProvider::with_provider_registry_data_dir_and_peer_attestation_exchange_config(
                            availability_state,
                            Arc::downgrade(&provider_registry),
                            data_dir.clone(),
                            carrier_peer_attestation_exchange_config_from_env(),
                        ));
                    // Reconcile pins before making any announcements possible.
                    availability_provider.reconcile_member_copies().await;
                    if let Err(e) = provider_registry
                        .register_sub_provider("availability", availability_provider.clone())
                        .await
                    {
                        tracing::warn!("Failed to register Carrier availability provider: {}", e);
                    }
                    service.restore_later(availability_provider, content_plane.clone());
                }
                carrier_service = Some(service);
                tracing::info!("Carrier node online (P2P + gossip)");
                elastos_server::protected_content_runtime::flush_deferred_boot_pool_closes(
                    &provider_registry,
                )
                .await;
            }
            Err(e) if carrier_bind_addr.is_some() => {
                return Err(e).context(say!("cli.configured_carrier_listener_could_not_start"));
            }
            Err(e) => {
                tracing::warn!("Carrier node failed: {:#}", e);
            }
        }
        Ok((home_signer.clone(), collaboration_carrier_provider))
    };
    let collaboration_service = home_startup::setup_home_services(
        &data_dir,
        collaboration_configuration,
        start_carrier,
        provider_registry.clone(),
        Some(capability_manager.clone()),
    )
    .await?;
    if let (Some(collaboration), Some(carrier)) =
        (collaboration_service.as_ref(), carrier_service.as_ref())
    {
        collaboration.configure_browser_exit_carrier(carrier).await;
    }
    #[cfg(unix)]
    {
        elastos_server::person_move::wire_up(&data_dir, &provider_registry).await?;
    }
    let mut collaboration_context = collaboration_service
        .as_ref()
        .map(|service| service.gateway_context())
        .unwrap_or_default();
    collaboration_context.capability_manager = Some(capability_manager.clone());
    collaboration_context.carrier_endpoint = carrier_service
        .as_ref()
        .and_then(|service| service.endpoint());

    elastos_server::speed::start_step("messages between people");
    maybe_spawn_content_repair_scheduler(provider_registry.clone());

    let namespace_path = data_dir.join("namespaces");
    std::fs::create_dir_all(&namespace_path).ok();
    let resolver_config = content::ResolverConfig {
        // No ambient public-web fetch in the default trusted server path.
        ipfs_gateways: Vec::new(),
        ..content::ResolverConfig::default()
    };
    let content_resolver = Arc::new(content::ContentResolver::new(
        resolver_config,
        audit_log.clone(),
        Arc::new(fetcher::LoopbackIpfsGatewayFetcher::new()),
    ));
    let namespace_store = Arc::new(namespace::NamespaceStore::new(
        namespace_path,
        content_resolver,
        audit_log.clone(),
    ));

    let identity_state = match elastos_identity::IdentityManager::new(data_dir.clone()) {
        Ok(manager) => {
            tracing::info!("Identity manager initialized (dynamic RP)");
            Some(api::handlers::identity::IdentityState {
                manager: Arc::new(tokio::sync::Mutex::new(manager)),
                session_registry: session_registry.clone(),
                audit_log: Some(audit_log.clone()),
                data_dir: data_dir.clone(),
            })
        }
        Err(e) => {
            tracing::warn!("Identity manager disabled: {}", e);
            None
        }
    };

    let approved_provider_runtime = if let Some(runtime) = runtime {
        elastos_server::provider_install::start_all_approved_providers(
            runtime,
            &provider_registry,
            &data_dir,
        )
        .await;
        None
    } else {
        // Build this even when the grant file is empty. The watcher is what
        // starts the first approval; it cannot run without a runtime.
        match crate::create_runtime(data_dir.join("storage")).await {
            Ok(runtime) => {
                let runtime = Arc::new(runtime);
                elastos_server::provider_install::start_all_approved_providers(
                    &runtime,
                    &provider_registry,
                    &data_dir,
                )
                .await;
                Some(runtime)
            }
            Err(error) => {
                tracing::warn!(%error, "Approved provider Runtime setup refused");
                None
            }
        }
    };
    Ok(ServerInfrastructure {
        audit_log,
        session_registry,
        capability_manager,
        capability_store,
        pending_store,
        provider_registry,
        namespace_store,
        identity_state,
        tls_config,
        provider_cid,
        host_helpers: managed_host_processes,
        carrier_service,
        collaboration_context,
        collaboration_service,
        approved_provider_runtime,
    })
}

/// Library's helper once more, with the checks and the fence of the first
/// start. Its configuration holds no key: each request brings its own.
fn object_helper_start(
    data_dir: &Path,
    config: &provider::BridgeProviderConfig,
) -> elastos_server::own_helper::Start {
    let (data_dir, config) = (data_dir.to_owned(), config.clone());
    Box::new(move || {
        let (data_dir, config) = (data_dir.clone(), config.clone());
        Box::pin(async move {
            let name = "object-provider";
            let path = binaries::resolve_verified_native_provider_binary(name)?
                .context("the helper is not installed")?;
            let bridge = spawn_allow_listed_provider(name, &path, &data_dir, config).await?;
            tracing::info!("{name} runs again");
            Ok(bridge)
        })
    })
}

#[cfg(unix)]
fn prepare_local_exit_directory(data: &Path, relay: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let platform = elastos_server::setup::detect_platform();
    let generated = ["exit-relay", "wc-relay"]
        .iter()
        .any(|role| elastos_server::setup::runtime_socket_path(data, &platform, role) == relay);
    let dir = relay
        .parent()
        .context("browser-local-exit relay_ipc_path has no directory")?;
    if generated {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).context("cannot create the local Exit relay directory")
            }
        }
    }
    let meta =
        fs::symlink_metadata(dir).context("cannot inspect the local Exit relay directory")?;
    anyhow::ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700,
        "local Exit needs a private relay directory owned by the current user with mode 0700"
    );
    Ok(())
}

/// Runtime verifies the executable at launch and holds the checked bytes until reap.
fn spawn_browser_local_exit(
    executable: &provider::CheckedExecutable,
    config: &serde_json::Value,
    data_dir: &Path,
) -> anyhow::Result<api::server::HostHelperChild> {
    let relay_path = browser_local_exit_relay_path(config)?;
    #[cfg(unix)]
    prepare_local_exit_directory(data_dir, &relay_path)?;
    #[cfg(not(unix))]
    let _ = data_dir;
    #[cfg(unix)]
    if config
        .get("replace_existing_socket")
        .and_then(|value| value.as_bool())
        == Some(true)
    {
        check_existing_browser_local_exit_socket(&relay_path)?;
    }
    // `stdin` is the helper's parent-liveness channel, not a data channel: we
    // hold the write end open for as long as this process lives, so the helper
    // reads EOF and reaps itself however we exit. `HostHelperProcess::drop` only
    // covers graceful shutdown — SIGKILL, an abort on panic, and the installed
    // binary supersession watch's `process::exit` all skip it, and each of those
    // used to strand a helper holding the relay socket.
    let mut child = confined_browser_local_exit(executable, config, &relay_path)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            anyhow::bail!("browser-local-exit exited during startup with {status}");
        }
        let ready = browser_local_exit_socket_ready(&relay_path);
        // The helper's box on Linux lets it change no mode.
        #[cfg(unix)]
        let ready = ready.and_then(|ready| {
            if ready {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&relay_path, fs::Permissions::from_mode(0o600))?;
            }
            Ok(ready)
        });
        match ready {
            Ok(true) => return Ok(child),
            Ok(false) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    anyhow::bail!("browser-local-exit did not create relay socket");
}

fn confined_browser_local_exit(
    executable: &provider::CheckedExecutable,
    config: &serde_json::Value,
    relay_path: &Path,
) -> anyhow::Result<api::server::HostHelperChild> {
    #[cfg(not(unix))]
    {
        let _ = (executable, config, relay_path);
        anyhow::bail!("{}", provider::helper_plan::WINDOWS_HELPER_REFUSAL);
    }
    #[cfg(unix)]
    {
        let relay_dir = relay_path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("browser-local-exit relay_ipc_path has no directory"))?;
        let plan = provider::helper_plan::HelperPlan {
            read_only: Vec::new(),
            read_write: vec![relay_dir.to_path_buf()],
            sockets: vec![relay_path.to_path_buf()],
            network: provider::helper_plan::NetworkPolicy::Outbound,
            env: vec![
                (
                    "ELASTOS_BROWSER_LOCAL_EXIT_CONFIG".to_string(),
                    serde_json::to_string(config)?,
                ),
                (
                    "ELASTOS_BROWSER_LOCAL_EXIT_PARENT_EOF".to_string(),
                    "1".to_string(),
                ),
                (
                    "ELASTOS_BROWSER_LOCAL_EXIT_HOME".to_string(),
                    std::process::id().to_string(),
                ),
            ],
            tty: false,
        };
        let started = provider::helper_plan::start(&plan, executable)
            .map_err(|reason| anyhow::anyhow!("browser-local-exit start refused: {reason}"))?;
        Ok(api::server::HostHelperChild::Confined(started))
    }
}

fn browser_local_exit_socket_ready(path: &Path) -> anyhow::Result<bool> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            anyhow::bail!(
                "failed to inspect browser-local-exit relay socket {}: {}",
                path.display(),
                err
            )
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if !metadata.file_type().is_socket() {
            anyhow::bail!(
                "browser-local-exit relay_ipc_path is not a Unix socket: {}",
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported on this platform",
        )
        .into());
    }

    // A stale socket can remain until the verified helper replaces it.
    #[cfg(unix)]
    Ok(browser_local_exit_socket_has_listener(path))
}

fn browser_local_exit_relay_path(config: &serde_json::Value) -> anyhow::Result<PathBuf> {
    let relay_path = config
        .get("relay_ipc_path")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow::anyhow!("browser-local-exit config missing relay_ipc_path"))?;
    if relay_path.is_empty()
        || relay_path
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte == b'\0')
    {
        anyhow::bail!(
            "browser-local-exit relay_ipc_path must be an absolute path without whitespace"
        );
    }
    let path = PathBuf::from(relay_path);
    if !path.is_absolute() {
        anyhow::bail!(
            "browser-local-exit relay_ipc_path must be an absolute path without whitespace"
        );
    }
    Ok(path)
}

#[cfg(unix)]
fn check_existing_browser_local_exit_socket(path: &Path) -> anyhow::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            anyhow::bail!(
                "failed to inspect existing browser-local-exit relay socket {}: {}",
                path.display(),
                err
            )
        }
    };

    {
        use std::os::unix::fs::FileTypeExt;
        if !metadata.file_type().is_socket() {
            anyhow::bail!(
                "refusing to remove browser-local-exit relay_ipc_path because it is not a Unix socket: {}",
                path.display()
            );
        }
    }
    // Unlinking a socket a live helper is still listening on does not stop that
    // helper — it keeps serving an unreachable, unlinked socket forever. Doing it
    // blindly on every launch is how helpers piled up one per launch, all bound to
    // the same path. Give an incumbent a moment to reap itself (the parent-EOF
    // watch makes that prompt) before deciding the path is genuinely abandoned.
    #[cfg(unix)]
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while browser_local_exit_socket_has_listener(path) {
            if Instant::now() >= deadline {
                anyhow::bail!(
                    say!("cli.browser_local_exit_relay_socket_path_is_still"),
                    path = path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // Only the verified helper can replace the stale socket, after confinement.
    Ok(())
}

/// Whether anything is still accepting on `path`, distinguishing a live helper
/// from a socket file left behind by one that is already gone.
#[cfg(unix)]
fn browser_local_exit_socket_has_listener(path: &Path) -> bool {
    use std::os::unix::net::UnixStream;

    match UnixStream::connect(path) {
        Ok(stream) => {
            // Connected without sending a relay-open handshake; drop it immediately.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            true
        }
        // ECONNREFUSED means the socket file outlived its listener.
        Err(_) => false,
    }
}

mod from_environment;
pub(crate) use from_environment::*;

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn provider_cid_streams_every_byte_and_propagates_read_errors() {
        use std::io::{self, Read};

        struct Program<'a>(&'a [u8], bool);
        impl Read for Program<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(buf.len() <= 64 * 1024);
                if self.0.is_empty() && self.1 {
                    return Err(io::Error::other("provider read failed"));
                }
                Read::read(&mut self.0, buf)
            }
        }

        let mut bytes = vec![0x42; 1024 * 1024];
        bytes.push(0xff);
        let whole = elastos_runtime::signature::hash_content(&bytes);
        assert_eq!(
            super::localhost_provider_cid(Program(&bytes, false)).unwrap(),
            format!("sha256:{}", hex::encode(whole))
        );
        assert!(super::localhost_provider_cid(Program(&bytes, true)).is_err());
    }

    #[test]
    fn configured_carrier_listener_is_optional_and_strict() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            super::configured_carrier_bind_addr(dir.path()).unwrap(),
            None
        );
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "dev_mode = true\n").unwrap();
        assert_eq!(
            super::configured_carrier_bind_addr(dir.path()).unwrap(),
            None
        );
        std::fs::write(&path, r#"carrier_bind_addr = "127.0.0.1:61967""#).unwrap();
        assert_eq!(
            super::configured_carrier_bind_addr(dir.path()).unwrap(),
            Some("127.0.0.1:61967".parse().unwrap())
        );
        for invalid in [
            "carrier_bind_addr = 61967",
            "carrier_bind_addr = \"invalid\"",
            "broken = [",
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(super::configured_carrier_bind_addr(dir.path()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    use super::*;
    use crate::localhost_file_migration::{
        hold_localhost_migration_lock, localhost_bringup, localhost_file_key,
        localhost_provider_bridge_config, rewrite_temp_path,
        set_localhost_migration_before_file_move_claim, set_localhost_migration_before_marker,
        set_localhost_migration_before_rename, set_localhost_migration_before_replace,
        set_localhost_migration_before_walk, set_localhost_migration_create_error,
        set_localhost_migration_during_pass_two, set_localhost_migration_during_walk,
        set_localhost_migration_progress_clock, set_localhost_migration_root_for_test,
        set_localhost_migration_write_budget, set_localhost_migration_write_error,
        take_localhost_migration_bytes_read, take_localhost_migration_opens, LocalhostBringup,
    };
    #[cfg(unix)]
    use std::ffi::CString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(target_os = "linux")]
    use std::process::Output;
    use std::sync::Mutex;
    use tempfile::TempDir;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    pub(super) static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn an_absent_peering_file_and_peer_store_yield_no_peering() {
        let temp = TempDir::new().unwrap();
        assert!(ipfs_peering_list(temp.path()).unwrap().is_empty());
    }

    #[test]
    fn the_peering_list_unions_the_peer_store_and_the_peering_file_by_peer_id() {
        let temp = TempDir::new().unwrap();
        std::fs::write(
            elastos_server::operator_control::operator_control_path(temp.path()),
            serde_json::json!({
                "schema": "elastos.operator-control/v1",
                "peers": [
                    {
                        "did": "did:key:zStorage",
                        "ipfs_peer": {
                            "id": "12D3KooWShared",
                            "addrs": ["/dns4/custody-a/tcp/4001"],
                        },
                    },
                    // A custody-only peer runs no kubo and contributes nothing.
                    { "did": "did:key:zCustodyOnly", "provides": ["custody", "chain"] },
                ],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            ipfs_peering_file_path(temp.path()),
            serde_json::json!([
                // Same peer, a second address: unioned, not duplicated.
                { "id": "12D3KooWShared", "addrs": ["/dns4/custody-a/udp/4001/quic-v1"] },
                // Peering by id alone is valid: all a node behind a bridge
                // the other side cannot dial can honestly advertise.
                { "id": "12D3KooWGateway" },
            ])
            .to_string(),
        )
        .unwrap();

        let peers = ipfs_peering_list(temp.path()).unwrap();
        assert_eq!(peers.len(), 2, "{peers:?}");
        assert_eq!(peers[0].id, "12D3KooWGateway");
        assert!(peers[0].addrs.is_empty(), "{peers:?}");
        assert_eq!(peers[1].id, "12D3KooWShared");
        assert_eq!(
            peers[1].addrs,
            vec![
                "/dns4/custody-a/tcp/4001".to_string(),
                "/dns4/custody-a/udp/4001/quic-v1".to_string(),
            ]
        );
    }

    #[test]
    fn a_malformed_peering_file_fails_closed_naming_the_file() {
        let temp = TempDir::new().unwrap();
        std::fs::write(
            ipfs_peering_file_path(temp.path()),
            br#"{"peers": [{"id": "12D3KooWGateway"}]}"#,
        )
        .unwrap();

        let error = ipfs_peering_list(temp.path())
            .expect_err("a peering list that is not an array must fail closed");
        assert!(
            format!("{error:#}").contains(IPFS_PEERING_FILE_NAME),
            "{error:#}"
        );
    }

    #[test]
    fn absent_optional_home_providers_are_quiet_but_required_provider_warns() {
        use std::io::Write;

        #[derive(Clone)]
        struct WarningWriter(Arc<Mutex<Vec<u8>>>);

        impl Write for WarningWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("components.json"),
            serde_json::json!({"external": {}, "profiles": {"home": {
                "components": ["ipfs-provider"]
            }}})
            .to_string(),
        )
        .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let writer = WarningWriter(log.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);

        for name in ["custody-provider", "object-provider", "webspace-provider"] {
            report_missing_home_provider(temp.path(), name, "unavailable");
        }
        assert!(log.lock().unwrap().is_empty(), "optional providers warned");

        fs::write(
            temp.path().join("components.json"),
            serde_json::json!({"external": {}, "profiles": {"home": {
                "components": ["object-provider"]
            }}})
            .to_string(),
        )
        .unwrap();
        report_missing_home_provider(temp.path(), "object-provider", "unavailable");
        let output = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert!(
            output.contains("object-provider binary is not installed"),
            "{output}"
        );

        fs::write(temp.path().join("components.json"), "{").unwrap();
        report_missing_home_provider(temp.path(), "custody-provider", "unavailable");
        let output = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert!(
            output.contains("custody-provider binary is not installed"),
            "{output}"
        );
    }

    #[test]
    fn windows_helper_spawn_is_the_parked_main_call() {
        let source = include_str!("server_infra.rs");
        let production = source.split("mod tests").next().unwrap();
        assert!(
            production.contains("Unix-like systems other than Linux and macOS"),
            "an unsupported OS is Unix-like systems other than Linux and macOS"
        );
        assert!(
            production.contains("Windows fences are P2-11, parked"),
            "Windows fences stay parked"
        );
        assert!(
            production.contains("A missing localhost binary still stops Home"),
            "a missing localhost binary stops Home"
        );
        assert!(
            production.contains("A spawn refusal becomes the bringup sentence"),
            "a Windows spawn refusal stays in the bringup sentence"
        );
        assert!(
            production.contains("say!(\"cli.home_does_not_start_without_localhost_2\")"),
            "localhost's refusal stops Home and names that fact"
        );
        let words = include_str!("../../../../words/en/cli.json");
        assert!(
            words.contains(
                "\"cli.home_does_not_start_without_localhost_2\": \"Home does not start without localhost-provider. When the helper is missing, run `elastos setup --with localhost-provider`.\""
            ),
            "the message names the remedy"
        );
        let first = production
            .find("async fn spawn_allow_listed_provider(")
            .expect("unix helper arm");
        let second = production[first + 1..]
            .find("async fn spawn_allow_listed_provider(")
            .expect("windows helper arm")
            + first
            + 1;
        let tail = &production[second..];
        let open = tail.find('{').expect("windows body");
        let mut depth = 0usize;
        let mut end = open;
        for (offset, byte) in tail[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &tail[open..end];
        assert!(
            production[..second].contains("#[cfg(not(unix))]"),
            "the second arm is the Windows call"
        );
        assert!(body.contains("ProviderBridge::spawn_stdio("), "{body}");
        assert!(!body.contains("spawn_path_allow"), "{body}");
        let windows = include_str!("../../elastos-runtime/src/provider/bridge_windows.rs");
        let checked =
            include_str!("../../elastos-runtime/src/provider/checked_executable_windows.rs");
        assert!(windows.contains("fn refuse_checked"));
        assert!(!windows.contains("Command::new"));
        assert!(checked.contains("verified native providers are not supported on Windows yet"));
        assert!(checked.contains("Windows does not open or start the file"));
    }

    /// Home comes up with object and chain absent. The log names each helper.
    /// This test then binds Home's server and asks over HTTP: health is 200,
    /// and each helper's route refuses by name.
    #[test]
    fn a_missing_object_or_chain_helper_leaves_home_healthy() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let manifest = serde_json::json!({
            "external": {"localhost-provider": localhost},
            "capsules": {},
            "profiles": {"home": {"components": [
                "localhost-provider", "object-provider", "chain-provider"
            ]}},
        });
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        let (stdout, log) = run_fence_home_probe(
            &scratch,
            &home,
            &xdg,
            &data,
            "server_infra::tests::missing_object_and_chain_helpers_leave_home_up_probe",
        );
        for name in ["object-provider", "chain-provider"] {
            let named = format!("{name} binary is not installed");
            let line = log
                .lines()
                .find(|line| line.contains(&named))
                .unwrap_or_else(|| panic!("log does not name {name}\n{log}"));
            eprintln!("{line}");
            assert!(
                !log.contains(&format!("Failed to spawn {name}")),
                "{name} was spawned: {log}"
            );
            assert!(
                !log.contains(&format!("{name} capsule from")),
                "{name} started: {log}"
            );
        }
        let facts = probe_facts(&stdout, &log);
        assert_eq!(facts["health"], "ok", "{facts}");
        assert_eq!(facts["http_health"], 200, "{facts}");
        assert!(
            facts["http_health_body"]
                .as_str()
                .unwrap_or("")
                .contains("ok"),
            "{facts}"
        );
        // The object HTTP route answers the session denial before it consults
        // the registry, so that body does not prove the provider is absent.
        // Absence is the registry line in facts["object"].
        assert_eq!(facts["http_object"], 403, "{facts}");
        assert!(
            facts["http_object_body"]
                .as_str()
                .unwrap_or("")
                .contains("object_session_proxy_denied"),
            "{facts}"
        );
        let object_line = facts["object"].as_str().unwrap_or("");
        assert!(
            !object_line.contains("protocol_version"),
            "registry absence is not a running provider: {object_line}"
        );
        assert!(
            facts["http_chain_body"]
                .as_str()
                .unwrap_or("")
                .contains("no provider for scheme: chain"),
            "{facts}"
        );
        for (key, scheme) in [("object", "object"), ("chain", "chain")] {
            assert!(
                facts[key]
                    .as_str()
                    .unwrap_or("")
                    .contains(&format!("no provider for scheme: {scheme}")),
                "{facts}"
            );
        }
    }

    /// The provider file names a binding the owner did not put in config.toml.
    /// Home still starts, and exit-provider is not spawned.
    #[test]
    fn refused_exit_provider_config_leaves_home_running() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let exit_bin = data.join("bin/exit-provider");
        fs::write(&exit_bin, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&exit_bin, fs::Permissions::from_mode(0o755)).unwrap();
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&exit_bin).unwrap()))
        );
        let exit_row = serde_json::json!({
            "version": "test",
            "install_path": "bin/exit-provider",
            "provider_runtime": {
                "role": "provider",
                "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider",
                "provides": "elastos://exit/*",
            },
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": checksum,
                "source": exit_bin.to_string_lossy(),
                "strategy": "local-copy",
            }},
        });
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": {
                    "localhost-provider": localhost,
                    "exit-provider": exit_row,
                },
                "capsules": {},
                "profiles": {"home": {"components": ["localhost-provider", "exit-provider"]}},
            }))
            .unwrap(),
        )
        .unwrap();
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/exit-provider.json"),
            serde_json::to_vec(&serde_json::json!({
                "browser_exit_number": "99-99",
                "exit_config": {"backends": []}
            }))
            .unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        let (stdout, log) = run_refused_exit_probe(&scratch, &home, &xdg, &data);
        assert!(
            log.contains("Skipping exit-provider because its configuration was refused"),
            "{log}"
        );
        assert!(
            log.contains("Set browser_exit_number in config.toml"),
            "{log}"
        );
        assert!(!log.contains("Failed to spawn exit-provider"), "{log}");
        assert!(!log.contains("exit-provider capsule from"), "{log}");
        let facts = probe_facts(&stdout, &log);
        assert_eq!(facts["started"], true, "{facts}");
        assert!(
            facts["exit"]
                .as_str()
                .unwrap_or("")
                .contains("no provider for scheme: exit"),
            "{facts}"
        );
    }

    fn run_refused_exit_probe(
        scratch: &TempDir,
        home: &Path,
        xdg: &Path,
        data: &Path,
    ) -> (String, String) {
        let _guard = ENV_LOCK.lock().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--nocapture",
                "server_infra::tests::refused_exit_provider_config_home_probe",
            ])
            .env("HOME", home)
            .env("XDG_DATA_HOME", xdg)
            .env("TMPDIR", scratch.path())
            .env("RUST_LOG", "elastos=warn")
            .env("ELASTOS_FENCE_HOME_ROOT", data)
            .env("ELASTOS_REFUSED_EXIT_PROBE", "1")
            .env_remove("ELASTOS_CAPSULE_BIN_DIR")
            .env_remove("ELASTOS_EXIT_PROVIDER_CONFIG")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let log = format!("{stderr}\n{stdout}");
        assert!(
            output.status.success() && !log.contains("FAILED") && !log.contains("panicked"),
            "home probe failed ({}): {log}",
            output.status
        );
        (stdout, log)
    }

    #[tokio::test]
    async fn refused_exit_provider_config_home_probe() {
        if std::env::var_os("ELASTOS_REFUSED_EXIT_PROBE").is_none() {
            return;
        }
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .try_init()
            .expect("tracing subscriber");
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        let data_dir = crate::sources::default_data_dir();
        assert_eq!(data_dir, expected);
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let exit = match infrastructure
            .provider_registry
            .send_raw("exit", &serde_json::json!({"op": "status"}))
            .await
        {
            Ok(value) => value.to_string(),
            Err(error) => error.to_string(),
        };
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!("{}", serde_json::json!({"started": true, "exit": exit}));
    }

    /// A started Home asks the storage helper for a ready engine before each
    /// graph operation. The start runs in its own process with a stand-in graph
    /// helper; the storage helper is a recorder under its registered name.
    #[test]
    fn a_started_home_readies_the_storage_engine_for_each_graph_operation() {
        const PROBE: &str = "ELASTOS_GRAPH_STORAGE_PROBE";
        const NAME: &str = "server_infra::tests::a_started_home_readies_the_storage_engine_for_each_graph_operation";
        if std::env::var_os(PROBE).is_some() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            println!(
                "{}",
                runtime.block_on(ask_the_graph_helper_of_a_started_home())
            );
            return;
        }
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let graph_bin = data.join("bin/content-block-graph-provider");
        fs::copy(data.join("bin/localhost-provider"), &graph_bin).unwrap();
        let mut graph = localhost.clone();
        graph["install_path"] = "bin/content-block-graph-provider".into();
        graph["provider_runtime"]["provides"] = "elastos://block-graph/*".into();
        graph["platforms"][elastos_server::setup::detect_platform()]["source"] =
            graph_bin.to_string_lossy().into();
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": {
                    "localhost-provider": localhost,
                    "content-block-graph-provider": graph,
                },
                "capsules": {},
                "profiles": {"home": {"components": ["localhost-provider"]}},
            }))
            .unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        let output = {
            let _guard = ENV_LOCK.lock().unwrap();
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", NAME])
                .env("HOME", &home)
                .env("XDG_DATA_HOME", &xdg)
                .env("TMPDIR", scratch.path())
                .env("ELASTOS_FENCE_HOME_ROOT", &data)
                .env(PROBE, "1")
                .env_remove("ELASTOS_CAPSULE_BIN_DIR")
                .output()
                .unwrap()
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let log = format!("{}\n{stdout}", String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "Home did not start: {log}");
        let ready = "ensure_started";
        assert_eq!(
            probe_facts(&stdout, &log),
            serde_json::json!({
                "status": ["ok", []],
                "export_graph": ["ok", [ready]],
                "import_graph": ["ok", [ready]],
            }),
            "{log}"
        );
    }

    /// Each operation, the graph helper's answer, and what Home asked of the
    /// storage helper for it.
    async fn ask_the_graph_helper_of_a_started_home() -> serde_json::Value {
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .try_init()
            .expect("tracing subscriber");
        let data_dir = crate::sources::default_data_dir();
        let expected = std::env::var_os("ELASTOS_FENCE_HOME_ROOT").unwrap();
        assert_eq!(data_dir, PathBuf::from(expected));
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let registry = &infrastructure.provider_registry;
        let ops = Arc::new(Mutex::new(Vec::new()));
        let storage = EnsureStartedProvider {
            response: serde_json::json!({"status": "ok"}),
            ops: Arc::clone(&ops),
        };
        registry
            .register_sub_provider("ipfs", Arc::new(storage))
            .await
            .unwrap();
        let mut facts = serde_json::Map::new();
        for op in ["status", "export_graph", "import_graph"] {
            ops.lock().unwrap().clear();
            let answer = registry
                .send_raw("block-graph", &serde_json::json!({"op": op}))
                .await
                .unwrap_or_else(|error| panic!("{op}: {error}"));
            // Other work of a started Home may ask the storage helper too.
            let mut asked = ops.lock().unwrap().clone();
            asked.retain(|op| op == "ensure_started");
            facts.insert(op.into(), serde_json::json!([answer["status"], asked]));
        }
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        facts.into()
    }

    /// A Home with no provider grant file still returns a provider runtime.
    /// The first approval starts only when that runtime exists. `create_runtime`
    /// reads this process's data directory, so the check runs in a fenced process.
    #[test]
    fn a_grant_free_home_builds_the_approved_provider_runtime() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let (scratch, home, xdg, data) = fence_grant_free_home();
        let grants = provider_grant_file(&data);
        assert!(
            !grants.exists(),
            "the fresh Home already stored a provider grant"
        );
        let (stdout, log) = grant_free_home::run_probe(&scratch, &home, &xdg, &data);
        let facts = probe_facts(&stdout, &log);
        assert_eq!(facts["grant_file_before"], false, "{facts}");
        assert_eq!(facts["grant_file_after"], false, "{facts}");
        assert_eq!(
            facts["approved_provider_runtime"], true,
            "a grant-free Home started without the provider runtime: {facts}\n{log}"
        );
        assert!(
            !log.contains("Approved provider Runtime setup refused"),
            "{log}"
        );
    }

    fn provider_grant_file(data: &Path) -> PathBuf {
        data.join("ElastOS/System/Auth/provider-install-grants.json")
    }

    fn fence_grant_free_home() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let scratch = TempDir::new().unwrap();
        let (home, xdg, data) = home_folders(scratch.path());
        (scratch, home, xdg, data)
    }

    fn home_folders(scratch: &Path) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(scratch, fs::Permissions::from_mode(0o700)).unwrap();
        let home = scratch.join("home");
        let xdg = scratch.join("xdg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        for directory in [&home, &xdg] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let data = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/elastos")
        } else {
            xdg.join("elastos")
        };
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        if cfg!(target_os = "macos") {
            for part in ["Library", "Library/Application Support"] {
                fs::set_permissions(home.join(part), fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        (home, xdg, data)
    }

    #[tokio::test]
    async fn grant_free_home_approved_provider_runtime_probe() {
        if std::env::var_os("ELASTOS_GRANT_FREE_RUNTIME_PROBE").is_none() {
            return;
        }
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .try_init()
            .expect("tracing subscriber");
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        let data_dir = crate::sources::default_data_dir();
        assert_eq!(
            data_dir,
            expected,
            "Home data dir {} is not the prepared root {}",
            data_dir.display(),
            expected.display()
        );
        let grants = provider_grant_file(&data_dir);
        let grant_file_before = grants.exists();
        let mut infrastructure = setup_control_plane_infrastructure()
            .await
            .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let approved = infrastructure.approved_provider_runtime.is_some();
        let grant_file_after = grants.exists();
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            serde_json::json!({
                "grant_file_before": grant_file_before,
                "grant_file_after": grant_file_after,
                "approved_provider_runtime": approved,
            })
        );
    }

    /// A fresh data directory: no Auth folder before Home starts. Home starts
    /// the real fenced object helper from a signed row, a person signs up, and
    /// the first Library roots call answers through the registry.
    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    fn a_fresh_home_starts_the_object_helper_and_roots_answer() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let built = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/provider-fence-tests/debug/object-provider");
        assert!(
            built.is_file(),
            "{} is missing. Run `just prepare-providers` before this test.",
            built.display()
        );
        let object = data.join("bin/object-provider");
        crate::test_support::copy_program(&built, &object, 0o755);
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&object).unwrap()))
        );
        let manifest = serde_json::json!({
            "external": {
                "localhost-provider": localhost,
                "object-provider": {
                    "version": "test",
                    "install_path": "bin/object-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "elastos://object/*",
                    },
                    "platforms": {elastos_server::setup::detect_platform(): {
                        "checksum": checksum,
                        "source": object.to_string_lossy(),
                        "strategy": "local-copy",
                    }},
                },
            },
            "capsules": {},
            "profiles": {"home": {"components": ["localhost-provider", "object-provider"]}},
        });
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        assert!(
            !data.join("ElastOS/System/Auth").exists(),
            "the data directory must start without Auth"
        );
        let (stdout, log) = run_fence_home_probe(
            &scratch,
            &home,
            &xdg,
            &data,
            "server_infra::tests::fresh_home_object_roots_probe",
        );
        assert!(
            log.contains("object-provider capsule from"),
            "the object helper did not start: {log}"
        );
        let facts = probe_facts(&stdout, &log);
        for key in ["device_list", "device_roots", "roots", "roots_again"] {
            assert_eq!(facts[key]["status"], "ok", "{key}: {facts}");
        }
        for key in ["device_roots", "roots", "roots_again"] {
            assert!(
                facts[key]["data"]["roots"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty()),
                "{key} must answer: {facts}"
            );
        }
        let unknown = facts["unknown"].to_string();
        assert!(
            unknown.contains("has no stored record") && !unknown.contains("Permission denied"),
            "{facts}"
        );
    }

    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[tokio::test]
    #[ignore = "child half of a_fresh_home_starts_the_object_helper_and_roots_answer; the parent runs it"]
    async fn fresh_home_object_roots_probe() {
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .try_init()
            .expect("tracing subscriber");
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        let data_dir = crate::sources::default_data_dir();
        assert_eq!(data_dir, expected);
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let registry = infrastructure.provider_registry.clone();
        let ask = |request: serde_json::Value| {
            let registry = registry.clone();
            let data_dir = data_dir.clone();
            async move {
                let mut reply = registry.send_raw("object", &request).await.unwrap_or_else(
                    |error| serde_json::json!({"status": "error", "message": error.to_string()}),
                );
                elastos_server::library::fill_fenced_library_fields(&data_dir, &mut reply);
                reply
            }
        };
        // Before anyone signs up, only the device principal exists.
        let (_, did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let device = format!("device:{did}");
        let device_list = ask(serde_json::json!({"op": "list", "principal_id": device})).await;
        let device_roots = ask(serde_json::json!({"op": "roots", "principal_id": device})).await;
        // This call reads the auth state, so Auth must be ready before the fence.
        let unknown =
            ask(serde_json::json!({"op": "list", "principal_id": "person:local:missing"})).await;
        let person = elastos_server::auth::upsert_principal_for_binding(
            &data_dir,
            elastos_auth::ProofBinding::evm_account(20, &format!("0x{}", "1".repeat(40)), 1),
            1,
        )
        .unwrap_or_else(|error| panic!("sign-up: {error:#}"));
        let roots_request = serde_json::json!({"op": "roots", "principal_id": person.principal_id});
        let roots = ask(roots_request.clone()).await;
        // Home's helpers end while it runs. The click that meets the end may
        // fail; the next one is answered by a new helper.
        for helper in own_helpers() {
            // SAFETY: a signal to one unreaped child of this process.
            assert_eq!(unsafe { libc::kill(helper, libc::SIGKILL) }, 0);
        }
        let mut roots_again = ask(roots_request.clone()).await;
        if roots_again["status"] != "ok" {
            roots_again = ask(roots_request).await;
        }
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            serde_json::json!({
                "device_list": device_list,
                "device_roots": device_roots,
                "unknown": unknown,
                "roots": roots,
                "roots_again": roots_again,
            })
        );
    }

    /// The process numbers of the helpers that this process started. A checked
    /// helper runs from a private copy, so its program does not tell its name.
    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn own_helpers() -> Vec<libc::pid_t> {
        // The whole path: for each folder of PATH without a `ps`, macOS makes a
        // child that ends at once and is listed.
        let listed = std::process::Command::new("/bin/ps")
            .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="])
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let parent = std::process::id().to_string();
        let own = listed.lines().filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (pid, ppid, program) = (fields.next()?, fields.next()?, fields.next()?);
            let ps = program.rsplit('/').next() == Some("ps");
            (ppid == parent && !ps).then(|| pid.parse().unwrap())
        });
        let own: Vec<_> = own.collect();
        assert!(!own.is_empty(), "no helper runs: {listed}");
        own
    }

    /// All five encrypted roots are absent and an update can roll back.
    /// Home starts, Auth is verified, and Library answers in that same start.
    /// The file move waits for a later start. No task keeps the device key.
    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    fn a_pending_update_with_absent_roots_starts_the_library_and_holds_no_device_key() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        use sha2::Digest as _;
        let product = include_str!("server_infra.rs")
            .split("mod tests")
            .next()
            .unwrap()
            .to_owned()
            + include_str!("server_infra/from_environment.rs");
        for gone in [
            "fn library_ready_map",
            "fn arm_library_after_pending",
            "fn notify_library_after_pending",
            "defer_library",
            "device_key_for_object",
            "tokio::spawn(object_plane)",
        ] {
            assert!(!product.contains(gone), "{gone} is still in startup");
        }
        let auth = product
            .find("verify_auth_audit_after_prepare(&data_dir)")
            .expect("auth check");
        let object = product
            .find("spawn_allow_listed_provider(\n                            \"object-provider\"")
            .expect("object helper");
        assert!(
            auth < object,
            "object-provider starts before Auth is checked"
        );
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let built = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/provider-fence-tests/debug/object-provider");
        assert!(
            built.is_file(),
            "{} is missing. Run `just prepare-providers` before this test.",
            built.display()
        );
        let object = data.join("bin/object-provider");
        crate::test_support::copy_program(&built, &object, 0o755);
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&object).unwrap()))
        );
        let manifest = serde_json::json!({
            "external": {
                "localhost-provider": localhost,
                "object-provider": {
                    "version": "test",
                    "install_path": "bin/object-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "elastos://object/*",
                    },
                    "platforms": {elastos_server::setup::detect_platform(): {
                        "checksum": checksum,
                        "source": object.to_string_lossy(),
                        "strategy": "local-copy",
                    }},
                },
            },
            "capsules": {},
            "profiles": {"home": {"components": ["localhost-provider", "object-provider"]}},
        });
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        let installed_head = elastos_common::localhost::installation_release_head_path(&data);
        let installed_release =
            elastos_common::localhost::installation_release_manifest_path(&data);
        fs::create_dir_all(installed_head.parent().unwrap()).unwrap();
        fs::set_permissions(
            installed_head.parent().unwrap(),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(
            &installed_head,
            fs::read(elastos_common::localhost::publisher_release_head_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &installed_release,
            fs::read(elastos_common::localhost::publisher_release_manifest_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        for path in [&installed_head, &installed_release] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::remove_dir_all(data.join("ElastOS")).unwrap();
        // A journal file beside the runtime is recovery, and provider admission
        // refuses it. A held controller lease plus an active request is an
        // update that can roll back while this Home is running. The lock is
        // close-on-exec, so the child sees another process holding it.
        use std::os::fd::AsRawFd as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let controller = data.join("update-controller");
        fs::create_dir_all(&controller).unwrap();
        fs::set_permissions(&controller, fs::Permissions::from_mode(0o700)).unwrap();
        let request = controller.join("active-request.json");
        fs::write(&request, b"{}").unwrap();
        fs::set_permissions(&request, fs::Permissions::from_mode(0o600)).unwrap();
        let lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(controller.join("controller.lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0,
            "the test could not hold the update controller"
        );
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data.join(name)).is_err(),
                "{name} existed before startup"
            );
        }
        let (stdout, log) = run_fence_home_probe(
            &scratch,
            &home,
            &xdg,
            &data,
            "server_infra::tests::pending_update_library_probe",
        );
        let line = stdout
            .lines()
            .rev()
            .find(|line| line.contains("\"library_during_update\""))
            .unwrap_or_else(|| panic!("no library facts: {log}"));
        let facts: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(facts["rollback"], true, "{facts}");
        assert_eq!(facts["marker"], false, "{facts}");
        assert_eq!(facts["auth"], true, "{facts}");
        assert_eq!(facts["roots_present"], true, "{facts}");
        let object_log = log
            .lines()
            .filter(|line| line.to_ascii_lowercase().contains("object"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            facts["device_roots"]["status"], "ok",
            "{facts}\n{object_log}"
        );
        assert!(
            facts["device_roots"]["data"]["roots"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
            "Library roots did not answer: {facts}"
        );
        let unknown = facts["unknown"].to_string();
        assert!(
            unknown.contains("has no stored record"),
            "a non-device lookup did not read Auth: {unknown}"
        );
        assert!(
            !unknown.contains("failed to open audit activation folder"),
            "{unknown}"
        );
        assert!(
            log.contains("object-provider capsule from"),
            "object-provider did not start: {log}"
        );
        assert!(
            !log.contains("object-provider stays stopped"),
            "Library was left stopped: {log}"
        );
        assert!(
            !log.contains("published CID reconcile stays stopped"),
            "the published CID reconcile was left stopped: {log}"
        );
        assert!(
            !data.join("identity/localhost-file-key-v1").is_file(),
            "this start wrote the migration marker"
        );
        drop(lock_file);
        fs::remove_file(&request).unwrap();
        assert!(
            !elastos_server::update_controller::update_can_roll_back(&data),
            "releasing the controller left an update that can roll back"
        );
        let key = elastos_identity::load_or_create_device_key(&data).unwrap();
        set_localhost_migration_during_walk(None);
        set_localhost_migration_before_walk(None);
        match localhost_bringup(&data, &key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("the next start did not migrate: {got}"),
        }
        assert!(
            data.join("identity/localhost-file-key-v1").is_file(),
            "the next start left the files unmigrated"
        );
    }

    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[tokio::test]
    #[ignore = "child half of a_pending_update_with_absent_roots_starts_the_library_and_holds_no_device_key; the parent runs it"]
    async fn pending_update_library_probe() {
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .try_init()
            .expect("tracing subscriber");
        let data_dir = crate::sources::default_data_dir();
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        assert_eq!(data_dir, expected);
        assert!(
            elastos_server::update_controller::update_can_roll_back(&data_dir),
            "startup did not see an update that can roll back"
        );
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let registry = infrastructure.provider_registry.clone();
        let ask = |request: serde_json::Value| {
            let registry = registry.clone();
            let data_dir = data_dir.clone();
            async move {
                let mut reply = registry.send_raw("object", &request).await.unwrap_or_else(
                    |error| serde_json::json!({"status": "error", "message": error.to_string()}),
                );
                elastos_server::library::fill_fenced_library_fields(&data_dir, &mut reply);
                reply
            }
        };
        let (_, did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let device = format!("device:{did}");
        let device_roots = ask(serde_json::json!({"op": "roots", "principal_id": device})).await;
        let unknown =
            ask(serde_json::json!({"op": "list", "principal_id": "person:local:missing"})).await;
        let marker = data_dir.join("identity/localhost-file-key-v1").is_file();
        let auth = data_dir.join("ElastOS/System/Auth").is_dir();
        let roots_present = ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"]
            .iter()
            .all(|name| data_dir.join(name).is_dir());
        let rollback = elastos_server::update_controller::update_can_roll_back(&data_dir);
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            serde_json::json!({
                "library_during_update": true,
                "rollback": rollback,
                "marker": marker,
                "auth": auth,
                "roots_present": roots_present,
                "device_roots": device_roots,
                "unknown": unknown,
            })
        );
    }

    /// A mismatched marker, all five roots absent, and an update that can roll back.
    /// Startup does not recreate those roots. After the update lock and the active
    /// request are gone, the next start reaches `localhost_bringup` `Start` and
    /// rewrites the marker.
    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[test]
    fn a_mismatched_marker_with_absent_roots_stays_unmade_until_the_update_finishes() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let (scratch, home, xdg, data, localhost) = fence_home_with_localhost_probe();
        let manifest = serde_json::json!({
            "external": {"localhost-provider": localhost},
            "capsules": {},
            "profiles": {"home": {"components": ["localhost-provider"]}},
        });
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        let installed_head = elastos_common::localhost::installation_release_head_path(&data);
        let installed_release =
            elastos_common::localhost::installation_release_manifest_path(&data);
        fs::create_dir_all(installed_head.parent().unwrap()).unwrap();
        fs::set_permissions(
            installed_head.parent().unwrap(),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(
            &installed_head,
            fs::read(elastos_common::localhost::publisher_release_head_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &installed_release,
            fs::read(elastos_common::localhost::publisher_release_manifest_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        for path in [&installed_head, &installed_release] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            let path = data.join(name);
            if std::fs::symlink_metadata(&path).is_ok() {
                fs::remove_dir_all(&path).unwrap();
            }
        }
        let device_key = [0x44u8; 32];
        plant_device_key(&data, &device_key);
        elastos_identity::load_or_create_device_key(&data).unwrap();
        let marker = crate::localhost_file_migration::localhost_marker_record(
            &expected_localhost_file_key(&[0xabu8; 32]),
        );
        let marker_path = data.join("identity/localhost-file-key-v1");
        fs::write(&marker_path, &marker).unwrap();
        fs::set_permissions(&marker_path, fs::Permissions::from_mode(0o600)).unwrap();
        use std::os::fd::AsRawFd as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let controller = data.join("update-controller");
        fs::create_dir_all(&controller).unwrap();
        fs::set_permissions(&controller, fs::Permissions::from_mode(0o700)).unwrap();
        let request = controller.join("active-request.json");
        fs::write(&request, b"{}").unwrap();
        fs::set_permissions(&request, fs::Permissions::from_mode(0o600)).unwrap();
        let lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(controller.join("controller.lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0,
            "the test could not hold the update controller"
        );
        assert!(
            elastos_server::update_controller::update_can_roll_back(&data),
            "the planted update cannot roll back"
        );
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data.join(name)).is_err(),
                "{name} existed before startup"
            );
        }
        let (stdout, log) = run_fence_home_probe(
            &scratch,
            &home,
            &xdg,
            &data,
            "server_infra::tests::mismatched_marker_pending_update_probe",
        );
        assert!(
            stdout.contains("mismatched-marker-pending-update"),
            "startup did not run: {log}"
        );
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data.join(name)).is_err(),
                "{name} was created while the update can still roll back"
            );
        }
        assert_eq!(
            fs::read(&marker_path).unwrap(),
            marker,
            "this start rewrote the mismatched marker"
        );
        drop(lock_file);
        fs::remove_file(&request).unwrap();
        assert!(
            !elastos_server::update_controller::update_can_roll_back(&data),
            "releasing the controller left an update that can roll back"
        );
        let key = elastos_identity::load_or_create_device_key(&data).unwrap();
        match localhost_bringup(&data, &key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("the next start did not rewrite the marker: {got}")
            }
        }
        assert_current_marker(&data, &key);
    }

    #[cfg(any(
        all(target_os = "macos", not(elastos_unsupported_os_check)),
        all(
            not(elastos_unsupported_os_check),
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    #[tokio::test]
    #[ignore = "child half of a_mismatched_marker_with_absent_roots_stays_unmade_until_the_update_finishes; the parent runs it"]
    async fn mismatched_marker_pending_update_probe() {
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .try_init()
            .expect("tracing subscriber");
        let data_dir = crate::sources::default_data_dir();
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        assert_eq!(data_dir, expected);
        assert!(
            elastos_server::update_controller::update_can_roll_back(&data_dir),
            "startup did not see an update that can roll back"
        );
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!("{{\"probe\":\"mismatched-marker-pending-update\"}}");
    }

    /// The first JSON line a fence Home probe printed.
    fn probe_facts(stdout: &str, log: &str) -> serde_json::Value {
        serde_json::from_str(
            stdout
                .lines()
                .find(|line| line.starts_with('{'))
                .unwrap_or_else(|| panic!("no facts: {log}")),
        )
        .unwrap()
    }

    /// Runs one ignored probe of this binary as a Home with `home` and `xdg`.
    /// Returns its stdout and its whole log.
    fn run_fence_home_probe(
        scratch: &TempDir,
        home: &Path,
        xdg: &Path,
        data: &Path,
        probe: &str,
    ) -> (String, String) {
        let _guard = ENV_LOCK.lock().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--ignored", "--nocapture", probe])
            .env("HOME", home)
            .env("XDG_DATA_HOME", xdg)
            .env("TMPDIR", scratch.path())
            .env("RUST_LOG", "elastos=warn")
            .env("ELASTOS_FENCE_HOME_ROOT", data)
            .env_remove("ELASTOS_CAPSULE_BIN_DIR")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        // The child is a test process. Its captured log is on stdout.
        let log = format!("{stderr}\n{stdout}");
        assert!(
            output.status.success() && !log.contains("FAILED") && !log.contains("panicked"),
            "home probe failed ({}): {log}",
            output.status
        );
        (stdout, log)
    }

    /// A Home data directory with HOME and XDG roots at 0700 and a localhost
    /// probe that answers every line with ok. Returns its components row.
    fn fence_home_with_localhost_probe() -> (TempDir, PathBuf, PathBuf, PathBuf, serde_json::Value)
    {
        let scratch = TempDir::new().unwrap();
        fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let home = scratch.path().join("home");
        let xdg = scratch.path().join("xdg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        for directory in [&home, &xdg] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let data = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/elastos")
        } else {
            xdg.join("elastos")
        };
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        if cfg!(target_os = "macos") {
            for part in ["Library", "Library/Application Support"] {
                fs::set_permissions(home.join(part), fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        let bin = data.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let probe = bin.join("localhost-provider");
        let source = scratch.path().join("localhost-probe.rs");
        fs::write(
            &source,
            r#"use std::io::{BufRead, Write};
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        if line.is_err() { break; }
        if writeln!(out, "{{\"status\":\"ok\"}}").is_err() { break; }
        let _ = out.flush();
    }
}
"#,
        )
        .unwrap();
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&probe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "localhost probe failed to build: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&probe).unwrap()))
        );
        let row = serde_json::json!({
            "version": "test",
            "install_path": "bin/localhost-provider",
            "provider_runtime": {
                "role": "provider",
                "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider",
                "provides": "localhost://*",
            },
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": checksum,
                "source": probe.to_string_lossy(),
                "strategy": "local-copy",
            }},
        });
        (scratch, home, xdg, data, row)
    }

    #[tokio::test]
    #[ignore = "child half of a_missing_object_or_chain_helper_leaves_home_healthy; the parent runs it"]
    async fn missing_object_and_chain_helpers_leave_home_up_probe() {
        elastos_server::tls_provider::install_process_provider().unwrap();
        // Every warn, on every thread. A target filter hides this binary's
        // module and the parent then sees an empty log.
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .try_init()
            .expect("tracing subscriber");
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        let data_dir = crate::sources::default_data_dir();
        assert_eq!(
            data_dir,
            expected,
            "Home data dir {} is not the prepared root {}",
            data_dir.display(),
            expected.display()
        );
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let object = match infrastructure
            .provider_registry
            .send_raw("object", &serde_json::json!({"op": "status"}))
            .await
        {
            Ok(mut value) => {
                elastos_server::library::fill_fenced_library_fields(&data_dir, &mut value);
                value.to_string()
            }
            Err(error) => error.to_string(),
        };
        let chain = match infrastructure
            .provider_registry
            .send_raw("chain", &serde_json::json!({"op": "status"}))
            .await
        {
            Ok(value) => value.to_string(),
            Err(error) => error.to_string(),
        };
        let storage: Arc<dyn elastos_storage::StorageProvider> = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(data_dir.join("http-smoke-storage"))
                .await
                .unwrap_or_else(|error| panic!("http smoke storage: {error}")),
        );
        let runtime = Arc::new(
            elastos_server::runtime::Runtime::with_providers_and_component(
                storage,
                Vec::new(),
                None,
            ),
        );
        let secret = "fence-r15-attach".to_string();
        // Take a free port and hand the open listener to the production start,
        // so that no other program can get the port in between.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("http smoke bind: {error}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("http smoke addr: {error}"));
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(api::server::start_server_with_sessions(
            api::server::ServerConfig {
                runtime,
                session_registry: infrastructure.session_registry.clone(),
                capability_manager: infrastructure.capability_manager.clone(),
                capability_store: infrastructure.capability_store.clone(),
                pending_store: infrastructure.pending_store.clone(),
                namespace_store: Some(infrastructure.namespace_store.clone()),
                provider_registry: Some(infrastructure.provider_registry.clone()),
                audit_log: Some(infrastructure.audit_log.clone()),
                identity_state: infrastructure.identity_state.clone(),
                docs_dir: None,
                addr: addr.to_string(),
                capsule_dir: None,
                data_dir: Some(data_dir.clone()),
                local_apps_dir: Some(data_dir.clone()),
                tls_config: None,
                supervisor: None,
                ready_tx: Some(ready_tx),
                attach_secret: Some(secret.clone()),
                host_helpers: Vec::new(),
                agents_only: false,
                listener: Some(listener),
            },
        ));
        ready_rx
            .await
            .unwrap_or_else(|_| panic!("Home server did not bind"));
        let url = format!("http://{addr}");
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let mut health_status = 0u16;
        let mut health_body = String::new();
        for _ in 0..50 {
            if let Ok(response) = client.get(format!("{url}/api/health")).send().await {
                health_status = response.status().as_u16();
                health_body = response.text().await.unwrap_or_default();
                if health_status == 200 {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let attach = client
            .post(format!("{url}/api/auth/attach"))
            .json(&serde_json::json!({"secret": secret, "scope": "shell"}))
            .send()
            .await
            .unwrap_or_else(|error| panic!("attach: {error}"));
        let attach_status = attach.status();
        let attach_body: serde_json::Value = attach
            .json()
            .await
            .unwrap_or_else(|error| panic!("attach body: {error}"));
        let token = attach_body["token"]
            .as_str()
            .unwrap_or_else(|| panic!("attach {attach_status} returned no token: {attach_body}"));
        let ask = |path: String| {
            let client = client.clone();
            let token = token.to_string();
            async move {
                let response = client
                    .post(path)
                    .header("Authorization", format!("Bearer {token}"))
                    .header("Content-Type", "application/json")
                    .body("{}")
                    .send()
                    .await
                    .unwrap_or_else(|error| panic!("provider route: {error}"));
                let status = response.status().as_u16();
                let body = response.text().await.unwrap_or_default();
                (status, body)
            }
        };
        let (object_http, object_http_body) =
            ask(format!("{url}/api/provider/object/status")).await;
        let (chain_http, chain_http_body) = ask(format!("{url}/api/provider/chain/networks")).await;
        server.abort();
        let clip = |text: &str| {
            let mut owned = text.replace(['\n', '\r'], " ");
            let end = owned
                .char_indices()
                .nth(240)
                .map(|(index, _)| index)
                .unwrap_or(owned.len());
            owned.truncate(end);
            owned
        };
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            serde_json::json!({
                "health": "ok",
                "object": object,
                "chain": chain,
                "http_health": health_status,
                "http_health_body": clip(&health_body),
                "http_object": object_http,
                "http_object_body": clip(&object_http_body),
                "http_chain": chain_http,
                "http_chain_body": clip(&chain_http_body),
            })
        );
    }

    fn did_fixture(_heavy: &crate::test_support::HeavyTestPermit) -> (TempDir, PathBuf, PathBuf) {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        // The signed source names this path. Canonicalize it so the release
        // record and the start-time check name the same file.
        let data_dir = fs::canonicalize(&data_dir).unwrap();
        let binary = install_did_probe(temp.path(), &data_dir);
        (temp, data_dir, binary)
    }

    fn install_did_probe(scratch: &Path, data_dir: &Path) -> PathBuf {
        let bin = data_dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let binary = bin.join("did-provider");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let source = scratch.join("did-probe.rs");
            let text = include_str!("../tests/fixtures/did_confined_probe.rs").replace(
                "@@ROOT@@",
                &fs::canonicalize(data_dir)
                    .unwrap()
                    .join("did")
                    .to_string_lossy(),
            );
            fs::write(&source, text).unwrap();
            let output = Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&binary)
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            fs::write(
                &binary,
                format!("#!/bin/sh\ntouch '{}'\n", data_dir.join("marker").display()),
            )
            .unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        }
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&binary).unwrap()))
        );
        let row = serde_json::json!({"external": {"did-provider": {
            "install_path": "bin/did-provider",
            "provider_runtime": {"role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
                "provides": "elastos://did/*"},
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": checksum, "install_path": "bin/did-provider"}}
        }}, "capsules": {}, "profiles": {}});
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&row).unwrap(),
        )
        .unwrap();
        let manifest_dir = data_dir.join("capsules/did-provider");
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../capsules/did-provider/capsule.json"),
            manifest_dir.join("capsule.json"),
        )
        .unwrap();
        #[cfg(unix)]
        sign_test_home(data_dir);
        binary
    }

    /// Home as `elastos gateway` runs it, with Community on and one confined
    /// helper. The end of the process waits for every helper, so a service that
    /// kept the helpers would keep Home.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn a_home_with_community_ends_by_itself_and_leaves_no_helper() {
        const CHILD: &str = "ELASTOS_HOME_WITH_COMMUNITY";
        const TEST: &str =
            "server_infra::tests::a_home_with_community_ends_by_itself_and_leaves_no_helper";
        let runtime = || tokio::runtime::Runtime::new().unwrap();
        if std::env::var_os(CHILD).is_some() {
            elastos_server::tls_provider::install_process_provider().unwrap();
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .init();
            let home = crate::gateway_entry::run_gateway("127.0.0.1:0".into(), false, None, None);
            runtime().block_on(home).unwrap();
            return;
        }
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let folder = elastos_common::ProgramDir::new().unwrap();
        let (home, xdg, data) = home_folders(folder.path());
        let data = fs::canonicalize(data).unwrap();
        let scratch = fs::canonicalize(folder.path()).unwrap();
        let program = data.join("runtime");
        crate::test_support::copy_program(&std::env::current_exe().unwrap(), &program, 0o755);
        install_did_probe(&scratch, &data);
        write_community_network(&scratch, &data, runtime());
        let log = scratch.join("home.log");
        let output = fs::File::create(&log).unwrap();
        let mut child = Command::new(&program);
        child
            .args(["--exact", TEST, "--nocapture"])
            .env("HOME", home)
            .env("XDG_DATA_HOME", xdg)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .env(CHILD, "1")
            .env_remove("ELASTOS_CAPSULE_BIN_DIR")
            .stdout(output.try_clone().unwrap())
            .stderr(output);
        struct Ended(std::process::Child);
        impl Drop for Ended {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = Ended(child.spawn().unwrap());
        let home = i32::try_from(child.0.id()).unwrap();
        let said = || fs::read_to_string(&log).unwrap();
        let mut within = |limit: u64, done: &dyn Fn(Option<i32>) -> bool| {
            let asked = std::time::Instant::now();
            loop {
                let ended = child.0.try_wait().unwrap();
                if done(ended.map(|status| status.code().unwrap_or(-1))) {
                    return;
                }
                assert!(
                    ended.is_none() && asked.elapsed() < Duration::from_secs(limit),
                    "after {:?}, ended {ended:?}: {}",
                    asked.elapsed(),
                    said()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        within(60, &|_| said().contains("Cache is unbounded"));
        assert!(said().contains("background workers started"), "{}", said());
        let helper: i32 = fs::read_to_string(data.join("did/child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        // SAFETY: signal 0 asks only whether the process is there.
        let helper_runs = || unsafe { libc::kill(helper, 0) } == 0;
        assert!(helper_runs());
        // SAFETY: the child is not reaped yet, so the number is still its own.
        assert_eq!(unsafe { libc::kill(home, libc::SIGTERM) }, 0);
        within(20, &|ended| ended == Some(0));
        assert!(!helper_runs(), "the helper outlived Home: {}", said());
    }

    /// The network file a person gets with Community, made by its own commands.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    fn write_community_network(scratch: &Path, data: &Path, runtime: tokio::runtime::Runtime) {
        use elastos_server::collaboration_config::{
            run_collaboration_config_command as run, CollaborationConfigCommand as Network,
        };
        use std::os::unix::fs::PermissionsExt;
        let node = iroh::SecretKey::from_bytes(&[9; 32]).public();
        let ticket = serde_json::to_vec(&serde_json::json!({
            "topic": null, "endpoints": [iroh::EndpointAddr::from(node)],
        }))
        .unwrap();
        let ticket = data_encoding::BASE32_NOPAD.encode(&ticket);
        let peer = scratch.join("bootstrap.json");
        let bytes = serde_json::json!({
            "node_id": node.to_string(), "connect_ticket": ticket.to_ascii_lowercase(),
        });
        fs::write(&peer, serde_json::to_vec(&bytes).unwrap()).unwrap();
        fs::set_permissions(&peer, fs::Permissions::from_mode(0o600)).unwrap();
        let key = scratch.join("authority.key");
        runtime
            .block_on(run(Network::CreateAuthorityKey { key: key.clone() }))
            .unwrap();
        runtime
            .block_on(run(Network::GenerateInitial {
                authority_key: key,
                network_id: "ci.one-home".into(),
                conversation_id: "community".into(),
                bootstrap_peer: peer,
                output: data.join("collaboration-network-v1.json"),
            }))
            .unwrap();
    }

    #[cfg(any(
        target_os = "linux",
        all(target_os = "macos", not(elastos_unsupported_os_check))
    ))]
    fn did_probe_failure(data_dir: &Path) -> String {
        let path = data_dir.join("did/probe.error");
        match fs::read_to_string(&path) {
            Ok(report) => {
                let mut lines: Vec<_> = report.lines().rev().take(8).collect();
                lines.reverse();
                format!("probe error (last lines): {}", lines.join("\n"))
            }
            Err(error) => format!("probe error unavailable at {}: {error}", path.display()),
        }
    }

    #[test]
    fn did_caller_has_one_confined_start_and_no_plain_spawn() {
        let source = include_str!("server_infra.rs");
        let start = source.find("async fn start_did_provider(").unwrap();
        let end = source[start..]
            .find("\n    if spawn_host_providers {")
            .unwrap()
            + start;
        let block = &source[start..end];
        assert_eq!(
            block
                .matches("AdmittedProvider::admit(data_dir, \"did-provider\")")
                .count(),
            1
        );
        assert_eq!(block.matches("ProviderBridge::spawn_confined(").count(), 1);
        assert!(!block.contains("ProviderBridge::spawn("));
        assert_eq!(
            block
                .matches("if let Err(err) = start_did_provider(")
                .count(),
            1
        );
        assert!(block.contains("let _ = start_did_provider_for_server("));
        assert_eq!(block.matches("bridge.shutdown().await").count(), 1);
        assert!(block.contains("CapsuleProvider::from_confined(confined, \"did\")"));
    }

    /// Home's start takes a half written entry out of the content lists before
    /// anything reads them.
    #[tokio::test]
    async fn the_content_plane_starts_with_whole_lists() {
        let temp = TempDir::new().unwrap();
        let folder = temp.path().join("ElastOS/SystemServices/Content");
        fs::create_dir_all(&folder).unwrap();
        let list = folder.join("availability-receipts.jsonl");
        fs::write(&list, "{\"payload\":{},\"signature\":\"\"}\n{\"payl").unwrap();
        let registry = Arc::new(provider::ProviderRegistry::new());
        let _plane = super::register_content_plane(&registry, temp.path())
            .await
            .unwrap();
        let entries = fs::read_to_string(&list).unwrap();
        assert_eq!(entries, "{\"payload\":{},\"signature\":\"\"}\n");
    }

    #[tokio::test]
    async fn did_missing_row_leaves_route_and_storage_absent() {
        let temp = TempDir::new().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let fixture = bin.join("did-provider");
        fs::write(
            &fixture,
            format!(
                "#!/bin/sh\ntouch '{}'\n",
                temp.path().join("marker").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o755)).unwrap();
        let registry = provider::ProviderRegistry::new();
        assert!(start_did_provider(temp.path(), &registry, &[0u8; 32])
            .await
            .unwrap()
            .is_none());
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_none());
        assert!(!temp.path().join("did").exists());
        assert!(!temp.path().join("marker").exists());
    }

    #[tokio::test]
    async fn did_unadmitted_bytes_leave_route_storage_and_marker_absent() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (_temp, data_dir, binary) = did_fixture(&_heavy);
        fs::write(&binary, b"changed after the row checksum").unwrap();
        let registry = provider::ProviderRegistry::new();
        let error = start_did_provider(&data_dir, &registry, &[0u8; 32])
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("checksum"), "{error}");
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_none());
        assert!(!data_dir.join("did").exists());
        assert!(!data_dir.join("marker").exists());
    }

    /// A Home with no signed release, and the same Home with `dev_mode`,
    /// refuses the DID start. The route, storage root and marker stay absent.
    #[cfg(unix)]
    #[tokio::test]
    async fn did_unsigned_and_dev_mode_homes_refuse_before_anything_is_created() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        for dev_mode in [false, true] {
            let (_temp, data_dir, _) = did_fixture(&_heavy);
            fs::remove_file(data_dir.join("sources.json")).unwrap();
            if dev_mode {
                fs::write(data_dir.join("config.toml"), "dev_mode = true\n").unwrap();
            }
            let registry = provider::ProviderRegistry::new();
            let error = start_did_provider(&data_dir, &registry, &[7u8; 32])
                .await
                .err()
                .unwrap_or_else(|| panic!("dev_mode={dev_mode} started the DID provider"));
            let message = error.to_string();
            if dev_mode {
                assert!(
                    message.contains("no signed release digest"),
                    "dev_mode={dev_mode}: {message}"
                );
            } else {
                assert!(
                    message.contains("No trusted source configured"),
                    "dev_mode={dev_mode}: {message}"
                );
            }
            assert!(registry
                .registration_for_uri("elastos://did/identity")
                .await
                .is_none());
            assert!(!data_dir.join("did").exists(), "dev_mode={dev_mode}");
            assert!(!data_dir.join("marker").exists(), "dev_mode={dev_mode}");
            assert!(
                !data_dir.join("provider-copies").exists(),
                "dev_mode={dev_mode}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn did_data_dir_symlink_is_refused_before_storage_creation() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = did_fixture(&_heavy);
        let linked_data_dir = temp.path().join("linked-data");
        std::os::unix::fs::symlink(&data_dir, &linked_data_dir).unwrap();
        let registry = provider::ProviderRegistry::new();
        let error = match start_did_provider(&linked_data_dir, &registry, &[0u8; 32]).await {
            Err(error) => error,
            Ok(Some(bridge)) => {
                bridge.shutdown().await.unwrap();
                panic!("a symlinked data directory started the DID provider");
            }
            Ok(None) => panic!("the admitted DID provider row was not found"),
        };
        assert_eq!(
            error.to_string(),
            "provider start is refused: the storage root's parent is a symlink"
        );
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_none());
        assert!(!data_dir.join("did").exists());
        assert!(!data_dir.join("marker").exists());
    }

    #[cfg(elastos_unsupported_os_check)]
    #[tokio::test]
    async fn did_os_refusal_keeps_child_and_route_absent() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (_temp, data_dir, _) = did_fixture(&_heavy);
        let registry = provider::ProviderRegistry::new();
        let error = start_did_provider_for_server(&data_dir, &registry, &[0u8; 32])
            .await
            .err()
            .unwrap();
        #[cfg(elastos_unsupported_os_check)]
        assert!(
            error.to_string().contains(
                "this operating system has no confinement, so the provider binary does not start"
            ),
            "{error}"
        );
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_none());
        #[cfg(target_os = "linux")]
        assert!(!data_dir.join("did/child.pid").exists());
        #[cfg(not(target_os = "linux"))]
        assert!(!data_dir.join("marker").exists());
        assert!(!data_dir.join("did").exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn did_linux_admitted_row_answers_and_stays_confined() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = did_fixture(&_heavy);
        let temp = Arc::new(temp);
        let registry = provider::ProviderRegistry::new();
        let bridge = crate::test_support::on_provider_runtime(start_did_provider(
            &data_dir, &registry, &[0u8; 32],
        ))
        .await
        .unwrap_or_else(|error| panic!("{error}; {}", did_probe_failure(&data_dir)))
        .unwrap();
        let settling = bridge.clone();
        let temp_hold = temp.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_some());
        let response = registry
            .send_raw("did", &serde_json::json!({"op":"get_did"}))
            .await
            .unwrap();
        assert_eq!(response["data"]["did"], "did:key:zFixture");
        registry
            .send_raw("did", &serde_json::json!({"op":"set_nickname"}))
            .await
            .unwrap();
        assert_eq!(fs::read(data_dir.join("did/nickname")).unwrap(), b"Ada");
        let outside = registry
            .send_raw("did", &serde_json::json!({"op":"probe_outside_write"}))
            .await
            .unwrap();
        assert_eq!(outside["data"]["outside_write_refused"], true);
        assert!(!data_dir.join("outside").exists());
        let pid: libc::pid_t = fs::read_to_string(data_dir.join("did/child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        assert!(status.lines().any(|line| line == "Seccomp:\t2"), "{status}");
        assert!(
            status.lines().any(|line| line == "NoNewPrivs:\t1"),
            "{status}"
        );
        bridge.shutdown().await.unwrap();
        assert_eq!(fs::read(data_dir.join("did/shutdown")).unwrap(), b"yes");
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn did_macos_admitted_row_answers_and_stays_confined() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = did_fixture(&_heavy);
        let temp = Arc::new(temp);
        let registry = provider::ProviderRegistry::new();
        let bridge = crate::test_support::on_provider_runtime(start_did_provider(
            &data_dir, &registry, &[0u8; 32],
        ))
        .await
        .unwrap_or_else(|error| panic!("{error}; {}", did_probe_failure(&data_dir)))
        .unwrap();
        let settling = bridge.clone();
        let temp_hold = temp.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        assert!(registry
            .registration_for_uri("elastos://did/identity")
            .await
            .is_some());
        let answer = registry
            .send_raw("did", &serde_json::json!({"op":"get_did"}))
            .await
            .unwrap();
        assert_eq!(answer["data"]["did"], "did:key:zFixture");
        registry
            .send_raw("did", &serde_json::json!({"op":"set_nickname"}))
            .await
            .unwrap();
        assert_eq!(fs::read(data_dir.join("did/nickname")).unwrap(), b"Ada");
        let outside = registry
            .send_raw("did", &serde_json::json!({"op":"probe_outside_write"}))
            .await
            .unwrap();
        assert_eq!(outside["data"]["outside_write_refused"], true);
        assert!(!data_dir.join("outside").exists());
        bridge.shutdown().await.unwrap();
        assert_eq!(fs::read(data_dir.join("did/shutdown")).unwrap(), b"yes");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn did_registration_collision_sends_shutdown_and_reaps_child() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = did_fixture(&_heavy);
        let temp = Arc::new(temp);
        let registry = provider::ProviderRegistry::new();
        registry
            .register_sub_provider(
                "did",
                Arc::new(DocumentsProvider::new(
                    data_dir.clone(),
                    std::sync::Weak::new(),
                )),
            )
            .await
            .unwrap();
        let result = crate::test_support::on_provider_runtime(start_did_provider(
            &data_dir, &registry, &[0u8; 32],
        ))
        .await;
        let settling = result.as_ref().ok().and_then(|bridge| bridge.clone());
        _heavy.on_release(async move {
            if let Some(bridge) = settling {
                let _ = bridge.shutdown().await;
            }
            drop(temp);
        });
        let error = result.err().unwrap();
        assert!(
            error.to_string().contains("already registered"),
            "{error}; {}",
            did_probe_failure(&data_dir)
        );
        assert_eq!(fs::read(data_dir.join("did/shutdown")).unwrap(), b"yes");
        let pid: libc::pid_t = fs::read_to_string(data_dir.join("did/child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    fn test_provider_bridge(
        status: serde_json::Value,
        response_delay: Duration,
    ) -> (
        Arc<provider::ProviderBridge>,
        tokio::task::JoinHandle<Vec<serde_json::Value>>,
    ) {
        let (bridge_writer, provider_reader) = tokio::io::duplex(4096);
        let (provider_writer, bridge_reader) = tokio::io::duplex(4096);
        let bridge = Arc::new(provider::ProviderBridge::from_io(
            BufReader::new(bridge_reader),
            bridge_writer,
        ));
        let provider = tokio::spawn(async move {
            let mut reader = BufReader::new(provider_reader);
            let mut writer = provider_writer;
            let mut requests = Vec::new();
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            requests.push(serde_json::from_str(line.trim()).unwrap());
            if !response_delay.is_zero() {
                tokio::time::sleep(response_delay).await;
            }
            writer
                .write_all(format!("{}\n", serde_json::to_string(&status).unwrap()).as_bytes())
                .await
                .unwrap();
            writer.flush().await.unwrap();

            line.clear();
            if reader.read_line(&mut line).await.unwrap() > 0 {
                requests.push(serde_json::from_str(line.trim()).unwrap());
                writer.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
                writer.flush().await.unwrap();
            }
            requests
        });
        (bridge, provider)
    }

    fn provider_status(provider_id: &str, protocol_version: &str) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "data": {
                "provider": provider_id,
                "protocol_version": protocol_version,
            }
        })
    }

    fn wallet_fixture(
        _heavy: &crate::test_support::HeavyTestPermit,
    ) -> (TempDir, PathBuf, PathBuf) {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        let bin = data_dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(data_dir.join("ElastOS")).unwrap();
        let binary = bin.join("wallet-provider");
        #[cfg(target_os = "linux")]
        {
            let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
            let source = temp.path().join("wallet-probe.rs");
            let text = include_str!("../tests/fixtures/wallet_confined_probe.rs")
                .replace("@@ROOT@@", &wallet_root.to_string_lossy())
                .replace("@@BASE@@", &data_dir.to_string_lossy())
                .replace("@@MARKER@@", &data_dir.join("marker").to_string_lossy())
                .replace("@@PROTOCOL@@", WALLET_PROTOCOL_VERSION);
            fs::write(&source, text).unwrap();
            let output = Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&binary)
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            fs::write(
                &binary,
                format!("#!/bin/sh\ntouch '{}'\n", data_dir.join("marker").display()),
            )
            .unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        }
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&binary).unwrap()))
        );
        let row = serde_json::json!({"external": {"wallet-provider": {
            "install_path": "bin/wallet-provider",
            "provider_runtime": {"role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
                "provides": "elastos://wallet/meta/status"},
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": checksum, "install_path": "bin/wallet-provider"}}
        }}, "capsules": {}, "profiles": {}});
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&row).unwrap(),
        )
        .unwrap();
        let manifest_dir = data_dir.join("capsules/wallet-provider");
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../capsules/wallet-provider/capsule.json"),
            manifest_dir.join("capsule.json"),
        )
        .unwrap();
        #[cfg(unix)]
        sign_test_home(&data_dir);
        (temp, data_dir, binary)
    }

    #[cfg(target_os = "linux")]
    fn wallet_probe_failure(wallet_root: &Path) -> String {
        let path = wallet_root.join("probe.error");
        match fs::read_to_string(&path) {
            Ok(report) => format!("wallet probe panic: {report}"),
            Err(error) => format!(
                "wallet probe report unavailable at {}: {error}",
                path.display()
            ),
        }
    }

    #[test]
    fn wallet_start_path_admits_and_starts_only_confined() {
        let source = include_str!("server_infra.rs");
        let helper_start = source.find("async fn start_wallet_provider_v2(").unwrap();
        let helper_end = source[helper_start..]
            .find("\nasync fn request_model_provider_status(")
            .unwrap()
            + helper_start;
        let caller_start = source
            .find("if let Err(err) = start_wallet_provider(")
            .unwrap();
        let caller_end = source[caller_start..]
            // The wallet caller ends where the custody-pool boot cleanup
            // starts (upstream 2.0.2 removed the drm-provider start that
            // used to follow it).
            .find("\n    // A stop part way through Remove or Include is finished before this")
            .unwrap()
            + caller_start;
        let start_path = format!(
            "{}\n{}",
            &source[helper_start..helper_end],
            &source[caller_start..caller_end]
        );
        assert_eq!(
            start_path
                .matches("AdmittedProvider::admit(data_dir, \"wallet-provider\")")
                .count(),
            1
        );
        assert_eq!(
            start_path
                .matches("ProviderBridge::spawn_confined(")
                .count(),
            1
        );
        assert!(!start_path.contains("ProviderBridge::spawn("));
        assert!(!start_path.contains("CapsuleProvider::with_scheme("));
        assert_eq!(
            start_path
                .matches("CapsuleProvider::from_confined(confined, \"wallet\")")
                .count(),
            1
        );
        assert_eq!(start_path.matches("bridge.shutdown().await").count(), 1);
    }

    #[test]
    fn wallet_refusal_texts_and_os_choice_match_runtime_entry() {
        let runtime = include_str!("../../elastos-runtime/src/provider/os_entry.rs");
        let server = include_str!("server_infra.rs");
        let unsupported = runtime
            .split_once("const UNSUPPORTED_OS: &str =")
            .unwrap()
            .1
            .split('"')
            .nth(1)
            .unwrap();
        assert_eq!(WALLET_UNSUPPORTED_OS, unsupported);
        assert!(!runtime.contains("const MACOS_NO_SPAWN"));

        // The three choices must use the Runtime's Linux, macOS and
        // unsupported-OS cfg arms, in that order.
        fn cfg_before(source: &str, position: usize) -> String {
            let start = source[..position].rfind("#[cfg(").unwrap();
            let end = start + source[start..].find(")]").unwrap() + 2;
            source[start..end]
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect()
        }
        let choices = server
            .split_once("fn wallet_confinement_refusal()")
            .unwrap()
            .1
            .split_once("/// Create the wallet storage parent")
            .unwrap()
            .0;
        let dispatches: Vec<_> = runtime
            .match_indices("\nfn dispatch(")
            .map(|(position, _)| position)
            .collect();
        assert_eq!(dispatches.len(), 3);
        let linux = choices.find("        None\n").unwrap();
        let macos = linux + 1 + choices[linux + 1..].find("        None\n").unwrap();
        let unsupported_choice = choices.find("Some(WALLET_UNSUPPORTED_OS)").unwrap();
        for (position, dispatch) in [
            (linux, dispatches[0]),
            (macos, dispatches[1]),
            (unsupported_choice, dispatches[2]),
        ] {
            assert_eq!(cfg_before(choices, position), cfg_before(runtime, dispatch));
        }

        let expected = if cfg!(elastos_unsupported_os_check)
            || !cfg!(any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )) {
            Some(WALLET_UNSUPPORTED_OS)
        } else {
            None
        };
        assert_eq!(wallet_confinement_refusal(), expected);
    }

    #[test]
    fn wallet_parent_preparation_uses_real_effective_uid() {
        let source = include_str!("server_infra.rs");
        let prepare = source
            .split_once("fn prepare_wallet_storage_parent(")
            .unwrap()
            .1
            .split_once("\nasync fn start_wallet_provider(")
            .unwrap()
            .0;
        assert_eq!(
            prepare
                .matches("tighten_wallet_parent(&directory, unsafe { libc::geteuid() })")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn wallet_missing_row_leaves_helper_route_and_storage_absent() {
        let temp = TempDir::new().unwrap();
        let bin = temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let fixture = bin.join("wallet-provider");
        fs::write(
            &fixture,
            format!(
                "#!/bin/sh\ntouch '{}'\n",
                temp.path().join("marker").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o755)).unwrap();
        let registry = provider::ProviderRegistry::new();
        assert!(
            start_wallet_provider(temp.path(), &registry, Duration::from_secs(1))
                .await
                .unwrap()
                .is_none()
        );
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_none());
        assert!(!temp.path().join("ElastOS/SystemServices/Wallet").exists());
        assert!(!temp.path().join("marker").exists());
    }

    /// A Home with no signed release, and the same Home with `dev_mode`,
    /// refuses the wallet start before its storage is touched. The route,
    /// storage root and marker stay absent.
    #[cfg(unix)]
    #[tokio::test]
    async fn wallet_unsigned_and_dev_mode_homes_refuse_before_anything_is_created() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        for dev_mode in [false, true] {
            let (_temp, data_dir, _) = wallet_fixture(&_heavy);
            fs::remove_file(data_dir.join("sources.json")).unwrap();
            if dev_mode {
                fs::write(data_dir.join("config.toml"), "dev_mode = true\n").unwrap();
            }
            let registry = provider::ProviderRegistry::new();
            let error = start_wallet_provider(&data_dir, &registry, Duration::from_secs(1))
                .await
                .err()
                .unwrap_or_else(|| panic!("dev_mode={dev_mode} started the wallet provider"));
            let message = error.to_string();
            if dev_mode {
                assert!(
                    message.contains("no signed release digest"),
                    "dev_mode={dev_mode}: {message}"
                );
            } else {
                assert!(
                    message.contains("No trusted source configured"),
                    "dev_mode={dev_mode}: {message}"
                );
            }
            assert!(registry
                .registration_for_uri("elastos://wallet/status")
                .await
                .is_none());
            assert!(
                !data_dir.join("ElastOS/SystemServices/Wallet").exists(),
                "dev_mode={dev_mode}"
            );
            assert!(!data_dir.join("marker").exists(), "dev_mode={dev_mode}");
            assert!(
                !data_dir.join("provider-copies").exists(),
                "dev_mode={dev_mode}"
            );
        }
    }

    #[tokio::test]
    async fn wallet_unadmitted_bytes_leave_route_storage_and_marker_absent() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (_temp, data_dir, binary) = wallet_fixture(&_heavy);
        fs::write(&binary, b"changed after the row checksum").unwrap();
        let registry = provider::ProviderRegistry::new();
        let error = start_wallet_provider(&data_dir, &registry, Duration::from_secs(1))
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("checksum"), "{error}");
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_none());
        assert!(!data_dir.join("ElastOS/SystemServices/Wallet").exists());
        assert!(!data_dir.join("marker").exists());
    }

    #[test]
    fn wallet_storage_parent_is_prepared_and_unsuitable_parent_refused() {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(data_dir.join("ElastOS")).unwrap();
        let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
        prepare_wallet_storage_parent(&wallet_root).unwrap();
        let parent = data_dir.join("ElastOS/SystemServices");
        let metadata = fs::symlink_metadata(&parent).unwrap();
        assert!(metadata.file_type().is_dir());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);

        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(data_dir.join("ElastOS")).unwrap();
        fs::write(data_dir.join("ElastOS/SystemServices"), b"not a directory").unwrap();
        let error = prepare_wallet_storage_parent(&data_dir.join("ElastOS/SystemServices/Wallet"))
            .unwrap_err();
        assert!(error.to_string().contains("not a directory"), "{error}");
    }

    #[test]
    fn wallet_symlinked_parent_is_refused_without_touching_target() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(data_dir.join("ElastOS")).unwrap();
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o777)).unwrap();
        symlink(&target, data_dir.join("ElastOS/SystemServices")).unwrap();

        let result = prepare_wallet_storage_parent(&data_dir.join("ElastOS/SystemServices/Wallet"));
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o777,
            "the symlink target's permissions must stay unchanged"
        );
        assert!(result.is_err(), "a symlinked wallet parent must be refused");
    }

    #[test]
    fn wallet_foreign_parent_owner_is_refused_before_tightening() {
        let temp = TempDir::new().unwrap();
        let parent = temp.path().join("SystemServices");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        let directory = fs::File::open(&parent).unwrap();
        // The seam supplies a different effective uid; changing an owner needs root.
        let foreign_effective_uid = unsafe { libc::geteuid() }.wrapping_add(1);

        let result = tighten_wallet_parent(&directory, foreign_effective_uid);
        assert_eq!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o777,
            "a refused parent's permissions must stay unchanged"
        );
        assert!(result.is_err(), "a foreign wallet parent must be refused");
    }

    #[tokio::test]
    async fn wallet_upgraded_home_with_group_writable_parent_still_starts() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = wallet_fixture(&_heavy);
        let _temp = Arc::new(temp);
        let parent = data_dir.join("ElastOS/SystemServices");
        // Another service creates the shared level with `create_dir_all` under umask 002
        // (the signed test Home may already have created it).
        fs::create_dir_all(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o775)).unwrap();
        let wallet_root = parent.join("Wallet");
        prepare_wallet_storage_parent(&wallet_root).unwrap();
        let mode = fs::symlink_metadata(&parent).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o755,
            "group and other write bits are removed and owner rwx is kept"
        );

        #[cfg(target_os = "linux")]
        {
            let registry = provider::ProviderRegistry::new();
            let bridge = crate::test_support::on_provider_runtime(start_wallet_provider(
                &data_dir,
                &registry,
                Duration::from_secs(1),
            ))
            .await
            .unwrap()
            .unwrap();
            let settling = bridge.clone();
            let temp_hold = _temp.clone();
            _heavy.keep_until_released(temp_hold);
            _heavy.on_release(async move {
                settling.shutdown().await.expect("test provider cleanup");
            });
            assert!(registry
                .registration_for_uri("elastos://wallet/status")
                .await
                .is_some());
            bridge.shutdown().await.unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn wallet_linux_admitted_row_answers_and_stays_confined() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = wallet_fixture(&_heavy);
        let temp = Arc::new(temp);
        let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
        let registry = provider::ProviderRegistry::new();
        let bridge = crate::test_support::on_provider_runtime(start_wallet_provider(
            &data_dir,
            &registry,
            Duration::from_secs(1),
        ))
        .await
        .unwrap_or_else(|error| panic!("{error}; {}", wallet_probe_failure(&wallet_root)))
        .unwrap();
        let settling = bridge.clone();
        let temp_hold = temp.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_some());
        let created = registry
            .send_raw("wallet", &serde_json::json!({"op": "create_wallet"}))
            .await
            .unwrap();
        assert_eq!(created["data"]["created"], "a1");
        let listed = registry
            .send_raw("wallet", &serde_json::json!({"op": "list_wallets"}))
            .await
            .unwrap();
        assert_eq!(listed["data"]["accounts"], 1);
        let outside = registry
            .send_raw("wallet", &serde_json::json!({"op": "probe_outside_write"}))
            .await
            .unwrap();
        assert_eq!(outside["data"]["outside_write_refused"], true);

        let pid: libc::pid_t = fs::read_to_string(wallet_root.join("child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        bridge.shutdown().await.unwrap();
        assert_eq!(fs::read(wallet_root.join("shutdown")).unwrap(), b"yes");
        assert!(!Path::new(&format!("/proc/{pid}")).exists());

        let registry = provider::ProviderRegistry::new();
        let bridge = crate::test_support::on_provider_runtime(start_wallet_provider(
            &data_dir,
            &registry,
            Duration::from_secs(1),
        ))
        .await
        .unwrap()
        .unwrap();
        let settling = bridge.clone();
        let temp_hold = temp.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let listed = registry
            .send_raw("wallet", &serde_json::json!({"op": "list_wallets"}))
            .await
            .unwrap();
        assert_eq!(listed["data"]["accounts"], 1);
        bridge.shutdown().await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn wallet_unsuitable_parent_leaves_route_absent() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (_temp, data_dir, _) = wallet_fixture(&_heavy);
        // The signed Home keeps its release under this level, so replacing it
        // with a file is refused when the provider is admitted (the release
        // envelope's parents are checked), before the signed-digest check and
        // before the storage parent is prepared; nothing is created.
        let parent = data_dir.join("ElastOS/SystemServices");
        fs::remove_dir_all(&parent).unwrap();
        fs::write(&parent, b"not a directory").unwrap();
        let registry = provider::ProviderRegistry::new();
        let error = start_wallet_provider(&data_dir, &registry, Duration::from_secs(1))
            .await
            .err()
            .unwrap();
        let message = format!("{error:#}").to_lowercase();
        assert!(
            message.contains("installed release inputs require repair"),
            "{error:#}"
        );
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_none());
        assert!(!data_dir.join("ElastOS/SystemServices/Wallet").exists());
        assert!(!data_dir.join("marker").exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn wallet_registration_failure_reaps_the_confined_child() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (temp, data_dir, _) = wallet_fixture(&_heavy);
        let temp = Arc::new(temp);
        let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
        let registry = provider::ProviderRegistry::new();
        registry
            .register_sub_provider(
                "wallet",
                Arc::new(DocumentsProvider::new(
                    data_dir.clone(),
                    std::sync::Weak::new(),
                )),
            )
            .await
            .unwrap();
        let result = crate::test_support::on_provider_runtime(start_wallet_provider(
            &data_dir,
            &registry,
            Duration::from_secs(1),
        ))
        .await;
        let settling = result.as_ref().ok().and_then(|bridge| bridge.clone());
        _heavy.on_release(async move {
            if let Some(bridge) = settling {
                let _ = bridge.shutdown().await;
            }
            drop(temp);
        });
        let error = result.err().unwrap();
        assert!(
            error.to_string().contains("already registered"),
            "{error}; {}",
            wallet_probe_failure(&wallet_root)
        );
        assert_eq!(fs::read(wallet_root.join("shutdown")).unwrap(), b"yes");
        let pid: libc::pid_t = fs::read_to_string(wallet_root.join("child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    #[cfg(elastos_unsupported_os_check)]
    #[tokio::test]
    async fn wallet_os_refusal_leaves_marker_storage_and_route_absent() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let (_temp, data_dir, _) = wallet_fixture(&_heavy);
        let wallet_root = data_dir.join("ElastOS/SystemServices/Wallet");
        let registry = provider::ProviderRegistry::new();
        let error = start_wallet_provider(&data_dir, &registry, Duration::from_secs(1))
            .await
            .err()
            .unwrap();
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_none());
        assert!(!data_dir.join("marker").exists());
        assert!(!wallet_root.exists());
        assert!(!wallet_root.join("child.pid").exists());
        #[cfg(elastos_unsupported_os_check)]
        assert!(
            error
                .to_string()
                .contains("this operating system has no confinement"),
            "{error}"
        );
    }

    fn media_provider_status() -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "data": {
                "provider": MEDIA_PROVIDER_ID,
                "protocol_version": MEDIA_PROVIDER_PROTOCOL_VERSION,
                "version": "0.7.2-alpha.5",
                "configured": true,
                "tools_available": true,
                "supported_operations": ["status", "prepare"],
            }
        })
    }

    fn setup_model_provider_operator_root(tempdir: &TempDir) -> PathBuf {
        let root = model_provider_root_dir(tempdir.path());
        fs::create_dir_all(&root).unwrap();
        #[cfg(unix)]
        {
            fs::set_permissions(
                tempdir.path().join("providers"),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        }
        root
    }

    fn write_model_provider_operator_config(tempdir: &TempDir, raw: &str) -> PathBuf {
        let root = setup_model_provider_operator_root(tempdir);
        let path = root.join(MODEL_PROVIDER_CONFIG_FILE_NAME);
        fs::write(&path, raw).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    #[cfg(unix)]
    fn write_protected_content_chain_config(tempdir: &TempDir) -> serde_json::Value {
        let protected_content_dir = tempdir.path().join("protected-content");
        fs::create_dir(&protected_content_dir).unwrap();
        fs::set_permissions(&protected_content_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let network = serde_json::json!({
            "id": "esc-mainnet",
            "display_name": "Protected ESC",
            "kind": "evm_json_rpc",
            "chain_id": 20,
            "native_symbol": "ELA",
            "provider": "operator",
            "mainnet": true,
            "explorer_url": null,
            "rpc_url": "https://private-primary.example.invalid",
            "rights_methods": [{
                "id": "has_access_by_content_id",
                "contract": "0x0000000000000000000000000000000000000001",
                "abi": "has_access_by_content_id_address_bytes16",
                "selector": "0x12345678",
                "protected_content_policies": [{
                    "action": "view",
                    "evidence_rpc_urls": [
                        "https://private-rights-a.example.invalid",
                        "https://private-rights-b.example.invalid"
                    ]
                }]
            }],
            "protected_content_creator_mint": {
                "ledger": "0x0000000000000000000000000000000000000022",
                "pay_token": "0x0000000000000000000000000000000000000033",
                "asset_created_emitter": "0x0000000000000000000000000000000000000044",
                "abi": "elacity_mint_v1"
            },
            "protected_content_market": {
                "authority_gateway_contract": "0x00000000000000000000000000000000000000aa",
                "evidence_rpc_urls": [
                    "https://private-market-a.example.invalid",
                    "https://private-market-b.example.invalid"
                ]
            }
        });
        let path = protected_content_dir.join("chain-provider.json");
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema": elastos_server::protected_content_runtime::PROTECTED_CONTENT_CHAIN_PROVIDER_CONFIG_SCHEMA_V1,
                "protected_content_network": network
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        network
    }

    #[cfg(unix)]
    fn write_media_provider_operator_config(
        tempdir: &TempDir,
        mutate: impl FnOnce(&mut serde_json::Value),
    ) -> PathBuf {
        let protected_content_root = tempdir.path().join("protected-content");
        let provider_root = media_provider_root_dir(tempdir.path());
        let tools_root = provider_root.join("tools");
        let staging_root = provider_root.join("staging");
        fs::create_dir_all(&tools_root).unwrap();
        fs::create_dir(&staging_root).unwrap();
        for path in [
            &protected_content_root,
            &provider_root,
            &tools_root,
            &staging_root,
        ] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let ffmpeg_path = tools_root.join("ffmpeg");
        let ffprobe_path = tools_root.join("ffprobe");
        fs::write(&ffmpeg_path, b"ffmpeg-test").unwrap();
        fs::write(&ffprobe_path, b"ffprobe-test").unwrap();
        fs::set_permissions(&ffmpeg_path, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&ffprobe_path, fs::Permissions::from_mode(0o500)).unwrap();
        let ffmpeg_path = fs::canonicalize(ffmpeg_path).unwrap();
        let ffprobe_path = fs::canonicalize(ffprobe_path).unwrap();
        let staging_root = fs::canonicalize(staging_root).unwrap();
        let mut value = serde_json::json!({
            "schema": "elastos.protected-content.media-provider-config/v1",
            "ffmpeg_path": ffmpeg_path,
            "ffprobe_path": ffprobe_path,
            "staging_root": staging_root,
            "output_profile": "browser_fmp4_h264_v1",
            "timeout_ms": 3_600_000u64,
            "max_stdio_bytes": 1usize << 20,
            "max_input_bytes": 1u64 << 30,
            "max_output_part_bytes": 64u64 << 20,
            "max_duration_secs": 1_800u64,
            "max_source_width": 3840,
            "max_source_height": 2160,
            "max_source_fps": 60,
            "max_segment_count": 512,
            "max_total_output_bytes": 2u64 << 30,
        });
        mutate(&mut value);
        let config_path = media_provider_config_path(tempdir.path());
        fs::write(&config_path, serde_json::to_vec(&value).unwrap()).unwrap();
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).unwrap();
        config_path
    }

    #[cfg(unix)]
    fn read_pid(path: &Path) -> libc::pid_t {
        fs::read_to_string(path).unwrap().trim().parse().unwrap()
    }

    #[cfg(unix)]
    fn assert_pid_absent(pid: libc::pid_t) {
        let result = unsafe { libc::kill(pid, 0) };
        let err = std::io::Error::last_os_error();
        assert_eq!(result, -1, "pid {pid} should be absent");
        assert_eq!(
            err.raw_os_error(),
            Some(libc::ESRCH),
            "pid {pid} should be reaped"
        );
    }

    #[cfg(unix)]
    fn create_test_fifo(path: &Path) {
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }

    #[cfg(unix)]
    fn write_initialized_media_provider_script(
        root: &Path,
        name: &str,
        status_response: &serde_json::Value,
    ) -> (PathBuf, PathBuf, PathBuf) {
        let binary = root.join(format!("{name}.sh"));
        let pid_file = root.join(format!("{name}.pid"));
        let request_log = root.join(format!("{name}.requests"));
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  case \"$line\" in\n    *'\"op\":\"init\"'*) printf '%s\\n' '{{\"status\":\"ok\"}}' ;;\n    *'\"op\":\"status\"'*) printf '%s\\n' '{}' ;;\n    *'\"op\":\"shutdown\"'*) printf '%s\\n' '{{\"status\":\"ok\"}}'; exit 0 ;;\n    *) exit 1 ;;\n  esac\ndone\n",
            pid_file.display(),
            request_log.display(),
            status_response,
        );
        crate::test_support::write_from_child(&binary, script, 0o700);
        (binary, pid_file, request_log)
    }

    #[cfg(unix)]
    fn write_blocking_media_status_script(
        root: &Path,
    ) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
        let binary = root.join("media-provider-timeout.sh");
        let pid_file = root.join("media-provider-timeout.pid");
        let request_log = root.join("media-provider-timeout.requests");
        let status_signal = root.join("media-provider-status.signal");
        let status_release = root.join("media-provider-status.release");
        create_test_fifo(&status_signal);
        create_test_fifo(&status_release);
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  case \"$line\" in\n    *'\"op\":\"init\"'*) printf '%s\\n' '{{\"status\":\"ok\"}}' ;;\n    *'\"op\":\"status\"'*) printf x > '{}'; cat '{}' >/dev/null; printf '%s\\n' '{}' ;;\n    *'\"op\":\"shutdown\"'*) printf '%s\\n' '{{\"status\":\"ok\"}}'; exit 0 ;;\n    *) exit 1 ;;\n  esac\ndone\n",
            pid_file.display(),
            request_log.display(),
            status_signal.display(),
            status_release.display(),
            media_provider_status(),
        );
        crate::test_support::write_from_child(&binary, script, 0o700);
        (binary, pid_file, request_log, status_signal, status_release)
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn browser_helper_pipe_closes_with_runtime_provider_shutdown() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        // Give Python, Node and the fence the same path through macOS's /var link.
        let temp_root = std::env::temp_dir().canonicalize().unwrap();
        let temp = Arc::new(tempfile::tempdir_in(temp_root).unwrap());
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts");
        let driver = "browser-helper-parent-lifetime.test.py";
        // A Git archive under HOME has no .git marker for the source-tree
        // check. Keep the driver's relative imports inside the existing grant.
        #[cfg(target_os = "macos")]
        let scripts = {
            let staged = temp.path().join("scripts");
            fs::create_dir(&staged).unwrap();
            for name in [
                driver,
                "browser-vm-engine-supervisor.mjs",
                "browser-vm-control-service.mjs",
            ] {
                fs::copy(scripts.join(name), staged.join(name)).unwrap();
            }
            staged
        };
        let binary = temp.path().join("browser-provider.sh");
        let node = String::from_utf8(
            std::process::Command::new("/usr/bin/which")
                .arg("node")
                .output()
                .expect("which node")
                .stdout,
        )
        .expect("node path is utf-8");
        let node = node.trim();
        assert!(Path::new(node).is_file(), "node is not a file: {node}");
        // PATH can name a symlink. Give the fixture the real executable
        // so the interpreter and the fence both resolve the same file.
        let node = fs::canonicalize(node).expect("resolve node executable");
        #[cfg(not(target_os = "linux"))]
        let node_dir = node.parent().expect("node parent");
        #[cfg(target_os = "linux")]
        let config = {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
            provider::BridgeProviderConfig {
                extra: serde_json::json!({
                    "adapters": [{"supervisor": {"control_socket_path": temp.path().join("control.sock")}}]
                }),
                ..Default::default()
            }
        };
        #[cfg(not(target_os = "linux"))]
        let config = Default::default();
        // Pass the exact executable named in the Linux plan. A second PATH
        // lookup can select a different system Node. This stdlib-only driver
        // also needs its own traceback, without distro site exception hooks.
        #[cfg(target_os = "linux")]
        let launcher = format!(
            "#!/bin/sh\nexec /usr/bin/python3 -S '{scripts}/{driver}' --provider '{temp}' '{node}'\n# {scripts}\n",
            scripts = scripts.display(),
            temp = temp.path().display(),
            node = node.display(),
        );
        #[cfg(not(target_os = "linux"))]
        let launcher = format!(
            "\
#!/bin/sh
PATH=\"/bin:/usr/bin:{dir}\"
export PATH
workdir='{temp}'
exec /usr/bin/python3 '{scripts}/{driver}' --provider \"$workdir\"
# {node}
# {scripts}
",
            dir = node_dir.display(),
            temp = temp.path().display(),
            node = node.display(),
            scripts = scripts.display(),
        );
        crate::test_support::write_from_child(&binary, launcher, 0o700);
        #[cfg(target_os = "linux")]
        let spawn = provider::ProviderBridge::spawn_browser_engine_for_test;
        #[cfg(not(target_os = "linux"))]
        let spawn = provider::ProviderBridge::spawn_browser_engine;
        let bridge = Arc::new(
            crate::test_support::on_provider_runtime(spawn(
                &crate::test_support::fixture_executable(&binary),
                config,
            ))
            .await
            .unwrap(),
        );
        let settling = bridge.clone();
        let temp_hold = temp.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let ready: serde_json::Value =
            serde_json::from_slice(&fs::read(temp.path().join("ready.json")).unwrap()).unwrap();
        let pid = ready["helper"].as_u64().unwrap() as libc::pid_t;
        bridge.shutdown().await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let gone = unsafe { libc::kill(pid, 0) } != 0;
        if !gone {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        assert!(gone, "Browser helper outlived Runtime provider shutdown");
        assert!(temp.path().join("clean-stop").exists());
        #[cfg(target_os = "linux")]
        assert!(!temp.path().join("control.sock").exists());
    }

    #[tokio::test]
    async fn browser_engine_startup_registers_only_exact_identity_and_version() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) = test_provider_bridge(
            provider_status(BROWSER_ENGINE_PROVIDER_ID, BROWSER_ENGINE_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        start_browser_engine_provider(&registry, bridge, Duration::from_secs(1))
            .await
            .unwrap();

        let registration = registry
            .registration_for_uri("elastos://browser-engine/status")
            .await
            .unwrap();
        assert_eq!(registration.route, "browser-engine");
        assert_eq!(registration.provider, "capsule-provider");
        provider.abort();
    }

    #[tokio::test]
    async fn browser_engine_startup_reaps_old_or_mixed_version_before_launch() {
        for status in [
            provider_status(BROWSER_ENGINE_PROVIDER_ID, "1.0"),
            provider_status(BROWSER_ENGINE_PROVIDER_ID, "2.0"),
            provider_status(BROWSER_ENGINE_PROVIDER_ID, "2.2"),
            provider_status("other-provider", BROWSER_ENGINE_PROTOCOL_VERSION),
        ] {
            let registry = provider::ProviderRegistry::new();
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            let error = start_browser_engine_provider(&registry, bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(error.to_string().contains("unsupported"));
            assert!(registry
                .registration_for_uri("elastos://browser-engine/launch")
                .await
                .is_none());
            let requests = provider.await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0]["op"], "status");
            assert_eq!(requests[1]["op"], "shutdown");
            assert!(!requests.iter().any(|request| request["op"] == "launch"));
        }
    }

    #[tokio::test]
    async fn browser_engine_startup_reaps_failed_or_malformed_status() {
        for status in [
            serde_json::json!({"status": "error"}),
            serde_json::json!({"status": "ok", "data": []}),
            serde_json::json!({
                "status": "ok",
                "data": {
                    "provider": BROWSER_ENGINE_PROVIDER_ID,
                }
            }),
        ] {
            let registry = provider::ProviderRegistry::new();
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            start_browser_engine_provider(&registry, bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(registry
                .registration_for_uri("elastos://browser-engine/status")
                .await
                .is_none());
            let requests = provider.await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0]["op"], "status");
            assert_eq!(requests[1]["op"], "shutdown");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn browser_engine_status_probe_completes_within_its_bound() {
        let (bridge, provider) = test_provider_bridge(
            provider_status(BROWSER_ENGINE_PROVIDER_ID, BROWSER_ENGINE_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let started = tokio::time::Instant::now();
        let error = request_browser_engine_provider_status(&bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert_eq!(started.elapsed(), Duration::from_millis(5));
        provider.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn browser_engine_startup_reaps_provider_that_does_not_answer_in_time() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) = test_provider_bridge(
            provider_status(BROWSER_ENGINE_PROVIDER_ID, BROWSER_ENGINE_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let error = start_browser_engine_provider(&registry, bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert!(registry
            .registration_for_uri("elastos://browser-engine/status")
            .await
            .is_none());
        let requests = provider.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
    }

    #[tokio::test]
    async fn browser_engine_startup_reaps_provider_when_registration_fails() {
        let registry = provider::ProviderRegistry::new();
        let (first_bridge, first_provider) = test_provider_bridge(
            provider_status(BROWSER_ENGINE_PROVIDER_ID, BROWSER_ENGINE_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        start_browser_engine_provider(&registry, first_bridge, Duration::from_secs(1))
            .await
            .unwrap();

        let (second_bridge, second_provider) = test_provider_bridge(
            provider_status(BROWSER_ENGINE_PROVIDER_ID, BROWSER_ENGINE_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        let error = start_browser_engine_provider(&registry, second_bridge, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("failed to register"));

        let requests = second_provider.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
        first_provider.abort();
    }

    #[tokio::test]
    async fn wallet_provider_v2_status_rejects_identity_or_version_mismatch() {
        for status in [
            provider_status("wallet-provider", "2.0"),
            provider_status("wallet-provider", "2.1"),
            provider_status("wallet-provider", "2.2"),
            provider_status("wallet-provider", "1.0"),
            provider_status("other-provider", WALLET_PROTOCOL_VERSION),
        ] {
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            let error = check_wallet_provider_v2_status(&bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(error.to_string().contains("unsupported"));
            provider.abort();
        }
    }

    #[tokio::test]
    async fn wallet_provider_v2_status_rejects_failed_or_malformed_data() {
        for status in [
            serde_json::json!({"status": "error"}),
            serde_json::json!({"status": "ok", "data": []}),
        ] {
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            check_wallet_provider_v2_status(&bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            provider.abort();
        }
    }

    #[tokio::test]
    async fn wallet_provider_v2_status_failure_reaps_the_provider() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) =
            test_provider_bridge(provider_status("wallet-provider", "1.0"), Duration::ZERO);
        let wallet_provider: Arc<dyn provider::Provider> = Arc::new(
            provider::CapsuleProvider::with_scheme(Arc::clone(&bridge), "wallet"),
        );

        let error = check_and_register_wallet_provider_v2(
            std::path::Path::new("."),
            &registry,
            bridge,
            wallet_provider,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("unsupported"), "{error}");
        assert!(registry
            .registration_for_uri("elastos://wallet/status")
            .await
            .is_none());
        let requests = provider.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
    }

    #[tokio::test(start_paused = true)]
    async fn wallet_provider_v2_status_probe_completes_within_its_bound() {
        let (bridge, provider) = test_provider_bridge(
            provider_status("wallet-provider", WALLET_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let started = tokio::time::Instant::now();
        let error = request_wallet_provider_v2_status(&bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert_eq!(started.elapsed(), Duration::from_millis(5));
        provider.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn wallet_provider_v2_status_probe_times_out_without_an_answer() {
        let (bridge, provider) = test_provider_bridge(
            provider_status("wallet-provider", WALLET_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let error = check_wallet_provider_v2_status(&bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        provider.abort();
    }

    #[tokio::test]
    async fn model_provider_startup_registers_only_exact_identity_and_version() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) = test_provider_bridge(
            provider_status(MODEL_PROVIDER_ID, MODEL_PROVIDER_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        start_model_provider(&registry, bridge, Duration::from_secs(1))
            .await
            .unwrap();

        let registration = registry
            .registration_for_uri("elastos://model/offers")
            .await
            .unwrap();
        assert_eq!(registration.route, "model");
        assert_eq!(registration.provider, "capsule-provider");
        provider.abort();
    }

    #[tokio::test]
    async fn model_provider_startup_reaps_identity_or_version_mismatch() {
        for status in [
            provider_status(MODEL_PROVIDER_ID, "1.0"),
            provider_status(MODEL_PROVIDER_ID, "2.0"),
            provider_status("other-provider", MODEL_PROVIDER_PROTOCOL_VERSION),
        ] {
            let registry = provider::ProviderRegistry::new();
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            let error = start_model_provider(&registry, bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(error.to_string().contains("unsupported"));
            assert!(registry
                .registration_for_uri("elastos://model/offers")
                .await
                .is_none());
            let requests = provider.await.unwrap();
            assert_eq!(requests[0]["op"], "status");
            assert_eq!(requests[1]["op"], "shutdown");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn r30_partial_admission_projection_failure_settles_bridge_and_ownership() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("providers"),
            b"projection write obstruction",
        )
        .unwrap();
        let registry = provider::ProviderRegistry::new();
        registry
            .set_local_model_sockets(
                std::collections::BTreeMap::from([("accepted".into(), "/engine.sock".into())]),
                vec![],
            )
            .await;
        registry
            .set_hosted_model_socket("/hosted.sock".into())
            .await;
        let (bridge, process) =
            test_provider_bridge(serde_json::json!({"status":"ok"}), Duration::ZERO);
        let result = settle_model_startup(&bridge, &registry, async {
            api::publish_model_offer_projection(
                home.path(),
                &[serde_json::json!({"id":"accepted"})],
            )?;
            panic!("provider startup reached after projection write failure");
        })
        .await;
        // Home consumes this provider-local error and continues its setup.
        assert!(result.is_err());
        drop(bridge);
        let requests = tokio::time::timeout(Duration::from_secs(2), process)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["op"], "shutdown");
        let mut config = provider::BridgeProviderConfig {
            extra: serde_json::json!({"offers":[{"id":"accepted", "adapter":{"kind":"local_llama_cpp_text"}}]}),
            ..Default::default()
        };
        let original = config.extra.clone();
        registry
            .apply_local_model_sockets(&mut config)
            .await
            .unwrap();
        assert_eq!(
            config.extra, original,
            "failed startup retained socket ownership"
        );
        // A replacement pool must not expose the failed launch's path.
        registry
            .set_local_model_sockets(Default::default(), vec!["spare".into()])
            .await;
        registry
            .apply_local_model_sockets(&mut config)
            .await
            .unwrap();
        assert!(config.extra.get("runtime_hosted_socket").is_none());
        assert!(registry
            .registration_for_uri("elastos://model/offers")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn model_provider_startup_reaps_failed_or_malformed_status() {
        for status in [
            serde_json::json!({"status": "error"}),
            serde_json::json!({"status": "ok", "data": []}),
            serde_json::json!({
                "status": "ok",
                "data": {
                    "provider": MODEL_PROVIDER_ID,
                }
            }),
        ] {
            let registry = provider::ProviderRegistry::new();
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);
            start_model_provider(&registry, bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(registry
                .registration_for_uri("elastos://model/offers")
                .await
                .is_none());
            let requests = provider.await.unwrap();
            assert_eq!(requests[0]["op"], "status");
            assert_eq!(requests[1]["op"], "shutdown");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn model_provider_status_probe_completes_within_its_bound() {
        let (bridge, provider) = test_provider_bridge(
            provider_status(MODEL_PROVIDER_ID, MODEL_PROVIDER_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let started = tokio::time::Instant::now();
        let error = request_model_provider_status(&bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert_eq!(started.elapsed(), Duration::from_millis(5));
        provider.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn model_provider_startup_reaps_provider_that_does_not_answer_in_time() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) = test_provider_bridge(
            provider_status(MODEL_PROVIDER_ID, MODEL_PROVIDER_PROTOCOL_VERSION),
            Duration::from_millis(20),
        );
        let error = start_model_provider(&registry, bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert!(registry
            .registration_for_uri("elastos://model/offers")
            .await
            .is_none());
        let requests = provider.await.unwrap();
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
    }

    #[tokio::test]
    async fn model_provider_startup_reaps_provider_when_registration_fails() {
        let registry = provider::ProviderRegistry::new();
        let (first_bridge, first_provider) = test_provider_bridge(
            provider_status(MODEL_PROVIDER_ID, MODEL_PROVIDER_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        start_model_provider(&registry, first_bridge, Duration::from_secs(1))
            .await
            .unwrap();

        let (second_bridge, second_provider) = test_provider_bridge(
            provider_status(MODEL_PROVIDER_ID, MODEL_PROVIDER_PROTOCOL_VERSION),
            Duration::ZERO,
        );
        let error = start_model_provider(&registry, second_bridge, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("failed to register"));

        let requests = second_provider.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
        first_provider.abort();
    }

    #[tokio::test]
    async fn media_provider_startup_accepts_another_release_and_registers_only_the_runtime_media_route(
    ) {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) = test_provider_bridge(media_provider_status(), Duration::ZERO);

        start_media_provider(&registry, bridge, Duration::from_secs(1))
            .await
            .unwrap();

        assert!(registry
            .registration_for_uri("elastos://media/status")
            .await
            .is_none());
        assert!(
            registry
                .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                .await
        );
        provider.abort();
    }

    #[tokio::test]
    async fn media_provider_startup_reaps_mismatched_or_unconfigured_processes() {
        let mut cases = Vec::new();
        let mut wrong_identity = media_provider_status();
        wrong_identity["data"]["provider"] = serde_json::json!("other-provider");
        cases.push(wrong_identity);
        let mut wrong_protocol = media_provider_status();
        wrong_protocol["data"]["protocol_version"] = serde_json::json!("old");
        cases.push(wrong_protocol);
        let mut wrong_version = media_provider_status();
        wrong_version["data"]["version"] = serde_json::json!("old");
        cases.push(wrong_version);
        let mut unconfigured = media_provider_status();
        unconfigured["data"]["configured"] = serde_json::json!(false);
        cases.push(unconfigured);
        let mut wrong_operations = media_provider_status();
        wrong_operations["data"]["supported_operations"] =
            serde_json::json!(["status", "prepare", "publish"]);
        cases.push(wrong_operations);
        let mut reordered_operations = media_provider_status();
        reordered_operations["data"]["supported_operations"] =
            serde_json::json!(["prepare", "status"]);
        cases.push(reordered_operations);
        let mut missing_operations = media_provider_status();
        missing_operations["data"]["supported_operations"] = serde_json::json!(["status"]);
        cases.push(missing_operations);
        let mut extra_data = media_provider_status();
        extra_data["data"]["route"] = serde_json::json!("private");
        cases.push(extra_data);
        let mut extra_top = media_provider_status();
        extra_top["route"] = serde_json::json!("private");
        cases.push(extra_top);
        cases.push(serde_json::json!({"status": "ok"}));
        cases.push(serde_json::json!({"status": "error", "data": {}}));

        for status in cases {
            let registry = provider::ProviderRegistry::new();
            let (bridge, provider) = test_provider_bridge(status, Duration::ZERO);

            start_media_provider(&registry, bridge, Duration::from_secs(1))
                .await
                .unwrap_err();

            assert!(registry
                .registration_for_uri("elastos://media/status")
                .await
                .is_none());
            assert!(
                !registry
                    .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                    .await
            );
            let requests = provider.await.unwrap();
            assert_eq!(requests[0]["op"], "status");
            assert_eq!(requests[1]["op"], "shutdown");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn media_provider_status_and_failed_startup_are_bounded_and_settled() {
        let registry = provider::ProviderRegistry::new();
        let (bridge, provider) =
            test_provider_bridge(media_provider_status(), Duration::from_millis(20));
        let started = tokio::time::Instant::now();

        let error = start_media_provider(&registry, bridge, Duration::from_millis(5))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("timed out"));
        assert_eq!(started.elapsed(), Duration::from_millis(20));
        assert!(registry
            .registration_for_uri("elastos://media/status")
            .await
            .is_none());
        assert!(
            !registry
                .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                .await
        );
        let requests = provider.await.unwrap();
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
    }

    #[tokio::test]
    async fn media_provider_duplicate_registration_reaps_the_rejected_process() {
        let registry = provider::ProviderRegistry::new();
        let (first_bridge, first_provider) =
            test_provider_bridge(media_provider_status(), Duration::ZERO);
        start_media_provider(&registry, first_bridge, Duration::from_secs(1))
            .await
            .unwrap();
        let (second_bridge, second_provider) =
            test_provider_bridge(media_provider_status(), Duration::ZERO);

        let error = start_media_provider(&registry, second_bridge, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("failed to register"));
        assert!(
            registry
                .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                .await
        );
        let requests = second_provider.await.unwrap();
        assert_eq!(requests[0]["op"], "status");
        assert_eq!(requests[1]["op"], "shutdown");
        first_provider.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn media_provider_startup_reaps_real_child_after_status_rejection() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let tempdir = Arc::new(TempDir::new().unwrap());
        let registry = provider::ProviderRegistry::new();
        let mut status = media_provider_status();
        status["data"]["provider"] = serde_json::json!("wrong-provider");
        let (script_path, pid_path, request_log) = write_initialized_media_provider_script(
            tempdir.path(),
            "media-provider-rejected",
            &status,
        );
        let bridge = Arc::new(
            crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_stdio(
                &crate::test_support::fixture_executable(&script_path),
                Default::default(),
            ))
            .await
            .unwrap(),
        );
        let settling = bridge.clone();
        let temp_hold = tempdir.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });

        let error = start_media_provider(&registry, bridge, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("unsupported provider identity"));
        assert!(
            !registry
                .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                .await
        );
        let pid = read_pid(&pid_path);
        assert_pid_absent(pid);
        let requests = fs::read_to_string(request_log).unwrap();
        assert!(requests.contains(r#""op":"status""#));
        assert!(requests.contains(r#""op":"shutdown""#));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn media_provider_duplicate_registration_reaps_real_rejected_child() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let tempdir = Arc::new(TempDir::new().unwrap());
        let registry = provider::ProviderRegistry::new();
        let first_root = tempdir.path().join("first");
        let second_root = tempdir.path().join("second");
        fs::create_dir_all(&first_root).unwrap();
        fs::create_dir_all(&second_root).unwrap();
        let (first_binary, first_pid_path, _) = write_initialized_media_provider_script(
            &first_root,
            "media-provider",
            &media_provider_status(),
        );
        let (second_binary, second_pid_path, second_log) = write_initialized_media_provider_script(
            &second_root,
            "media-provider",
            &media_provider_status(),
        );
        let first_bridge = Arc::new(
            crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_stdio(
                &crate::test_support::fixture_executable(&first_binary),
                Default::default(),
            ))
            .await
            .unwrap(),
        );
        let settling = first_bridge.clone();
        let temp_hold = tempdir.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        start_media_provider(&registry, first_bridge, Duration::from_secs(1))
            .await
            .unwrap();
        let first_pid = read_pid(&first_pid_path);

        let second_bridge = Arc::new(
            crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_stdio(
                &crate::test_support::fixture_executable(&second_binary),
                Default::default(),
            ))
            .await
            .unwrap(),
        );
        let settling = second_bridge.clone();
        let temp_hold = tempdir.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let error = start_media_provider(&registry, second_bridge, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("failed to register"));
        assert_pid_absent(read_pid(&second_pid_path));
        let requests = fs::read_to_string(second_log).unwrap();
        assert!(requests.contains(r#""op":"status""#));
        assert!(requests.contains(r#""op":"shutdown""#));
        registry
            .unregister_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
            .await
            .unwrap();
        assert_pid_absent(first_pid);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn media_provider_status_timeout_sends_shutdown_and_reaps_real_child() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let tempdir = Arc::new(TempDir::new().unwrap());
        let registry = Arc::new(provider::ProviderRegistry::new());
        let (binary, pid_path, request_log, status_signal, status_release) =
            write_blocking_media_status_script(tempdir.path());
        let bridge = Arc::new(
            crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_stdio(
                &crate::test_support::fixture_executable(&binary),
                Default::default(),
            ))
            .await
            .unwrap(),
        );
        let settling = bridge.clone();
        let temp_hold = tempdir.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let task_registry = registry.clone();
        let registration = tokio::spawn(async move {
            start_media_provider(&task_registry, bridge, Duration::from_secs(5)).await
        });

        let mut signal = tokio::fs::OpenOptions::new()
            .read(true)
            .open(&status_signal)
            .await
            .unwrap();
        let mut marker = [0u8; 1];
        signal.read_exact(&mut marker).await.unwrap();
        assert_eq!(marker, [b'x']);
        tokio::time::pause();
        let release_status = tokio::spawn(async move {
            let release = tokio::time::timeout(
                Duration::from_secs(5) + Duration::from_millis(1),
                std::future::pending::<()>(),
            )
            .await;
            assert!(release.is_err());
            let mut release = tokio::fs::OpenOptions::new()
                .write(true)
                .open(&status_release)
                .await
                .unwrap();
            release.write_all(b"x").await.unwrap();
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(5) + Duration::from_millis(1)).await;
        tokio::time::resume();
        release_status.await.unwrap();

        let error = registration.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("status request timed out"));
        assert_pid_absent(read_pid(&pid_path));
        let requests = fs::read_to_string(request_log).unwrap();
        assert!(requests.contains(r#""op":"status""#));
        assert!(requests.contains(r#""op":"shutdown""#));
        assert!(
            !registry
                .has_ready_runtime_provider_target(MEDIA_PROVIDER_ROUTE)
                .await
        );
    }

    #[cfg(unix)]
    #[test]
    fn media_provider_config_is_private_bounded_and_path_fixed() {
        let absent = TempDir::new().unwrap();
        assert!(media_provider_bridge_config(absent.path())
            .unwrap()
            .is_none());

        let valid = TempDir::new().unwrap();
        let path = write_media_provider_operator_config(&valid, |_| {});
        let original = fs::read(&path).unwrap();
        let config = media_provider_bridge_config(valid.path()).unwrap().unwrap();
        assert_eq!(config.extra["provider_id"], MEDIA_PROVIDER_ID);
        let expected_staging =
            fs::canonicalize(media_provider_root_dir(valid.path()).join("staging")).unwrap();
        assert_eq!(
            config.extra["staging_root"].as_str(),
            expected_staging.to_str()
        );
        assert_eq!(fs::read(&path).unwrap(), original);

        let invalid_cases: [fn(&mut serde_json::Value); 3] = [
            |value: &mut serde_json::Value| value["timeout_ms"] = serde_json::json!(3_600_001u64),
            |value: &mut serde_json::Value| {
                value["max_input_bytes"] = serde_json::json!((1u64 << 30) + 1)
            },
            |value: &mut serde_json::Value| {
                value["staging_root"] = serde_json::json!("/private/tmp/escaped")
            },
        ];
        for mutate in invalid_cases {
            let tempdir = TempDir::new().unwrap();
            write_media_provider_operator_config(&tempdir, mutate);
            assert!(media_provider_bridge_config(tempdir.path()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn media_provider_config_rejects_links_and_redacts_private_values() {
        let tempdir = TempDir::new().unwrap();
        let config_path = write_media_provider_operator_config(&tempdir, |value| {
            value["secret"] = serde_json::json!("super-secret-private-path")
        });
        let error = media_provider_bridge_config(tempdir.path()).unwrap_err();
        assert!(!error.to_string().contains("super-secret-private-path"));
        fs::remove_file(&config_path).unwrap();

        let target = tempdir.path().join("linked-config");
        fs::write(&target, b"{}").unwrap();
        std::os::unix::fs::symlink(&target, &config_path).unwrap();
        assert!(media_provider_bridge_config(tempdir.path()).is_err());
    }

    #[test]
    fn model_provider_bridge_config_uses_empty_offers_when_config_is_absent() {
        let tempdir = TempDir::new().unwrap();

        let config = model_provider_bridge_config(tempdir.path()).unwrap();

        let canonical_root = tempdir.path().canonicalize().unwrap();
        assert_eq!(config.base_path, canonical_root.to_string_lossy());
        assert_eq!(config.extra["provider_id"], MODEL_PROVIDER_ID);
        assert_eq!(
            config.extra["journal_dir"],
            model_provider_journal_dir(&canonical_root)
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(config.extra["offers"], serde_json::json!([]));
        assert!(!model_provider_config_path(tempdir.path()).exists());
    }

    #[test]
    fn the_log_says_why_the_model_provider_did_not_start() {
        use provider::bridge::BridgeError;
        let full = std::io::Error::other("no space");
        for (error, why) in [
            (BridgeError::Timeout, "provider request timed out"),
            (
                BridgeError::ProcessExited,
                "provider process exited unexpectedly",
            ),
            (
                BridgeError::Spawn(full),
                "failed to spawn provider: no space",
            ),
            (BridgeError::InitFailed("no offers".into()), "no offers"),
        ] {
            assert_eq!(why_no_model_provider(&error), why);
        }
        let private = serde_json::from_str::<u64>("\"private-key\"").unwrap_err();
        assert!(private.to_string().contains("private-key"));
        let answer = BridgeError::Provider {
            code: "invalid".into(),
            message: "private-key".into(),
        };
        for error in [BridgeError::Serde(private), answer] {
            assert!(!why_no_model_provider(&error).contains("private-key"));
        }
    }

    #[tokio::test]
    async fn model_provider_startup_config_keeps_operator_offers_without_admission() {
        let tempdir = TempDir::new().unwrap();
        let raw = r#"{"offers":[{"id":"operator-owned","enabled":false}]}"#;
        let path = write_model_provider_operator_config(&tempdir, raw);
        let mut expected = model_provider_bridge_config(tempdir.path()).unwrap();
        expected.extra["runtime_engine_receipts"] = serde_json::json!({});
        let registry = provider::ProviderRegistry::new();
        let (actual, worker) = model_provider_startup_config(tempdir.path(), &registry)
            .await
            .unwrap();
        assert!(worker.is_none());
        assert_eq!(
            serde_json::to_value(&actual).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
        assert!(!tempdir.path().join("model-preparation").exists());
        assert!(!model_provider_journal_dir(tempdir.path()).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn model_provider_startup_config_resolves_root_alias_to_same_init_identity() {
        let tempdir = TempDir::new().unwrap();
        let raw = r#"{"offers":[{"id":"operator-owned","enabled":false}]}"#;
        let operator_path = write_model_provider_operator_config(&tempdir, raw);
        let links = TempDir::new().unwrap();
        let alias = links.path().join("runtime-root");
        std::os::unix::fs::symlink(tempdir.path(), &alias).unwrap();
        let registry = provider::ProviderRegistry::new();
        let initial = model_provider_bridge_config(&alias).unwrap();
        let (refreshed, worker) = model_provider_startup_config(&alias, &registry)
            .await
            .unwrap();
        assert!(worker.is_none());
        let canonical =
            model_provider_bridge_config(&tempdir.path().canonicalize().unwrap()).unwrap();
        let mut startup_expected = canonical.clone();
        startup_expected.extra["runtime_engine_receipts"] = serde_json::json!({});
        assert_eq!(
            serde_json::to_value(initial).unwrap(),
            serde_json::to_value(&canonical).unwrap()
        );
        assert_eq!(
            serde_json::to_value(refreshed).unwrap(),
            serde_json::to_value(startup_expected).unwrap()
        );
        assert_eq!(fs::read_to_string(operator_path).unwrap(), raw);
        assert!(!model_provider_journal_dir(tempdir.path()).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn model_provider_startup_config_consumes_inventory_validation() {
        let tempdir = TempDir::new().unwrap();
        assert!(model_provider_bridge_config(tempdir.path()).is_ok());
        let inventory = tempdir.path().join("model-preparation");
        fs::create_dir(&inventory).unwrap();
        fs::set_permissions(&inventory, fs::Permissions::from_mode(0o700)).unwrap();
        // An existing incomplete inventory is not the absent-inventory case.
        let registry = provider::ProviderRegistry::new();
        assert!(model_provider_startup_config(tempdir.path(), &registry)
            .await
            .is_err());
        assert!(!inventory.join("lock").exists());
        assert!(!model_provider_journal_dir(tempdir.path()).exists());
    }

    fn plant_device_key(data_dir: &std::path::Path, device_key: &[u8; 32]) {
        let identity = data_dir.join("identity");
        fs::create_dir_all(&identity).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o700)).unwrap();
        let path = identity.join("device.key");
        fs::write(&path, device_key).unwrap();
        // IdentityFiles refuses a device key other people can read.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn assert_init_omits_device_key(config: provider::BridgeProviderConfig, device_key: &[u8; 32]) {
        let device_key_hex = hex::encode(device_key);
        assert_eq!(device_key_hex.len(), 64);
        assert!(config.encryption_key.is_empty());
        let init =
            serde_json::to_value(provider::bridge::ProviderRequest::Init { config }).unwrap();
        assert_eq!(init["op"], "init");
        assert_eq!(init["config"]["encryption_key"], "");
        let serialized = serde_json::to_string(&init).unwrap();
        assert!(
            !serialized.contains(&device_key_hex),
            "init JSON contains the device private key: {serialized}"
        );
    }

    #[test]
    fn wallet_provider_config_omits_device_key() {
        let device_key = [0x5a; 32];
        let temp = TempDir::new().unwrap();
        plant_device_key(temp.path(), &device_key);
        assert_eq!(
            fs::read(temp.path().join("identity/device.key")).unwrap(),
            device_key
        );
        let source = include_str!("server_infra.rs");
        let body = source
            .split_once("\nasync fn start_wallet_provider(")
            .unwrap()
            .1
            .split_once("\nasync fn request_model_provider_status(")
            .unwrap()
            .0;
        assert!(body.contains("wallet_provider_bridge_config("));
        assert!(!body.contains("device_key"));
        assert!(!body.contains("encryption_key"));
        assert_init_omits_device_key(wallet_provider_bridge_config(temp.path()), &device_key);
    }

    #[test]
    fn object_provider_config_omits_device_key() {
        let device_key = [0x5a; 32];
        let temp = TempDir::new().unwrap();
        plant_device_key(temp.path(), &device_key);
        assert_eq!(
            fs::read(temp.path().join("identity/device.key")).unwrap(),
            device_key
        );
        let source = include_str!("server_infra.rs");
        let region = source
            .split_once("resolve_verified_native_provider_binary(\"object-provider\")")
            .unwrap()
            .1
            .split_once("resolve_verified_native_provider_binary(\"webspace-provider\")")
            .unwrap()
            .0;
        assert!(region.contains("object_provider_bridge_config("));
        assert!(!region.contains("device_key_hex"));
        assert!(!region.contains("encryption_key:"));
        let own = elastos_identity::derive_did(&device_key).1;
        let config = object_provider_bridge_config(temp.path(), &own).unwrap();
        let did = config.extra["runtime_did"].as_str().unwrap();
        assert!(did.starts_with("did:key:z"), "{did}");
        assert_init_omits_device_key(config, &device_key);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn object_helper_spawn_refuses_a_missing_public_runtime_did() {
        use sha2::Digest as _;
        let temp = TempDir::new().unwrap();
        let binary = temp.path().join("object-provider");
        fs::write(&binary, b"not-run").unwrap();
        let digest = hex::encode(sha2::Sha256::digest(b"not-run"));
        let checked =
            provider::CheckedExecutable::pinned(&binary, &format!("sha256:{digest}")).unwrap();
        let started = spawn_allow_listed_provider(
            "object-provider",
            &checked,
            temp.path(),
            provider::BridgeProviderConfig::default(),
        )
        .await;
        let Err(err) = started else {
            panic!("a missing public runtime DID must refuse the spawn");
        };
        assert!(matches!(
            err,
            provider::bridge::BridgeError::NoPublicRuntimeDid
        ));
        assert_eq!(
            err.to_string(),
            "object helper spawn refused: no public runtime DID"
        );
    }

    fn assert_current_marker(root: &std::path::Path, device_key: &[u8; 32]) {
        let file_key = expected_localhost_file_key(device_key);
        let bytes = fs::read(root.join("identity/localhost-file-key-v1")).unwrap();
        assert_eq!(
            bytes,
            crate::localhost_file_migration::localhost_marker_record(&file_key)
        );
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(&hex::encode(file_key)), "{text}");
    }

    fn expected_localhost_file_key(device_key: &[u8; 32]) -> [u8; 32] {
        let hk = hkdf::Hkdf::<sha2::Sha256>::new(None, device_key);
        let mut okm = [0u8; 32];
        hk.expand(b"elastos-localhost-file-v1", &mut okm).unwrap();
        okm
    }

    fn assert_no_localhost_rewrite_temps(dir: &std::path::Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let text = name.to_string_lossy();
            assert!(
                !text.contains("elastos-localhost-file-key-v1.tmp"),
                "rewrite temp left behind: {text}"
            );
            if entry.file_type().unwrap().is_dir() {
                assert_no_localhost_rewrite_temps(&entry.path());
            }
        }
    }

    #[test]
    fn an_all_zero_device_key_is_refused_by_name() {
        let err = localhost_file_key(&[0u8; 32]).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("identity/device.key"), "{text}");
        assert!(text.contains("all zero"), "{text}");
        assert!(localhost_file_key(&[1u8; 32]).is_ok());

        let planted_key = [0x91u8; 32];
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("Users/zero.bin");
        let planted = plant_device_envelope(&path, &planted_key, b"kept");
        let err = localhost_provider_bridge_config(temp.path(), &[0u8; 32]).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("identity/device.key"), "{text}");
        assert!(text.contains("all zero"), "{text}");
        assert_eq!(fs::read(&path).unwrap(), planted);
        assert!(!temp.path().join("identity/localhost-file-key-v1").exists());
    }

    #[test]
    fn localhost_provider_config_omits_device_key() {
        let device_key = [0x5a; 32];
        let other_key = [0x5b; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let other_file_key = expected_localhost_file_key(&other_key);
        assert_ne!(file_key, device_key);
        assert_ne!(other_file_key, other_key);
        assert_ne!(file_key, other_file_key);
        assert_eq!(localhost_file_key(&device_key).unwrap(), file_key);
        assert_eq!(localhost_file_key(&other_key).unwrap(), other_file_key);
        let temp = TempDir::new().unwrap();
        plant_device_key(temp.path(), &device_key);
        let device_key_bytes = fs::read(temp.path().join("identity/device.key")).unwrap();
        assert_eq!(device_key_bytes, device_key);

        let config = localhost_provider_bridge_config(temp.path(), &device_key).unwrap();

        assert_eq!(
            fs::read(temp.path().join("identity/device.key")).unwrap(),
            device_key
        );
        assert_eq!(config.encryption_key, hex::encode(file_key));
        assert_ne!(config.encryption_key, hex::encode(device_key));
        assert_eq!(config.extra["file_key"], serde_json::json!(true));
        let init =
            serde_json::to_value(provider::bridge::ProviderRequest::Init { config }).unwrap();
        assert_eq!(init["op"], "init");
        assert_eq!(init["config"]["encryption_key"], hex::encode(file_key));
        assert_eq!(init["config"]["extra"]["file_key"], true);
        let serialized = serde_json::to_string(&init).unwrap();
        assert!(
            !serialized.contains(&hex::encode(device_key)),
            "init JSON contains the device private key: {serialized}"
        );
        assert_eq!(
            hex::encode(file_key),
            "1c07c28ca30027630df2bd6a9a472abd747127757c2c6a793cdca2eefbd14e15"
        );
        let marker = fs::read(temp.path().join("identity/localhost-file-key-v1")).unwrap();
        let marker_text = String::from_utf8(marker).unwrap();
        assert!(marker_text.starts_with("elastos-localhost-file-v1 1 "));
        assert!(marker_text
            .contains("60b7efb43e2d46bc312c9d9e9eae6ad4164d6b0ea67a13d53e7e025bba8d707d"));
        assert!(!marker_text.contains(&hex::encode(file_key)));
        assert!(!marker_text.contains(&hex::encode(device_key)));
    }

    #[test]
    fn migrated_localhost_envelope_roundtrip() {
        let device_key = [0x11; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let plaintext = b"local-app secret";
        let original = localhost_provider::encrypt_bytes(&device_key, plaintext).unwrap();
        for dir in [
            "AppCapsules",
            "ElastOS/SystemServices",
            "Local",
            "Users/person",
            "UsersAI",
        ] {
            let folder = root.join(dir);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("note.bin"), &original).unwrap();
        }
        fs::write(root.join("Users/readme.txt"), b"plain").unwrap();
        fs::write(root.join("Users/meta.json"), br#"{"version":1}"#).unwrap();
        fs::create_dir_all(root.join("identity")).unwrap();
        fs::write(root.join("identity/credentials.json"), &original).unwrap();
        fs::create_dir_all(root.join("did")).unwrap();
        fs::write(root.join("did/nickname.enc"), &original).unwrap();
        fs::create_dir_all(root.join("Public")).unwrap();
        fs::write(root.join("Public/page.bin"), &original).unwrap();
        fs::create_dir_all(root.join("MyWebSite")).unwrap();
        fs::write(root.join("MyWebSite/index.bin"), &original).unwrap();

        let config = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(config.encryption_key, hex::encode(file_key));

        for dir in [
            "AppCapsules",
            "ElastOS/SystemServices",
            "Local",
            "Users/person",
            "UsersAI",
        ] {
            let migrated = fs::read(root.join(dir).join("note.bin")).unwrap();
            assert_ne!(migrated, original);
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &migrated).unwrap(),
                plaintext
            );
            assert!(localhost_provider::decrypt_bytes(&device_key, &migrated).is_err());
        }
        assert_eq!(fs::read(root.join("Users/readme.txt")).unwrap(), b"plain");
        assert_eq!(
            fs::read(root.join("Users/meta.json")).unwrap(),
            br#"{"version":1}"#
        );
        assert_eq!(
            fs::read(root.join("identity/credentials.json")).unwrap(),
            original
        );
        assert_eq!(fs::read(root.join("did/nickname.enc")).unwrap(), original);
        for rel in ["Public/page.bin", "MyWebSite/index.bin"] {
            let migrated = fs::read(root.join(rel)).unwrap();
            assert_ne!(migrated, original, "{rel}");
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &migrated).unwrap(),
                plaintext,
                "{rel}"
            );
            assert!(
                localhost_provider::decrypt_bytes(&device_key, &migrated).is_err(),
                "{rel}"
            );
        }
        assert_current_marker(root, &device_key);
        assert_no_localhost_rewrite_temps(root);

        let sealed = fs::read(root.join("Users/person/note.bin")).unwrap();
        let again = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(again.encryption_key, hex::encode(file_key));
        assert_eq!(
            fs::read(root.join("Users/person/note.bin")).unwrap(),
            sealed
        );
        assert_eq!(
            fs::read(root.join("identity/credentials.json")).unwrap(),
            original
        );
        assert_current_marker(root, &device_key);

        let later_path = root.join("Local/later.bin");
        let later = localhost_provider::encrypt_bytes(&device_key, b"later").unwrap();
        fs::write(&later_path, &later).unwrap();
        // A done marker skips the walk. Drop it so this row still moves a later old file.
        fs::remove_file(root.join("identity/localhost-file-key-v1")).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_ne!(fs::read(&later_path).unwrap(), later);
        assert_envelope_opens_with_exactly_one_key(&later_path, b"later", &device_key, &file_key);
    }

    #[test]
    fn corrupt_localhost_envelope_stops_start_and_names_the_file() {
        let device_key = [0x22; 32];
        let temp = TempDir::new().unwrap();
        let path = temp
            .path()
            .join("Users")
            .join("corrupt-localhost-envelope.bin");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let corrupt = localhost_provider::encrypt_bytes(&[0x99; 32], b"other-home").unwrap();
        fs::write(&path, &corrupt).unwrap();

        let err = localhost_provider_bridge_config(temp.path(), &device_key).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("Users/corrupt-localhost-envelope.bin"),
            "{message}"
        );
        assert!(
            !message.contains(temp.path().to_str().unwrap()),
            "{message}"
        );
        assert!(message.contains("does not decrypt"), "{message}");
        assert!(
            message.contains(
                "Restore identity/device.key, or move the file out of the folder, then restart.",
            ),
            "{message}"
        );
        assert!(!message.contains("Remove it"), "{message}");
        assert_eq!(fs::read(&path).unwrap(), corrupt);
        assert!(!temp.path().join("identity/localhost-file-key-v1").exists());
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["corrupt-localhost-envelope.bin".to_string()]);
    }

    #[test]
    fn the_unix_old_file_message_first_step_lets_the_next_start_succeed() {
        let device_key = [0x61; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let aside = TempDir::new().unwrap();
        plant_device_envelope(&root.path().join("Users/kept.bin"), &device_key, b"kept");
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("first start refused: {got}"),
        }
        assert_current_marker(root.path(), &device_key);
        let restored = root.path().join("Users/restored.bin");
        let sealed = plant_device_envelope(&restored, &device_key, b"from-the-old-backup");
        let message = localhost_provider::read_sealed_localhost_file(
            &file_key,
            &restored,
            "Users/restored.bin",
        )
        .unwrap_err()
        .to_string();
        assert!(message.contains("does not decrypt"), "{message}");
        let step = message.split(", or ").next().unwrap_or(&message);
        let step = step.split(", then").next().unwrap_or(step);
        if step.contains("device.key") {
            fs::create_dir_all(root.path().join("identity")).unwrap();
            fs::write(root.path().join("identity/device.key"), device_key).unwrap();
        } else if step.contains("Move the file aside")
            || step.contains("move the file out of the folder")
        {
            fs::rename(&restored, aside.path().join("restored.bin")).unwrap();
        } else if step.contains("localhost-file-key-v1") {
            fs::remove_file(root.path().join("identity/localhost-file-key-v1")).unwrap();
        } else {
            panic!("the first step is not a remedy this row follows: {message}");
        }
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("next start refused: {got}"),
        }
        assert!(
            elastos_server::local_apps::local_apps_refusal(root.path()).is_none(),
            "local apps stayed off after the next start"
        );
        if restored.exists() {
            match localhost_provider::read_sealed_localhost_file(
                &file_key,
                &restored,
                "Users/restored.bin",
            ) {
                Ok(plain) => assert_eq!(plain, b"from-the-old-backup"),
                Err(err) => panic!("the first step left the file blocked\n{message}\n{err}"),
            }
        } else {
            assert_eq!(
                fs::read(aside.path().join("restored.bin")).unwrap(),
                sealed,
                "moving the file aside changed its bytes"
            );
        }
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(
                &file_key,
                &root.path().join("Users/kept.bin"),
                "Users/kept.bin",
            )
            .unwrap(),
            b"kept"
        );
    }

    #[test]
    fn localhost_link_stops_start_and_leaves_outside_bytes_unchanged() {
        let device_key = [0x33; 32];
        let original = localhost_provider::encrypt_bytes(&device_key, b"credential").unwrap();

        let linked = TempDir::new().unwrap();
        fs::create_dir_all(linked.path().join("identity")).unwrap();
        let creds = linked.path().join("identity/credentials.json");
        fs::write(&creds, &original).unwrap();
        fs::create_dir_all(linked.path().join("Users")).unwrap();
        let alias = linked.path().join("Users/alias.json");
        std::os::unix::fs::symlink(&creds, &alias).unwrap();
        let err = localhost_provider_bridge_config(linked.path(), &device_key).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("Users/alias.json"), "{message}");
        assert!(message.contains(" is linked."), "{message}");
        assert_eq!(fs::read(&creds).unwrap(), original);
        assert!(fs::symlink_metadata(&alias)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!linked
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());

        let shared = TempDir::new().unwrap();
        fs::create_dir_all(shared.path().join("identity")).unwrap();
        let creds = shared.path().join("identity/credentials.json");
        fs::write(&creds, &original).unwrap();
        fs::create_dir_all(shared.path().join("Local")).unwrap();
        let hard = shared.path().join("Local/linked.bin");
        fs::hard_link(&creds, &hard).unwrap();
        let err = localhost_provider_bridge_config(shared.path(), &device_key).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("Local/linked.bin"), "{message}");
        assert!(message.contains("linked from another path"), "{message}");
        assert_eq!(fs::read(&creds).unwrap(), original);
        assert_eq!(fs::read(&hard).unwrap(), original);
        assert!(!shared
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());
    }

    #[test]
    fn wrong_marker_content_stops_start_names_the_marker_and_leaves_files_unchanged() {
        let device_key = [0x44; 32];
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let original = localhost_provider::encrypt_bytes(&device_key, b"local-app secret").unwrap();
        fs::create_dir_all(root.join("Users")).unwrap();
        fs::write(root.join("Users/note.bin"), &original).unwrap();
        fs::create_dir_all(root.join("identity")).unwrap();
        let marker = root.join("identity/localhost-file-key-v1");
        fs::write(&marker, b"elastos-localhost-file-v2\n").unwrap();

        let err = localhost_provider_bridge_config(root, &device_key).unwrap_err();

        let message = err.to_string();
        assert!(
            message.contains("identity/localhost-file-key-v1"),
            "{message}"
        );
        assert!(message.contains("is not the migration record"), "{message}");
        assert_eq!(fs::read(root.join("Users/note.bin")).unwrap(), original);
        assert!(localhost_provider::decrypt_bytes(&device_key, &original).is_ok());
        assert_eq!(fs::read(&marker).unwrap(), b"elastos-localhost-file-v2\n");
        assert!(!root.join("identity/localhost-file-key.lock").exists());
        assert_no_localhost_rewrite_temps(root);
    }

    struct ClearLocalhostMigrationFaults;

    impl Drop for ClearLocalhostMigrationFaults {
        fn drop(&mut self) {
            set_localhost_migration_write_budget(None);
            set_localhost_migration_write_error(None);
            set_localhost_migration_create_error(None);
            set_localhost_migration_before_replace(None);
            set_localhost_migration_before_rename(None);
            set_localhost_migration_before_walk(None);
            set_localhost_migration_before_file_move_claim(None);
            set_localhost_migration_before_marker(None);
            set_localhost_migration_progress_clock(None);
            crate::localhost_file_migration::set_localhost_migration_reserve_failure(false);
            let _ = take_localhost_migration_bytes_read();
            let _ = take_localhost_migration_opens();
        }
    }

    fn assert_envelope_opens_with_exactly_one_key(
        path: &std::path::Path,
        plaintext: &[u8],
        device_key: &[u8; 32],
        file_key: &[u8; 32],
    ) {
        let bytes = fs::read(path).unwrap();
        let with_device = localhost_provider::decrypt_bytes(device_key, &bytes).ok();
        let with_file = localhost_provider::decrypt_bytes(file_key, &bytes).ok();
        match (with_device, with_file) {
            (Some(plain), None) | (None, Some(plain)) => assert_eq!(plain.as_slice(), plaintext),
            _ => panic!(
                "{} is readable under both keys or under neither",
                path.display()
            ),
        }
    }

    fn plant_device_envelope(
        path: &std::path::Path,
        device_key: &[u8; 32],
        plaintext: &[u8],
    ) -> Vec<u8> {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let sealed = localhost_provider::encrypt_bytes(device_key, plaintext).unwrap();
        fs::write(path, &sealed).unwrap();
        sealed
    }

    fn plant_real_old_sealed(path: &std::path::Path, device_key: &[u8; 32], len: u64) {
        let sealed = plant_device_envelope(path, device_key, b"sealed");
        assert!(
            localhost_provider::header_is_device_key_envelope(&sealed),
            "the writer changed spelling"
        );
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(len)
            .unwrap();
    }

    #[test]
    fn crash_at_every_migration_write_restarts_and_leaves_one_key() {
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x55; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let alpha = b"alpha-secret";
        let beta = b"beta-secret";
        let mut saw_fault = false;
        let mut finished_clean = false;
        for budget in 0..32 {
            let temp = TempDir::new().unwrap();
            let root = temp.path();
            let alpha_path = root.join("Users/alpha.bin");
            let beta_path = root.join("Local/beta.bin");
            plant_device_envelope(&alpha_path, &device_key, alpha);
            plant_device_envelope(&beta_path, &device_key, beta);
            fs::write(root.join("Users/readme.txt"), b"plain").unwrap();

            set_localhost_migration_write_budget(Some(budget));
            let first = localhost_provider_bridge_config(root, &device_key);
            set_localhost_migration_write_budget(None);
            if let Err(err) = first {
                saw_fault = true;
                assert!(err.to_string().contains("local apps stayed off"), "{err}");
                assert_envelope_opens_with_exactly_one_key(
                    &alpha_path,
                    alpha,
                    &device_key,
                    &file_key,
                );
                assert_envelope_opens_with_exactly_one_key(
                    &beta_path,
                    beta,
                    &device_key,
                    &file_key,
                );
                assert_eq!(fs::read(root.join("Users/readme.txt")).unwrap(), b"plain");
                let marker = root.join("identity/localhost-file-key-v1");
                if marker.exists() {
                    assert_current_marker(root, &device_key);
                    assert!(localhost_provider::decrypt_bytes(
                        &device_key,
                        &fs::read(&alpha_path).unwrap()
                    )
                    .is_err());
                    assert!(localhost_provider::decrypt_bytes(
                        &device_key,
                        &fs::read(&beta_path).unwrap()
                    )
                    .is_err());
                }

                localhost_provider_bridge_config(root, &device_key).unwrap();
                assert_envelope_opens_with_exactly_one_key(
                    &alpha_path,
                    alpha,
                    &device_key,
                    &file_key,
                );
                assert_envelope_opens_with_exactly_one_key(
                    &beta_path,
                    beta,
                    &device_key,
                    &file_key,
                );
                assert!(localhost_provider::decrypt_bytes(
                    &device_key,
                    &fs::read(&alpha_path).unwrap()
                )
                .is_err());
                assert!(localhost_provider::decrypt_bytes(
                    &device_key,
                    &fs::read(&beta_path).unwrap()
                )
                .is_err());
                assert_current_marker(root, &device_key);
                assert_eq!(fs::read(root.join("Users/readme.txt")).unwrap(), b"plain");
                assert_no_localhost_rewrite_temps(root);
            } else {
                finished_clean = true;
                assert_envelope_opens_with_exactly_one_key(
                    &alpha_path,
                    alpha,
                    &device_key,
                    &file_key,
                );
                assert_envelope_opens_with_exactly_one_key(
                    &beta_path,
                    beta,
                    &device_key,
                    &file_key,
                );
                assert!(localhost_provider::decrypt_bytes(
                    &device_key,
                    &fs::read(&alpha_path).unwrap()
                )
                .is_err());
                assert!(localhost_provider::decrypt_bytes(
                    &device_key,
                    &fs::read(&beta_path).unwrap()
                )
                .is_err());
                assert_current_marker(root, &device_key);
                assert_eq!(fs::read(root.join("Users/readme.txt")).unwrap(), b"plain");
                assert_no_localhost_rewrite_temps(root);
                break;
            }
        }
        assert!(saw_fault, "no write failed");
        assert!(finished_clean, "a full budget never finished the migration");
    }

    fn spawn_migration_child(
        root: &std::path::Path,
        device_key: &[u8; 32],
        ready_name: &str,
    ) -> std::process::Child {
        use std::process::{Command, Stdio};

        let test = format!(
            "{}::localhost_migration_second_home_child",
            module_path!().split_once("::").unwrap().1
        );
        Command::new(std::env::current_exe().unwrap())
            .env("ELASTOS_LOCALHOST_MIGRATION_CHILD_ROOT", root)
            .env(
                "ELASTOS_LOCALHOST_MIGRATION_CHILD_KEY",
                hex::encode(device_key),
            )
            .env("ELASTOS_LOCALHOST_MIGRATION_CHILD_READY", ready_name)
            .env(
                "ELASTOS_LOCALHOST_MIGRATION_WAIT_PROBE",
                root.join(ready_name),
            )
            .args([
                "--exact",
                test.as_str(),
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    struct ReapChild(Option<std::process::Child>);

    impl Drop for ReapChild {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
        }
    }

    impl ReapChild {
        fn spawn(root: &std::path::Path, device_key: &[u8; 32], ready_name: &str) -> Self {
            Self(Some(spawn_migration_child(root, device_key, ready_name)))
        }

        fn child(&mut self) -> &mut std::process::Child {
            self.0.as_mut().unwrap()
        }
    }

    fn child_output(child: &mut std::process::Child) -> (String, String) {
        use std::io::Read;

        let mut stdout = String::new();
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stdout.take() {
            pipe.read_to_string(&mut stdout).unwrap();
        }
        if let Some(mut pipe) = child.stderr.take() {
            pipe.read_to_string(&mut stderr).unwrap();
        }
        (stdout, stderr)
    }

    #[test]
    fn two_homes_on_one_data_folder_finish_on_one_key() {
        use std::time::{Duration, Instant};

        let device_key = [0x66; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let plaintext = b"shared-home-secret";

        let blocked = TempDir::new().unwrap();
        let blocked_root = blocked.path();
        let blocked_note = blocked_root.join("Users/note.bin");
        plant_device_envelope(&blocked_note, &device_key, plaintext);
        let _lock = hold_localhost_migration_lock(blocked_root).unwrap();
        let mut child = ReapChild::spawn(blocked_root, &device_key, "child-hold");
        let ready = blocked_root.join("child-hold");
        let done = ready.with_extension("done");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready.exists() {
            assert!(
                Instant::now() < deadline,
                "second Home did not reach the migration lock"
            );
            if let Some(status) = child.child().try_wait().unwrap() {
                let (stdout, stderr) = child_output(child.child());
                panic!(
                    "second Home exited before waiting: {status} stdout {stdout} stderr {stderr}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(&ready).unwrap(), b"waiting");
        assert!(
            child.child().try_wait().unwrap().is_none(),
            "second Home ran while the first Home held the migration lock"
        );
        assert!(!done.exists());
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&blocked_note).unwrap())
                .unwrap(),
            plaintext
        );
        drop(_lock);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = child.child().try_wait().unwrap() {
                let (stdout, stderr) = child_output(child.child());
                assert!(
                    status.success(),
                    "second Home failed: {status} stdout {stdout} stderr {stderr}"
                );
                assert!(
                    stderr.contains("localhost file migration is waiting"),
                    "{stderr}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "second Home did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_envelope_opens_with_exactly_one_key(
            &blocked_note,
            plaintext,
            &device_key,
            &file_key,
        );
        assert!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&blocked_note).unwrap())
                .is_err()
        );
        assert_eq!(fs::read(&done).unwrap(), hex::encode(file_key).into_bytes());

        let shared = TempDir::new().unwrap();
        let shared_root = shared.path();
        let first = shared_root.join("Users/one.bin");
        let second = shared_root.join("Users/two.bin");
        plant_device_envelope(&first, &device_key, b"one");
        plant_device_envelope(&second, &device_key, b"two");
        let mut home_a = ReapChild::spawn(shared_root, &device_key, "child-a");
        let mut home_b = ReapChild::spawn(shared_root, &device_key, "child-b");
        for (name, child) in [("Home A", home_a.child()), ("Home B", home_b.child())] {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    let (stdout, stderr) = child_output(child);
                    assert!(
                        status.success(),
                        "{name} failed: {status} stdout {stdout} stderr {stderr}"
                    );
                    break;
                }
                assert!(Instant::now() < deadline, "{name} did not finish");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        assert_envelope_opens_with_exactly_one_key(&first, b"one", &device_key, &file_key);
        assert_envelope_opens_with_exactly_one_key(&second, b"two", &device_key, &file_key);
        let done_a = fs::read(shared_root.join("child-a.done")).unwrap();
        let done_b = fs::read(shared_root.join("child-b.done")).unwrap();
        assert_eq!(done_a, hex::encode(file_key).into_bytes());
        assert_eq!(done_b, hex::encode(file_key).into_bytes());
        assert!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&first).unwrap()).is_err()
        );
        assert_current_marker(shared_root, &device_key);
        assert_no_localhost_rewrite_temps(shared_root);
    }

    #[test]
    #[ignore]
    fn localhost_migration_second_home_child() {
        let Ok(root) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_ROOT") else {
            return;
        };
        let key_hex = std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_KEY").unwrap();
        let ready_name = std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_READY").unwrap();
        let bytes = hex::decode(key_hex).unwrap();
        let mut device_key = [0u8; 32];
        device_key.copy_from_slice(&bytes);
        let root = std::path::PathBuf::from(root);
        let _log = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .try_init();
        let ready = root.join(ready_name);
        let config = localhost_provider_bridge_config(&root, &device_key).unwrap();
        fs::write(
            ready.with_extension("done"),
            config.encryption_key.as_bytes(),
        )
        .unwrap();
    }

    #[test]
    fn symlink_root_marker_identity_and_inside_hard_link_stop_start() {
        use std::os::unix::fs::symlink;

        let device_key = [0x73; 32];
        let original = localhost_provider::encrypt_bytes(&device_key, b"linked-secret").unwrap();

        let outside = TempDir::new().unwrap();
        let linked_root = TempDir::new().unwrap();
        fs::create_dir(outside.path().join("real-users")).unwrap();
        fs::write(outside.path().join("real-users/note.bin"), &original).unwrap();
        symlink(
            outside.path().join("real-users"),
            linked_root.path().join("Users"),
        )
        .unwrap();
        let err = localhost_provider_bridge_config(linked_root.path(), &device_key).unwrap_err();
        assert!(
            err.to_string().contains("Users is a directory link."),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("Replace the link with a directory, then restart."),
            "{err}"
        );
        assert_eq!(
            fs::read(outside.path().join("real-users/note.bin")).unwrap(),
            original
        );
        assert!(!linked_root
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());

        let marker_root = TempDir::new().unwrap();
        plant_device_envelope(
            &marker_root.path().join("Users/note.bin"),
            &device_key,
            b"linked-secret",
        );
        fs::create_dir(marker_root.path().join("identity")).unwrap();
        let marker_target = outside.path().join("marker-target");
        fs::write(&marker_target, b"not-the-record").unwrap();
        let marker = marker_root.path().join("identity/localhost-file-key-v1");
        symlink(&marker_target, &marker).unwrap();
        let err = localhost_provider_bridge_config(marker_root.path(), &device_key).unwrap_err();
        assert!(
            err.to_string().contains("identity/localhost-file-key-v1"),
            "{err}"
        );
        assert!(err.to_string().contains(" is linked."), "{err}");
        assert_eq!(fs::read(&marker_target).unwrap(), b"not-the-record");
        assert_eq!(
            localhost_provider::decrypt_bytes(
                &device_key,
                &fs::read(marker_root.path().join("Users/note.bin")).unwrap()
            )
            .unwrap(),
            b"linked-secret"
        );

        let identity_root = TempDir::new().unwrap();
        plant_device_envelope(
            &identity_root.path().join("Local/note.bin"),
            &device_key,
            b"linked-secret",
        );
        let identity_target = outside.path().join("ident");
        fs::create_dir(&identity_target).unwrap();
        symlink(&identity_target, identity_root.path().join("identity")).unwrap();
        let err = localhost_provider_bridge_config(identity_root.path(), &device_key).unwrap_err();
        assert!(
            err.to_string().contains("identity is a directory link."),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("Replace the link with a directory, then restart."),
            "{err}"
        );
        assert!(fs::read_dir(&identity_target).unwrap().next().is_none());
        assert_eq!(
            localhost_provider::decrypt_bytes(
                &device_key,
                &fs::read(identity_root.path().join("Local/note.bin")).unwrap()
            )
            .unwrap(),
            b"linked-secret"
        );

        let hard = TempDir::new().unwrap();
        let hard_a = hard.path().join("Users/a.bin");
        let sealed = plant_device_envelope(&hard_a, &device_key, b"linked-secret");
        let hard_b = hard.path().join("Users/b.bin");
        fs::hard_link(&hard_a, &hard_b).unwrap();
        let err = localhost_provider_bridge_config(hard.path(), &device_key).unwrap_err();
        assert!(
            err.to_string().contains(
                "Remove the other names for this file, or copy it to a new name and delete it, then restart."
            ),
            "{err}"
        );
        assert_eq!(fs::read(&hard_a).unwrap(), sealed);
        assert_eq!(fs::read(&hard_b).unwrap(), sealed);
        assert!(!hard.path().join("identity/localhost-file-key-v1").exists());
        fs::remove_file(&hard_b).unwrap();
        migrate_again(hard.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &hard_a,
            b"linked-secret",
            &device_key,
            &expected_localhost_file_key(&device_key),
        );

        let lock_link = TempDir::new().unwrap();
        plant_device_envelope(
            &lock_link.path().join("Users/note.bin"),
            &device_key,
            b"linked-secret",
        );
        fs::create_dir(lock_link.path().join("identity")).unwrap();
        let creds = lock_link.path().join("identity/credentials.json");
        fs::write(&creds, &original).unwrap();
        fs::hard_link(
            &creds,
            lock_link.path().join("identity/localhost-file-key.lock"),
        )
        .unwrap();
        let err = localhost_provider_bridge_config(lock_link.path(), &device_key).unwrap_err();
        assert!(err.to_string().contains("localhost-file-key.lock"), "{err}");
        assert!(
            err.to_string().contains("linked from another path"),
            "{err}"
        );
        assert_eq!(fs::read(&creds).unwrap(), original);
        assert_eq!(
            localhost_provider::decrypt_bytes(
                &device_key,
                &fs::read(lock_link.path().join("Users/note.bin")).unwrap()
            )
            .unwrap(),
            b"linked-secret"
        );
    }

    #[test]
    fn a_refused_start_leaves_old_files_and_an_inside_link_is_followed_once() {
        use std::os::unix::fs::symlink;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x27; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let refused = TempDir::new().unwrap();
        let early = refused.path().join("Users/a.bin");
        let original = plant_device_envelope(&early, &device_key, b"still-old");
        let outside = TempDir::new().unwrap();
        fs::write(outside.path().join("out.bin"), b"out").unwrap();
        symlink(
            outside.path().join("out.bin"),
            refused.path().join("Users/z-out.bin"),
        )
        .unwrap();
        let err = localhost_provider_bridge_config(refused.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("Users/z-out.bin"), "{text}");
        assert!(text.contains(" is linked."), "{text}");
        assert_eq!(fs::read(&early).unwrap(), original);

        let foreign = TempDir::new().unwrap();
        let first = foreign.path().join("Users/a.bin");
        let first_bytes = plant_device_envelope(&first, &device_key, b"before-foreign");
        fs::write(
            foreign.path().join("Users/z.bin"),
            localhost_provider::encrypt_bytes(&[0x42; 32], b"other").unwrap(),
        )
        .unwrap();
        let err = localhost_provider_bridge_config(foreign.path(), &device_key).unwrap_err();
        assert!(err.to_string().contains("does not decrypt"), "{err}");
        assert_eq!(fs::read(&first).unwrap(), first_bytes);

        let crossed = TempDir::new().unwrap();
        let note = crossed.path().join("ElastOS/note.bin");
        let note_bytes = plant_device_envelope(&note, &device_key, b"stay");
        fs::create_dir(crossed.path().join("Users")).unwrap();
        symlink(&note, crossed.path().join("Users/jump.bin")).unwrap();
        let err = localhost_provider_bridge_config(crossed.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("Users/jump.bin"), "{text}");
        assert_eq!(fs::read(&note).unwrap(), note_bytes);

        let inside = TempDir::new().unwrap();
        let real = inside.path().join("Users/real.bin");
        plant_device_envelope(&real, &device_key, b"followed");
        symlink("real.bin", inside.path().join("Users/alias.bin")).unwrap();
        let _ = take_localhost_migration_opens();
        migrate_again(inside.path(), &device_key);
        assert_eq!(
            take_localhost_migration_opens(),
            2,
            "the check and the rekey each open the real file"
        );
        assert_envelope_opens_with_exactly_one_key(&real, b"followed", &device_key, &file_key);
        assert!(fs::symlink_metadata(inside.path().join("Users/alias.bin"))
            .unwrap()
            .file_type()
            .is_symlink());

        let dir_link = TempDir::new().unwrap();
        let nested = dir_link.path().join("Users/sub/note.bin");
        plant_device_envelope(&nested, &device_key, b"nested");
        symlink("sub", dir_link.path().join("Users/linked")).unwrap();
        let _ = take_localhost_migration_opens();
        migrate_again(dir_link.path(), &device_key);
        assert_eq!(
            take_localhost_migration_opens(),
            2,
            "the check and the rekey each open the nested file"
        );
        assert_envelope_opens_with_exactly_one_key(&nested, b"nested", &device_key, &file_key);

        let cycle = TempDir::new().unwrap();
        let kept = cycle.path().join("Users/a.bin");
        let kept_bytes = plant_device_envelope(&kept, &device_key, b"unmoved");
        symlink("link-b", cycle.path().join("Users/link-a")).unwrap();
        symlink("link-a", cycle.path().join("Users/link-b")).unwrap();
        let err = localhost_provider_bridge_config(cycle.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("Users/link-a"), "{text}");
        assert_eq!(fs::read(&kept).unwrap(), kept_bytes);
    }

    #[test]
    fn several_old_files_stay_within_one_files_memory() {
        const CHILD: &str = "ELASTOS_LOCALHOST_R22_CHILD";
        if std::env::var(CHILD).as_deref() == Ok("1") {
            let root =
                std::path::PathBuf::from(std::env::var("ELASTOS_LOCALHOST_R22_ROOT").unwrap());
            let raw = hex::decode(std::env::var("ELASTOS_LOCALHOST_R22_KEY").unwrap()).unwrap();
            let mut device_key = [0u8; 32];
            device_key.copy_from_slice(&raw);
            let file_len: i64 = std::env::var("ELASTOS_LOCALHOST_R22_LEN")
                .unwrap()
                .parse()
                .unwrap();
            let before = resident_peak();
            match localhost_bringup(&root, &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => panic!("migration refused: {got}"),
            }
            let delta = resident_peak().saturating_sub(before);
            let bound = file_len + 8 * 1024 * 1024;
            eprintln!("SL_R22_MIGRATE_DELTA={delta} FILE={file_len} BOUND={bound}");
            assert!(
                delta <= bound,
                "the rewrite held more than one file: delta {delta} file {file_len} bound {bound}"
            );
            return;
        }

        #[cfg(unix)]
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x52; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let mut lens = Vec::new();
        for (name, byte) in [("a.bin", 0x11u8), ("b.bin", 0x22u8), ("c.bin", 0x33u8)] {
            let plain = vec![byte; 17 * 1024 * 1024];
            let sealed = localhost_provider::encrypt_bytes(&device_key, &plain).unwrap();
            let path = root.path().join("Users").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &sealed).unwrap();
            lens.push((name, byte, sealed.len() as i64));
        }
        let one = lens.iter().map(|(_, _, len)| *len).max().unwrap();
        let total: i64 = lens.iter().map(|(_, _, len)| *len).sum();
        let bound = one + 8 * 1024 * 1024;
        assert!(
            total > bound,
            "three files fit in one file's bound: total {total} one {one} bound {bound}"
        );
        let test = format!(
            "{}::several_old_files_stay_within_one_files_memory",
            module_path!().split_once("::").unwrap().1
        );
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .env("ELASTOS_LOCALHOST_R22_ROOT", root.path())
            .env("ELASTOS_LOCALHOST_R22_KEY", hex::encode(device_key))
            .env("ELASTOS_LOCALHOST_R22_LEN", one.to_string())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "memory child failed\nstdout {stdout}\nstderr {stderr}"
        );
        let rss = stderr
            .lines()
            .find(|line| line.contains("SL_R22_MIGRATE_DELTA="))
            .expect("child printed its peak");
        eprintln!("{rss}");
        for (name, byte, _) in lens {
            let plain = vec![byte; 17 * 1024 * 1024];
            assert_envelope_opens_with_exactly_one_key(
                &root.path().join("Users").join(name),
                &plain,
                &device_key,
                &file_key,
            );
        }
        assert_current_marker(root.path(), &device_key);
    }

    #[test]
    fn a_refused_file_in_the_first_pass_leaves_every_file_old() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x54; 32];
        let root = TempDir::new().unwrap();
        let alpha = plant_device_envelope(&root.path().join("Users/a.bin"), &device_key, b"alpha");
        let beta = plant_device_envelope(&root.path().join("Users/b.bin"), &device_key, b"beta");
        let foreign = localhost_provider::encrypt_bytes(&[0x99; 32], b"other").unwrap();
        fs::write(root.path().join("Users/z.bin"), &foreign).unwrap();
        let err = localhost_provider_bridge_config(root.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("Users/z.bin"), "{text}");
        assert!(text.contains("does not decrypt"), "{text}");
        assert!(text.contains("Restore identity/device.key"), "{text}");
        assert_eq!(fs::read(root.path().join("Users/a.bin")).unwrap(), alpha);
        assert_eq!(fs::read(root.path().join("Users/b.bin")).unwrap(), beta);
        assert_eq!(fs::read(root.path().join("Users/z.bin")).unwrap(), foreign);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
    }

    #[test]
    fn a_write_failure_on_the_second_file_finishes_on_restart() {
        let _clear = ClearLocalhostMigrationFaults;
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x53; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let mut planted = Vec::new();
        for (name, plain) in [
            ("a.bin", b"one".as_slice()),
            ("b.bin", b"two"),
            ("c.bin", b"three"),
        ] {
            let path = root.path().join("Users").join(name);
            let bytes = plant_device_envelope(&path, &device_key, plain);
            planted.push((path, bytes, plain));
        }
        set_localhost_migration_before_rename(Some(Box::new(|path: &std::path::Path| {
            if path.file_name().and_then(|name| name.to_str()) == Some("a.bin") {
                set_localhost_migration_write_error(Some(libc::ENOSPC));
            }
        })));
        let err = localhost_provider_bridge_config(root.path(), &device_key).unwrap_err();
        set_localhost_migration_before_rename(None);
        set_localhost_migration_write_error(None);
        let text = err.to_string();
        assert!(text.contains("Users/b.bin"), "{text}");
        assert!(text.contains("could not be written"), "{text}");
        assert!(text.contains("No space left on device"), "{text}");
        assert_envelope_opens_with_exactly_one_key(
            &planted[0].0,
            planted[0].2,
            &device_key,
            &file_key,
        );
        assert!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&planted[0].0).unwrap())
                .is_err()
        );
        assert_eq!(fs::read(&planted[1].0).unwrap(), planted[1].1);
        assert_eq!(fs::read(&planted[2].0).unwrap(), planted[2].1);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
        assert_no_localhost_rewrite_temps(root.path());
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        for (path, _, plain) in &planted {
            assert_envelope_opens_with_exactly_one_key(path, plain, &device_key, &file_key);
            assert!(
                localhost_provider::decrypt_bytes(&device_key, &fs::read(path).unwrap()).is_err()
            );
        }
        assert_current_marker(root.path(), &device_key);
        assert_no_localhost_rewrite_temps(root.path());
    }

    #[test]
    fn two_over_hard_names_say_one_more_file() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x55; 32];
        let root = TempDir::new().unwrap();
        let mut dir = root.path().join("Users");
        fs::create_dir(&dir).unwrap();
        for _ in 0..3 {
            dir.push("d".repeat(180));
            fs::create_dir(&dir).unwrap();
        }
        for name in ["one.bin", "two.bin"] {
            plant_real_old_sealed(
                &dir.join(name),
                &device_key,
                localhost_provider::SEALED_READ_HARD_LIMIT + 1,
            );
        }
        let got = match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => panic!("over-hard files started local apps"),
        };
        assert!(got.len() <= 512, "{got}");
        assert!(
            got.contains("1 more file is larger than this process can read"),
            "{got}"
        );
        assert!(
            got.contains("Move it out of the folder, then restart."),
            "{got}"
        );
        assert!(!got.contains("1 more files"), "{got}");
    }

    #[test]
    fn a_directory_named_like_an_old_temp_stays_and_the_file_migrates() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x56; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"keep");
        set_localhost_migration_root_for_test(root.path());
        let temp_dir = rewrite_temp_path(&note).unwrap();
        fs::create_dir(&temp_dir).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("a user directory blocked migration: {got}")
            }
        }
        assert!(temp_dir.is_dir());
        assert_envelope_opens_with_exactly_one_key(&note, b"keep", &device_key, &file_key);
        assert_current_marker(root.path(), &device_key);
    }

    #[test]
    fn a_new_format_file_is_settled_from_its_header() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let prefix = localhost_provider::FILE_KEY_ENVELOPE_PREFIX;
        let mark = localhost_provider::FILE_KEY_ENVELOPE_MARK;
        assert!(
            localhost_provider::encrypt_file_key_bytes(&file_key, b"ours")
                .unwrap()
                .starts_with(prefix)
        );
        assert!(localhost_provider::header_is_file_key_envelope(mark));
        assert!(!localhost_provider::header_is_file_key_envelope(prefix));
        assert!(!localhost_provider::header_is_file_key_envelope(
            br#"{"version":20"#
        ));
        assert!(!localhost_provider::header_is_file_key_envelope(
            br#"{"version":2"#
        ));
        assert!(!localhost_provider::header_is_file_key_envelope(
            br#"{"version":2,"a":1}"#
        ));

        let ours = users.join("ours.bin");
        let ours_bytes = localhost_provider::encrypt_file_key_bytes(&file_key, b"ours").unwrap();
        assert!(localhost_provider::header_is_file_key_envelope(&ours_bytes));
        fs::write(&ours, &ours_bytes).unwrap();
        let foreign = users.join("foreign.bin");
        let foreign_bytes =
            localhost_provider::encrypt_file_key_bytes(&[0x94; 32], b"not-ours").unwrap();
        fs::write(&foreign, &foreign_bytes).unwrap();
        let cut = users.join("cut.bin");
        fs::write(&cut, mark).unwrap();
        let huge = users.join("huge-v2.bin");
        fs::write(&huge, mark).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&huge)
            .unwrap()
            .set_len(localhost_provider::SEALED_READ_HARD_LIMIT + 1)
            .unwrap();
        let plain = users.join("plain.json");
        let plain_bytes = br#"{"version":2,"a":1}"#;
        fs::write(&plain, plain_bytes).unwrap();
        let twenty = users.join("twenty.json");
        let twenty_bytes = br#"{"version":20,"nonce":"abcd"}"#;
        fs::write(&twenty, twenty_bytes).unwrap();
        let short = users.join("short.json");
        let short_bytes = br#"{"version":2}"#;
        fs::write(&short, short_bytes).unwrap();
        let real = users.join("real.bin");
        plant_device_envelope(&real, &device_key, b"real");

        let _ = take_localhost_migration_bytes_read();
        migrate_again(root.path(), &device_key);
        let read = take_localhost_migration_bytes_read();
        assert!(
            read < 1024 * 1024,
            "a new-format body was read on start: {read}"
        );
        home_is_up(root.path());
        assert_eq!(fs::read(&ours).unwrap(), ours_bytes);
        assert_eq!(fs::read(&foreign).unwrap(), foreign_bytes);
        assert_eq!(fs::read(&cut).unwrap(), mark);
        assert_eq!(
            fs::metadata(&huge).unwrap().len(),
            localhost_provider::SEALED_READ_HARD_LIMIT + 1
        );
        assert_eq!(fs::read(&plain).unwrap(), plain_bytes);
        assert_eq!(fs::read(&twenty).unwrap(), twenty_bytes);
        assert_eq!(fs::read(&short).unwrap(), short_bytes);
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &ours, "Users/ours.bin")
                .unwrap(),
            b"ours"
        );
        let foreign_open = localhost_provider::read_sealed_localhost_file(
            &file_key,
            &foreign,
            "Users/foreign.bin",
        )
        .unwrap_err()
        .to_string();
        assert_eq!(
            foreign_open,
            "Users/foreign.bin does not decrypt. Move it aside, or remove it."
        );
        assert!(!foreign_open.contains("device.key"), "{foreign_open}");
        let cut_open =
            localhost_provider::read_sealed_localhost_file(&file_key, &cut, "Users/cut.bin")
                .unwrap_err()
                .to_string();
        assert_eq!(
            cut_open,
            "Users/cut.bin is cut off. Move it aside, or remove it."
        );
        let huge_open =
            localhost_provider::read_sealed_localhost_file(&file_key, &huge, "Users/huge-v2.bin")
                .unwrap_err()
                .to_string();
        assert_eq!(
            huge_open,
            "Users/huge-v2.bin is larger than this process can read. Move it out of the folder."
        );
        for (path, name, bytes) in [
            (&plain, "Users/plain.json", plain_bytes.as_slice()),
            (&twenty, "Users/twenty.json", twenty_bytes.as_slice()),
            (&short, "Users/short.json", short_bytes.as_slice()),
        ] {
            let err = localhost_provider::read_sealed_localhost_file(&file_key, path, name)
                .unwrap_err()
                .to_string();
            assert!(err.contains("not an encrypted envelope"), "{name} {err}");
            assert!(!err.contains("cut off"), "{name} {err}");
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert_envelope_opens_with_exactly_one_key(&real, b"real", &device_key, &file_key);
        home_is_up(root.path());
        let _ = take_localhost_migration_opens();
        let _ = take_localhost_migration_bytes_read();
        migrate_again(root.path(), &device_key);
        assert_eq!(take_localhost_migration_opens(), 0);
        assert_eq!(take_localhost_migration_bytes_read(), 0);
    }

    #[test]
    fn two_thousand_new_format_files_are_read_as_headers() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x93; 32];
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let mark = localhost_provider::FILE_KEY_ENVELOPE_MARK;
        for n in 0..2000 {
            let mut file = fs::File::create(users.join(format!("{n:04}.bin"))).unwrap();
            std::io::Write::write_all(&mut file, mark).unwrap();
            file.set_len(1024 * 1024).unwrap();
        }
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        migrate_again(root.path(), &device_key);
        assert_eq!(take_localhost_migration_opens(), 2000);
        assert_eq!(take_localhost_migration_bytes_read(), 2000 * 64);
        home_is_up(root.path());
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        migrate_again(root.path(), &device_key);
        assert_eq!(take_localhost_migration_opens(), 0);
        assert_eq!(take_localhost_migration_bytes_read(), 0);
    }

    #[test]
    fn a_newline_in_a_name_still_moves_without_a_seen_file() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let name = "a\nb.bin";
        let path = root.path().join("Users").join(name);
        plant_device_envelope(&path, &device_key, b"line");
        migrate_again(root.path(), &device_key);
        assert!(!root
            .path()
            .join("identity/localhost-file-key-v1.seen")
            .exists());
        assert_envelope_opens_with_exactly_one_key(&path, b"line", &device_key, &file_key);
        let _ = take_localhost_migration_opens();
        let _ = take_localhost_migration_bytes_read();
        migrate_again(root.path(), &device_key);
        assert_eq!(take_localhost_migration_opens(), 0);
        assert_eq!(take_localhost_migration_bytes_read(), 0);
    }

    #[test]
    fn each_remedy_sentence_works_when_it_is_followed() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        use std::os::unix::fs::symlink;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let over = TempDir::new().unwrap();
        let brace = over.path().join("Users/brace.bin");
        fs::create_dir_all(brace.parent().unwrap()).unwrap();
        fs::write(&brace, b"{not-an-envelope").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&brace)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        let other = over.path().join("Users/other.bin");
        plant_device_envelope(&other, &device_key, b"other");
        migrate_again(over.path(), &device_key);
        let opened =
            localhost_provider::read_sealed_localhost_file(&file_key, &brace, "Users/brace.bin")
                .unwrap();
        assert!(opened.starts_with(b"{not-an-envelope"));
        assert_eq!(opened.len(), 32 * 1024 * 1024 + 1);
        let parked = over.path().join("brace-parked.bin");
        fs::rename(&brace, &parked).unwrap();
        assert_envelope_opens_with_exactly_one_key(&other, b"other", &device_key, &file_key);
        migrate_again(over.path(), &device_key);
        home_is_up(over.path());
        assert_envelope_opens_with_exactly_one_key(&other, b"other", &device_key, &file_key);
        assert_eq!(fs::metadata(&parked).unwrap().len(), 32 * 1024 * 1024 + 1);
        let mut head = [0u8; 16];
        std::io::Read::read_exact(&mut fs::File::open(&parked).unwrap(), &mut head).unwrap();
        assert_eq!(&head, b"{not-an-envelope");

        let linked = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("kept.bin");
        fs::write(&outside_file, b"outside-bytes").unwrap();
        fs::create_dir(linked.path().join("Users")).unwrap();
        symlink(outside.path(), linked.path().join("Users/linked")).unwrap();
        let err = localhost_provider_bridge_config(linked.path(), &device_key).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Users/linked is a directory link. Replace the link with a directory, then restart."
        );
        assert_eq!(fs::read(&outside_file).unwrap(), b"outside-bytes");
        fs::remove_file(linked.path().join("Users/linked")).unwrap();
        fs::create_dir(linked.path().join("Users/linked")).unwrap();
        let note = linked.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"after-link");
        migrate_again(linked.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"after-link", &device_key, &file_key);
        assert_eq!(fs::read(&outside_file).unwrap(), b"outside-bytes");

        let marker = TempDir::new().unwrap();
        let marker_note = marker.path().join("Users/note.bin");
        plant_device_envelope(&marker_note, &device_key, b"after-marker");
        fs::create_dir(marker.path().join("identity")).unwrap();
        let marker_target = outside.path().join("marker-target");
        fs::write(&marker_target, b"not-the-record").unwrap();
        symlink(
            &marker_target,
            marker.path().join("identity/localhost-file-key-v1"),
        )
        .unwrap();
        let err = localhost_provider_bridge_config(marker.path(), &device_key).unwrap_err();
        assert_eq!(
            err.to_string(),
            "identity/localhost-file-key-v1 is linked. Remove the link, then restart."
        );
        assert_eq!(fs::read(&marker_target).unwrap(), b"not-the-record");
        fs::remove_file(marker.path().join("identity/localhost-file-key-v1")).unwrap();
        migrate_again(marker.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &marker_note,
            b"after-marker",
            &device_key,
            &file_key,
        );
        assert_eq!(fs::read(&marker_target).unwrap(), b"not-the-record");
        assert!(marker
            .path()
            .join("identity/localhost-file-key-v1")
            .is_file());
    }

    #[cfg(target_os = "macos")]
    fn prove_temp_on_the_targets_file_system(root: &std::path::Path) {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let users = root.join("Users");
        let cross = users.join("cross.bin");
        let planted = plant_device_envelope(&cross, &device_key, b"cross");
        fs::set_permissions(&cross, fs::Permissions::from_mode(0o400)).unwrap();
        let local = root.join("Local/local.bin");
        plant_device_envelope(&local, &device_key, b"local");
        let identity_dev = fs::metadata(root).unwrap().dev();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        set_localhost_migration_before_rename(Some(Box::new(move |path: &std::path::Path| {
            if path.file_name().and_then(|name| name.to_str()) != Some("cross.bin") {
                return;
            }
            seen.fetch_add(1, Ordering::Relaxed);
            let home = path.parent().unwrap().parent().unwrap();
            let private = home.join("identity/localhost-file-migration");
            let mut temps = Vec::new();
            for entry in fs::read_dir(&private).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() != "journal" {
                    temps.push(entry.path());
                }
            }
            assert_eq!(temps.len(), 1, "the temp is in the migration directory");
            let temp = fs::symlink_metadata(&temps[0]).unwrap();
            let file = fs::symlink_metadata(path).unwrap();
            assert_ne!(temp.dev(), file.dev());
            assert_eq!(temp.dev(), identity_dev);
            assert_eq!(temp.mode() & 0o777, 0o400);
        })));
        let err = localhost_provider_bridge_config(root, &device_key).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Users/cross.bin could not be written: it and identity/localhost-file-migration are on different volumes, and a rewrite cannot cross volumes. Put both on the Home folder's volume: move the folder or file that is on another volume into a plain folder on the Home folder's volume, then restart."
        );
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(fs::read(&cross).unwrap(), planted);
        assert_envelope_opens_with_exactly_one_key(&local, b"local", &device_key, &file_key);
        set_localhost_migration_before_rename(None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_rewrite_temp_stays_on_the_file_system_of_its_target() {
        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        let image = root.path().join("vol.dmg");
        let users = root.path().join("Users");
        fs::create_dir(&users).unwrap();
        let created = std::process::Command::new("hdiutil")
            .args([
                "create", "-size", "16m", "-fs", "APFS", "-volname", "p24sL", "-ov",
            ])
            .arg(&image)
            .output()
            .unwrap();
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
        let attached = std::process::Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-mountpoint"])
            .arg(&users)
            .arg(&image)
            .output()
            .unwrap();
        assert!(
            attached.status.success(),
            "{}",
            String::from_utf8_lossy(&attached.stderr)
        );
        struct Detach(std::path::PathBuf);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = std::process::Command::new("hdiutil")
                    .args(["detach", "-force"])
                    .arg(&self.0)
                    .status();
            }
        }
        let _detach = Detach(users.clone());
        prove_temp_on_the_targets_file_system(root.path());

        // Follow the remedy: Users becomes a plain folder on the Home's volume.
        let cross = users.join("cross.bin");
        let kept = fs::read(&cross).unwrap();
        let detached = std::process::Command::new("hdiutil")
            .arg("detach")
            .arg(&users)
            .output()
            .unwrap();
        assert!(
            detached.status.success(),
            "{}",
            String::from_utf8_lossy(&detached.stderr)
        );
        fs::create_dir_all(&users).unwrap();
        fs::write(&cross, &kept).unwrap();
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&cross, b"cross", &device_key, &file_key);
    }

    /// The cross-volume refusal on every Unix, Linux CI included: the temp
    /// goes, the original stays, the sentence names the file, the private
    /// directory and the remedy, and the next start migrates the file.
    #[test]
    fn a_cross_volume_rewrite_is_refused_by_name_on_every_unix() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x76; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        set_localhost_migration_write_error(Some(libc::EXDEV));
        let err = localhost_provider_bridge_config(root.path(), &device_key).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Users/note.bin could not be written: it and identity/localhost-file-migration are on different volumes, and a rewrite cannot cross volumes. Put both on the Home folder's volume: move the folder or file that is on another volume into a plain folder on the Home folder's volume, then restart."
        );
        assert_eq!(fs::read(&note).unwrap(), planted);
        let private = root.path().join("identity/localhost-file-migration");
        for entry in fs::read_dir(&private).unwrap() {
            let name = entry.unwrap().file_name();
            assert_eq!(name, "journal", "temp left behind: {name:?}");
        }
        set_localhost_migration_write_error(None);
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
    }

    #[test]
    fn wrong_types_and_directory_links_name_a_remedy_and_a_restart_follows_it() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x95; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let file_root = TempDir::new().unwrap();
        fs::write(file_root.path().join("Users"), b"not-a-directory").unwrap();
        expect_refusal(
            file_root.path(),
            &device_key,
            "Users is not a directory. Replace it with a directory, then restart.",
            true,
        );
        fs::remove_file(file_root.path().join("Users")).unwrap();
        let note = file_root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"after-directory");
        migrate_again(file_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &note,
            b"after-directory",
            &device_key,
            &file_key,
        );

        let marker_root = TempDir::new().unwrap();
        let marker_note = marker_root.path().join("Local/note.bin");
        plant_device_envelope(&marker_note, &device_key, b"after-marker");
        fs::create_dir_all(marker_root.path().join("identity")).unwrap();
        fs::create_dir(marker_root.path().join("identity/localhost-file-key-v1")).unwrap();
        expect_refusal(
            marker_root.path(),
            &device_key,
            "identity/localhost-file-key-v1 is not a file. Remove the directory, then restart.",
            false,
        );
        assert!(marker_root
            .path()
            .join("identity/localhost-file-key-v1")
            .is_dir());
        fs::remove_dir(marker_root.path().join("identity/localhost-file-key-v1")).unwrap();
        migrate_again(marker_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &marker_note,
            b"after-marker",
            &device_key,
            &file_key,
        );

        let linked_root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("kept.bin");
        fs::write(&outside_file, b"outside-bytes").unwrap();
        std::os::unix::fs::symlink(outside.path(), linked_root.path().join("Users")).unwrap();
        expect_refusal(
            linked_root.path(),
            &device_key,
            "Users is a directory link. Replace the link with a directory, then restart.",
            true,
        );
        assert_eq!(fs::read(&outside_file).unwrap(), b"outside-bytes");
        fs::remove_file(linked_root.path().join("Users")).unwrap();
        let linked_note = linked_root.path().join("Users/note.bin");
        plant_device_envelope(&linked_note, &device_key, b"after-link");
        migrate_again(linked_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &linked_note,
            b"after-link",
            &device_key,
            &file_key,
        );
        assert_eq!(fs::read(&outside_file).unwrap(), b"outside-bytes");

        let identity_root = TempDir::new().unwrap();
        let identity_note = identity_root.path().join("Local/note.bin");
        plant_device_envelope(&identity_note, &device_key, b"after-identity");
        let elsewhere = TempDir::new().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), identity_root.path().join("identity"))
            .unwrap();
        expect_refusal(
            identity_root.path(),
            &device_key,
            "identity is a directory link. Replace the link with a directory, then restart.",
            true,
        );
        assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
        fs::remove_file(identity_root.path().join("identity")).unwrap();
        fs::create_dir(identity_root.path().join("identity")).unwrap();
        migrate_again(identity_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &identity_note,
            b"after-identity",
            &device_key,
            &file_key,
        );
        assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
    }

    fn second_host_data_dir(home: &std::path::Path, xdg: &std::path::Path) -> std::path::PathBuf {
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/elastos")
        } else if cfg!(target_os = "windows") {
            home.join("AppData/Roaming/elastos")
        } else {
            xdg.join("elastos")
        }
    }

    fn second_host_child(kind: &str) {
        let expect = std::path::PathBuf::from(std::env::var("ELASTOS_P24_EXPECT_DATA").unwrap());
        let got = elastos_server::sources::default_data_dir();
        assert_eq!(
            got, expect,
            "the child data folder does not match the locked one"
        );
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                match kind {
                    "gateway" => {
                        crate::gateway_entry::run_gateway(
                            "127.0.0.1:1".to_string(),
                            false,
                            None,
                            None,
                        )
                        .await
                    }
                    "public" => {
                        crate::gateway_entry::run_gateway(
                            "127.0.0.1:1".to_string(),
                            true,
                            None,
                            None,
                        )
                        .await
                    }
                    "browser" => crate::gateway_entry::run_browser_home(false).await,
                    other => panic!("unknown host kind {other}"),
                }
            })
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("another ElastOS host already owns"), "{text}");
        assert!(
            !expect.join("identity").exists(),
            "the second host created identity before the lock refused it"
        );
        eprintln!("SL_R9_SECOND_HOST_REFUSED {kind}");
    }

    #[test]
    fn a_second_host_is_refused_after_the_lock_and_leaves_identity_alone() {
        if let Ok(kind) = std::env::var("ELASTOS_P24_SECOND_HOST") {
            second_host_child(&kind);
            return;
        }
        let home = TempDir::new().unwrap();
        let xdg = TempDir::new().unwrap();
        let data = second_host_data_dir(home.path(), xdg.path());
        fs::create_dir_all(&data).unwrap();
        let _lock =
            elastos_server::host_lock::acquire_host_process_lock(&data, "serve", "127.0.0.1:1")
                .unwrap();
        let test = format!(
            "{}::a_second_host_is_refused_after_the_lock_and_leaves_identity_alone",
            module_path!().split_once("::").unwrap().1
        );
        for kind in ["gateway", "public", "browser"] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", xdg.path())
                .env("ELASTOS_P24_SECOND_HOST", kind)
                .env("ELASTOS_P24_EXPECT_DATA", &data)
                .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let started = std::time::Instant::now();
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if started.elapsed() > std::time::Duration::from_secs(60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{kind} did not exit within 60s");
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            };
            let mut stderr = String::new();
            let mut stdout = String::new();
            use std::io::Read;
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut stderr)
                .unwrap();
            child
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut stdout)
                .unwrap();
            assert!(
                status.success(),
                "{kind} second host failed\nstdout {stdout}\nstderr {stderr}"
            );
            assert!(
                stderr.contains(&format!("SL_R9_SECOND_HOST_REFUSED {kind}")),
                "{kind} stderr {stderr}"
            );
            assert!(!data.join("identity").exists(), "{kind} created identity");
        }
    }

    #[test]
    fn large_localhost_tree_migrates_once_and_second_start_does_not_rewrite() {
        let device_key = [0x77; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let count = 1000;
        for index in 0..count {
            let plaintext = format!("bulk-{index}");
            plant_device_envelope(
                &root.join(format!("Users/bulk/f{index:04}.bin")),
                &device_key,
                plaintext.as_bytes(),
            );
        }
        fs::create_dir_all(root.join("Users/bulk/nested")).unwrap();
        for index in 0..10 {
            plant_device_envelope(
                &root.join(format!("Users/bulk/nested/n{index}.bin")),
                &device_key,
                b"nested",
            );
        }
        fs::write(root.join("Users/bulk/plain.txt"), b"leave-me").unwrap();

        let config = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(config.encryption_key, hex::encode(file_key));
        for index in [0, 1, count - 1] {
            let plaintext = format!("bulk-{index}");
            let path = root.join(format!("Users/bulk/f{index:04}.bin"));
            assert_envelope_opens_with_exactly_one_key(
                &path,
                plaintext.as_bytes(),
                &device_key,
                &file_key,
            );
        }
        assert_envelope_opens_with_exactly_one_key(
            &root.join("Users/bulk/nested/n0.bin"),
            b"nested",
            &device_key,
            &file_key,
        );
        assert_eq!(
            fs::read(root.join("Users/bulk/plain.txt")).unwrap(),
            b"leave-me"
        );
        let sample = fs::read(root.join("Users/bulk/f0000.bin")).unwrap();
        let tail =
            fs::read(root.join(format!("Users/bulk/f{index:04}.bin", index = count - 1))).unwrap();
        let again = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(again.encryption_key, hex::encode(file_key));
        assert_eq!(fs::read(root.join("Users/bulk/f0000.bin")).unwrap(), sample);
        assert_eq!(
            fs::read(root.join(format!("Users/bulk/f{index:04}.bin", index = count - 1))).unwrap(),
            tail
        );
        assert_current_marker(root, &device_key);
        assert_no_localhost_rewrite_temps(root);
    }

    #[test]
    fn file_changed_during_the_walk_keeps_the_new_bytes_and_stops_start() {
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x79; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let alpha = root.join("Users/a.bin");
        let beta = root.join("Users/b.bin");
        let original_alpha = plant_device_envelope(&alpha, &device_key, b"alpha");
        let original_beta = plant_device_envelope(&beta, &device_key, b"beta");
        set_localhost_migration_before_replace(Some(Box::new(move |path: &std::path::Path| {
            if path.file_name().and_then(|name| name.to_str()) != Some("b.bin") {
                return;
            }
            let sealed =
                localhost_provider::encrypt_bytes(&device_key, b"changed-during-walk").unwrap();
            let swap = path.with_file_name(".b.bin.swap");
            fs::write(&swap, &sealed).unwrap();
            fs::rename(&swap, path).unwrap();
        })));
        let err = localhost_provider_bridge_config(root, &device_key).unwrap_err();
        set_localhost_migration_before_replace(None);
        assert!(err.to_string().contains("changed while read"), "{err}");
        assert!(err.to_string().contains("b.bin"), "{err}");
        assert_ne!(fs::read(&beta).unwrap(), original_beta);
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&beta).unwrap()).unwrap(),
            b"changed-during-walk"
        );
        assert_eq!(fs::read(&alpha).unwrap(), original_alpha);
        assert!(!root.join("identity/localhost-file-key-v1").exists());

        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&alpha, b"alpha", &device_key, &file_key);
        assert_envelope_opens_with_exactly_one_key(
            &beta,
            b"changed-during-walk",
            &device_key,
            &file_key,
        );
        assert!(localhost_provider::decrypt_bytes(&device_key, &fs::read(&beta).unwrap()).is_err());
        assert_current_marker(root, &device_key);
        assert_no_localhost_rewrite_temps(root);
    }

    #[test]
    fn file_swapped_after_the_temp_sync_keeps_the_new_bytes() {
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x78; 32];
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let note = root.join("Users/late.bin");
        let original = plant_device_envelope(&note, &device_key, b"before");
        set_localhost_migration_before_rename(Some(Box::new(move |path: &std::path::Path| {
            if path.file_name().and_then(|name| name.to_str()) != Some("late.bin") {
                return;
            }
            let sealed = localhost_provider::encrypt_bytes(&device_key, b"after-sync").unwrap();
            let swap = path.with_file_name(".late.bin.swap");
            fs::write(&swap, &sealed).unwrap();
            fs::rename(&swap, path).unwrap();
        })));
        let err = localhost_provider_bridge_config(root, &device_key).unwrap_err();
        set_localhost_migration_before_rename(None);
        let text = err.to_string();
        assert!(text.contains("changed while read"), "{text}");
        assert!(text.contains("Users/late.bin"), "{text}");
        assert!(!text.contains("could not be written"), "{text}");
        assert_ne!(fs::read(&note).unwrap(), original);
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&note).unwrap()).unwrap(),
            b"after-sync"
        );
        assert!(!root.join("identity/localhost-file-key-v1").exists());
        assert_no_localhost_rewrite_temps(root);
        let private_dir = root.join("identity/localhost-file-migration");
        let mut names = fs::read_dir(&private_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            vec!["journal".to_string()],
            "private directory entries: {names:?}"
        );
    }

    /// A device-key envelope whose `version` key is the JSON escape
    /// `\u0076ersion`. The opener accepts it. Migration must rewrite it
    /// before the marker, or the next start leaves it on the device key.
    #[test]
    fn an_escaped_version_key_is_migrated_and_opens_with_the_file_key() {
        let device_key = [0x46; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let note = root.join("Users/note.bin");
        let sealed = plant_device_envelope(&note, &device_key, b"kept");
        let text = String::from_utf8(sealed).unwrap();
        let escaped = text.replacen("\"version\"", "\"\\u0076ersion\"", 1);
        assert_ne!(escaped, text);
        fs::write(&note, escaped.as_bytes()).unwrap();
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, escaped.as_bytes()).unwrap(),
            b"kept",
            "the old reader rejected an escaped version key"
        );
        let config = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(config.encryption_key, hex::encode(file_key));
        let migrated = fs::read(&note).unwrap();
        assert!(
            localhost_provider::decrypt_bytes(&device_key, &migrated).is_err(),
            "Users/note.bin stayed on the device key after the marker"
        );
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &note, "Users/note.bin")
                .unwrap(),
            b"kept"
        );
        assert_current_marker(root, &device_key);
        let again = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(again.encryption_key, hex::encode(file_key));
        assert_eq!(fs::read(&note).unwrap(), migrated);
        assert_no_localhost_rewrite_temps(root);
    }

    #[test]
    fn raw_device_key_is_not_used_again_after_migration() {
        let device_key = [0x7a; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let note = root.join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"already-moved");
        let config = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(config.encryption_key, hex::encode(file_key));
        assert_ne!(config.encryption_key, hex::encode(device_key));
        let migrated = fs::read(&note).unwrap();
        assert!(localhost_provider::decrypt_bytes(&device_key, &migrated).is_err());
        assert_eq!(
            localhost_provider::decrypt_bytes(&file_key, &migrated).unwrap(),
            b"already-moved"
        );

        let later = localhost_provider::encrypt_bytes(&device_key, b"written-after").unwrap();
        fs::create_dir_all(root.join("Local")).unwrap();
        fs::write(root.join("Local/later.bin"), &later).unwrap();
        fs::remove_file(root.join("identity/localhost-file-key-v1")).unwrap();
        let again = localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(again.encryption_key, hex::encode(file_key));
        assert_ne!(fs::read(root.join("Local/later.bin")).unwrap(), later);
        assert_eq!(
            localhost_provider::decrypt_bytes(
                &file_key,
                &fs::read(root.join("Local/later.bin")).unwrap()
            )
            .unwrap(),
            b"written-after"
        );
        assert!(localhost_provider::decrypt_bytes(
            &device_key,
            &fs::read(root.join("Local/later.bin")).unwrap()
        )
        .is_err());
        assert_eq!(fs::read(&note).unwrap(), migrated);
        assert_current_marker(root, &device_key);
    }

    struct LocalAppsGuard(std::sync::MutexGuard<'static, ()>);

    impl LocalAppsGuard {
        fn lock() -> Self {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let guard = Self(LOCK.lock().unwrap_or_else(|err| err.into_inner()));
            guard
        }
    }

    impl Drop for LocalAppsGuard {
        fn drop(&mut self) {
            let _kept = &self.0;
            // The selective guard lives in the library's test build. This binary
            // links the library without that build, and holds this mutex for the
            // whole test, so clearing the map removes only this test's keys.
            elastos_server::local_apps::clear_local_apps_refusals();
        }
    }

    fn start_after_prepare_refusal(root: &std::path::Path) -> String {
        let gateway = include_str!("gateway_cmd.rs");
        assert_eq!(
            gateway.matches("prepare_files(&data_dir)?;").count(),
            2,
            "gateway and its public mode must call prepare"
        );
        let entry = include_str!("gateway_entry.rs");
        assert!(entry.contains("pub async fn run_gateway("));
        assert!(entry.contains("pub async fn run_browser_home("));
        assert_eq!(entry.matches("prepare_localhost_files").count(), 2);
        let serve = include_str!("serve_cmd.rs");
        assert!(serve.contains("setup_server_infrastructure(&runtime)"));
        let infra = include_str!("server_infra.rs");
        let prep = infra
            .find("prepare_localhost_files(&data_dir)?;")
            .expect("prepare");
        let roots = infra
            .find("ensure_file_backed_roots(&data_dir).ok();")
            .expect("roots");
        assert!(prep < roots, "roots are created before prepare returns");
        crate::localhost_file_migration::prepare_localhost_files(root)
            .expect("a refusal stopped Home");
        // The gateway order: prepare, then one read covers auth and principal roots.
        // The server start checks auth again, because that entry also loads it.
        elastos_server::gateway_cmd::verify_ready_after_prepare(root).expect("verify stopped Home");
        elastos_server::gateway_cmd::verify_auth_audit_after_prepare(root)
            .expect("the server start stopped Home");
        let auth = include_str!("auth.rs");
        let at = auth
            .find("pub fn verify_auth_audit_chain_ready")
            .expect("audit check");
        assert!(
            !auth[at..at + 180].contains("refusal_leaves_elastos_unmade"),
            "auth.rs skipped a refused prepare"
        );
        if elastos_server::local_apps::local_apps_refusal(root).is_none() {
            ensure_file_backed_roots(root).ok();
        }
        let sentence =
            elastos_server::local_apps::local_apps_refusal(root).expect("local apps stayed on");
        let line = elastos_server::local_apps::local_apps_health_line(&sentence);
        assert!(line.contains("Local apps are off."), "{line}");
        assert!(line.contains(&sentence), "{line}");
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(!root.join(name).exists(), "{name} was created");
        }
        home_stays_up(root, &sentence);
        sentence
    }

    fn home_stays_up(root: &std::path::Path, sentence: &str) {
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root).as_deref(),
            Some(sentence)
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let body = elastos_server::api::routes::health().await;
            assert_eq!(serde_json::to_value(body.0).unwrap()["status"], "ok");
            let provider = RefusingLocalhostProvider::new(sentence.to_string());
            match elastos_runtime::provider::Provider::send_raw(&provider, &serde_json::json!({}))
                .await
                .unwrap_err()
            {
                provider::ProviderError::Provider(text) => {
                    assert_eq!(
                        elastos_server::local_apps::sentence_from_local_apps_provider_error(&text),
                        Some(sentence)
                    );
                }
                other => panic!("{other}"),
            }
        });
    }

    fn expect_refusal(
        root: &std::path::Path,
        device_key: &[u8; 32],
        sentence: &str,
        marker_absent: bool,
    ) {
        match localhost_bringup(root, device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, sentence),
            LocalhostBringup::Start(_) => panic!("local apps started for {sentence}"),
        }
        home_stays_up(root, sentence);
        if marker_absent {
            assert!(!root.join("identity/localhost-file-key-v1").exists());
        }
    }

    #[test]
    fn a_bad_file_in_one_home_does_not_turn_off_another() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = LocalAppsGuard::lock();
        let bad_key = [0x31; 32];
        let good_key = [0x32; 32];
        let bad = TempDir::new().unwrap();
        let good = TempDir::new().unwrap();
        let secret = bad.path().join("Users/secret.bin");
        let original = plant_device_envelope(&secret, &bad_key, b"hidden");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let note = good.path().join("Users/note.bin");
        plant_device_envelope(&note, &good_key, b"visible");

        let bad_sentence = match localhost_bringup(bad.path(), &bad_key) {
            LocalhostBringup::Refuse(sentence) => sentence,
            LocalhostBringup::Start(_) => panic!("the bad Home started local apps"),
        };
        assert!(bad_sentence.contains("Users/secret.bin"), "{bad_sentence}");
        assert!(bad_sentence.contains("not readable"), "{bad_sentence}");
        match localhost_bringup(good.path(), &good_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("the good Home was turned off: {got}"),
        }
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(bad.path()).as_deref(),
            Some(bad_sentence.as_str())
        );
        assert!(elastos_server::local_apps::local_apps_refusal(good.path()).is_none());

        let bad_registry = Arc::new(provider::ProviderRegistry::new());
        let good_registry = Arc::new(provider::ProviderRegistry::new());
        let storage = |registry, data_dir: &std::path::Path| {
            elastos_server::api::handlers::storage::ProviderStorageState {
                data_dir: data_dir.to_path_buf(),
                registry,
                audit_log: None,
                capability_manager: None,
                storage_quota_mb: 0,
            }
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let session =
                || axum::Extension(session::Session::new(session::SessionType::Shell, None));
            let path = || axum::extract::Path("MyWebSite/index.html".to_string());
            let bad_route = elastos_server::api::handlers::storage::read_file(
                axum::extract::State(storage(bad_registry, bad.path())),
                session(),
                axum::http::HeaderMap::new(),
                path(),
            )
            .await;
            match bad_route {
                Err(elastos_server::api::handlers::storage::StorageApiError::LocalApps(got)) => {
                    assert_eq!(got, bad_sentence);
                }
                other => panic!("bad Home route: {other:?}"),
            }
            let good_route = elastos_server::api::handlers::storage::read_file(
                axum::extract::State(storage(good_registry, good.path())),
                session(),
                axum::http::HeaderMap::new(),
                path(),
            )
            .await;
            if let Err(elastos_server::api::handlers::storage::StorageApiError::LocalApps(got)) =
                good_route
            {
                panic!("good Home route was turned off: {got}");
            }
        });

        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&secret).unwrap(), original);
        assert!(!bad.path().join("identity/localhost-file-key-v1").exists());
        assert_envelope_opens_with_exactly_one_key(
            &note,
            b"visible",
            &good_key,
            &expected_localhost_file_key(&good_key),
        );
    }

    fn migrate_again(root: &std::path::Path, device_key: &[u8; 32]) {
        match localhost_bringup(root, device_key) {
            LocalhostBringup::Start(_) => {
                // Product clears only in apply(); tests that skip apply clear here.
                elastos_server::local_apps::set_local_apps_refusal(root, None);
            }
            LocalhostBringup::Refuse(got) => panic!("{got}"),
        }
    }

    fn sentence(relative: &str, cause: &str) -> String {
        if cause == "does not decrypt" {
            return format!(
                "{relative} does not decrypt. Restore identity/device.key, or move the file out of the folder, then restart."
            );
        }
        let remedy = match cause {
            "not readable" => "Make it readable, then restart.",
            "linked" => "Replace the link with a regular file, then restart.",
            "changed while read" => "Leave it unchanged, then restart.",
            "not a regular file" => "Replace it with a regular file, then restart.",
            "larger than this process can read" => "Move it out of the folder, then restart.",
            other => panic!("no remedy for {other}"),
        };
        format!("{relative} is {cause}. {remedy}")
    }

    fn home_is_up(root: &std::path::Path) {
        assert!(elastos_server::local_apps::local_apps_refusal(root).is_none());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let body = elastos_server::api::routes::health().await;
            assert_eq!(serde_json::to_value(body.0).unwrap()["status"], "ok");
        });
    }

    #[test]
    fn each_migration_cause_keeps_home_healthy_and_a_restart_migrates() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x91; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let unread = TempDir::new().unwrap();
        let secret = unread.path().join("Users/secret.bin");
        let original = plant_device_envelope(&secret, &device_key, b"hidden");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        expect_refusal(
            unread.path(),
            &device_key,
            &sentence("Users/secret.bin", "not readable"),
            true,
        );
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&secret).unwrap(), original);
        match localhost_bringup(unread.path(), &device_key) {
            LocalhostBringup::Start(config) => {
                assert_eq!(config.encryption_key, hex::encode(file_key));
                elastos_server::local_apps::set_local_apps_refusal(unread.path(), None);
            }
            LocalhostBringup::Refuse(got) => panic!("{got}"),
        }
        assert!(elastos_server::local_apps::local_apps_refusal(unread.path()).is_none());
        assert_envelope_opens_with_exactly_one_key(&secret, b"hidden", &device_key, &file_key);
        assert_current_marker(unread.path(), &device_key);

        let linked = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let creds = outside.path().join("cred.bin");
        fs::write(&creds, b"outside").unwrap();
        fs::create_dir_all(linked.path().join("Users")).unwrap();
        std::os::unix::fs::symlink(&creds, linked.path().join("Users/alias.json")).unwrap();
        expect_refusal(
            linked.path(),
            &device_key,
            &sentence("Users/alias.json", "linked"),
            true,
        );
        assert_eq!(fs::read(&creds).unwrap(), b"outside");
        fs::remove_file(linked.path().join("Users/alias.json")).unwrap();
        let alias = linked.path().join("Users/alias.json");
        plant_device_envelope(&alias, &device_key, b"alias");
        migrate_again(linked.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&alias, b"alias", &device_key, &file_key);

        let changed = TempDir::new().unwrap();
        let _clear = ClearLocalhostMigrationFaults;
        let beta = changed.path().join("Users/b.bin");
        plant_device_envelope(&changed.path().join("Users/a.bin"), &device_key, b"alpha");
        plant_device_envelope(&beta, &device_key, b"beta");
        set_localhost_migration_before_replace(Some(Box::new(move |path: &std::path::Path| {
            if path.file_name().and_then(|name| name.to_str()) != Some("b.bin") {
                return;
            }
            let sealed =
                localhost_provider::encrypt_bytes(&device_key, b"changed-during-walk").unwrap();
            let swap = path.with_file_name(".b.bin.swap");
            fs::write(&swap, &sealed).unwrap();
            fs::rename(&swap, path).unwrap();
        })));
        expect_refusal(
            changed.path(),
            &device_key,
            &sentence("Users/b.bin", "changed while read"),
            true,
        );
        set_localhost_migration_before_replace(None);
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&beta).unwrap()).unwrap(),
            b"changed-during-walk"
        );
        migrate_again(changed.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(
            &beta,
            b"changed-during-walk",
            &device_key,
            &file_key,
        );

        let foreign = TempDir::new().unwrap();
        let bad = foreign.path().join("Users/bad.bin");
        let sealed = localhost_provider::encrypt_bytes(&[0x42; 32], b"other").unwrap();
        fs::create_dir_all(bad.parent().unwrap()).unwrap();
        fs::write(&bad, &sealed).unwrap();
        expect_refusal(
            foreign.path(),
            &device_key,
            &sentence("Users/bad.bin", "does not decrypt"),
            true,
        );
        assert_eq!(fs::read(&bad).unwrap(), sealed);
        fs::remove_file(&bad).unwrap();
        plant_device_envelope(&bad, &device_key, b"fixed");
        migrate_again(foreign.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&bad, b"fixed", &device_key, &file_key);

        let huge = TempDir::new().unwrap();
        let big = huge.path().join("Users/big.bin");
        fs::create_dir_all(big.parent().unwrap()).unwrap();
        fs::write(&big, b"plain-video").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        migrate_again(huge.path(), &device_key);
        assert!(fs::read(&big).unwrap().starts_with(b"plain-video"));
        assert_eq!(fs::metadata(&big).unwrap().len(), 32 * 1024 * 1024 + 1);
        let over = huge.path().join("Users/over.bin");
        let envelope = localhost_provider::encrypt_bytes(&device_key, b"too-big").unwrap();
        fs::write(&over, &envelope).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&over)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        fs::remove_file(huge.path().join("identity/localhost-file-key-v1")).unwrap();
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        elastos_server::local_apps::clear_local_apps_refusals();
        match localhost_bringup(huge.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(
                got,
                "Users/over.bin is cut off or damaged. Move it out of the folder, then restart."
            ),
            LocalhostBringup::Start(_) => panic!("a damaged old file left local apps on"),
        }
        let read = take_localhost_migration_bytes_read();
        let opens = take_localhost_migration_opens();
        // Marker was dropped, so the settled plain file is opened for its header too.
        assert_eq!(opens, 2, "opens={opens}");
        assert!(
            read >= fs::metadata(&over).unwrap().len(),
            "an old header under the hard limit was not opened: {read}"
        );
        let over_err =
            localhost_provider::read_sealed_localhost_file(&file_key, &over, "Users/over.bin")
                .unwrap_err()
                .to_string();
        assert_eq!(
            over_err,
            "Users/over.bin is cut off. Move it aside, or remove it."
        );
        let big_opened =
            localhost_provider::read_sealed_localhost_file(&file_key, &big, "Users/big.bin")
                .unwrap();
        assert!(big_opened.starts_with(b"plain-video"));
        assert_eq!(big_opened.len(), 32 * 1024 * 1024 + 1);
        assert_eq!(fs::metadata(&over).unwrap().len(), 32 * 1024 * 1024 + 1);
        let mut prefix = vec![0u8; envelope.len()];
        std::io::Read::read_exact(&mut std::fs::File::open(&over).unwrap(), &mut prefix).unwrap();
        assert_eq!(prefix, envelope);
        fs::rename(&over, huge.path().join("over.bin.aside")).unwrap();
        elastos_server::local_apps::clear_local_apps_refusals();
        migrate_again(huge.path(), &device_key);
        home_is_up(huge.path());
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        migrate_again(huge.path(), &device_key);
        assert_eq!(take_localhost_migration_bytes_read(), 0);
        assert_eq!(take_localhost_migration_opens(), 0);
        let small = huge.path().join("Users/small.bin");
        plant_device_envelope(&small, &device_key, b"small");
        fs::remove_file(huge.path().join("identity/localhost-file-key-v1")).unwrap();
        migrate_again(huge.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&small, b"small", &device_key, &file_key);
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &small, "Users/small.bin")
                .unwrap(),
            b"small"
        );
        assert!(fs::read(&big).unwrap().starts_with(b"plain-video"));
        home_is_up(huge.path());

        let fifo_root = TempDir::new().unwrap();
        let pipe = fifo_root.path().join("Users/pipe");
        fs::create_dir_all(pipe.parent().unwrap()).unwrap();
        let c_path = CString::new(pipe.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        expect_refusal(
            fifo_root.path(),
            &device_key,
            "Users/pipe is a pipe. Remove the pipe, then restart.",
            true,
        );
        assert!(fs::symlink_metadata(&pipe).unwrap().file_type().is_fifo());
        fs::remove_file(&pipe).unwrap();
        plant_device_envelope(&pipe, &device_key, b"was-fifo");
        migrate_again(fifo_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&pipe, b"was-fifo", &device_key, &file_key);
    }

    #[test]
    fn marker_fingerprint_covers_downgrade_restore_forge_and_copy() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x92; 32];
        let other_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let downgrade = TempDir::new().unwrap();
        let note = downgrade.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"first");
        localhost_provider_bridge_config(downgrade.path(), &device_key).unwrap();
        fs::write(
            downgrade.path().join("identity/localhost-file-key-v1"),
            b"elastos-localhost-file-v1\n",
        )
        .unwrap();
        let later = localhost_provider::encrypt_bytes(&device_key, b"from-old-build").unwrap();
        fs::write(downgrade.path().join("Users/later.bin"), &later).unwrap();
        localhost_provider_bridge_config(downgrade.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(
            &downgrade.path().join("Users/later.bin"),
            b"from-old-build",
            &device_key,
            &file_key,
        );
        assert_envelope_opens_with_exactly_one_key(&note, b"first", &device_key, &file_key);
        assert_current_marker(downgrade.path(), &device_key);

        let restored = TempDir::new().unwrap();
        let kept = restored.path().join("Users/note.bin");
        plant_device_envelope(&kept, &device_key, b"restored");
        localhost_provider_bridge_config(restored.path(), &device_key).unwrap();
        let before = fs::read(&kept).unwrap();
        let marker_before =
            fs::read(restored.path().join("identity/localhost-file-key-v1")).unwrap();
        let mismatch = "identity/localhost-file-key-v1 does not match this Home (restored or copied folder, changed device key). Restore the matching identity/device.key, or move AppCapsules, ElastOS, Local, Users, and UsersAI aside to start empty, then restart.".to_string();
        expect_refusal(restored.path(), &other_key, &mismatch, false);
        assert_eq!(fs::read(&kept).unwrap(), before);
        assert_eq!(
            fs::read(restored.path().join("identity/localhost-file-key-v1")).unwrap(),
            marker_before
        );

        let forged = TempDir::new().unwrap();
        let forged_note = forged.path().join("Users/note.bin");
        let forged_bytes = plant_device_envelope(&forged_note, &device_key, b"forged");
        fs::create_dir_all(forged.path().join("identity")).unwrap();
        fs::write(
            forged.path().join("identity/localhost-file-key-v1"),
            b"elastos-localhost-file-v1 9 aa\n",
        )
        .unwrap();
        expect_refusal(
            forged.path(),
            &device_key,
            "identity/localhost-file-key-v1 is not the migration record. Delete identity/localhost-file-key-v1, then restart.",
            false,
        );
        assert_eq!(fs::read(&forged_note).unwrap(), forged_bytes);
        assert!(!forged
            .path()
            .join("identity/localhost-file-key.lock")
            .exists());

        let source = TempDir::new().unwrap();
        plant_device_envelope(
            &source.path().join("Users/note.bin"),
            &device_key,
            b"source",
        );
        localhost_provider_bridge_config(source.path(), &device_key).unwrap();
        let copied = fs::read(source.path().join("identity/localhost-file-key-v1")).unwrap();
        let dest = TempDir::new().unwrap();
        let dest_note = dest.path().join("Users/note.bin");
        let dest_bytes = plant_device_envelope(&dest_note, &other_key, b"dest");
        fs::create_dir_all(dest.path().join("identity")).unwrap();
        fs::write(dest.path().join("identity/localhost-file-key-v1"), &copied).unwrap();
        expect_refusal(dest.path(), &other_key, &mismatch, false);
        assert_eq!(fs::read(&dest_note).unwrap(), dest_bytes);
        assert_eq!(
            localhost_provider::decrypt_bytes(&other_key, &dest_bytes).unwrap(),
            b"dest"
        );
        assert!(!dest
            .path()
            .join("identity/localhost-file-key.lock")
            .exists());
    }

    #[test]
    fn startup_decides_the_marker_before_it_recreates_the_five_roots() {
        let _guard = LocalAppsGuard::lock();
        let old_key = [0xc1; 32];
        let new_key = [0xc2; 32];
        let old_file_key = expected_localhost_file_key(&old_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &old_key, b"kept");
        localhost_provider_bridge_config(root.path(), &old_key).unwrap();
        let sealed = fs::read(&note).unwrap();
        plant_device_key(root.path(), &new_key);
        fs::set_permissions(
            root.path().join("identity/device.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let aside = root.path().join("Users.aside");
        fs::rename(root.path().join("Users"), &aside).unwrap();
        crate::localhost_file_migration::prepare_localhost_files(root.path()).unwrap();
        assert_current_marker(root.path(), &new_key);
        assert!(!root.path().join("Users").exists());
        ensure_file_backed_roots(root.path()).unwrap();
        let auth = root.path().join("ElastOS/System/Auth");
        fs::create_dir_all(&auth).unwrap();
        let lock = auth.join("audit-chain-required.json.lock");
        fs::write(&lock, b"lock").unwrap();
        migrate_again(root.path(), &new_key);
        home_is_up(root.path());
        assert_current_marker(root.path(), &new_key);
        assert_eq!(fs::read(&lock).unwrap(), b"lock");
        assert_eq!(fs::read(aside.join("note.bin")).unwrap(), sealed);
        assert_eq!(
            localhost_provider::decrypt_bytes(&old_file_key, &sealed).unwrap(),
            b"kept"
        );

        let left = TempDir::new().unwrap();
        plant_device_key(left.path(), &new_key);
        fs::create_dir_all(left.path().join("Users")).unwrap();
        let marker_path = left.path().join("identity/localhost-file-key-v1");
        fs::write(
            &marker_path,
            crate::localhost_file_migration::localhost_marker_record(&expected_localhost_file_key(
                &old_key,
            )),
        )
        .unwrap();
        let marker_before = fs::read(&marker_path).unwrap();
        crate::localhost_file_migration::prepare_localhost_files(left.path()).unwrap();
        ensure_file_backed_roots(left.path()).unwrap();
        match localhost_bringup(left.path(), &new_key) {
            LocalhostBringup::Refuse(got) => {
                assert!(got.contains("does not match this Home"), "{got}");
            }
            LocalhostBringup::Start(_) => panic!("an empty root left in place started empty"),
        }
        assert_eq!(fs::read(&marker_path).unwrap(), marker_before);
    }

    #[test]
    fn mismatch_remedies_restore_the_key_or_start_empty() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0xb1; 32];
        let other_key = [0xb2; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"kept");
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        let sealed = fs::read(&note).unwrap();
        let marker_path = root.path().join("identity/localhost-file-key-v1");
        let marker = fs::read(&marker_path).unwrap();
        let mismatch = "identity/localhost-file-key-v1 does not match this Home (restored or copied folder, changed device key). Restore the matching identity/device.key, or move AppCapsules, ElastOS, Local, Users, and UsersAI aside to start empty, then restart.";

        expect_refusal(root.path(), &other_key, mismatch, false);
        assert_eq!(fs::read(&note).unwrap(), sealed);
        assert_eq!(fs::read(&marker_path).unwrap(), marker);

        migrate_again(root.path(), &device_key);
        assert_eq!(fs::read(&note).unwrap(), sealed);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_eq!(fs::read(&marker_path).unwrap(), marker);

        fs::remove_file(&note).unwrap();
        fs::create_dir_all(root.path().join("AppCapsules")).unwrap();
        let lock = root.path().join("identity/localhost-file-key.lock");
        fs::remove_file(&lock).unwrap();
        expect_refusal(root.path(), &other_key, mismatch, false);
        assert_eq!(fs::read(&marker_path).unwrap(), marker);
        assert!(!lock.exists());

        fs::remove_dir_all(root.path().join("Users")).unwrap();
        expect_refusal(root.path(), &other_key, mismatch, false);
        assert_eq!(fs::read(&marker_path).unwrap(), marker);
        assert!(!lock.exists());

        let aside = root.path().with_file_name(format!(
            "{}-aside-AppCapsules",
            root.path().file_name().unwrap().to_string_lossy()
        ));
        fs::rename(root.path().join("AppCapsules"), &aside).unwrap();
        migrate_again(root.path(), &other_key);
        assert!(aside.is_dir());
        assert!(!root.path().join("AppCapsules").exists());
        assert!(!note.exists());
        assert_current_marker(root.path(), &other_key);
        fs::remove_dir_all(&aside).unwrap();
    }

    #[test]
    fn plaintext_that_resembles_an_envelope_is_left_alone() {
        let device_key = [0x94; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let look = root.join("Users/look.json");
        let named = root.join("Users/named.json");
        let real = root.join("Users/real.bin");
        fs::create_dir_all(named.parent().unwrap()).unwrap();
        // Plain JSON that mentions envelope keys but is not a device-key header prefix.
        let look_bytes = br#"{"note":"plain","nonce":"abcd","ciphertext":"zz"}"#;
        let named_bytes =
            br#"{"nonce":"00112233445566778899aabb","ciphertext":"00112233445566778899aabbccddeeff","version":1}"#;
        fs::write(&look, look_bytes).unwrap();
        fs::write(&named, named_bytes).unwrap();
        plant_device_envelope(&real, &device_key, b"real");
        assert!(localhost_provider::is_encrypted_envelope(named_bytes));
        assert!(!localhost_provider::is_encrypted_envelope(look_bytes));
        let err = localhost_provider_bridge_config(root, &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("Users/named.json"), "{text}");
        assert!(text.contains("does not decrypt"), "{text}");
        assert!(
            text.contains(
                "Restore identity/device.key, or move the file out of the folder, then restart.",
            ),
            "{text}"
        );
        assert!(!text.contains("Remove it"), "{text}");
        assert_eq!(fs::read(&look).unwrap(), look_bytes);
        assert_eq!(fs::read(&named).unwrap(), named_bytes);
        assert!(!root.join("identity/localhost-file-key-v1").exists());
        fs::remove_file(&named).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(fs::read(&look).unwrap(), look_bytes);
        assert_envelope_opens_with_exactly_one_key(&real, b"real", &device_key, &file_key);
        assert_current_marker(root, &device_key);
    }

    #[test]
    fn an_envelope_in_another_field_order_is_rewritten() {
        let device_key = [0x96; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let path = root.join("Users/reordered.bin");
        let sealed = localhost_provider::encrypt_bytes(&device_key, b"reordered").unwrap();
        let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        let object = value.as_object().unwrap();
        let mut reordered = serde_json::Map::new();
        reordered.insert("ciphertext".to_string(), object["ciphertext"].clone());
        reordered.insert("nonce".to_string(), object["nonce"].clone());
        reordered.insert("version".to_string(), object["version"].clone());
        let bytes = serde_json::to_vec(&serde_json::Value::Object(reordered)).unwrap();
        assert!(localhost_provider::is_encrypted_envelope(&bytes));
        assert!(
            !bytes.starts_with(br#"{"version":1,"nonce":""#),
            "the row must not use the compact field order"
        );
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &bytes).unwrap(),
            b"reordered"
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &bytes).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_ne!(fs::read(&path).unwrap(), bytes);
        assert_envelope_opens_with_exactly_one_key(&path, b"reordered", &device_key, &file_key);
        assert_current_marker(root, &device_key);
    }

    #[test]
    fn a_large_plain_file_is_left_alone_and_an_over_cap_envelope_is_refused() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x94; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let plain = root.join("Users/video.bin");
        fs::create_dir_all(plain.parent().unwrap()).unwrap();
        fs::write(&plain, b"ftyp").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&plain)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert!(
            take_localhost_migration_bytes_read() <= 64,
            "the first start read a plain body"
        );
        assert_eq!(take_localhost_migration_opens(), 1);
        let mut head = [0u8; 4];
        std::io::Read::read_exact(&mut std::fs::File::open(&plain).unwrap(), &mut head).unwrap();
        assert_eq!(&head, b"ftyp");
        assert_eq!(fs::metadata(&plain).unwrap().len(), 32 * 1024 * 1024 + 1);
        assert_current_marker(root, &device_key);

        let brace = root.join("Users/brace.bin");
        fs::write(&brace, b"{not-an-envelope").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&brace)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        let over = root.join("Users/over.bin");
        let envelope = localhost_provider::encrypt_bytes(&device_key, b"too-big").unwrap();
        fs::write(&over, &envelope).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&over)
            .unwrap()
            .set_len(32 * 1024 * 1024 + 1)
            .unwrap();
        fs::remove_file(root.join("identity/localhost-file-key-v1")).unwrap();
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        let err = localhost_provider_bridge_config(root, &device_key)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "Users/over.bin is cut off or damaged. Move it out of the folder, then restart."
        );
        let read = take_localhost_migration_bytes_read();
        let opens = take_localhost_migration_opens();
        assert!(
            read > 32 * 1024 * 1024 && read < 40 * 1024 * 1024,
            "the old header was not opened once: {read}"
        );
        assert_eq!(opens, 2, "the settled plain file was opened: {opens}");
        let over_err =
            localhost_provider::read_sealed_localhost_file(&file_key, &over, "Users/over.bin")
                .unwrap_err()
                .to_string();
        assert_eq!(
            over_err,
            "Users/over.bin is cut off. Move it aside, or remove it."
        );
        assert_eq!(fs::metadata(&over).unwrap().len(), 32 * 1024 * 1024 + 1);
        let mut prefix = vec![0u8; envelope.len()];
        std::io::Read::read_exact(&mut std::fs::File::open(&over).unwrap(), &mut prefix).unwrap();
        assert_eq!(prefix, envelope);
        fs::rename(&over, root.join("over.bin.aside")).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        home_is_up(root);
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(take_localhost_migration_bytes_read(), 0);
        assert_eq!(take_localhost_migration_opens(), 0);
        let brace_opened =
            localhost_provider::read_sealed_localhost_file(&file_key, &brace, "Users/brace.bin")
                .unwrap();
        assert!(brace_opened.starts_with(b"{not-an-envelope"));
        let plain_opened =
            localhost_provider::read_sealed_localhost_file(&file_key, &plain, "Users/video.bin")
                .unwrap();
        assert!(plain_opened.starts_with(b"ftyp"));
        assert_eq!(plain_opened.len(), 32 * 1024 * 1024 + 1);
        let small = root.join("Users/small.bin");
        plant_device_envelope(&small, &device_key, b"small");
        fs::remove_file(root.join("identity/localhost-file-key-v1")).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&small, b"small", &device_key, &file_key);
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &small, "Users/small.bin")
                .unwrap(),
            b"small"
        );
        home_is_up(root);
    }

    #[test]
    fn a_write_failure_names_free_space_or_the_folder() {
        use std::os::unix::fs::PermissionsExt;

        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x93; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let full = TempDir::new().unwrap();
        let full_path = full.path().join("Users/full.bin");
        let planted = plant_device_envelope(&full_path, &device_key, b"keep");
        set_localhost_migration_write_error(Some(libc::ENOSPC));
        let err = localhost_provider_bridge_config(full.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("Users/full.bin could not be written"),
            "{text}"
        );
        assert!(text.contains("No space left on device"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        assert_eq!(fs::read(&full_path).unwrap(), planted);
        assert!(!full.path().join("identity/localhost-file-key-v1").exists());
        assert_no_localhost_rewrite_temps(full.path());
        set_localhost_migration_write_error(None);
        localhost_provider_bridge_config(full.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&full_path, b"keep", &device_key, &file_key);

        let locked = TempDir::new().unwrap();
        let locked_path = locked.path().join("Users/locked.bin");
        let planted = plant_device_envelope(&locked_path, &device_key, b"stay");
        let users = locked.path().join("Users");
        fs::set_permissions(&users, fs::Permissions::from_mode(0o555)).unwrap();
        struct RestoreMode {
            path: std::path::PathBuf,
        }
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = RestoreMode {
            path: users.clone(),
        };
        let err = localhost_provider_bridge_config(locked.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("Users/locked.bin could not be written"),
            "{text}"
        );
        assert!(text.contains("Permission denied"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        assert_eq!(fs::read(&locked_path).unwrap(), planted);
        assert!(!locked
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());
    }

    #[test]
    fn creating_the_identity_folder_or_the_lock_names_the_write_failure() {
        use std::os::unix::fs::PermissionsExt;

        let device_key = [0xc3; 32];
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"stay");
        struct RestoreMode {
            path: std::path::PathBuf,
        }
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore_root = RestoreMode {
            path: root.path().to_path_buf(),
        };
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let err = localhost_provider_bridge_config(root.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("identity could not be written"), "{text}");
        assert!(text.contains("Permission denied"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity").exists());

        let locked = TempDir::new().unwrap();
        let locked_note = locked.path().join("Users/note.bin");
        let planted = plant_device_envelope(&locked_note, &device_key, b"stay");
        let identity = locked.path().join("identity");
        fs::create_dir(&identity).unwrap();
        let _restore_identity = RestoreMode {
            path: identity.clone(),
        };
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o555)).unwrap();
        let err = localhost_provider_bridge_config(locked.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("identity/localhost-file-key.lock could not be written"),
            "{text}"
        );
        assert!(text.contains("Permission denied"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(fs::read(&locked_note).unwrap(), planted);
        assert!(!locked
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());

        let leftover = TempDir::new().unwrap();
        let users = leftover.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let temp_name = users.join(".note.bin.elastos-localhost-file-key-v1.tmp");
        fs::write(&temp_name, b"temp").unwrap();
        let note = users.join("note.bin");
        plant_device_envelope(&note, &device_key, b"stay");
        localhost_provider_bridge_config(leftover.path(), &device_key).unwrap();
        assert_eq!(fs::read(&temp_name).unwrap(), b"temp");
        assert_envelope_opens_with_exactly_one_key(
            &note,
            b"stay",
            &device_key,
            &expected_localhost_file_key(&device_key),
        );

        let _clear = ClearLocalhostMigrationFaults;
        let full_identity = TempDir::new().unwrap();
        let full_note = full_identity.path().join("Users/note.bin");
        let planted = plant_device_envelope(&full_note, &device_key, b"stay");
        set_localhost_migration_create_error(Some(libc::ENOSPC));
        let err = localhost_provider_bridge_config(full_identity.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("identity could not be written"), "{text}");
        assert!(text.contains("No space left on device"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        assert_eq!(fs::read(&full_note).unwrap(), planted);
        assert!(!full_identity.path().join("identity").exists());
        set_localhost_migration_create_error(None);
        localhost_provider_bridge_config(full_identity.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(
            &full_note,
            b"stay",
            &device_key,
            &expected_localhost_file_key(&device_key),
        );

        let full_lock = TempDir::new().unwrap();
        let lock_note = full_lock.path().join("Users/note.bin");
        let planted = plant_device_envelope(&lock_note, &device_key, b"stay");
        fs::create_dir(full_lock.path().join("identity")).unwrap();
        set_localhost_migration_create_error(Some(libc::ENOSPC));
        let err = localhost_provider_bridge_config(full_lock.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("identity/localhost-file-key.lock could not be written"),
            "{text}"
        );
        assert!(text.contains("No space left on device"), "{text}");
        assert!(
            text.contains("Free space, or fix the folder's permissions, then restart."),
            "{text}"
        );
        assert!(!text.contains("is not readable"), "{text}");
        assert_eq!(fs::read(&lock_note).unwrap(), planted);
        assert!(!full_lock
            .path()
            .join("identity/localhost-file-key-v1")
            .exists());
        set_localhost_migration_create_error(None);
    }

    #[test]
    fn rewrite_keeps_an_owner_mode_and_drops_extra_attributes() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        #[cfg(target_os = "macos")]
        use std::process::Command;

        let device_key = [0x95; 32];
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let owner = root.join("Users/owner.bin");
        let wide = root.join("Users/wide.bin");
        plant_device_envelope(&owner, &device_key, b"owner");
        plant_device_envelope(&wide, &device_key, b"wide");
        #[cfg(target_os = "macos")]
        {
            assert!(Command::new("xattr")
                .args(["-w", "com.elastos.test", "1", owner.to_str().unwrap()])
                .status()
                .unwrap()
                .success());
        }
        fs::set_permissions(&owner, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&wide, fs::Permissions::from_mode(0o644)).unwrap();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        assert_eq!(fs::metadata(&owner).unwrap().mode() & 0o777, 0o400);
        assert_eq!(fs::metadata(&wide).unwrap().mode() & 0o777, 0o600);
        #[cfg(target_os = "macos")]
        {
            assert!(!Command::new("xattr")
                .args(["-p", "com.elastos.test", owner.to_str().unwrap()])
                .status()
                .unwrap()
                .success());
        }
    }

    #[test]
    fn a_plain_file_is_ruled_out_from_its_header() {
        let _clear = ClearLocalhostMigrationFaults;
        let _ = take_localhost_migration_bytes_read();
        let device_key = [0x21; 32];
        let temp = TempDir::new().unwrap();
        let plain = temp.path().join("Users/video.bin");
        fs::create_dir_all(plain.parent().unwrap()).unwrap();
        fs::write(&plain, b"ftyp").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&plain)
            .unwrap()
            .set_len(1024 * 1024)
            .unwrap();
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        let read = take_localhost_migration_bytes_read();
        assert!(read <= 64, "read the plain body: {read}");
        let mut head = [0u8; 4];
        std::io::Read::read_exact(&mut std::fs::File::open(&plain).unwrap(), &mut head).unwrap();
        assert_eq!(&head, b"ftyp");
        assert_eq!(fs::metadata(&plain).unwrap().len(), 1024 * 1024);
    }

    #[test]
    fn a_same_length_rewrite_in_place_is_kept() {
        use std::io::Write;

        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x22; 32];
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("Users/note.bin");
        let original = plant_device_envelope(&path, &device_key, b"same-length");
        // A same-length rewrite in place is seen by its later ctime tick.
        crate::test_support::wait_for_later_ctime(std::slice::from_ref(&path));
        let flipped_len = original.len();
        set_localhost_migration_before_replace(Some(Box::new(move |path| {
            let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            let mut flipped = fs::read(path).unwrap();
            assert_eq!(flipped.len(), flipped_len);
            flipped[10] ^= 0xff;
            file.write_all(&flipped).unwrap();
            file.sync_all().unwrap();
        })));
        let err = localhost_provider_bridge_config(temp.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("changed while read"), "{text}");
        let now = fs::read(&path).unwrap();
        assert_eq!(now.len(), original.len());
        assert_ne!(now, original);
        assert!(!temp.path().join("identity/localhost-file-key-v1").exists());
    }

    #[test]
    fn a_crash_temp_of_the_marker_is_removed_at_start() {
        let device_key = [0x23; 32];
        let temp = TempDir::new().unwrap();
        let note = temp.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"kept");
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        let identity = temp.path().join("identity");
        let marker = identity.join("localhost-file-key-v1");
        let marker_bytes = fs::read(&marker).unwrap();
        set_localhost_migration_root_for_test(temp.path());
        let legacy = rewrite_temp_path(&marker).unwrap();
        fs::write(&legacy, b"marker-temp").unwrap();
        let private = identity.join("localhost-file-migration");
        let partial = private.join("4");
        fs::write(&partial, b"short").unwrap();
        fs::write(private.join("journal"), b"not a journal").unwrap();
        let mut near = legacy.file_name().unwrap().to_string_lossy().into_owned();
        let flipped = if near.as_bytes()[1] == b'0' {
            b'1'
        } else {
            b'0'
        };
        near.replace_range(1..2, std::str::from_utf8(&[flipped]).unwrap());
        let near = identity.join(near);
        fs::write(&near, b"near").unwrap();
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        assert!(
            fs::symlink_metadata(&partial).is_err(),
            "a partial temp in the migration directory was kept"
        );
        assert_eq!(fs::read(&legacy).unwrap(), b"marker-temp");
        assert_eq!(fs::read(&near).unwrap(), b"near");
        assert_eq!(fs::read(&marker).unwrap(), marker_bytes);
        assert!(!identity.join("localhost-file-key-v1.seen").exists());

        let keeper = temp.path().join("keeper.bin");
        fs::write(&keeper, b"keep-me").unwrap();
        fs::remove_file(&legacy).unwrap();
        std::os::unix::fs::symlink(&keeper, &legacy).unwrap();
        let inside = private.join("9");
        std::os::unix::fs::symlink(&keeper, &inside).unwrap();
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        assert!(fs::symlink_metadata(&legacy)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(fs::symlink_metadata(&inside).is_err());
        assert_eq!(fs::read(&keeper).unwrap(), b"keep-me");
        assert_eq!(fs::read(&near).unwrap(), b"near");
        assert_eq!(fs::read(&marker).unwrap(), marker_bytes);
    }

    #[test]
    fn a_plain_json_record_over_32_mib_and_1_gib_is_not_read_whole() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x47; 32];
        let root = TempDir::new().unwrap();
        let mid = root.path().join("Users/mid.json");
        let big = root.path().join("Users/big.json");
        fs::create_dir_all(mid.parent().unwrap()).unwrap();
        for (path, len) in [
            (&mid, 40 * 1024 * 1024),
            (&big, localhost_provider::SEALED_READ_HARD_LIMIT + 1),
        ] {
            fs::write(path, br#"{"records":["#).unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(len)
                .unwrap();
        }
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("plain JSON turned local apps off: {got}"),
        }
        assert_eq!(take_localhost_migration_bytes_read(), 128);
        assert_eq!(take_localhost_migration_opens(), 2);
        home_is_up(root.path());
        for (path, len) in [
            (&mid, 40 * 1024 * 1024),
            (&big, localhost_provider::SEALED_READ_HARD_LIMIT + 1),
        ] {
            assert_eq!(fs::metadata(path).unwrap().len(), len);
            let mut head = [0u8; 10];
            std::io::Read::read_exact(&mut fs::File::open(path).unwrap(), &mut head).unwrap();
            assert_eq!(&head, br#"{"records""#);
        }
    }

    #[test]
    fn a_pretty_json_record_over_32_mib_and_1_gib_is_not_read_whole() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x49; 32];
        let root = TempDir::new().unwrap();
        let mid = root.path().join("Users/mid.json");
        let big = root.path().join("Users/big.json");
        fs::create_dir_all(mid.parent().unwrap()).unwrap();
        for (path, len) in [
            (&mid, 40 * 1024 * 1024),
            (&big, localhost_provider::SEALED_READ_HARD_LIMIT + 1),
        ] {
            fs::write(path, b"{\n  \"records\":[").unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(len)
                .unwrap();
        }
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("pretty JSON turned local apps off: {got}"),
        }
        assert_eq!(take_localhost_migration_bytes_read(), 128);
        assert_eq!(take_localhost_migration_opens(), 2);
        home_is_up(root.path());
        for (path, len) in [
            (&mid, 40 * 1024 * 1024),
            (&big, localhost_provider::SEALED_READ_HARD_LIMIT + 1),
        ] {
            assert_eq!(fs::metadata(path).unwrap().len(), len);
            let mut head = [0u8; 4];
            std::io::Read::read_exact(&mut fs::File::open(path).unwrap(), &mut head).unwrap();
            assert_eq!(&head, b"{\n  ");
        }
    }

    #[test]
    fn a_reordered_envelope_opens_and_other_json_stays_plain() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x52; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let shapes = [
            ("v10", r#"{"version":10,"records":["#),
            ("v2026", r#"{"version":2026,"records":["#),
            ("vstr", r#"{"version":"1","records":["#),
            ("vfloat", r#"{"version":1.0,"records":["#),
            ("nested", r#"{"version":{"version":1},"records":["#),
            ("dup", r#"{"version":1,"version":1,"nonce":"aa""#),
        ];
        let mut past = vec![b'{'];
        past.extend(std::iter::repeat_n(b' ', 80));
        past.extend(br#""records":["#);
        for (name, prefix) in shapes {
            for (tag, len) in [
                ("m", 40 * 1024 * 1024u64),
                ("g", localhost_provider::SEALED_READ_HARD_LIMIT + 1),
            ] {
                let path = users.join(format!("{name}-{tag}.json"));
                fs::write(&path, prefix).unwrap();
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_len(len)
                    .unwrap();
            }
        }
        for (tag, len) in [
            ("m", 40 * 1024 * 1024u64),
            ("g", localhost_provider::SEALED_READ_HARD_LIMIT + 1),
        ] {
            let path = users.join(format!("past-{tag}.json"));
            fs::write(&path, &past).unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(len)
                .unwrap();
        }
        let plain_body = vec![9u8; 16 * 1024 * 1024 + 64];
        let sealed = localhost_provider::encrypt_bytes(&device_key, &plain_body).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        let object = value.as_object().unwrap();
        let mut map = serde_json::Map::new();
        for name in ["ciphertext", "nonce", "version"] {
            map.insert(name.to_string(), object[name].clone());
        }
        let reordered = serde_json::to_vec(&serde_json::Value::Object(map)).unwrap();
        assert!(reordered.len() as u64 > 32 * 1024 * 1024);
        assert!(reordered.starts_with(br#"{"ciphertext":"#));
        let env_path = users.join("reordered.bin");
        fs::write(&env_path, &reordered).unwrap();
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("{got}"),
        }
        let read = take_localhost_migration_bytes_read();
        assert!(read > reordered.len() as u64, "{read}");
        assert!(read < reordered.len() as u64 * 5, "{read}");
        home_is_up(root.path());
        let now = fs::read(&env_path).unwrap();
        assert_ne!(now, reordered);
        assert_eq!(
            localhost_provider::decrypt_bytes(&file_key, &now).unwrap(),
            plain_body
        );
        assert!(localhost_provider::decrypt_bytes(&device_key, &now).is_err());
        for (name, prefix) in shapes {
            for tag in ["m", "g"] {
                let path = users.join(format!("{name}-{tag}.json"));
                assert!(
                    localhost_provider::is_plain_localhost_file(&path).unwrap(),
                    "{name}-{tag}"
                );
                let mut head = vec![0u8; prefix.len()];
                std::io::Read::read_exact(&mut fs::File::open(&path).unwrap(), &mut head).unwrap();
                assert_eq!(head, prefix.as_bytes());
            }
        }
        let mid = users.join("v2026-m.json");
        let opened =
            localhost_provider::read_sealed_localhost_file(&file_key, &mid, "Users/v2026-m.json")
                .unwrap();
        assert!(opened.starts_with(br#"{"version":2026"#));
        assert_eq!(opened.len(), 40 * 1024 * 1024);
        let big = users.join("v2026-g.json");
        let err =
            localhost_provider::read_sealed_localhost_file(&file_key, &big, "Users/v2026-g.json")
                .unwrap_err();
        assert!(
            err.to_string()
                .contains("larger than this process can read"),
            "{err}"
        );
    }

    #[test]
    fn a_refused_prepare_keeps_the_write_error_and_does_not_make_roots() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = LocalAppsGuard::lock();
        let old_key = [0xb7; 32];
        let new_key = [0xb8; 32];
        let root = TempDir::new().unwrap();
        let identity = root.path().join("identity");
        plant_device_key(root.path(), &new_key);
        fs::set_permissions(
            identity.join("device.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        elastos_identity::load_or_create_device_key(root.path()).unwrap();
        let marker = identity.join("localhost-file-key-v1");
        let marker_bytes = crate::localhost_file_migration::localhost_marker_record(
            &expected_localhost_file_key(&old_key),
        );
        fs::write(&marker, &marker_bytes).unwrap();
        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = RestoreMode(identity.clone());
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o500)).unwrap();
        let text = start_after_prepare_refusal(root.path());
        assert!(text.contains("could not be written"), "{text}");
        assert!(text.contains("Permission denied"), "{text}");
        assert!(!text.contains("does not match this Home"), "{text}");
        assert_eq!(fs::read(&marker).unwrap(), marker_bytes);
        fs::create_dir(root.path().join("Users")).unwrap();
        match localhost_bringup(root.path(), &new_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, text),
            LocalhostBringup::Start(_) => panic!("the second bring-up cleared the write error"),
        }
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root.path()).as_deref(),
            Some(text.as_str())
        );
        fs::remove_dir(root.path().join("Users")).unwrap();
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o700)).unwrap();
        crate::localhost_file_migration::prepare_localhost_files(root.path()).unwrap();
        elastos_server::auth::verify_auth_audit_chain_ready(root.path()).unwrap();
        elastos_server::api::auth_gateway::verify_configured_principal_roots_ready(root.path())
            .unwrap();
        migrate_again(root.path(), &new_key);
        home_is_up(root.path());
        assert_current_marker(root.path(), &new_key);
        assert!(elastos_server::local_apps::local_apps_refusal(root.path()).is_none());
        let other = TempDir::new().unwrap();
        let _ = elastos_server::auth::verify_auth_audit_chain_ready(other.path());
        assert!(
            other.path().join("ElastOS/System/Auth").is_dir(),
            "a home with no refusal skipped the audit check"
        );
    }

    fn plant_key_0600(root: &std::path::Path, device_key: &[u8; 32]) {
        use std::os::unix::fs::PermissionsExt;
        plant_device_key(root, device_key);
        fs::set_permissions(
            root.join("identity/device.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }

    #[test]
    fn prepare_refusal_forged_marker_leaves_elastos_unmade() {
        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        plant_key_0600(root.path(), &[0xd1; 32]);
        let marker = root.path().join("identity/localhost-file-key-v1");
        let bytes = b"elastos-localhost-file-v1 1 aa\n".to_vec();
        fs::write(&marker, &bytes).unwrap();
        let sentence = start_after_prepare_refusal(root.path());
        assert!(
            sentence.contains("is not the migration record"),
            "{sentence}"
        );
        assert!(
            sentence.contains("Delete identity/localhost-file-key-v1, then restart."),
            "{sentence}"
        );
        assert_eq!(fs::read(&marker).unwrap(), bytes);
    }

    fn warn_text(body: impl FnOnce()) -> String {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct WarnWriter(Arc<Mutex<Vec<u8>>>);

        impl Write for WarnWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = WarnWriter(buf.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber =
            crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        body();
        let text = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        text
    }

    #[test]
    fn a_refused_prepare_then_start_skips_the_spend_heal() {
        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        plant_key_0600(root.path(), &[0xd4; 32]);
        let marker = root.path().join("identity/localhost-file-key-v1");
        fs::write(&marker, b"elastos-localhost-file-v1 1 aa\n").unwrap();
        let log = warn_text(|| {
            for role in ["gateway", "gateway-public", "serve"] {
                elastos_server::host_lock::start_host_for_agents(
                    root.path(),
                    role,
                    "127.0.0.1:9",
                    crate::localhost_file_migration::prepare_localhost_files,
                )
                .unwrap_or_else(|err| panic!("{role} stopped Home: {err}"));
            }
        });
        assert_eq!(log.matches("agent spend heal skipped").count(), 3, "{log}");
        elastos_server::gateway_cmd::verify_ready_after_prepare(root.path())
            .expect("the audit check stopped Home");
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(!root.path().join(name).exists(), "{name} was created");
        }
        let sentence = elastos_server::local_apps::local_apps_refusal(root.path())
            .expect("local apps stayed on");
        assert!(
            sentence.contains("is not the migration record"),
            "{sentence}"
        );
        let line = elastos_server::local_apps::local_apps_health_line(&sentence);
        assert!(line.contains("Local apps are off."), "{line}");
        home_stays_up(root.path(), &sentence);
    }

    #[test]
    fn prepare_refusal_symlink_marker_leaves_elastos_unmade() {
        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        plant_key_0600(root.path(), &[0xd2; 32]);
        let keeper = root.path().join("keeper.bin");
        fs::write(&keeper, b"keep-me").unwrap();
        let marker = root.path().join("identity/localhost-file-key-v1");
        std::os::unix::fs::symlink(&keeper, &marker).unwrap();
        let sentence = start_after_prepare_refusal(root.path());
        assert!(sentence.contains("is linked"), "{sentence}");
        assert!(
            sentence.contains("Remove the link, then restart."),
            "{sentence}"
        );
        assert_eq!(fs::read(&keeper).unwrap(), b"keep-me");
        assert!(fs::symlink_metadata(&marker)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn prepare_refusal_unwritable_identity_leaves_elastos_unmade() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        plant_key_0600(root.path(), &[0xd3; 32]);
        elastos_identity::load_or_create_device_key(root.path()).unwrap();
        let identity = root.path().join("identity");
        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = RestoreMode(identity.clone());
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o500)).unwrap();
        let sentence = start_after_prepare_refusal(root.path());
        assert!(sentence.contains("could not be written"), "{sentence}");
        assert!(sentence.contains("Permission denied"), "{sentence}");
    }

    #[test]
    fn prepare_refusal_unreadable_data_dir_leaves_elastos_unmade() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = LocalAppsGuard::lock();
        let root = TempDir::new().unwrap();
        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = RestoreMode(root.path().to_path_buf());
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o000)).unwrap();
        let sentence = start_after_prepare_refusal(root.path());
        assert!(sentence.contains("not readable"), "{sentence}");
        assert!(
            sentence.contains("Make it readable, then restart."),
            "{sentence}"
        );
        let folder = root.path().file_name().unwrap().to_string_lossy();
        assert!(sentence.contains(folder.as_ref()), "{sentence}");
        assert!(!sentence.contains("AppCapsules"), "{sentence}");
    }

    #[test]
    fn a_mode_0000_home_exits_before_health() {
        use std::os::unix::fs::PermissionsExt;

        let root = TempDir::new().unwrap();
        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = RestoreMode(root.path().to_path_buf());
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o000)).unwrap();
        let err = elastos_server::host_lock::acquire_host_process_lock(
            root.path(),
            "serve",
            "127.0.0.1:1",
        )
        .unwrap_err();
        let text = format!("{err:#}");
        eprintln!("SL_R17_0000={text}");
        assert!(
            text.contains("Permission denied") || text.contains("os error 13"),
            "{text}"
        );
        assert!(!text.contains("status"), "{text}");
    }

    #[test]
    fn a_long_over_hard_path_is_named_and_shortened_in_the_middle() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x48; 32];
        let root = TempDir::new().unwrap();
        let mut dir = root.path().join("Users");
        fs::create_dir(&dir).unwrap();
        for _ in 0..3 {
            dir.push("d".repeat(200));
            fs::create_dir(&dir).unwrap();
        }
        let huge = dir.join("huge.bin");
        plant_real_old_sealed(
            &huge,
            &device_key,
            localhost_provider::SEALED_READ_HARD_LIMIT + 1,
        );
        let got = match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => panic!("a file past the hard limit started local apps"),
        };
        assert!(got.len() <= 512, "sentence is {} bytes: {got}", got.len());
        assert!(got.contains("..."), "{got}");
        assert!(got.contains("Users/"), "{got}");
        assert!(got.contains("huge.bin"), "{got}");
        assert!(
            got.contains("is larger than this process can read"),
            "{got}"
        );
        assert!(
            !got.contains("more files are larger"),
            "the only path was omitted: {got}"
        );
    }

    #[test]
    fn a_long_over_hard_list_keeps_the_more_files_line() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x4a; 32];
        let root = TempDir::new().unwrap();
        let wide = "w".repeat(200);
        for index in 0..5 {
            let path = root
                .path()
                .join("Users")
                .join(&wide)
                .join(&wide)
                .join(format!("f{index}.bin"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            plant_real_old_sealed(
                &path,
                &device_key,
                localhost_provider::SEALED_READ_HARD_LIMIT + 1,
            );
        }
        let got = match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => {
                panic!("five files past the hard limit started local apps")
            }
        };
        assert!(got.len() <= 512, "sentence is {} bytes: {got}", got.len());
        assert!(got.contains("Users/"), "{got}");
        assert!(got.contains(".bin"), "{got}");
        assert!(
            got.contains("more files are larger than this process can read"),
            "the extra files were dropped: {got}"
        );
    }

    #[test]
    fn a_long_file_name_still_migrates() {
        let device_key = [0x24; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let name = "n".repeat(221);
        let path = temp.path().join("Users").join(&name);
        plant_device_envelope(&path, &device_key, b"long-name");
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(&path, b"long-name", &device_key, &file_key);
        assert_current_marker(temp.path(), &device_key);
    }

    #[test]
    fn a_short_marker_fingerprint_is_forged() {
        let device_key = [0x25; 32];
        let temp = TempDir::new().unwrap();
        let note = temp.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"stay");
        fs::create_dir_all(temp.path().join("identity")).unwrap();
        fs::write(
            temp.path().join("identity/localhost-file-key-v1"),
            b"elastos-localhost-file-v1 1 aa\n",
        )
        .unwrap();
        let err = localhost_provider_bridge_config(temp.path(), &device_key).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("is not the migration record"), "{text}");
        assert!(
            text.contains("Delete identity/localhost-file-key-v1, then restart."),
            "{text}"
        );
        assert!(!text.contains("does not match"), "{text}");
        assert_eq!(fs::read(&note).unwrap(), planted);
        fs::remove_file(temp.path().join("identity/localhost-file-key-v1")).unwrap();
        localhost_provider_bridge_config(temp.path(), &device_key).unwrap();
        assert_envelope_opens_with_exactly_one_key(
            &note,
            b"stay",
            &device_key,
            &expected_localhost_file_key(&device_key),
        );
    }

    #[test]
    fn a_socket_lock_says_remove_the_socket() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x4c; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let lock = root.path().join("identity/localhost-file-key.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&lock).unwrap();
        expect_refusal(
            root.path(),
            &device_key,
            "identity/localhost-file-key.lock is a socket. Remove the socket, then restart.",
            true,
        );
        drop(listener);
        fs::remove_file(&lock).unwrap();
        migrate_again(root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);
    }

    #[test]
    fn a_pipe_lock_says_remove_the_pipe() {
        use std::os::unix::fs::FileTypeExt;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x45; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let lock = root.path().join("identity/localhost-file-key.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let c_path = CString::new(lock.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        expect_refusal(
            root.path(),
            &device_key,
            "identity/localhost-file-key.lock is a pipe. Remove the pipe, then restart.",
            true,
        );
        assert!(fs::symlink_metadata(&lock).unwrap().file_type().is_fifo());
        fs::remove_file(&lock).unwrap();
        migrate_again(root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);
    }

    #[test]
    fn a_pipe_marker_does_not_say_directory() {
        use std::os::unix::fs::FileTypeExt;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x4b; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let marker_root = TempDir::new().unwrap();
        let marker_note = marker_root.path().join("Users/note.bin");
        plant_device_envelope(&marker_note, &device_key, b"note");
        let marker = marker_root.path().join("identity/localhost-file-key-v1");
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        let c_path = CString::new(marker.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let sentence = match localhost_bringup(marker_root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => panic!("a pipe marker started local apps"),
        };
        assert!(
            sentence.contains("is a pipe. Remove the pipe, then restart."),
            "{sentence}"
        );
        assert!(!sentence.contains("Remove the directory"), "{sentence}");
        assert!(fs::symlink_metadata(&marker).unwrap().file_type().is_fifo());
        fs::remove_file(&marker).unwrap();
        migrate_again(marker_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&marker_note, b"note", &device_key, &file_key);
    }

    fn file_identity(path: &std::path::Path) -> (u64, u64, i64, i64, u64, i64, i64) {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).unwrap();
        (
            meta.dev(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
        )
    }

    fn restore_mtime(path: &std::path::Path, mtime: i64, mtime_nsec: i64) {
        let when = std::time::UNIX_EPOCH
            + std::time::Duration::new(
                u64::try_from(mtime).unwrap(),
                u32::try_from(mtime_nsec).unwrap(),
            );
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(when))
            .unwrap();
    }

    fn settle_until_quiet(
        root: &std::path::Path,
        device_key: &[u8; 32],
        name: &str,
        plain: &[u8],
    ) -> std::path::PathBuf {
        let path = root.join(name);
        plant_device_envelope(&path, device_key, plain);
        migrate_again(root, device_key);
        let _ = take_localhost_migration_opens();
        migrate_again(root, device_key);
        assert_eq!(
            take_localhost_migration_opens(),
            0,
            "{name} was opened after it settled"
        );
        path
    }

    fn assert_same_length_and_mtime_but_not_the_same_file(
        before: (u64, u64, i64, i64, u64, i64, i64),
        after: (u64, u64, i64, i64, u64, i64, i64),
    ) {
        assert_eq!(after.4, before.4, "length changed");
        assert_eq!(after.5, before.5, "mtime seconds changed");
        assert_eq!(after.6, before.6, "mtime nanoseconds changed");
        assert!(
            (after.0, after.1, after.2, after.3) != (before.0, before.1, before.2, before.3),
            "device, inode, and ctime all matched, so a length-and-mtime skip would be right"
        );
    }

    #[test]
    fn a_preserved_mtime_copy_and_a_tar_extract_are_opened_again() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x17; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let copied = settle_until_quiet(root.path(), &device_key, "Users/copy.bin", b"alpha");
        let archived = settle_until_quiet(root.path(), &device_key, "Users/tar.bin", b"alpha");
        let copy_before = file_identity(&copied);
        let tar_before = file_identity(&archived);
        let replacement = localhost_provider::encrypt_bytes(&device_key, b"bravo").unwrap();
        assert_eq!(replacement.len() as u64, copy_before.4);
        assert_eq!(replacement.len() as u64, tar_before.4);

        let staged = root.path().join("staged-copy.bin");
        fs::write(&staged, &replacement).unwrap();
        restore_mtime(&staged, copy_before.5, copy_before.6);
        let copied_status = Command::new("cp")
            .args(["-p", staged.to_str().unwrap(), copied.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(copied_status.success(), "cp -p failed");
        assert_same_length_and_mtime_but_not_the_same_file(copy_before, file_identity(&copied));

        let stage = root.path().join("stage/Users");
        fs::create_dir_all(&stage).unwrap();
        let staged_tar = stage.join("tar.bin");
        fs::write(&staged_tar, &replacement).unwrap();
        restore_mtime(&staged_tar, tar_before.5, tar_before.6);
        let archive = root.path().join("swap.tar");
        let packed = Command::new("tar")
            .args([
                "-cf",
                archive.to_str().unwrap(),
                "-C",
                root.path().join("stage").to_str().unwrap(),
                "Users/tar.bin",
            ])
            .status()
            .unwrap();
        assert!(packed.success(), "tar create failed");
        let extracted = Command::new("tar")
            .args([
                "-xf",
                archive.to_str().unwrap(),
                "-C",
                root.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(extracted.success(), "tar extract failed");
        let tar_after = file_identity(&archived);
        if tar_after.5 != tar_before.5 || tar_after.6 != tar_before.6 {
            restore_mtime(&archived, tar_before.5, tar_before.6);
        }
        assert_same_length_and_mtime_but_not_the_same_file(tar_before, file_identity(&archived));

        // A done marker skips the walk. Drop it so this row still checks a walk sees the swap.
        fs::remove_file(root.path().join("identity/localhost-file-key-v1")).unwrap();
        let _ = take_localhost_migration_opens();
        migrate_again(root.path(), &device_key);
        assert!(
            take_localhost_migration_opens() >= 2,
            "a preserved-mtime replacement was skipped"
        );
        assert_envelope_opens_with_exactly_one_key(&copied, b"bravo", &device_key, &file_key);
        assert_envelope_opens_with_exactly_one_key(&archived, b"bravo", &device_key, &file_key);
    }

    #[test]
    fn a_same_second_write_with_the_mtime_restored_is_opened_again() {
        use std::os::unix::fs::MetadataExt;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x18; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let path = settle_until_quiet(root.path(), &device_key, "Users/same.bin", b"alpha");
        let before = file_identity(&path);
        let before_ino = fs::metadata(&path).unwrap().ino();
        let replacement = localhost_provider::encrypt_bytes(&device_key, b"bravo").unwrap();
        assert_eq!(replacement.len() as u64, before.4);
        fs::write(&path, &replacement).unwrap();
        restore_mtime(&path, before.5, before.6);
        let after = file_identity(&path);
        assert_eq!(fs::metadata(&path).unwrap().ino(), before_ino);
        assert_same_length_and_mtime_but_not_the_same_file(before, after);
        // A done marker skips the walk. Drop it so this row still checks a walk sees the rewrite.
        fs::remove_file(root.path().join("identity/localhost-file-key-v1")).unwrap();
        let _ = take_localhost_migration_opens();
        migrate_again(root.path(), &device_key);
        assert!(
            take_localhost_migration_opens() >= 1,
            "a same-second rewrite was skipped"
        );
        assert_envelope_opens_with_exactly_one_key(&path, b"bravo", &device_key, &file_key);
    }

    #[test]
    fn over_hard_names_stay_inside_one_sentence() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x46; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("Users")).unwrap();
        for index in 0..6 {
            let path = root.path().join(format!("Users/h{index}.bin"));
            plant_real_old_sealed(
                &path,
                &device_key,
                localhost_provider::SEALED_READ_HARD_LIMIT + 1,
            );
        }
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let got = match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => panic!("six unreadable files started local apps"),
        };
        assert!(got.len() <= 512, "sentence is {} bytes: {got}", got.len());
        assert!(got.contains("Users/h0.bin"), "{got}");
        assert!(got.contains("Users/h3.bin"), "{got}");
        assert!(!got.contains("Users/h4.bin"), "{got}");
        assert!(!got.contains("Users/h5.bin"), "{got}");
        assert!(
            got.contains(
                "2 more files are larger than this process can read. Move them out of the folder, then restart."
            ),
            "{got}"
        );
        assert!(got.contains("then restart."), "{got}");
        for index in 0..6 {
            fs::remove_file(root.path().join(format!("Users/h{index}.bin"))).unwrap();
        }
        migrate_again(root.path(), &device_key);
        home_is_up(root.path());
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);
    }

    #[test]
    fn an_over_hard_file_is_named_and_moving_it_out_restores_local_apps() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x44; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let huge = root.path().join("Users/huge.bin");
        fs::create_dir_all(huge.parent().unwrap()).unwrap();
        plant_real_old_sealed(
            &huge,
            &device_key,
            localhost_provider::SEALED_READ_HARD_LIMIT + 1,
        );
        let video = root.path().join("Users/video.bin");
        fs::write(&video, b"ftyp").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&video)
            .unwrap()
            .set_len(localhost_provider::SEALED_READ_HARD_LIMIT + 1)
            .unwrap();
        let small = root.path().join("Users/small.bin");
        plant_device_envelope(&small, &device_key, b"small");
        let sentence = sentence("Users/huge.bin", "larger than this process can read");
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, sentence),
            LocalhostBringup::Start(_) => panic!("an unreadable file started local apps"),
        }
        let line = elastos_server::local_apps::local_apps_health_line(&sentence);
        assert!(line.contains("Users/huge.bin"), "{line}");
        assert!(
            line.contains("Move it out of the folder, then restart."),
            "{line}"
        );
        home_stays_up(root.path(), &sentence);
        assert!(take_localhost_migration_bytes_read() < 1024 * 1024);
        assert_eq!(
            fs::metadata(&huge).unwrap().len(),
            localhost_provider::SEALED_READ_HARD_LIMIT + 1
        );
        let mut video_head = [0u8; 4];
        std::io::Read::read_exact(&mut std::fs::File::open(&video).unwrap(), &mut video_head)
            .unwrap();
        assert_eq!(&video_head, b"ftyp");
        let small_bytes = fs::read(&small).unwrap();
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &small_bytes).unwrap(),
            b"small"
        );
        let _ = take_localhost_migration_opens();
        let _ = take_localhost_migration_bytes_read();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, sentence),
            LocalhostBringup::Start(_) => panic!("the named file was forgotten"),
        }
        assert_eq!(fs::read(&small).unwrap(), small_bytes);
        let outside = root.path().join("huge-out.bin");
        fs::rename(&huge, &outside).unwrap();
        migrate_again(root.path(), &device_key);
        home_is_up(root.path());
        assert_eq!(
            fs::metadata(&outside).unwrap().len(),
            localhost_provider::SEALED_READ_HARD_LIMIT + 1
        );
        let mut head = [0u8; 1];
        std::io::Read::read_exact(&mut std::fs::File::open(&outside).unwrap(), &mut head).unwrap();
        assert_eq!(&head, b"{");
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &small, "Users/small.bin")
                .unwrap(),
            b"small"
        );
    }

    #[test]
    fn a_persons_brace_file_past_1_gib_starts_and_is_served_byte_for_byte() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x41; 32];
        let root = TempDir::new().unwrap();
        let huge = root.path().join("Users/huge.bin");
        fs::create_dir_all(huge.parent().unwrap()).unwrap();
        fs::write(&huge, b"{over").unwrap();
        let len = localhost_provider::SEALED_READ_HARD_LIMIT + 1;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&huge)
            .unwrap()
            .set_len(len)
            .unwrap();
        let name = root.path().join("Users/name.json");
        let name_prefix = br#"{"version":1,"name":"ada""#;
        fs::write(&name, name_prefix).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&name)
            .unwrap()
            .set_len(40 * 1024 * 1024)
            .unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("a person's file stopped local apps: {got}"),
        }
        home_is_up(root.path());
        assert!(localhost_provider::is_plain_localhost_file(&huge).unwrap());
        assert_eq!(
            localhost_provider::read_plain_localhost_range(&huge, "Users/huge.bin", 0, Some(5))
                .unwrap(),
            b"{over"
        );
        assert_eq!(
            localhost_provider::read_plain_localhost_range(
                &huge,
                "Users/huge.bin",
                len - 1,
                Some(1)
            )
            .unwrap(),
            vec![0]
        );
        let mut sum = 0u64;
        let streamed =
            localhost_provider::stream_plain_localhost_file(&huge, 1024 * 1024, |chunk| {
                for byte in chunk {
                    sum += *byte as u64;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(streamed, len);
        assert_eq!(sum, b"{over".iter().map(|byte| *byte as u64).sum::<u64>());
        assert!(localhost_provider::is_plain_localhost_file(&name).unwrap());
        let opened =
            localhost_provider::read_sealed_localhost_file(&device_key, &name, "Users/name.json")
                .unwrap();
        assert!(opened.starts_with(name_prefix));
        assert_eq!(opened.len(), 40 * 1024 * 1024);
    }

    #[test]
    fn a_small_plain_record_is_decided_by_its_header_and_pass_two_opens_only_old_files() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x43; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let mut record = br#"{"records":["#.to_vec();
        record.resize(20 * 1024 * 1024, b'0');
        fs::write(users.join("record.json"), &record).unwrap();
        fs::write(users.join("tiny.json"), br#"{"n":1}"#).unwrap();
        let good = users.join("good.bin");
        plant_device_envelope(&good, &device_key, b"good");
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        migrate_again(root.path(), &device_key);
        let read = take_localhost_migration_bytes_read();
        assert!(
            read < 1024 * 1024,
            "a 20 MiB plain record was read whole: {read}"
        );
        // Pass one opens three. Pass two opens only the old good file again.
        assert_eq!(
            take_localhost_migration_opens(),
            4,
            "pass two opened a settled file"
        );
        home_is_up(root.path());
        assert_eq!(fs::read(users.join("record.json")).unwrap(), record);
        assert_envelope_opens_with_exactly_one_key(&good, b"good", &device_key, &file_key);
    }

    #[test]
    fn a_cut_or_damaged_old_file_turns_local_apps_off_until_it_is_moved_aside() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x42; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let cut = root.path().join("Users/cut.bin");
        plant_real_old_sealed(&cut, &device_key, 40 * 1024 * 1024);
        let small = root.path().join("Users/small.bin");
        plant_real_old_sealed(&small, &device_key, 100);
        let good = root.path().join("Users/good.bin");
        plant_device_envelope(&good, &device_key, b"good");
        let bad = root.path().join("Users/bad.bin");
        let head = br#"{"version":1,"nonce":"00112233445566778899aabb","ciphertext":"a"#;
        let tail = br#""}"#;
        let mut bad_bytes = Vec::with_capacity(40 * 1024 * 1024);
        bad_bytes.extend_from_slice(head);
        bad_bytes.push(b'g');
        bad_bytes.extend(std::iter::repeat_n(
            b'a',
            40 * 1024 * 1024 - bad_bytes.len() - tail.len(),
        ));
        bad_bytes.extend_from_slice(tail);
        fs::write(&bad, &bad_bytes).unwrap();
        assert!(localhost_provider::header_is_device_key_envelope(
            &bad_bytes
        ));
        let planted = [&bad, &cut, &good, &small].map(|path| fs::read(path).unwrap());
        let aside = TempDir::new().unwrap();
        // Each damaged file is named in turn. Following its remedy names the next one.
        for (path, label) in [
            (&bad, "Users/bad.bin"),
            (&cut, "Users/cut.bin"),
            (&small, "Users/small.bin"),
        ] {
            // A restart is a new process with no refusal kept.
            elastos_server::local_apps::clear_local_apps_refusals();
            match localhost_bringup(root.path(), &device_key) {
                LocalhostBringup::Refuse(got) => assert_eq!(
                    got,
                    format!(
                        "{label} is cut off or damaged. Move it out of the folder, then restart."
                    )
                ),
                LocalhostBringup::Start(_) => panic!("{label} left local apps on"),
            }
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let body = runtime.block_on(elastos_server::api::routes::health());
            assert_eq!(serde_json::to_value(body.0).unwrap()["status"], "ok");
            for (kept, bytes) in [&bad, &cut, &good, &small].iter().zip(&planted) {
                if kept.exists() {
                    assert_eq!(&fs::read(kept).unwrap(), bytes, "{}", kept.display());
                }
            }
            let err = localhost_provider::read_sealed_localhost_file(&device_key, path, label)
                .unwrap_err()
                .to_string();
            assert_eq!(
                err,
                format!("{label} is cut off. Move it aside, or remove it.")
            );
            fs::rename(path, aside.path().join(path.file_name().unwrap())).unwrap();
        }
        migrate_again(root.path(), &device_key);
        home_is_up(root.path());
        assert_envelope_opens_with_exactly_one_key(&good, b"good", &device_key, &file_key);
    }

    #[tokio::test]
    async fn a_large_old_home_answers_http_before_pass_one_ends() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x25; 32];
        let root = TempDir::new().unwrap();
        for i in 0..20 {
            plant_device_envelope(
                &root.path().join(format!("Users/f{i}.bin")),
                &device_key,
                b"x",
            );
        }
        let checking = crate::localhost_file_migration::LOCALHOST_FILES_CHECKING;
        // Simulate the post-bind state: checking is set, HTTP answers, pass 1 has not finished.
        elastos_server::local_apps::set_local_apps_refusal(root.path(), Some(checking.to_string()));
        let body = elastos_server::api::routes::health().await;
        assert_eq!(serde_json::to_value(body.0).unwrap()["status"], "ok");
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root.path()).as_deref(),
            Some(checking)
        );
        let registry = Arc::new(provider::ProviderRegistry::new());
        lc_check(&registry, root.path(), &device_key, None).await;
        let deadline = Instant::now() + Duration::from_secs(30);
        while elastos_server::local_apps::local_apps_refusal(root.path()).is_some()
            || registry.get("localhost").await.is_some()
        {
            assert!(Instant::now() < deadline, "check never finished");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_current_marker(root.path(), &device_key);
    }

    #[test]
    fn the_first_old_file_says_moving_and_a_home_without_one_stays_checking() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x2c; 32];
        let checking = crate::localhost_file_migration::LOCALHOST_FILES_CHECKING;
        let moving = crate::localhost_file_migration::LOCALHOST_FILES_MOVING;
        let refusal = elastos_server::local_apps::local_apps_refusal;
        let fresh = TempDir::new().unwrap();
        fs::create_dir_all(fresh.path().join("Users")).unwrap();
        elastos_server::local_apps::set_local_apps_refusal(fresh.path(), Some(checking.into()));
        assert!(matches!(
            localhost_bringup(fresh.path(), &device_key),
            LocalhostBringup::Start(_)
        ));
        assert_eq!(refusal(fresh.path()).as_deref(), Some(checking));
        let old = TempDir::new().unwrap();
        plant_device_envelope(&old.path().join("Users/a.bin"), &device_key, b"a");
        elastos_server::local_apps::set_local_apps_refusal(old.path(), Some(checking.into()));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (saw, data) = (seen.clone(), old.path().to_path_buf());
        set_localhost_migration_before_replace(Some(Box::new(move |_: &std::path::Path| {
            saw.lock().unwrap().push(refusal(&data));
        })));
        let got = localhost_bringup(old.path(), &device_key);
        set_localhost_migration_before_replace(None);
        assert!(matches!(got, LocalhostBringup::Start(_)));
        // Pass 1 reads a.bin under "checking"; pass 2 rewrites it under "moving".
        let want = vec![Some(checking.to_string()), Some(moving.to_string())];
        assert_eq!(*seen.lock().unwrap(), want);
    }

    #[test]
    fn a_done_marker_start_does_no_walk() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x26; 32];
        let root = TempDir::new().unwrap();
        plant_device_envelope(&root.path().join("Users/a.bin"), &device_key, b"a");
        migrate_again(root.path(), &device_key);
        assert_current_marker(root.path(), &device_key);
        let walks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = walks.clone();
        set_localhost_migration_before_walk(Some(Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })));
        let _ = take_localhost_migration_opens();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("{got}"),
        }
        assert_eq!(take_localhost_migration_opens(), 0);
        assert_eq!(walks.load(std::sync::atomic::Ordering::SeqCst), 0);
        set_localhost_migration_before_walk(None);
    }

    #[test]
    fn cut_off_old_header_rows_and_a_plain_brace_are_recognised() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x27; 32];
        let head = br#"{"version":1,"nonce":""#;
        let nonce = b"00112233445566778899aabb";
        let mid = br#"","ciphertext":""#;
        let full = [head.as_slice(), nonce.as_slice(), mid.as_slice()].concat();
        assert_eq!(full.len(), 62);
        let cut_rows: &[(&[u8], &str)] = &[
            (&full[..21], "Users/n21.bin"),
            (&full[..28], "Users/n28.bin"),
            (&full[..62], "Users/n62.bin"),
        ];
        for (bytes, label) in cut_rows {
            let root = TempDir::new().unwrap();
            let path = root.path().join(label);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            match localhost_bringup(root.path(), &device_key) {
                LocalhostBringup::Refuse(got) => assert_eq!(
                    got,
                    format!(
                        "{label} is cut off or damaged. Move it out of the folder, then restart."
                    )
                ),
                LocalhostBringup::Start(_) => panic!("{label} left local apps on"),
            }
            elastos_server::local_apps::clear_local_apps_refusals();
        }
        let root = TempDir::new().unwrap();
        let bad = root.path().join("Users/badhex.bin");
        fs::create_dir_all(bad.parent().unwrap()).unwrap();
        let mut bad_bytes = full.clone();
        bad_bytes.push(b'z');
        fs::write(&bad, &bad_bytes).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(
                got,
                "Users/badhex.bin is cut off or damaged. Move it out of the folder, then restart."
            ),
            LocalhostBringup::Start(_) => panic!("bad hex left local apps on"),
        }
        elastos_server::local_apps::clear_local_apps_refusals();
        let plain = TempDir::new().unwrap();
        let brace = plain.path().join("Users/brace.bin");
        fs::create_dir_all(brace.parent().unwrap()).unwrap();
        fs::write(&brace, b"{").unwrap();
        match localhost_bringup(plain.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("plain brace refused: {got}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unreadable_device_key_beside_credentials_stops_with_the_plain_sentence() {
        let sentence = "identity/device.key cannot be read. Make it readable, or restore it with the identity/credentials.json it belongs to, then restart.";
        let root = TempDir::new().unwrap();
        let data = root.path().join("data");
        let identity = data.join("identity");
        fs::create_dir_all(&identity).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o700)).unwrap();
        let key_path = identity.join("device.key");
        fs::write(&key_path, [7u8; 32]).unwrap();
        fs::write(identity.join("credentials.json"), b"{\"kept\":true}").unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o000)).unwrap();
        struct RestoreStartupKey(std::path::PathBuf);
        impl Drop for RestoreStartupKey {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o600));
                super::set_startup_data_dir(None);
            }
        }
        let _restore = RestoreStartupKey(key_path);
        super::set_startup_data_dir(Some(data));
        let error = setup_control_plane_infrastructure()
            .await
            .err()
            .expect("startup accepted an unreadable device key");
        assert_eq!(error.to_string(), sentence);
    }

    /// Pending-update state under `data`: sources.json names a binary beside `bin`.
    fn plant_update_state(
        data: &std::path::Path,
        bin: &std::path::Path,
        kind: &str,
    ) -> Vec<std::path::PathBuf> {
        let sources = serde_json::json!({
            "schema": "elastos.trusted-sources/v1",
            "sources": [{ "name": "t", "install_path": bin.join("elastos") }],
        });
        fs::write(data.join("sources.json"), sources.to_string()).unwrap();
        fs::create_dir_all(data.join("update-controller")).unwrap();
        let journal = bin.join(".elastos.update-journal.json");
        let receipt = data.join("update-controller/receipt.json");
        let request = data.join("update-controller/active-request.json");
        let planted = match kind {
            "journal" => vec![journal],
            "damaged receipt" => vec![journal, receipt.clone()],
            _ => vec![request],
        };
        for path in &planted {
            let body: &[u8] = if path == &receipt {
                b"not-a-receipt"
            } else {
                b"{}"
            };
            fs::write(path, body).unwrap();
        }
        planted
    }

    /// `Spin` keeps polling so a paused clock cannot jump while file work runs.
    /// `Park` leaves the task parked so the next product sleep is the only timer.
    enum SignalWait {
        Spin,
        Park,
    }

    /// Wakes `on_timeout` on the wall clock, and returns early when dropped.
    /// A paused runtime that is not polled does not check its own deadline.
    struct WallState {
        cancel: bool,
    }

    struct WallThread {
        pair: std::sync::Arc<(Mutex<WallState>, std::sync::Condvar)>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WallThread {
        fn spawn(limit: Duration, on_timeout: impl FnOnce() + Send + 'static) -> Self {
            let pair = std::sync::Arc::new((
                Mutex::new(WallState { cancel: false }),
                std::sync::Condvar::new(),
            ));
            let pair_thread = std::sync::Arc::clone(&pair);
            let thread = std::thread::spawn(move || {
                let (lock, cvar) = &*pair_thread;
                let guard = lock.lock().unwrap();
                let (guard, status) = cvar
                    .wait_timeout_while(guard, limit, |state| !state.cancel)
                    .unwrap();
                let timed_out = status.timed_out();
                let cancelled = guard.cancel;
                drop(guard);
                if timed_out && !cancelled {
                    on_timeout();
                }
            });
            Self {
                pair,
                thread: Some(thread),
            }
        }
    }

    impl Drop for WallThread {
        fn drop(&mut self) {
            {
                let mut guard = self.pair.0.lock().unwrap();
                guard.cancel = true;
                self.pair.1.notify_one();
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// After `grace` of wall time, move the paused clock by `jump`.
    /// Dropping the handle before `grace` leaves the clock where it is.
    fn advance_paused_clock_after(grace: Duration, jump: Duration) -> WallThread {
        let handle = tokio::runtime::Handle::current();
        WallThread::spawn(grace, move || {
            handle.spawn(async move {
                tokio::time::advance(jump).await;
            });
        })
    }

    // Blocking file work uses host time. `Spin` keeps the paused clock fixed.
    // `Park` lets the product sleep be the next timer. The wall thread polls
    // again after `limit` when the signal stored no waker, so the wait cannot hang.
    async fn localhost_check_signal<T>(
        limit: Duration,
        wait: SignalWait,
        signal: impl std::future::Future<Output = T>,
    ) -> T {
        let mut signal = std::pin::pin!(signal);
        let deadline = Instant::now() + limit;
        let slot = std::sync::Arc::new(Mutex::new(None::<std::task::Waker>));
        let slot_for_bound = std::sync::Arc::clone(&slot);
        let _bound = WallThread::spawn(limit, move || {
            if let Some(waker) = slot_for_bound.lock().unwrap().take() {
                waker.wake();
            }
        });
        std::future::poll_fn(|cx| {
            assert!(
                Instant::now() < deadline,
                "localhost check signal timed out"
            );
            {
                let mut guard = slot.lock().unwrap();
                if guard.is_none() {
                    *guard = Some(cx.waker().clone());
                }
            }
            let result = std::future::Future::poll(signal.as_mut(), cx);
            if result.is_pending() && matches!(wait, SignalWait::Spin) {
                cx.waker().wake_by_ref();
            }
            result
        })
        .await
    }

    /// Waits until the running check has ended, while the paused clock stands
    /// still. Its file work takes as long as the disk needs, but a check that
    /// waits for a tick never ends, and this fails after ten seconds.
    async fn localhost_check_ends_before_a_tick() {
        let LocalhostCheckTask { mut waiting, task } =
            LOCALHOST_CHECK_TASK.with(|slot| slot.borrow_mut().take().unwrap());
        localhost_check_signal(Duration::from_secs(10), SignalWait::Spin, task)
            .await
            .unwrap();
        assert!(waiting.recv().await.is_none(), "the check met an update");
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_for_file_work_keeps_the_update_retry_clock_fixed() {
        let root = TempDir::new().unwrap();
        let path = root.path().join("finished");
        let output = path.clone();
        let (release, held) = std::sync::mpsc::channel();
        let mut worker = tokio::task::spawn_blocking(move || {
            held.recv().unwrap();
            fs::write(output, b"finished").unwrap();
        });
        let mut release = Some(release);
        let mut observed_pending = false;
        let started = tokio::time::Instant::now();
        // The first poll sees the worker held and stores no waker. A later poll
        // releases it only while the paused clock is still fixed. A moved clock
        // leaves the worker on recv.
        let completion = std::future::poll_fn(|cx| {
            if !std::mem::replace(&mut observed_pending, true) {
                assert!(!path.exists());
                return std::task::Poll::Pending;
            }
            if started.elapsed() != Duration::ZERO {
                assert!(!path.exists());
                return std::task::Poll::Pending;
            }
            if let Some(release) = release.take() {
                release.send(()).unwrap();
                return std::task::Poll::Pending;
            }
            std::future::Future::poll(std::pin::Pin::new(&mut worker), cx)
        });
        // spawn_blocking inhibits paused-time auto-advance on Tokio 1.53.1, and
        // the future above stores no waker while the worker is held. Without
        // the busy wake the runtime parks. This helper then moves the paused
        // clock to the five-tick timeout. The file is still absent and the wait
        // returns Elapsed.
        let outcome = {
            let _nudge =
                advance_paused_clock_after(Duration::from_secs(2), LOCALHOST_UPDATE_TICK * 5);
            localhost_check_signal(
                Duration::from_secs(30),
                SignalWait::Spin,
                tokio::time::timeout(LOCALHOST_UPDATE_TICK * 5, completion),
            )
            .await
        };
        outcome.unwrap().unwrap();
        assert_eq!(fs::read(path).unwrap(), b"finished");
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_system_update_turns_local_apps_on_with_no_restart() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x2a; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        assert_eq!(pending, "Local apps come back on when the update finishes.");
        // A damaged receipt beside a pending journal, and a journal alone, are an update
        // in progress. A receipt or request on its own is not: see the rows below.
        for kind in ["damaged receipt", "journal"] {
            elastos_server::local_apps::clear_local_apps_refusals();
            let root = TempDir::new().unwrap();
            let bin = TempDir::new().unwrap();
            let data = root.path();
            let paths = [data.join("Users/a.bin"), data.join("Local/b.bin")];
            let planted = paths
                .clone()
                .map(|path| plant_device_envelope(&path, &device_key, b"kept"));
            // This update journal is synchronous. The worker that later writes
            // the migration journal is joined below before checking its output.
            let state = plant_update_state(data, bin.path(), kind);
            if kind == "damaged receipt" {
                fs::write(
                    data.join("update-controller/receipt.json"),
                    b"not-a-receipt",
                )
                .unwrap();
            }
            assert!(
                elastos_server::update_controller::update_can_roll_back(data),
                "{kind}: planted journal did not establish rollback state; refusal={:?}",
                elastos_server::local_apps::local_apps_refusal(data)
            );
            plant_device_key(data, &device_key);
            let registry = Arc::new(provider::ProviderRegistry::new());
            lc_check(&registry, data, &device_key, None).await;
            // Home answers, and the sentence arrives with no wait on update state.
            let body = elastos_server::api::routes::health().await;
            assert_eq!(serde_json::to_value(body.0).unwrap()["status"], "ok");
            let mut check = LOCALHOST_CHECK_TASK.with(|slot| slot.borrow_mut().take().unwrap());
            assert_eq!(
                localhost_check_signal(
                    Duration::from_secs(10),
                    SignalWait::Spin,
                    check.waiting.recv()
                )
                .await,
                Some(())
            );
            assert_eq!(
                elastos_server::local_apps::local_apps_refusal(data).as_deref(),
                Some(pending),
                "{kind} never said the update sentence"
            );
            assert!(
                registry.get("localhost").await.is_some(),
                "{kind}: pending localhost provider absent; refusal={:?}",
                elastos_server::local_apps::local_apps_refusal(data)
            );
            let nothing_moved = || {
                for (path, bytes) in paths.iter().zip(&planted) {
                    assert_eq!(&fs::read(path).unwrap(), bytes, "{kind} {}", path.display());
                }
                assert!(
                    !data.join("identity/localhost-file-key-v1").exists(),
                    "{kind}: migration marker written while rollback is possible; rollback={}",
                    elastos_server::update_controller::update_can_roll_back(data)
                );
            };
            nothing_moved();
            // The update finishes (journal and request gone): the next tick moves the files and
            // turns local apps on. There is no restart and no second lc_check.
            for path in &state {
                fs::remove_file(path).unwrap();
            }
            let finished = tokio::time::Instant::now();
            let deadline = finished + Duration::from_secs(30);
            // Park until the retry sleep is due. That sleep is the next timer,
            // so the paused clock moves one tick and the task then finishes.
            // Removing the sleep finishes the task with the clock still fixed,
            // and the equality below fails for this row.
            localhost_check_signal(Duration::from_secs(30), SignalWait::Park, check.task)
                .await
                .unwrap();
            assert!(
                tokio::time::Instant::now() < deadline,
                "{kind}: completion exceeded deadline; elapsed={:?}, refusal={:?}, rollback={}",
                finished.elapsed(),
                elastos_server::local_apps::local_apps_refusal(data),
                elastos_server::update_controller::update_can_roll_back(data)
            );
            assert!(
                elastos_server::local_apps::local_apps_refusal(data).is_none(),
                "{kind}: apps stayed off; refusal={:?}, elapsed={:?}, rollback={}",
                elastos_server::local_apps::local_apps_refusal(data),
                finished.elapsed(),
                elastos_server::update_controller::update_can_roll_back(data)
            );
            assert!(
                registry.get("localhost").await.is_none(),
                "{kind}: refusal provider retained; refusal={:?}, elapsed={:?}, rollback={}",
                elastos_server::local_apps::local_apps_refusal(data),
                finished.elapsed(),
                elastos_server::update_controller::update_can_roll_back(data)
            );
            assert!(
                finished.elapsed() < LOCALHOST_UPDATE_TICK * 5,
                "{kind}: retry exceeded five ticks; elapsed={:?}, refusal={:?}, rollback={}",
                finished.elapsed(),
                elastos_server::local_apps::local_apps_refusal(data),
                elastos_server::update_controller::update_can_roll_back(data)
            );
            assert_eq!(
                finished.elapsed(),
                LOCALHOST_UPDATE_TICK,
                "{kind}: retry did not take one tick; refusal={:?}, rollback={}",
                elastos_server::local_apps::local_apps_refusal(data),
                elastos_server::update_controller::update_can_roll_back(data)
            );
            for path in &paths {
                assert_envelope_opens_with_exactly_one_key(path, b"kept", &device_key, &file_key);
            }
            assert_current_marker(data, &device_key);
            let _ = take_localhost_migration_opens();
            migrate_again(data, &device_key);
            assert_eq!(
                take_localhost_migration_opens(),
                0,
                "{kind}: a second start walked"
            );
        }
    }

    #[test]
    fn while_an_update_can_roll_back_no_path_moves_a_file_or_writes_a_marker() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x2d; 32];
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let bin = TempDir::new().unwrap();
        // Old files present: the bringup refuses before any walk.
        let old = TempDir::new().unwrap();
        let note = old.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        plant_update_state(old.path(), bin.path(), "journal");
        match localhost_bringup(old.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => panic!("local apps started during an update"),
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!old.path().join("identity/localhost-file-key-v1").exists());
        // Empty roots left in place and a missing marker: still no marker.
        let empty = TempDir::new().unwrap();
        fs::create_dir_all(empty.path().join("Users")).unwrap();
        plant_update_state(empty.path(), bin.path(), "journal");
        assert!(matches!(
            localhost_bringup(empty.path(), &device_key),
            LocalhostBringup::Refuse(_)
        ));
        assert!(!empty.path().join("identity/localhost-file-key-v1").exists());
        // All five roots absent: prepare writes no marker and makes no root. Local apps stay off.
        let fresh = TempDir::new().unwrap();
        let state = plant_update_state(fresh.path(), bin.path(), "journal");
        crate::localhost_file_migration::prepare_localhost_files(fresh.path()).unwrap();
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(fresh.path()).as_deref(),
            Some(pending)
        );
        assert!(!fresh.path().join("identity/localhost-file-key-v1").exists());
        for root in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(!fresh.path().join(root).exists(), "{root}");
        }
        // After the update state is clean, the next start decides the marker.
        fs::remove_file(&state[0]).unwrap();
        elastos_server::local_apps::clear_local_apps_refusals();
        crate::localhost_file_migration::prepare_localhost_files(fresh.path()).unwrap();
        assert!(elastos_server::local_apps::local_apps_refusal(fresh.path()).is_none());
        let key = elastos_identity::load_or_create_device_key(fresh.path()).unwrap();
        assert_current_marker(fresh.path(), &key);
    }

    /// An update that starts while a run holds the migration lock defers the move.
    /// Nothing is rewritten and no marker is written.
    #[test]
    fn an_update_that_starts_while_a_run_holds_the_migration_lock_defers_and_rewrites_nothing() {
        let _guard = LocalAppsGuard::lock();
        struct ClearHooks;
        impl Drop for ClearHooks {
            fn drop(&mut self) {
                set_localhost_migration_before_walk(None);
                set_localhost_migration_before_replace(None);
            }
        }
        let _clear = ClearHooks;
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        fn lock_is_held(data: &std::path::Path) {
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(data.join("identity/localhost-file-key.lock"))
                .unwrap();
            assert!(lock.try_lock().is_err(), "the migration lock was not held");
        }

        // Pass 1 is reading. The update starts then, before pass 2 can rewrite.
        let device_key = [0x37; 32];
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let (data, bin_path) = (root.path().to_path_buf(), bin.path().to_path_buf());
        set_localhost_migration_before_replace(Some(Box::new(move |_path| {
            lock_is_held(&data);
            plant_update_state(&data, &bin_path, "journal");
            assert!(elastos_server::update_controller::update_can_roll_back(
                &data
            ));
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => panic!("pass 2 rewrote during an update"),
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
        set_localhost_migration_before_replace(None);

        // The update starts after the lock and before the walk writes a marker.
        let device_key = [0x38; 32];
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let note = root.path().join("Users/note.txt");
        let plain = b"plain note stays readable";
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(&note, plain).unwrap();
        let (data, bin_path) = (root.path().to_path_buf(), bin.path().to_path_buf());
        set_localhost_migration_before_walk(Some(Box::new(move || {
            lock_is_held(&data);
            plant_update_state(&data, &bin_path, "journal");
            assert!(elastos_server::update_controller::update_can_roll_back(
                &data
            ));
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => panic!("the walk wrote a marker during an update"),
        }
        assert_eq!(fs::read(&note).unwrap(), plain);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
    }

    /// An update that begins while pass 1 is reading leaves no marker and no rewritten file.
    #[test]
    fn an_update_that_begins_mid_walk_leaves_no_marker_and_no_rewritten_file() {
        let _guard = LocalAppsGuard::lock();
        struct ClearHooks;
        impl Drop for ClearHooks {
            fn drop(&mut self) {
                set_localhost_migration_during_walk(None);
            }
        }
        let _clear = ClearHooks;
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        fn lock_is_held(data: &std::path::Path) {
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(data.join("identity/localhost-file-key.lock"))
                .unwrap();
            assert!(lock.try_lock().is_err(), "the migration lock was not held");
        }

        let device_key = [0x39; 32];
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let note = root.path().join("Users/note.txt");
        let plain = b"plain note stays readable";
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(&note, plain).unwrap();
        let (data, bin_path) = (root.path().to_path_buf(), bin.path().to_path_buf());
        set_localhost_migration_during_walk(Some(Box::new(move || {
            lock_is_held(&data);
            plant_update_state(&data, &bin_path, "journal");
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => panic!("mid-walk wrote a marker"),
        }
        assert_eq!(fs::read(&note).unwrap(), plain);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
        set_localhost_migration_during_walk(None);

        let device_key = [0x3a; 32];
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let (data, bin_path) = (root.path().to_path_buf(), bin.path().to_path_buf());
        set_localhost_migration_during_walk(Some(Box::new(move || {
            lock_is_held(&data);
            plant_update_state(&data, &bin_path, "journal");
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => panic!("mid-walk rewrote a file"),
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
    }

    /// An update that starts while pass two replaces files either waits or
    /// leaves every v1 file in place.
    #[test]
    fn an_update_that_starts_during_pass_two_does_not_replace_a_v1_file() {
        let _guard = LocalAppsGuard::lock();
        struct ClearHooks;
        impl Drop for ClearHooks {
            fn drop(&mut self) {
                set_localhost_migration_during_pass_two(None);
            }
        }
        let _clear = ClearHooks;
        let device_key = [0x41; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let data = root.path().to_path_buf();
        let saw = Arc::new(Mutex::new(false));
        let began = Arc::new(Mutex::new(false));
        let saw_hook = saw.clone();
        let began_hook = began.clone();
        set_localhost_migration_during_pass_two(Some(Box::new(move || {
            *saw_hook.lock().unwrap() = true;
            let claimed = elastos_server::update_controller::try_claim_file_move(&data)
                .unwrap()
                .is_some();
            *began_hook.lock().unwrap() = claimed;
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("pass two refused: {got}"),
        }
        let bytes = fs::read(&note).unwrap();
        let saw = *saw.lock().unwrap();
        let began = *began.lock().unwrap();
        assert!(saw, "pass two did not pause");
        assert!(
            !began || bytes == planted,
            "an update started during pass two and a v1 file was replaced"
        );
        assert!(!began, "the update-start lock was free during pass two");
        assert_ne!(bytes, planted);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
    }

    const COMPONENTS_V1: &[u8] =
        br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;

    fn fixture_signing_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[7; 32])
    }

    fn raw_artifact_cid(bytes: &[u8]) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap();
        cid::Cid::new_v1(0x55, hash).to_string()
    }

    fn artifact_descriptor(bytes: &[u8]) -> serde_json::Value {
        use sha2::Digest;
        serde_json::json!({
            "cid": raw_artifact_cid(bytes),
            "sha256": hex::encode(sha2::Sha256::digest(bytes)),
            "size": bytes.len(),
        })
    }

    fn signed_release_envelope(
        key: &ed25519_dalek::SigningKey,
        payload: serde_json::Value,
        domain: &str,
    ) -> Vec<u8> {
        let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
            key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did,
        }))
        .unwrap()
    }

    fn release_head_payload(release: &[u8]) -> serde_json::Value {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(release);
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap();
        serde_json::json!({
            "schema": "elastos.release.head/v1",
            "version": "0.7.1",
            "channel": "stable",
            "latest_release_cid": cid::Cid::new_v1(0x55, hash).to_string(),
            "release_sha256": hex::encode(digest),
        })
    }

    fn release_payload(
        version: &str,
        binary: &[u8],
        components: Option<&[u8]>,
    ) -> serde_json::Value {
        let platform = elastos_server::update::detect_release_platform();
        let mut entry = serde_json::json!({
            "binary": artifact_descriptor(binary),
        });
        if let Some(components) = components {
            entry["components"] = artifact_descriptor(components);
        }
        serde_json::json!({
            "schema": "elastos.release/v1",
            "version": version,
            "channel": "stable",
            "capsule_records": [], "capsule_records_v2": [],
            "platforms": { platform: entry },
        })
    }

    fn signed_release_pair(
        version: &str,
        binary: &[u8],
        components: Option<&[u8]>,
    ) -> (Vec<u8>, Vec<u8>) {
        let key = fixture_signing_key();
        let release = signed_release_envelope(
            &key,
            release_payload(version, binary, components),
            "elastos.release.v1",
        );
        let mut head = release_head_payload(&release);
        head["version"] = serde_json::json!(version);
        head["channel"] = serde_json::json!("stable");
        let head = signed_release_envelope(&key, head, "elastos.release.head.v1");
        (head, release)
    }

    fn plant_installed_release(
        data: &std::path::Path,
        binary: &std::path::Path,
        version: &str,
        binary_bytes: &[u8],
        components: &[u8],
    ) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(data).unwrap();
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(binary, binary_bytes).unwrap();
        fs::set_permissions(binary, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(data.join("components.json"), components).unwrap();
        let did = elastos_server::crypto::encode_signing_key_did(&fixture_signing_key());
        let source: elastos_server::sources::TrustedSource =
            serde_json::from_value(serde_json::json!({
                "name": "fixture",
                "publisher_dids": [did],
                "channel": "stable",
                "installed_version": version,
                "install_path": binary,
            }))
            .unwrap();
        let mut sources = elastos_server::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        elastos_server::sources::save_trusted_sources(data, &sources).unwrap();
        let (head, release) = signed_release_pair(version, binary_bytes, Some(components));
        let directory = data.join("installation");
        fs::create_dir_all(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let head_path = elastos_common::localhost::installation_release_head_path(data);
        let release_path = elastos_common::localhost::installation_release_manifest_path(data);
        fs::write(&head_path, head).unwrap();
        fs::write(&release_path, release).unwrap();
        fs::set_permissions(&head_path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&release_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn run_terminal_update(data: &std::path::Path) -> Result<(), String> {
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let (head, release) = signed_release_pair("0.7.1", executable, Some(COMPONENTS_V1));
        let head_cid = raw_artifact_cid(&head);
        let artifacts = std::collections::HashMap::from([
            (head_cid.clone(), head),
            (raw_artifact_cid(&release), release),
            (raw_artifact_cid(executable), executable.to_vec()),
            (raw_artifact_cid(COMPONENTS_V1), COMPONENTS_V1.to_vec()),
        ]);
        let fetch: elastos_server::update::FetchFn = Box::new(move |cid| {
            let bytes = artifacts
                .get(&cid)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("source unavailable for {cid}"));
            Box::pin(async move { bytes })
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;
        runtime
            .block_on(elastos_server::update::run_update_for_data_dir(
                data,
                &fetch,
                None,
                false,
                Some(head_cid),
                "0.7.1",
                true,
                false,
                false,
            ))
            .map_err(|err| err.to_string())
    }

    fn write_installer_candidate(
        dir: &std::path::Path,
        binary: &std::path::Path,
    ) -> [std::path::PathBuf; 4] {
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let (head, release) = signed_release_pair("0.7.1", executable, None);
        let did = elastos_server::crypto::encode_signing_key_did(&fixture_signing_key());
        let sources = serde_json::to_vec_pretty(&serde_json::json!({
            "schema": "elastos.trusted-sources/v1",
            "default_source": "default",
            "sources": [{
                "name": "default",
                "publisher_dids": [did],
                "channel": "stable",
                "install_path": binary,
                "installed_version": "0.7.1",
                "head_cid": ""
            }]
        }))
        .unwrap();
        fs::create_dir_all(dir).unwrap();
        let paths = [
            dir.join("runtime"),
            dir.join("sources.json"),
            dir.join("release-head.json"),
            dir.join("release.json"),
        ];
        for (path, bytes) in paths
            .iter()
            .zip([executable.to_vec(), sources, head, release])
        {
            fs::write(path, bytes).unwrap();
        }
        paths
    }

    fn assert_update_refused_during_pass_two(
        kind: &str,
        result: &Result<(), String>,
        journal: bool,
        replaced: bool,
    ) {
        let sentence = elastos_server::update_controller::UPDATE_DURING_LOCALHOST_FILE_MOVE;
        let refused = result.as_ref().is_err_and(|message| message == sentence);
        assert!(
            refused && !journal,
            "{kind} during pass two did not wait or refuse and a v1 file was replaced (refused={refused}, journal={journal}, replaced={replaced}, result={result:?})"
        );
    }

    struct ClearPassTwoHook;

    impl Drop for ClearPassTwoHook {
        fn drop(&mut self) {
            set_localhost_migration_during_pass_two(None);
        }
    }

    /// A terminal update that reaches prepare while pass two holds the file-move
    /// claim refuses before it writes a journal. Pass two then finishes its move.
    #[test]
    fn a_terminal_update_during_pass_two_waits_or_refuses_and_keeps_the_v1_file() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearPassTwoHook;
        let device_key = [0x42; 32];
        let root = TempDir::new().unwrap();
        let data = root.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let note = data.join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let binary = root.path().join("bin/elastos");
        plant_installed_release(
            &data,
            &binary,
            "0.7.0",
            b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n",
            COMPONENTS_V1,
        );
        let outcome = Arc::new(Mutex::new(None));
        let outcome_hook = outcome.clone();
        let data_hook = data.clone();
        set_localhost_migration_during_pass_two(Some(Box::new(move || {
            *outcome_hook.lock().unwrap() = Some(run_terminal_update(&data_hook));
        })));
        match localhost_bringup(&data, &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("pass two refused: {got}"),
        }
        let stored = outcome
            .lock()
            .unwrap()
            .clone()
            .expect("pass two did not start the update");
        let journal = binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json")
            .exists();
        let replaced = fs::read(&note).unwrap_or_default().as_slice() != planted;
        assert_update_refused_during_pass_two("terminal update", &stored, journal, replaced);
    }

    /// The installer prepares while pass two holds the file-move claim, and
    /// refuses before it writes a journal.
    #[test]
    fn an_installer_prepare_during_pass_two_waits_or_refuses_and_keeps_the_v1_file() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearPassTwoHook;
        let device_key = [0x43; 32];
        let root = TempDir::new().unwrap();
        let data = root.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let note = data.join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let binary = root.path().join("bin/elastos");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        let candidate = write_installer_candidate(root.path().join("candidate").as_path(), &binary);
        let outcome = Arc::new(Mutex::new(None));
        let outcome_hook = outcome.clone();
        let data_hook = data.clone();
        let binary_hook = binary.clone();
        set_localhost_migration_during_pass_two(Some(Box::new(move || {
            let paths = [
                candidate[0].as_path(),
                candidate[1].as_path(),
                candidate[2].as_path(),
                candidate[3].as_path(),
            ];
            let result =
                elastos_server::update::install_release(&data_hook, &binary_hook, paths, false)
                    .map_err(|err| err.to_string());
            *outcome_hook.lock().unwrap() = Some(result);
        })));
        match localhost_bringup(&data, &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("pass two refused: {got}"),
        }
        let stored = outcome
            .lock()
            .unwrap()
            .clone()
            .expect("pass two did not start the installer");
        let journal = binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json")
            .exists();
        let replaced = fs::read(&note).unwrap_or_default().as_slice() != planted;
        assert_update_refused_during_pass_two("installer prepare", &stored, journal, replaced);
    }

    /// A user file whose name is 64 uppercase hex characters stays. A file at
    /// the old beside-file temp name stays too: cleanup does not guess names
    /// next to user files.
    #[test]
    fn an_uppercase_hex_user_file_survives_cleanup() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x44; 32];
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let user_file = users.join(format!(
            ".{}{}",
            "AB".repeat(32),
            ".elastos-localhost-file-key-v1.tmp"
        ));
        fs::write(&user_file, b"user file stays").unwrap();
        let note = users.join("note.bin");
        fs::write(&note, b"plain").unwrap();
        set_localhost_migration_root_for_test(root.path());
        let temp = rewrite_temp_path(&note).unwrap();
        fs::write(&temp, localhost_provider::FILE_KEY_ENVELOPE_MARK).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("cleanup refused: {got}"),
        }
        assert_eq!(fs::read(&user_file).unwrap(), b"user file stays");
        assert_eq!(
            fs::read(&temp).unwrap(),
            localhost_provider::FILE_KEY_ENVELOPE_MARK
        );
    }

    /// A user file whose name matches an old rewrite temp stays. Migration
    /// does not read or delete that name. A crash retry leaves it in place.
    #[test]
    fn a_user_file_named_like_a_rewrite_temp_survives_migration_and_a_crash_retry() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x61; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let user_bytes = b"user content stays".to_vec();

        let plant = |root: &std::path::Path| {
            set_localhost_migration_root_for_test(root);
            let public = root.join("Public");
            fs::create_dir_all(&public).unwrap();
            let plain = public.join("plain.txt");
            fs::write(&plain, b"bare public").unwrap();
            let mut kept = Vec::new();
            let beside = rewrite_temp_path(&plain).unwrap();
            fs::write(&beside, &user_bytes).unwrap();
            kept.push((beside, user_bytes.clone()));
            for (digit, bytes) in [
                (b'0', user_bytes.clone()),
                (b'1', localhost_provider::FILE_KEY_ENVELOPE_MARK.to_vec()),
            ] {
                let path = public.join(format!(
                    ".{}.elastos-localhost-file-key-v1.tmp",
                    (digit as char).to_string().repeat(64)
                ));
                fs::write(&path, &bytes).unwrap();
                assert_ne!(
                    path.file_name(),
                    rewrite_temp_path(&plain).unwrap().file_name()
                );
                kept.push((path, bytes));
            }
            let note = root.join("Users/note.bin");
            let planted = plant_device_envelope(&note, &device_key, b"kept");
            (note, planted, kept)
        };
        let assert_kept = |kept: &[(std::path::PathBuf, Vec<u8>)], root: &std::path::Path| {
            let mut gone = Vec::new();
            for (path, expected) in kept {
                match fs::read(path) {
                    Ok(got) if got == *expected => {}
                    Ok(_) => gone.push(format!(
                        "changed {}",
                        path.strip_prefix(root).unwrap().display()
                    )),
                    Err(_) => gone.push(format!(
                        "missing {}",
                        path.strip_prefix(root).unwrap().display()
                    )),
                }
            }
            assert!(gone.is_empty(), "{gone:?}");
            assert_eq!(
                fs::read(root.join("Public/plain.txt")).unwrap(),
                b"bare public"
            );
        };

        let clean = TempDir::new().unwrap();
        let (note, _planted, kept) = plant(clean.path());
        match localhost_bringup(clean.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("first migration refused: {got}"),
        }
        assert_kept(&kept, clean.path());
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(clean.path(), &device_key);

        let crashed = TempDir::new().unwrap();
        let (note, planted, kept) = plant(crashed.path());
        set_localhost_migration_write_error(Some(libc::ENOSPC));
        match localhost_bringup(crashed.path(), &device_key) {
            LocalhostBringup::Refuse(got) => {
                assert!(got.contains("Users/note.bin"), "{got}");
                assert!(got.contains("could not be written"), "{got}");
            }
            LocalhostBringup::Start(_) => panic!("the crash left a finished migration"),
        }
        assert_kept(&kept, crashed.path());
        assert_eq!(fs::read(&note).unwrap(), planted);
        set_localhost_migration_write_error(None);
        match localhost_bringup(crashed.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("crash retry refused: {got}"),
        }
        assert_kept(&kept, crashed.path());
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(crashed.path(), &device_key);

        let blocked = TempDir::new().unwrap();
        let note = blocked.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"kept");
        set_localhost_migration_root_for_test(blocked.path());
        let user_at_temp = rewrite_temp_path(&note).unwrap();
        fs::write(&user_at_temp, &user_bytes).unwrap();
        match localhost_bringup(blocked.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("a user file at the old temp name blocked migration: {got}")
            }
        }
        assert_eq!(fs::read(&user_at_temp).unwrap(), user_bytes);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(blocked.path(), &device_key);
        match localhost_bringup(blocked.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("the retry refused: {got}"),
        }
        assert_eq!(fs::read(&user_at_temp).unwrap(), user_bytes);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
    }

    /// A real v1 file sits at `Users/note.bin` and another real
    /// v1 file sits at the old beside-file temp name. Neither file is deleted.
    #[test]
    fn a_v1_file_at_the_old_temp_name_is_kept() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x62; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        set_localhost_migration_root_for_test(root.path());
        let note = root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let user = rewrite_temp_path(&note).unwrap();
        plant_device_envelope(&user, &device_key, b"user-file");
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("migration refused: {got}"),
        }
        let user_bytes = fs::read(&user).unwrap_or_default();
        assert!(
            !user_bytes.is_empty(),
            "the v1 file at the old temp name was deleted"
        );
        assert_envelope_opens_with_exactly_one_key(&user, b"user-file", &device_key, &file_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);
        assert_current_marker(root.path(), &device_key);
    }

    /// A kill during a short temp write leaves a partial temp. The next start
    /// removes it and finishes the migration.
    #[test]
    fn a_short_temp_write_crash_is_recovered_on_the_next_start() {
        use std::os::unix::process::ExitStatusExt;

        let device_key = [0x64; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let note = root.join("Users/note.bin");
        let original = plant_device_envelope(&note, &device_key, b"short-secret");
        let mut child = ReapChild(Some(spawn_kill_child(root, &device_key, "temp-short")));
        let probe = root.join("kill-probe");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !probe.exists() {
            assert!(
                Instant::now() < deadline,
                "did not reach the short temp write"
            );
            if let Some(status) = child.child().try_wait().unwrap() {
                panic!("child exited before the short temp write: {status}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(&probe).unwrap(), b"temp-short");
        child.child().kill().unwrap();
        let status = child.child().wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(fs::read(&note).unwrap(), original);
        set_localhost_migration_root_for_test(root);
        let beside = rewrite_temp_path(&note).unwrap();
        assert!(
            fs::symlink_metadata(&beside).is_err(),
            "a short temp was left beside {}",
            beside.display()
        );
        let private_dir = root.join("identity/localhost-file-migration");
        let mut names = fs::read_dir(&private_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["1".to_string(), "journal".to_string()]);
        let short = fs::symlink_metadata(private_dir.join("1")).unwrap();
        assert!(short.is_file());
        assert!(
            (1..64).contains(&short.len()),
            "the short temp is {} bytes",
            short.len()
        );
        match localhost_provider_bridge_config(root, &device_key) {
            Ok(_) => {}
            Err(err) => panic!("short temp blocked recovery: {err}"),
        }
        assert_envelope_opens_with_exactly_one_key(&note, b"short-secret", &device_key, &file_key);
        assert_current_marker(root, &device_key);
        assert_eq!(short_private_temps(root), 0);
        assert!(!beside.exists(), "a temp was left beside the user file");
    }

    fn short_private_temps(root: &std::path::Path) -> usize {
        let dir = root.join("identity/localhost-file-migration");
        let Ok(entries) = fs::read_dir(&dir) else {
            return 0;
        };
        entries
            .filter(|entry| {
                let Ok(entry) = entry else {
                    return false;
                };
                if entry.file_name() == "journal" {
                    return false;
                }
                let Ok(meta) = entry.metadata() else {
                    return false;
                };
                meta.is_file() && (1..64).contains(&meta.len())
            })
            .count()
    }

    fn migration_journal_bytes(id: u64, raw: &[u8]) -> Vec<u8> {
        let mut body = format!("elastos-localhost-file-migration-v1\n{id}\n").into_bytes();
        body.extend_from_slice(hex::encode(raw).as_bytes());
        body.push(b'\n');
        body
    }

    fn plant_confined_home(
        root: &std::path::Path,
        device_key: &[u8; 32],
        raw: &[u8],
    ) -> (
        std::path::PathBuf,
        Vec<u8>,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let note = root.join("Users/note.bin");
        let planted = plant_device_envelope(&note, device_key, b"kept");
        let private = root.join("identity/localhost-file-migration");
        fs::create_dir_all(&private).unwrap();
        let journal = private.join("journal");
        fs::write(&journal, migration_journal_bytes(1, raw)).unwrap();
        let temp = private.join("1");
        fs::write(&temp, b"temp-stays").unwrap();
        (note, planted, journal, temp)
    }

    fn assert_bytes(path: &std::path::Path, bytes: &[u8]) {
        assert_eq!(fs::read(path).unwrap(), bytes, "{}", path.display());
    }

    /// A valid journal that names an absolute path refuses cleanup. The named
    /// file, the original, the journal, and the temp all stay.
    #[test]
    fn a_journal_absolute_path_refuses_cleanup_and_deletes_nothing() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x71; 32];
        let root = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let keeper = outside.path().join("keeper.bin");
        fs::write(&keeper, b"keep-me").unwrap();
        assert!(keeper.is_absolute());
        let (note, planted, journal, temp) =
            plant_confined_home(root.path(), &device_key, keeper.as_os_str().as_bytes());
        let journal_bytes = fs::read(&journal).unwrap();
        expect_refusal(
            root.path(),
            &device_key,
            "identity/localhost-file-migration/journal names a path outside the Home folder. Move the journal out of the folder, then restart.",
            true,
        );
        assert_bytes(&keeper, b"keep-me");
        assert_bytes(&note, &planted);
        assert_bytes(&journal, &journal_bytes);
        assert_bytes(&temp, b"temp-stays");
    }

    /// A valid journal that names `..` refuses cleanup and deletes nothing.
    #[test]
    fn a_journal_parent_path_refuses_cleanup_and_deletes_nothing() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x72; 32];
        let root = TempDir::new().unwrap();
        let name = format!(
            "r45-keeper-{}",
            root.path().file_name().unwrap().to_string_lossy()
        );
        let keeper = root.path().join("..").join(&name);
        fs::write(&keeper, b"keep-me").unwrap();
        struct RemoveFile(std::path::PathBuf);
        impl Drop for RemoveFile {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let _remove = RemoveFile(keeper.clone());
        let rel = format!("../{name}");
        let (note, planted, journal, temp) =
            plant_confined_home(root.path(), &device_key, rel.as_bytes());
        let journal_bytes = fs::read(&journal).unwrap();
        expect_refusal(
            root.path(),
            &device_key,
            "identity/localhost-file-migration/journal names a path outside the Home folder. Move the journal out of the folder, then restart.",
            true,
        );
        assert_bytes(&keeper, b"keep-me");
        assert_bytes(&note, &planted);
        assert_bytes(&journal, &journal_bytes);
        assert_bytes(&temp, b"temp-stays");
    }

    /// A symlinked private directory, a symlinked journal, or a journal that
    /// names a symlink refuses cleanup. The target bytes stay.
    #[test]
    fn a_symlinked_migration_entry_refuses_cleanup_and_deletes_nothing() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x73; 32];
        let outside = TempDir::new().unwrap();
        let keeper = outside.path().join("keeper.bin");
        fs::write(&keeper, b"keep-me").unwrap();

        {
            let named = TempDir::new().unwrap();
            let (note, planted, journal, temp) =
                plant_confined_home(named.path(), &device_key, b"Users/link");
            let link = named.path().join("Users/link");
            std::os::unix::fs::symlink(&keeper, &link).unwrap();
            let journal_bytes = fs::read(&journal).unwrap();
            expect_refusal(
                named.path(),
                &device_key,
                "Users/link is linked. Replace the link with a regular file, then restart.",
                true,
            );
            assert!(fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_bytes(&keeper, b"keep-me");
            assert_bytes(&note, &planted);
            assert_bytes(&journal, &journal_bytes);
            assert_bytes(&temp, b"temp-stays");
        }

        {
            let linked_journal = TempDir::new().unwrap();
            let payload_dir = TempDir::new().unwrap();
            let payload = payload_dir.path().join("payload");
            let payload_bytes = migration_journal_bytes(1, keeper.as_os_str().as_bytes());
            fs::write(&payload, &payload_bytes).unwrap();
            let (note, planted, journal, temp) =
                plant_confined_home(linked_journal.path(), &device_key, b"Users/note.bin");
            fs::remove_file(&journal).unwrap();
            std::os::unix::fs::symlink(&payload, &journal).unwrap();
            expect_refusal(
                linked_journal.path(),
                &device_key,
                "identity/localhost-file-migration/journal is linked. Replace the link with a regular file, then restart.",
                true,
            );
            assert!(fs::symlink_metadata(&journal)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_bytes(&payload, &payload_bytes);
            assert_bytes(&keeper, b"keep-me");
            assert_bytes(&note, &planted);
            assert_bytes(&temp, b"temp-stays");
        }

        {
            let linked_dir = TempDir::new().unwrap();
            let target = TempDir::new().unwrap();
            let doomed = target.path().join("keeper.bin");
            fs::write(&doomed, b"doomed-if-followed").unwrap();
            let numbered = target.path().join("1");
            fs::write(&numbered, b"temp-in-target").unwrap();
            let note = linked_dir.path().join("Users/note.bin");
            let planted = plant_device_envelope(&note, &device_key, b"kept");
            fs::create_dir_all(linked_dir.path().join("identity")).unwrap();
            let private = linked_dir.path().join("identity/localhost-file-migration");
            std::os::unix::fs::symlink(target.path(), &private).unwrap();
            expect_refusal(
                linked_dir.path(),
                &device_key,
                "identity/localhost-file-migration is a directory link. Replace the link with a directory, then restart.",
                true,
            );
            assert!(fs::symlink_metadata(&private)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_bytes(&doomed, b"doomed-if-followed");
            assert_bytes(&numbered, b"temp-in-target");
            assert_bytes(&note, &planted);
        }
    }

    /// A rewrite that fails after the temp exists removes that temp.
    #[test]
    fn a_rewrite_that_fails_mid_way_removes_its_temp() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x74; 32];
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        set_localhost_migration_write_error(Some(libc::ENOSPC));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => {
                assert!(got.contains("Users/note.bin"), "{got}");
                assert!(got.contains("could not be written"), "{got}");
                assert!(got.contains("Free space"), "{got}");
            }
            LocalhostBringup::Start(_) => panic!("the failed rewrite finished"),
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        let private = root.path().join("identity/localhost-file-migration");
        let mut temps = Vec::new();
        for entry in fs::read_dir(&private).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "journal" {
                temps.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        assert!(temps.is_empty(), "temp left behind: {temps:?}");
    }

    /// A pipe or socket in the private directory is refused by name.
    #[test]
    fn a_pipe_or_socket_in_the_private_directory_is_refused() {
        use std::os::unix::fs::FileTypeExt;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x75; 32];
        let file_key = expected_localhost_file_key(&device_key);

        let pipe_root = TempDir::new().unwrap();
        let note = pipe_root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let journal = pipe_root
            .path()
            .join("identity/localhost-file-migration/journal");
        fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let c_path = CString::new(journal.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        expect_refusal(
            pipe_root.path(),
            &device_key,
            "identity/localhost-file-migration/journal is a pipe. Remove the pipe, then restart.",
            true,
        );
        assert!(fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_fifo());
        fs::remove_file(&journal).unwrap();
        migrate_again(pipe_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);

        let socket_root = TempDir::new_in("/tmp").unwrap();
        let note = socket_root.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"note");
        let journal = socket_root
            .path()
            .join("identity/localhost-file-migration/journal");
        fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&journal).unwrap();
        expect_refusal(
            socket_root.path(),
            &device_key,
            "identity/localhost-file-migration/journal is a socket. Remove the socket, then restart.",
            true,
        );
        assert!(fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_socket());
        drop(listener);
        fs::remove_file(&journal).unwrap();
        migrate_again(socket_root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&note, b"note", &device_key, &file_key);
    }

    /// User bytes at the old temp name stay, and a crash retry still finishes.
    #[test]
    fn a_user_file_at_an_old_temp_name_survives_migration_and_a_crash_retry() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x63; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let user_bytes = b"user content stays".to_vec();

        let crashed = TempDir::new().unwrap();
        set_localhost_migration_root_for_test(crashed.path());
        let note = crashed.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let user = rewrite_temp_path(&note).unwrap();
        fs::write(&user, &user_bytes).unwrap();
        set_localhost_migration_write_error(Some(libc::ENOSPC));
        match localhost_bringup(crashed.path(), &device_key) {
            LocalhostBringup::Refuse(got) => {
                assert!(got.contains("could not be written"), "{got}");
            }
            LocalhostBringup::Start(_) => panic!("the crash left a finished migration"),
        }
        assert_eq!(fs::read(&user).unwrap(), user_bytes);
        assert_eq!(fs::read(&note).unwrap(), planted);
        set_localhost_migration_write_error(None);
        match localhost_bringup(crashed.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("crash retry refused: {got}"),
        }
        assert_eq!(fs::read(&user).unwrap(), user_bytes);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(crashed.path(), &device_key);

        let clean = TempDir::new().unwrap();
        set_localhost_migration_root_for_test(clean.path());
        let note = clean.path().join("Users/note.bin");
        plant_device_envelope(&note, &device_key, b"kept");
        let user = rewrite_temp_path(&note).unwrap();
        fs::write(&user, &user_bytes).unwrap();
        match localhost_bringup(clean.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("migration refused: {got}"),
        }
        assert_eq!(fs::read(&user).unwrap(), user_bytes);
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(clean.path(), &device_key);
    }

    /// Pass two defers when the file-move claim is already held. Deleting the
    /// `None` deferral lets this row replace the v1 file.
    #[test]
    fn pass_two_defers_while_the_file_move_claim_is_held() {
        let _guard = LocalAppsGuard::lock();
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let device_key = [0x51; 32];
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let claim = elastos_server::update_controller::try_claim_file_move(root.path())
            .unwrap()
            .expect("this test holds the file-move claim");
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => {
                panic!("pass two replaced a file while the claim was held")
            }
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
        drop(claim);
    }

    /// An update that appears after the unlocked pass-two check, and before the
    /// under-lock re-check, leaves the v1 file in place.
    #[test]
    fn an_update_planted_after_the_pass_two_check_does_not_replace_a_v1_file() {
        let _guard = LocalAppsGuard::lock();
        struct ClearHook;
        impl Drop for ClearHook {
            fn drop(&mut self) {
                set_localhost_migration_before_file_move_claim(None);
            }
        }
        let _clear = ClearHook;
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let device_key = [0x52; 32];
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let (data, bin_path) = (root.path().to_path_buf(), bin.path().to_path_buf());
        assert!(!elastos_server::update_controller::update_can_roll_back(
            &data
        ));
        set_localhost_migration_before_file_move_claim(Some(Box::new(move || {
            plant_update_state(&data, &bin_path, "journal");
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => assert_eq!(got, pending),
            LocalhostBringup::Start(_) => {
                panic!("pass two replaced a file after an update appeared under the lock")
            }
        }
        assert!(elastos_server::update_controller::update_can_roll_back(
            root.path()
        ));
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
    }

    /// A marker write with no old file still holds the file-move claim.
    #[test]
    fn a_marker_write_holds_the_file_move_claim() {
        let _guard = LocalAppsGuard::lock();
        struct ClearHook;
        impl Drop for ClearHook {
            fn drop(&mut self) {
                set_localhost_migration_before_marker(None);
            }
        }
        let _clear = ClearHook;
        let device_key = [0x53; 32];
        let root = TempDir::new().unwrap();
        let saw = Arc::new(Mutex::new(false));
        let held = Arc::new(Mutex::new(false));
        let saw_hook = saw.clone();
        let held_hook = held.clone();
        let data = root.path().to_path_buf();
        set_localhost_migration_before_marker(Some(Box::new(move || {
            *saw_hook.lock().unwrap() = true;
            let claimed = elastos_server::update_controller::try_claim_file_move(&data)
                .unwrap()
                .is_some();
            *held_hook.lock().unwrap() = !claimed;
        })));
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("marker write refused: {got}"),
        }
        assert!(*saw.lock().unwrap(), "the marker write did not pause");
        assert!(
            *held.lock().unwrap(),
            "the file-move claim was free during the marker write"
        );
        assert!(root.path().join("identity/localhost-file-key-v1").exists());
    }

    /// A hard-linked file-move lock refuses the rewrite and names the write.
    #[test]
    fn a_linked_file_move_lock_refuses_pass_two_and_keeps_the_v1_file() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x54; 32];
        let root = TempDir::new().unwrap();
        let note = root.path().join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        let identity = root.path().join("identity");
        fs::create_dir(&identity).unwrap();
        let lock = identity.join("localhost-file-move.lock");
        fs::write(&lock, b"").unwrap();
        fs::hard_link(&lock, identity.join("alias.lock")).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => {
                assert!(
                    got.contains("could not be written")
                        && got.contains("localhost-file-move.lock"),
                    "{got}"
                );
            }
            LocalhostBringup::Start(_) => panic!("a linked lock let pass two replace a file"),
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!root.path().join("identity/localhost-file-key-v1").exists());
    }

    /// A `localhost://Public` or `localhost://MyWebSite` write on the old key
    /// is an envelope. Bare files on those roots stay plaintext.
    #[test]
    fn a_uri_write_on_the_old_format_is_migrated_and_readable() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x42; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let body = b"from-uri";
        for uri in [
            "localhost://Public/note.txt",
            "localhost://MyWebSite/index.txt",
        ] {
            let trimmed = uri.trim_start_matches('/');
            assert!(
                elastos_common::localhost::parse_localhost_path(trimmed).is_none(),
                "{uri} was a bare plaintext path"
            );
            let (name, rest) = elastos_common::localhost::parse_localhost_uri(uri).unwrap();
            assert!(elastos_common::localhost::is_plaintext_root(name), "{uri}");
            let path = root.path().join(name).join(rest);
            let sealed = localhost_provider::encrypt_bytes(&device_key, body).unwrap();
            assert!(localhost_provider::header_is_device_key_envelope(&sealed));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &sealed).unwrap();
        }
        fs::write(root.path().join("Public/plain.txt"), b"bare public").unwrap();
        fs::write(root.path().join("MyWebSite/plain.txt"), b"bare site").unwrap();
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        for rel in ["Public/note.txt", "MyWebSite/index.txt"] {
            let path = root.path().join(rel);
            let bytes = fs::read(&path).unwrap();
            assert!(
                localhost_provider::decrypt_bytes(&device_key, &bytes).is_err(),
                "{rel} still opens with the old key"
            );
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &bytes).unwrap(),
                body
            );
            assert_eq!(
                localhost_provider::read_sealed_localhost_file(&file_key, &path, rel).unwrap(),
                body
            );
        }
        assert_eq!(
            fs::read(root.path().join("Public/plain.txt")).unwrap(),
            b"bare public"
        );
        assert_eq!(
            fs::read(root.path().join("MyWebSite/plain.txt")).unwrap(),
            b"bare site"
        );
    }

    /// A v1 URI envelope the old reader accepts is migrated even when the
    /// bytes are not the compact header. Pretty printing and field order
    /// both still open after the marker is written.
    #[test]
    fn a_pretty_printed_and_reordered_v1_uri_file_migrates_and_reads_back() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x62; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let reshape = |plain: &[u8], pretty: bool| {
            let sealed = localhost_provider::encrypt_bytes(&device_key, plain).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
            let bytes = if pretty {
                serde_json::to_vec_pretty(&value).unwrap()
            } else {
                let mut map = serde_json::Map::new();
                map.insert("ciphertext".to_string(), value["ciphertext"].clone());
                map.insert("nonce".to_string(), value["nonce"].clone());
                map.insert("version".to_string(), value["version"].clone());
                serde_json::to_vec(&serde_json::Value::Object(map)).unwrap()
            };
            assert!(
                !localhost_provider::header_is_device_key_envelope(&bytes),
                "the reshaped envelope still matches the compact header"
            );
            assert_eq!(
                localhost_provider::decrypt_bytes(&device_key, &bytes).unwrap(),
                plain
            );
            bytes
        };
        let cases = [
            ("Public/pretty.txt", b"pretty-print".as_slice(), true),
            ("MyWebSite/order.txt", b"field-order".as_slice(), false),
        ];
        for (rel, plain, pretty) in cases {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, reshape(plain, pretty)).unwrap();
        }
        fs::write(root.path().join("Public/plain.txt"), b"bare public").unwrap();
        let note = br#"{"version":1,"nonce":"00112233445566778899aabb","note":"plain json stays"}"#;
        fs::write(root.path().join("MyWebSite/note.json"), note).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("uri migration refused: {got}"),
        }
        let mut missed = Vec::new();
        for (rel, plain, _) in cases {
            let path = root.path().join(rel);
            let bytes = fs::read(&path).unwrap();
            let opened = localhost_provider::decrypt_bytes(&file_key, &bytes).ok();
            let read = localhost_provider::read_sealed_localhost_file(&file_key, &path, rel).ok();
            let still_old = localhost_provider::decrypt_bytes(&device_key, &bytes).is_ok();
            if opened.as_deref() != Some(plain) || read.as_deref() != Some(plain) || still_old {
                missed.push(format!(
                    "{rel} file_key={opened:?} read={read:?} old={still_old}"
                ));
            }
        }
        assert!(missed.is_empty(), "not migrated: {missed:?}");
        assert_eq!(
            fs::read(root.path().join("Public/plain.txt")).unwrap(),
            b"bare public"
        );
        assert_eq!(
            fs::read(root.path().join("MyWebSite/note.json")).unwrap(),
            note
        );
        assert_current_marker(root.path(), &device_key);
    }

    /// Two Linux names that differ only in a non-UTF-8 byte both move.
    #[cfg(target_os = "linux")]
    #[test]
    fn two_raw_byte_names_that_differ_only_in_invalid_utf8_both_migrate() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x43; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let users = root.path().join("Users");
        fs::create_dir_all(&users).unwrap();
        let left = users.join(std::ffi::OsStr::from_bytes(b"note-\x80.bin"));
        let right = users.join(std::ffi::OsStr::from_bytes(b"note-\x81.bin"));
        plant_device_envelope(&left, &device_key, b"alpha");
        plant_device_envelope(&right, &device_key, b"beta");
        localhost_provider_bridge_config(root.path(), &device_key).unwrap();
        for (path, plain) in [(&left, &b"alpha"[..]), (&right, &b"beta"[..])] {
            let bytes = fs::read(path).unwrap();
            assert!(
                localhost_provider::decrypt_bytes(&device_key, &bytes).is_err(),
                "{}",
                path.display()
            );
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &bytes).unwrap(),
                plain
            );
        }
    }

    #[tokio::test]
    async fn a_home_already_moved_stays_on_through_an_update_and_a_fresh_home_waits_for_it() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x2e; 32];
        let bin = TempDir::new().unwrap();
        let moved = TempDir::new().unwrap();
        plant_device_envelope(&moved.path().join("Users/a.bin"), &device_key, b"kept");
        migrate_again(moved.path(), &device_key);
        let state = plant_update_state(moved.path(), bin.path(), "journal");
        assert!(elastos_server::update_controller::update_can_roll_back(
            moved.path()
        ));
        let registry = Arc::new(provider::ProviderRegistry::new());
        lc_check(&registry, moved.path(), &device_key, None).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while elastos_server::local_apps::local_apps_refusal(moved.path()).is_some() {
            assert!(
                Instant::now() < deadline,
                "a moved Home was held by the update"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(elastos_server::update_controller::update_can_roll_back(
            moved.path()
        ));
        assert!(!state.is_empty());
        // A Home with no roots and no marker waits, then gets its five roots when apps come on.
        let fresh = TempDir::new().unwrap();
        let fresh_bin = TempDir::new().unwrap();
        let state = plant_update_state(fresh.path(), fresh_bin.path(), "journal");
        plant_device_key(fresh.path(), &device_key);
        let registry = Arc::new(provider::ProviderRegistry::new());
        lc_check(&registry, fresh.path(), &device_key, None).await;
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let deadline = Instant::now() + Duration::from_secs(10);
        while elastos_server::local_apps::local_apps_refusal(fresh.path()).as_deref()
            != Some(pending)
        {
            assert!(Instant::now() < deadline, "the update sentence never came");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!fresh.path().join("Users").exists());
        fs::remove_file(&state[0]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while elastos_server::local_apps::local_apps_refusal(fresh.path()).is_some() {
            assert!(
                Instant::now() < deadline,
                "apps stayed off after the update"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for root in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(fresh.path().join(root).is_dir(), "{root}");
        }
        assert_current_marker(fresh.path(), &device_key);
    }

    #[test]
    fn every_old_header_prefix_damaged_bytes_plain_json_and_a_two_byte_brace() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x31; 32];
        let sealed = localhost_provider::encrypt_bytes(&device_key, b"old-header").unwrap();
        assert!(sealed.len() > 64, "{}", sealed.len());
        let root = TempDir::new().unwrap();
        let path = root.path().join("Users/old.bin");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let expect_cut = |bytes: &[u8]| {
            elastos_server::local_apps::clear_local_apps_refusals();
            fs::write(&path, bytes).unwrap();
            match localhost_bringup(root.path(), &device_key) {
                LocalhostBringup::Refuse(got) => assert_eq!(
                    got,
                    "Users/old.bin is cut off or damaged. Move it out of the folder, then restart."
                ),
                LocalhostBringup::Start(_) => panic!("local apps came on for {bytes:?}"),
            }
        };
        for len in 3..=62 {
            expect_cut(&sealed[..len]);
        }
        let marker = root.path().join("identity/localhost-file-key-v1");
        for at in 46..62 {
            elastos_server::local_apps::clear_local_apps_refusals();
            let _ = fs::remove_file(&marker);
            let mut bad = sealed.clone();
            bad[at] = b'Z';
            fs::write(&path, &bad).unwrap();
            match localhost_bringup(root.path(), &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => panic!("byte {at} was cut off: {got}"),
            }
            assert_eq!(fs::read(&path).unwrap(), bad, "byte {at}");
        }
        let _ = fs::remove_file(&marker);
        let mut digit = sealed.clone();
        digit[62] = b'Z';
        expect_cut(&digit);
        let mut big = sealed.clone();
        big[50] = b'Z';
        let wide = root.path().join("Users/wide.bin");
        fs::write(&wide, &big[..64]).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&wide)
            .unwrap()
            .set_len(40 * 1024 * 1024)
            .unwrap();
        elastos_server::local_apps::clear_local_apps_refusals();
        let _ = fs::remove_file(&marker);
        fs::remove_file(&path).unwrap();
        match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("a long file with a broken field was cut off: {got}")
            }
        }
        assert_eq!(fs::metadata(&wide).unwrap().len(), 40 * 1024 * 1024);
        let mut wide_head = [0u8; 64];
        std::io::Read::read_exact(&mut fs::File::open(&wide).unwrap(), &mut wide_head).unwrap();
        assert_eq!(wide_head[50], b'Z');
        for (name, bytes) in [
            ("brace.bin", &b"{"[..]),
            ("two.bin", &br#"{"#[..]),
            (
                "plain.json",
                &br#"{"version":1,"nonce":"session-uuid","name":"ada","pad":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}"#[..],
            ),
        ] {
            let home = TempDir::new().unwrap();
            let file = home.path().join("Users").join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, bytes).unwrap();
            elastos_server::local_apps::clear_local_apps_refusals();
            match localhost_bringup(home.path(), &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => panic!("{name} turned local apps off: {got}"),
            }
        }
    }

    #[test]
    fn a_spaced_or_uppercase_old_envelope_migrates_and_a_note_stays_plain() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x33; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let migrate = |bytes: &[u8], plain: &[u8], name: &str| {
            let home = TempDir::new().unwrap();
            let path = home.path().join("Users").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            elastos_server::local_apps::clear_local_apps_refusals();
            match localhost_bringup(home.path(), &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => {
                    panic!("{name} did not migrate: {got}");
                }
            }
            let now = fs::read(&path).unwrap();
            assert!(
                localhost_provider::decrypt_bytes(&device_key, &now).is_err(),
                "{name} still opens with the device key"
            );
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &now).unwrap(),
                plain,
                "{name}"
            );
            assert_current_marker(home.path(), &device_key);
        };
        let sealed = localhost_provider::encrypt_bytes(&device_key, b"spaced").unwrap();
        let needle = br#","ciphertext""#;
        let at = sealed
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap();
        let mut spaced = sealed;
        spaced.insert(at + 1, b' ');
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &spaced).unwrap(),
            b"spaced"
        );
        migrate(&spaced, b"spaced", "spaced.bin");
        let mut upper = None;
        for _ in 0..64 {
            let sealed = localhost_provider::encrypt_bytes(&device_key, b"upper").unwrap();
            let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
            let text = value["ciphertext"].as_str().unwrap();
            if !text.as_bytes()[0].is_ascii_alphabetic() {
                continue;
            }
            let nonce = value["nonce"].as_str().unwrap();
            upper = Some(
                format!(
                    r#"{{"version":1,"nonce":"{nonce}","ciphertext":"{}"}}"#,
                    text.to_ascii_uppercase()
                )
                .into_bytes(),
            );
            break;
        }
        let upper = upper.expect("a ciphertext that starts with a letter");
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &upper).unwrap(),
            b"upper"
        );
        migrate(&upper, b"upper", "upper.bin");
        let note = r#"{"version":1,"nonce":"00112233445566778899aabb","note":"plain json stays readable past the header"}"#;
        assert!(note.len() > 64, "{}", note.len());
        let home = TempDir::new().unwrap();
        let small = home.path().join("Users/note.json");
        let wide = home.path().join("Users/wide.json");
        fs::create_dir_all(small.parent().unwrap()).unwrap();
        fs::write(&small, note.as_bytes()).unwrap();
        fs::write(&wide, note.as_bytes()).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&wide)
            .unwrap()
            .set_len(localhost_provider::ENVELOPE_BYTE_LIMIT + 1)
            .unwrap();
        elastos_server::local_apps::clear_local_apps_refusals();
        match localhost_bringup(home.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("plain note turned local apps off: {got}");
            }
        }
        assert_eq!(fs::read(&small).unwrap(), note.as_bytes());
        let err =
            localhost_provider::read_sealed_localhost_file(&file_key, &small, "Users/note.json")
                .unwrap_err()
                .to_string();
        assert!(err.contains("not an encrypted envelope"), "{err}");
        assert!(!err.contains("cut off"), "{err}");
        assert!(localhost_provider::is_plain_localhost_file(&wide).unwrap());
        assert_eq!(
            localhost_provider::read_plain_localhost_range(
                &wide,
                "Users/wide.json",
                0,
                Some(note.len() as u64)
            )
            .unwrap(),
            note.as_bytes()
        );
        assert_eq!(
            fs::metadata(&wide).unwrap().len(),
            localhost_provider::ENVELOPE_BYTE_LIMIT + 1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_copied_or_damaged_receipt_or_a_dead_request_turns_local_apps_on() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x32; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        for kind in ["damaged", "copied", "orphan"] {
            elastos_server::local_apps::clear_local_apps_refusals();
            let root = TempDir::new().unwrap();
            let data = root.path();
            let note = data.join("Users/note.bin");
            plant_device_envelope(&note, &device_key, b"kept");
            fs::create_dir_all(data.join("update-controller")).unwrap();
            if kind == "damaged" {
                fs::write(
                    data.join("update-controller/receipt.json"),
                    b"not-a-receipt",
                )
                .unwrap();
            } else if kind == "copied" {
                let foreign = TempDir::new().unwrap();
                fs::write(foreign.path().join(".elastos.update-journal.json"), b"{}").unwrap();
                let receipt = serde_json::json!({
                    "schema": "elastos.update-controller/v1",
                    "data_dir": "/other/home",
                    "binary": foreign.path().join("elastos"),
                    "controller": "/other/home/update-controller/runtime",
                    "controller_sha256": "aa",
                    "signed_controller_release": "aa",
                    "trusted_source": {"name": "t"},
                    "launch": {"args": [], "environment": [], "cwd": "e"},
                    "launch_sha256": "aa"
                });
                let path = data.join("update-controller/receipt.json");
                fs::write(&path, receipt.to_string()).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            } else {
                fs::write(data.join("update-controller/active-request.json"), b"{}").unwrap();
            }
            assert!(
                !elastos_server::update_controller::update_can_roll_back(data),
                "{kind} looked like an update"
            );
            let registry = Arc::new(provider::ProviderRegistry::new());
            let started = tokio::time::Instant::now();
            lc_check(&registry, data, &device_key, None).await;
            localhost_check_ends_before_a_tick().await;
            assert!(
                started.elapsed() < LOCALHOST_UPDATE_TICK,
                "{kind} waited for a tick"
            );
            let refusal = elastos_server::local_apps::local_apps_refusal(data);
            assert_ne!(
                refusal.as_deref(),
                Some(pending),
                "{kind} used the update sentence"
            );
            assert!(refusal.is_none(), "{kind} left local apps off: {refusal:?}");
            assert!(registry.get("localhost").await.is_none(), "{kind}");
            assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
            assert_current_marker(data, &device_key);
        }
    }

    #[tokio::test]
    async fn a_live_update_keeps_local_apps_off_until_the_controller_lets_go() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x33; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let root = TempDir::new().unwrap();
        let data = root.path();
        let note = data.join("Users/note.bin");
        let planted = plant_device_envelope(&note, &device_key, b"kept");
        fs::create_dir_all(data.join("update-controller")).unwrap();
        fs::write(data.join("update-controller/active-request.json"), b"{}").unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data.join("update-controller/controller.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        assert!(elastos_server::update_controller::update_can_roll_back(
            data
        ));
        plant_device_key(data, &device_key);
        let registry = Arc::new(provider::ProviderRegistry::new());
        lc_check(&registry, data, &device_key, None).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while elastos_server::local_apps::local_apps_refusal(data).as_deref() != Some(pending) {
            assert!(
                Instant::now() < deadline,
                "a live update never held local apps"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(fs::read(&note).unwrap(), planted);
        assert!(!data.join("identity/localhost-file-key-v1").exists());
        drop(lock);
        let finished = Instant::now();
        let deadline = finished + Duration::from_secs(10);
        while elastos_server::local_apps::local_apps_refusal(data).is_some()
            || registry.get("localhost").await.is_some()
        {
            assert!(
                Instant::now() < deadline,
                "local apps stayed off after the controller"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(finished.elapsed() < LOCALHOST_UPDATE_TICK * 5);
        assert!(data.join("update-controller/active-request.json").exists());
        assert_envelope_opens_with_exactly_one_key(&note, b"kept", &device_key, &file_key);
        assert_current_marker(data, &device_key);
    }

    #[tokio::test(start_paused = true)]
    async fn roots_are_made_when_the_update_clears_before_the_first_tick() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x34; 32];
        let pending = crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
        let root = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let state = plant_update_state(root.path(), bin.path(), "journal");
        crate::localhost_file_migration::prepare_localhost_files(root.path()).unwrap();
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root.path()).as_deref(),
            Some(pending)
        );
        for name in [
            "AppCapsules",
            "ElastOS",
            "Local",
            "MyWebSite",
            "Public",
            "Users",
            "UsersAI",
        ] {
            assert!(
                !root.path().join(name).exists(),
                "{name} existed during the update"
            );
        }
        for path in &state {
            fs::remove_file(path).unwrap();
        }
        let registry = Arc::new(provider::ProviderRegistry::new());
        let started = tokio::time::Instant::now();
        lc_check(&registry, root.path(), &device_key, None).await;
        localhost_check_ends_before_a_tick().await;
        assert!(
            started.elapsed() < LOCALHOST_UPDATE_TICK,
            "the first tick waited"
        );
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root.path()),
            None,
            "local apps stayed off"
        );
        assert!(registry.get("localhost").await.is_none());
        for name in [
            "AppCapsules",
            "ElastOS",
            "Local",
            "MyWebSite",
            "Public",
            "Users",
            "UsersAI",
        ] {
            assert!(root.path().join(name).is_dir(), "{name}");
        }
        for name in ["Users", "UsersAI"] {
            let mode = fs::metadata(root.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "{name} mode {mode:o}");
        }
        assert_current_marker(root.path(), &device_key);
    }

    #[test]
    fn a_failed_reserve_for_an_old_file_says_too_large_not_unreadable() {
        let _guard = LocalAppsGuard::lock();
        let _clear = ClearLocalhostMigrationFaults;
        let device_key = [0x45; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let old = root.path().join("Users/old.bin");
        let planted = plant_device_envelope(&old, &device_key, b"old");
        crate::localhost_file_migration::set_localhost_migration_reserve_failure(true);
        let got = match localhost_bringup(root.path(), &device_key) {
            LocalhostBringup::Refuse(got) => got,
            LocalhostBringup::Start(_) => panic!("a failed reserve started local apps"),
        };
        assert_eq!(
            got,
            "Users/old.bin is larger than this process can read. Move it out of the folder, then restart."
        );
        assert_eq!(fs::read(&old).unwrap(), planted);
        crate::localhost_file_migration::set_localhost_migration_reserve_failure(false);
        elastos_server::local_apps::clear_local_apps_refusals();
        migrate_again(root.path(), &device_key);
        assert_envelope_opens_with_exactly_one_key(&old, b"old", &device_key, &file_key);
    }

    #[test]
    fn a_reordered_new_format_file_is_settled_at_start_and_refused_on_open() {
        let _guard = LocalAppsGuard::lock();
        let device_key = [0x46; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let root = TempDir::new().unwrap();
        let sealed = localhost_provider::encrypt_file_key_bytes(&file_key, b"new").unwrap();
        let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        let nonce = value["nonce"].as_str().unwrap();
        let mut body = value["ciphertext"].as_str().unwrap().to_string();
        let flipped = if body.starts_with('0') { "1" } else { "0" };
        body.replace_range(..1, flipped);
        let spaced = root.path().join("Users/spaced.bin");
        fs::create_dir_all(spaced.parent().unwrap()).unwrap();
        let spaced_bytes =
            format!(r#"{{ "ciphertext" : "{body}", "nonce" : "{nonce}", "version" : 2 }}"#);
        fs::write(&spaced, &spaced_bytes).unwrap();
        let old = root.path().join("Users/old.bin");
        plant_device_envelope(&old, &device_key, b"old");
        migrate_again(root.path(), &device_key);
        home_is_up(root.path());
        assert_eq!(fs::read(&spaced).unwrap(), spaced_bytes.as_bytes());
        assert_envelope_opens_with_exactly_one_key(&old, b"old", &device_key, &file_key);
        let err =
            localhost_provider::read_sealed_localhost_file(&file_key, &spaced, "Users/spaced.bin")
                .unwrap_err()
                .to_string();
        assert_eq!(
            err,
            "Users/spaced.bin is not an encrypted envelope this key opens. Move it aside, or remove it."
        );
    }

    #[test]
    fn a_file_the_new_key_wrote_over_the_cap_stays_readable() {
        const CHILD: &str = "ELASTOS_LOCALHOST_KEEP_CHILD";
        if std::env::var("ELASTOS_LOCALHOST_MIGRATE_CHILD").as_deref() == Ok("1") {
            let root =
                std::path::PathBuf::from(std::env::var("ELASTOS_LOCALHOST_KEEP_ROOT").unwrap());
            let raw = hex::decode(std::env::var("ELASTOS_LOCALHOST_KEEP_KEY").unwrap()).unwrap();
            let mut device_key = [0u8; 32];
            device_key.copy_from_slice(&raw);
            let file_len: i64 = std::env::var("ELASTOS_LOCALHOST_MIGRATE_LEN")
                .unwrap()
                .parse()
                .unwrap();
            let before = resident_peak();
            match localhost_bringup(&root, &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => panic!("migration refused: {got}"),
            }
            let delta = resident_peak().saturating_sub(before);
            eprintln!("SL_R8_MIGRATE_DELTA={delta} FILE={file_len}");
            assert!(
                delta <= file_len * 2 + 8 * 1024 * 1024,
                "the rewrite held more than twice the file: {delta} for {file_len}"
            );
            return;
        }
        if std::env::var(CHILD).as_deref() == Ok("1") {
            let root =
                std::path::PathBuf::from(std::env::var("ELASTOS_LOCALHOST_KEEP_ROOT").unwrap());
            let raw = hex::decode(std::env::var("ELASTOS_LOCALHOST_KEEP_KEY").unwrap()).unwrap();
            let mut device_key = [0u8; 32];
            device_key.copy_from_slice(&raw);
            let before = resident_peak();
            match localhost_bringup(&root, &device_key) {
                LocalhostBringup::Start(_) => {}
                LocalhostBringup::Refuse(got) => {
                    panic!("restart refused a file this key wrote: {got}")
                }
            }
            let after = resident_peak();
            let delta = after.saturating_sub(before);
            eprintln!("SL_R6_KEEP_RSS_BEFORE={before} AFTER={after} DELTA={delta}");
            assert!(
                delta < 64 * 1024 * 1024,
                "the restart read an over-cap envelope: {delta}"
            );
            let header_bytes = take_localhost_migration_bytes_read();
            eprintln!("SL_R10_HEADER_BYTES={header_bytes}");
            assert!(
                header_bytes <= 256,
                "a new-format body was read: {header_bytes}"
            );
            let file_key = expected_localhost_file_key(&device_key);
            for (name, byte, len) in [
                ("seventeen.bin", 0x5au8, 17 * 1024 * 1024),
                ("hundred.bin", 0x11u8, 100 * 1024 * 1024),
            ] {
                let plain = localhost_provider::read_sealed_localhost_file(
                    &file_key,
                    &root.join("Users").join(name),
                    &format!("Users/{name}"),
                )
                .unwrap_or_else(|err| panic!("{name} was refused on read: {err}"));
                assert_eq!(plain.len(), len, "{name}");
                assert!(plain.iter().all(|item| *item == byte), "{name}");
            }
            return;
        }

        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let device_key = [0x26; 32];
        let _guard = LocalAppsGuard::lock();
        let file_key = expected_localhost_file_key(&device_key);
        let migrating = TempDir::new().unwrap();
        let old = migrating.path().join("Users/old.bin");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        let old_plain = vec![0x22u8; 17 * 1024 * 1024];
        let old_bytes = localhost_provider::encrypt_bytes(&device_key, &old_plain).unwrap();
        fs::write(&old, &old_bytes).unwrap();
        assert!(old_bytes.len() as u64 > 32 * 1024 * 1024);
        let small_old = migrating.path().join("Users/small.bin");
        plant_device_envelope(&small_old, &device_key, b"small");
        let test = format!(
            "{}::a_file_the_new_key_wrote_over_the_cap_stays_readable",
            module_path!().split_once("::").unwrap().1
        );
        let output = Command::new(std::env::current_exe().unwrap())
            .env("ELASTOS_LOCALHOST_MIGRATE_CHILD", "1")
            .env("ELASTOS_LOCALHOST_KEEP_ROOT", migrating.path())
            .env("ELASTOS_LOCALHOST_KEEP_KEY", hex::encode(device_key))
            .env("ELASTOS_LOCALHOST_MIGRATE_LEN", old_bytes.len().to_string())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "migrate child failed\nstdout {stdout}\nstderr {stderr}"
        );
        let rss = stderr
            .lines()
            .find(|line| line.contains("SL_R8_MIGRATE_DELTA="))
            .expect("child printed its peak");
        eprintln!("{rss}");
        home_is_up(migrating.path());
        assert_envelope_opens_with_exactly_one_key(&old, &old_plain, &device_key, &file_key);
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &old, "Users/old.bin")
                .unwrap(),
            old_plain
        );
        assert_envelope_opens_with_exactly_one_key(&small_old, b"small", &device_key, &file_key);
        assert_current_marker(migrating.path(), &device_key);
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(migrating.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => panic!("the second start refused: {got}"),
        }
        assert_eq!(
            take_localhost_migration_opens(),
            0,
            "the second start opened a settled file"
        );
        assert_eq!(
            take_localhost_migration_bytes_read(),
            0,
            "the second start read a settled body"
        );
        let later = migrating.path().join("Users/later.bin");
        fs::write(&later, &old_bytes).unwrap();
        let _ = take_localhost_migration_bytes_read();
        let _ = take_localhost_migration_opens();
        match localhost_bringup(migrating.path(), &device_key) {
            LocalhostBringup::Start(_) => {}
            LocalhostBringup::Refuse(got) => {
                panic!("a done marker start refused: {got}")
            }
        }
        // A done marker does no walk: a later old file stays old until the marker is removed.
        assert_eq!(take_localhost_migration_opens(), 0);
        assert_eq!(take_localhost_migration_bytes_read(), 0);
        assert_eq!(
            localhost_provider::decrypt_bytes(&device_key, &fs::read(&later).unwrap()).unwrap(),
            old_plain
        );
        assert_eq!(
            localhost_provider::read_sealed_localhost_file(&file_key, &old, "Users/old.bin")
                .unwrap(),
            old_plain
        );

        let kept = TempDir::new().unwrap();
        plant_device_envelope(&kept.path().join("Users/small.bin"), &device_key, b"small");
        localhost_provider_bridge_config(kept.path(), &device_key).unwrap();
        for (name, byte, len) in [
            ("seventeen.bin", 0x5au8, 17 * 1024 * 1024),
            ("hundred.bin", 0x11u8, 100 * 1024 * 1024),
        ] {
            let plain = vec![byte; len];
            let sealed = localhost_provider::encrypt_file_key_bytes(&file_key, &plain).unwrap();
            assert!(sealed.len() as u64 > 32 * 1024 * 1024, "{name}");
            fs::write(kept.path().join("Users").join(name), &sealed).unwrap();
        }
        let mut two_hundred = fs::File::create(kept.path().join("Users/two-hundred.bin")).unwrap();
        std::io::Write::write_all(&mut two_hundred, localhost_provider::FILE_KEY_ENVELOPE_MARK)
            .unwrap();
        two_hundred.set_len(200 * 1024 * 1024).unwrap();
        let test = format!(
            "{}::a_file_the_new_key_wrote_over_the_cap_stays_readable",
            module_path!().split_once("::").unwrap().1
        );
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .env("ELASTOS_LOCALHOST_KEEP_ROOT", kept.path())
            .env("ELASTOS_LOCALHOST_KEEP_KEY", hex::encode(device_key))
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "keep child failed\nstdout {stdout}\nstderr {stderr}"
        );
        let rss = stderr
            .lines()
            .find(|line| line.contains("SL_R6_KEEP_RSS_"))
            .expect("child printed its peak");
        let delta: i64 = rss.split_once("DELTA=").unwrap().1.trim().parse().unwrap();
        assert!(delta < 64 * 1024 * 1024, "{rss}");
        eprintln!("{rss}");
    }

    #[tokio::test]
    async fn home_browser_refusal_is_the_inspect_state() {
        use elastos_server::inspect_provider::InspectSource;
        use std::os::unix::fs::PermissionsExt;

        let _guard = LocalAppsGuard::lock();
        let device_key = [0x27; 32];
        let root = TempDir::new().unwrap();
        let secret = root.path().join("Users/secret.bin");
        plant_device_envelope(&secret, &device_key, b"hidden");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let registry = Arc::new(provider::ProviderRegistry::new());
        lc_check(&registry, root.path(), &device_key, None).await;
        let deadline = Instant::now() + Duration::from_secs(30);
        let sentence = loop {
            let got = elastos_server::local_apps::local_apps_refusal(root.path())
                .expect("home --browser stored the refusal");
            if got.contains("Users/secret.bin") {
                break got;
            }
            assert!(
                Instant::now() < deadline,
                "named refusal never arrived: {got}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(sentence.contains(". "), "{sentence}");
        let source = elastos_server::inspect_provider::RegistryInspectSource::new(
            Arc::downgrade(&registry),
            root.path().to_path_buf(),
        );
        let entry = source
            .inspect_get("provider:localhost")
            .await
            .expect("localhost is listed");
        assert_eq!(
            entry.status,
            elastos_server::local_apps::LOCAL_APPS_OFF_TO_OTHERS
        );
        assert!(!entry.status.contains("secret.bin"), "{}", entry.status);
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[derive(Clone)]
    struct ProgressWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for ProgressWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn migration_logs_progress_every_few_seconds() {
        const CHILD: &str = "ELASTOS_LOCALHOST_PROGRESS_CHILD";
        let test = format!(
            "{}::migration_logs_progress_every_few_seconds",
            module_path!().split_once("::").unwrap().1
        );
        if std::env::var(CHILD).as_deref() != Ok("1") {
            let output = Command::new(std::env::current_exe().unwrap())
                .env(CHILD, "1")
                .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "progress child failed\nstdout {stdout}\nstderr {stderr}"
            );
            assert!(
                stderr.contains("localhost file migration checked 2 files"),
                "{stderr}"
            );
            assert!(stderr.contains("PROGRESS_EVENTS=1"), "{stderr}");
            let walk_ms = stderr
                .lines()
                .find_map(|line| line.strip_prefix("PROGRESS_WALK_MS="))
                .unwrap_or("missing");
            let walk_ms: u128 = walk_ms.parse().unwrap_or(u128::MAX);
            assert!(walk_ms < 2_000, "the progress row slept: {walk_ms} ms");
            return;
        }
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = ProgressWriter(captured.clone());
        tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        )
        .expect("fresh process has no tracing subscriber");
        tracing::callsite::rebuild_interest_cache();
        let device_key = [0x96; 32];
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        plant_device_envelope(&root.join("Users/a.bin"), &device_key, b"a");
        plant_device_envelope(&root.join("Users/b.bin"), &device_key, b"b");
        let _clear = ClearLocalhostMigrationFaults;
        set_localhost_migration_progress_clock(Some(1_000));
        let advanced = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = advanced.clone();
        set_localhost_migration_before_replace(Some(Box::new(move |_| {
            if flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            set_localhost_migration_progress_clock(Some(1_003));
        })));
        let started = Instant::now();
        localhost_provider_bridge_config(root, &device_key).unwrap();
        let walk_ms = started.elapsed().as_millis();
        let text = String::from_utf8(captured.lock().unwrap().clone()).unwrap();
        let events = text
            .matches("localhost file migration checked 2 files")
            .count();
        assert_eq!(events, 1, "{text}");
        eprintln!("{text}");
        eprintln!("PROGRESS_EVENTS={events}");
        eprintln!("PROGRESS_WALK_MS={walk_ms}");
    }

    fn spawn_kill_child(root: &std::path::Path, device_key: &[u8; 32], point: &str) -> Child {
        let test = format!(
            "{}::localhost_migration_kill_child",
            module_path!().split_once("::").unwrap().1
        );
        Command::new(std::env::current_exe().unwrap())
            .env("ELASTOS_LOCALHOST_MIGRATION_CHILD_ROOT", root)
            .env(
                "ELASTOS_LOCALHOST_MIGRATION_CHILD_KEY",
                hex::encode(device_key),
            )
            .env("ELASTOS_LOCALHOST_MIGRATION_KILL_AT", point)
            .args([
                "--exact",
                test.as_str(),
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    #[ignore]
    fn localhost_migration_kill_child() {
        let Ok(root) = std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_ROOT") else {
            return;
        };
        let bytes =
            hex::decode(std::env::var("ELASTOS_LOCALHOST_MIGRATION_CHILD_KEY").unwrap()).unwrap();
        let mut device_key = [0u8; 32];
        device_key.copy_from_slice(&bytes);
        let _ = localhost_provider_bridge_config(std::path::Path::new(&root), &device_key);
    }

    fn kill_migration_at(point: &str) {
        use std::os::unix::process::ExitStatusExt;

        let device_key = [0x97; 32];
        let file_key = expected_localhost_file_key(&device_key);
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let note = root.join("Users/note.bin");
        let original = plant_device_envelope(&note, &device_key, b"kill-secret");
        let mut child = ReapChild(Some(spawn_kill_child(root, &device_key, point)));
        let probe = root.join("kill-probe");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !probe.exists() {
            assert!(Instant::now() < deadline, "did not reach {point}");
            if let Some(status) = child.child().try_wait().unwrap() {
                panic!("child exited before {point}: {status}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(&probe).unwrap(), point.as_bytes());
        child.child().kill().unwrap();
        let status = child.child().wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        let users = root.join("Users");
        let temps = |dir: &std::path::Path| {
            fs::read_dir(dir)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .contains("elastos-localhost-file-key-v1.tmp")
                })
                .count()
        };
        if point == "temp-created" {
            assert_eq!(fs::read(&note).unwrap(), original);
            assert_eq!(temps(&users), 0, "a temp was left beside the file");
            let private = root.join("identity/localhost-file-migration");
            let private_temps = fs::read_dir(&private)
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().file_name() != "journal")
                .count();
            assert_eq!(private_temps, 1, "the temp is in the migration directory");
            assert!(!root.join("identity/localhost-file-key-v1").exists());
            localhost_provider_bridge_config(root, &device_key).unwrap();
            let left = fs::read_dir(&private)
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().file_name() != "journal")
                .count();
            assert_eq!(left, 0);
            assert_eq!(temps(&users), 0);
            assert_envelope_opens_with_exactly_one_key(
                &note,
                b"kill-secret",
                &device_key,
                &file_key,
            );
            assert_current_marker(root, &device_key);
        } else {
            assert_eq!(temps(&users), 0);
            assert!(!root.join("identity/localhost-file-key-v1").exists());
            let rewritten = fs::read(&note).unwrap();
            assert_eq!(
                localhost_provider::decrypt_bytes(&file_key, &rewritten).unwrap(),
                b"kill-secret"
            );
            localhost_provider_bridge_config(root, &device_key).unwrap();
            assert_eq!(fs::read(&note).unwrap(), rewritten);
            assert_current_marker(root, &device_key);
        }
    }

    #[test]
    fn sigkill_during_replace_restarts_clean() {
        kill_migration_at("temp-created");
        kill_migration_at("renamed");
    }

    #[test]
    #[ignore]
    fn localhost_migration_measure_many_files_and_one_large_file() {
        if std::env::var("ELASTOS_LOCALHOST_MIGRATION_MEASURE")
            .ok()
            .as_deref()
            != Some("1")
        {
            return;
        }
        let device_key = [0x98; 32];
        let many = TempDir::new().unwrap();
        let dir = many.path().join("Users/bulk");
        fs::create_dir_all(&dir).unwrap();
        for n in 0..20_000 {
            fs::write(dir.join(format!("{n:05}")), b"x").unwrap();
        }
        eprintln!("SL_R5_LOAD_START={}", load_average());
        let started = Instant::now();
        localhost_provider_bridge_config(many.path(), &device_key).unwrap();
        eprintln!("SL_R5_20K_MS={}", started.elapsed().as_millis());

        let large = TempDir::new().unwrap();
        let big = large.path().join("Users/huge.bin");
        fs::create_dir_all(big.parent().unwrap()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&big)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        let before = resident_peak();
        let started = Instant::now();
        localhost_provider_bridge_config(large.path(), &device_key).unwrap();
        let after = resident_peak();
        eprintln!(
            "SL_R5_1GB_MS={} RSS_BEFORE={} RSS_AFTER={} LOAD={}",
            started.elapsed().as_millis(),
            before,
            after,
            load_average()
        );
        assert_eq!(fs::metadata(&big).unwrap().len(), 1 << 30);
        let mut head = [0u8; 4];
        std::io::Read::read_exact(&mut std::fs::File::open(&big).unwrap(), &mut head).unwrap();
        assert_eq!(head, [0, 0, 0, 0]);
        let delta = after.saturating_sub(before);
        assert!(delta < 256 * 1024 * 1024, "held the large file: {delta}");
    }

    fn load_average() -> String {
        let mut load = [0f64; 3];
        let count = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
        if count < 3 {
            return "unavailable".to_string();
        }
        format!("{:.2} {:.2} {:.2}", load[0], load[1], load[2])
    }

    fn ru_maxrss_to_bytes(raw: i64, linux_kib: bool) -> i64 {
        if linux_kib {
            raw.saturating_mul(1024)
        } else {
            raw
        }
    }

    fn resident_peak() -> i64 {
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
            return 0;
        }
        ru_maxrss_to_bytes(usage.ru_maxrss, cfg!(target_os = "linux"))
    }

    #[test]
    fn peak_memory_converts_linux_ru_maxrss_from_kib() {
        assert_eq!(ru_maxrss_to_bytes(256 * 1024, true), 256 * 1024 * 1024);
        assert_eq!(ru_maxrss_to_bytes(17_000_000, false), 17_000_000);
        let held = ru_maxrss_to_bytes((200 * 1024 * 1024) / 1024, true);
        assert!(
            held >= 200 * 1024 * 1024,
            "Linux ru_maxrss is kibibytes: {held}"
        );
    }

    #[test]
    fn a_64_mib_sealed_open_holds_one_ciphertext_and_one_plaintext() {
        const PLAIN_LEN: usize = 32 * 1024 * 1024;
        if std::env::var("ELASTOS_SEALED_OPEN_CHILD").as_deref() == Ok("1") {
            let path = std::path::PathBuf::from(std::env::var("ELASTOS_SEALED_OPEN_PATH").unwrap());
            let file_len: i64 = std::env::var("ELASTOS_SEALED_OPEN_LEN")
                .unwrap()
                .parse()
                .unwrap();
            let raw = hex::decode(std::env::var("ELASTOS_SEALED_OPEN_KEY").unwrap()).unwrap();
            let mut key = [0u8; 32];
            key.copy_from_slice(&raw);
            let before = resident_peak();
            let plain =
                localhost_provider::read_sealed_localhost_file(&key, &path, "Users/sealed.bin")
                    .unwrap_or_else(|err| panic!("sealed open refused: {err}"));
            let after = resident_peak();
            let delta = after.saturating_sub(before);
            let over = delta.saturating_sub(file_len);
            eprintln!(
                "SEALED_PEAK_OVER={over} DELTA={delta} FILE={file_len} PLAIN={}",
                plain.len()
            );
            assert_eq!(plain.len(), PLAIN_LEN);
            assert!(plain.iter().all(|byte| *byte == 0x5a));
            let room = file_len + plain.len() as i64 + 8 * 1024 * 1024;
            assert!(
                delta <= room,
                "peak over the file is {over}; delta {delta} holds more than the ciphertext and the plaintext (room {room})"
            );
            return;
        }

        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let key = [0x5c; 32];
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("sealed.bin");
        let plain = vec![0x5au8; PLAIN_LEN];
        let sealed = localhost_provider::encrypt_file_key_bytes(&key, &plain).unwrap();
        let file_len = sealed.len();
        assert!(
            file_len > 60 * 1024 * 1024 && file_len < 70 * 1024 * 1024,
            "file is {file_len}, not about 64 MiB"
        );
        fs::write(&path, &sealed).unwrap();
        drop(sealed);
        drop(plain);
        let test = format!(
            "{}::a_64_mib_sealed_open_holds_one_ciphertext_and_one_plaintext",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env("ELASTOS_SEALED_OPEN_CHILD", "1")
            .env("ELASTOS_SEALED_OPEN_PATH", &path)
            .env("ELASTOS_SEALED_OPEN_KEY", hex::encode(key))
            .env("ELASTOS_SEALED_OPEN_LEN", file_len.to_string())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "sealed open child failed\nstdout {stdout}\nstderr {stderr}"
        );
        let line = stderr
            .lines()
            .find(|line| line.contains("SEALED_PEAK_OVER="))
            .expect("child printed its peak");
        eprintln!("{line}");
    }

    #[test]
    fn a_600_mib_sealed_read_stays_under_one_point_three_times_the_file() {
        const PLAIN_LEN: usize = 300 * 1024 * 1024;
        if std::env::var("ELASTOS_SEALED_600_CHILD").as_deref() == Ok("1") {
            let path = std::path::PathBuf::from(std::env::var("ELASTOS_SEALED_600_PATH").unwrap());
            let file_len: i64 = std::env::var("ELASTOS_SEALED_600_LEN")
                .unwrap()
                .parse()
                .unwrap();
            let raw = hex::decode(std::env::var("ELASTOS_SEALED_600_KEY").unwrap()).unwrap();
            let mut key = [0u8; 32];
            key.copy_from_slice(&raw);
            let _ = localhost_provider::take_sealed_read_bytes();
            let before = resident_peak();
            let plain =
                localhost_provider::read_sealed_localhost_file(&key, &path, "Users/sealed.bin")
                    .unwrap_or_else(|err| panic!("sealed open refused: {err}"));
            let delta = resident_peak().saturating_sub(before);
            let read = localhost_provider::take_sealed_read_bytes();
            eprintln!("SL_R17_600_DELTA={delta} FILE={file_len} READ={read}");
            assert_eq!(plain.len(), PLAIN_LEN);
            assert!(plain.iter().all(|byte| *byte == 0x5a));
            assert_eq!(read, file_len as u64, "a sealed read opened the file twice");
            let limit = file_len.saturating_mul(13) / 10;
            assert!(
                delta < limit,
                "peak {delta} is not under 1.3 times the file {file_len} (limit {limit})"
            );
            return;
        }

        let _heavy = crate::test_support::enter_heavy_test_blocking();
        let key = [0x61; 32];
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("sealed.bin");
        let plain = vec![0x5au8; PLAIN_LEN];
        let sealed = localhost_provider::encrypt_file_key_bytes(&key, &plain).unwrap();
        let file_len = sealed.len();
        assert!(
            file_len > 590 * 1024 * 1024 && file_len < 610 * 1024 * 1024,
            "file is {file_len}, not about 600 MiB"
        );
        fs::write(&path, &sealed).unwrap();
        drop(sealed);
        drop(plain);
        let test = format!(
            "{}::a_600_mib_sealed_read_stays_under_one_point_three_times_the_file",
            module_path!().split_once("::").unwrap().1
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env("ELASTOS_SEALED_600_CHILD", "1")
            .env("ELASTOS_SEALED_600_PATH", &path)
            .env("ELASTOS_SEALED_600_KEY", hex::encode(key))
            .env("ELASTOS_SEALED_600_LEN", file_len.to_string())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "600 MiB child failed\nstdout {stdout}\nstderr {stderr}"
        );
        let line = stderr
            .lines()
            .find(|line| line.contains("SL_R17_600_DELTA="))
            .expect("child printed its peak");
        eprintln!("{line}");
    }

    #[cfg(unix)]
    #[test]
    fn chain_provider_bridge_config_uses_derived_issuer_and_private_network() {
        let tempdir = TempDir::new().unwrap();
        let network = write_protected_content_chain_config(&tempdir);
        let device_key = [0x5a; 32];
        let issuer = derive_protected_content_runtime_issuer(&device_key).unwrap();
        let (expected_signing_key, _) = elastos_identity::derive_did(&device_key);

        let config = chain_provider_bridge_config(tempdir.path(), &issuer).unwrap();

        assert_eq!(
            issuer.as_bytes(),
            &expected_signing_key.verifying_key().to_bytes()
        );
        assert_eq!(
            config.extra["protected_content_runtime_issuer"],
            format!("0x{}", hex::encode(issuer.as_bytes()))
        );
        let signing_seed = expected_signing_key.to_bytes();
        assert_ne!(signing_seed.as_slice(), device_key.as_slice());
        assert_ne!(signing_seed.as_slice(), issuer.as_bytes().as_slice());
        let serialized = serde_json::to_string(&config).unwrap();
        assert!(
            !serialized.contains(&hex::encode(device_key)),
            "chain config contains the device private key"
        );
        assert!(
            !serialized.contains(&hex::encode(signing_seed)),
            "chain config contains the device signing seed"
        );
        assert!(serialized.contains(&hex::encode(issuer.as_bytes())));
        assert!(config.encryption_key.is_empty());
        assert_eq!(config.extra["protected_content_network"], network);
        let private_file =
            fs::read_to_string(tempdir.path().join("protected-content/chain-provider.json"))
                .unwrap();
        assert!(!private_file.contains("protected_content_runtime_issuer"));
        assert!(!private_file.contains(&hex::encode(issuer.as_bytes())));
    }

    #[test]
    fn chain_provider_bridge_config_accepts_missing_private_network() {
        let tempdir = TempDir::new().unwrap();
        let issuer = derive_protected_content_runtime_issuer(&[0x5b; 32]).unwrap();

        let config = chain_provider_bridge_config(tempdir.path(), &issuer).unwrap();

        assert!(config.extra.get("protected_content_network").is_none());
        assert_eq!(
            config.extra["protected_content_runtime_issuer"],
            format!("0x{}", hex::encode(issuer.as_bytes()))
        );
        assert!(!tempdir.path().join("protected-content").exists());
    }

    #[cfg(unix)]
    #[test]
    fn invalid_private_chain_config_keeps_only_generic_chain_init_and_redacts_values() {
        let tempdir = TempDir::new().unwrap();
        let network = write_protected_content_chain_config(&tempdir);
        let path = tempdir.path().join("protected-content/chain-provider.json");
        let mut invalid: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        invalid["unexpected"] = serde_json::json!("private-secret.example.invalid");
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let issuer = derive_protected_content_runtime_issuer(&[0x5c; 32]).unwrap();

        let error = chain_provider_bridge_config(tempdir.path(), &issuer).unwrap_err();
        let protected = chain_provider_protected_startup_config(tempdir.path(), &issuer);
        let generic = chain_provider_bridge_config_without_protected_network(&issuer);

        assert!(!error.to_string().contains("private-secret.example.invalid"));
        assert!(!error
            .to_string()
            .contains(network["rpc_url"].as_str().unwrap()));
        assert!(protected.is_none());
        assert!(generic.extra.get("protected_content_network").is_none());
        assert!(generic.extra.get("networks").is_none());
        assert_eq!(
            generic.extra["protected_content_runtime_issuer"],
            format!("0x{}", hex::encode(issuer.as_bytes()))
        );
    }

    #[test]
    fn model_provider_bridge_config_keeps_unvalidated_offers_without_credentials() {
        let tempdir = TempDir::new().unwrap();
        let raw = serde_json::json!({
            "offers": [
                {
                    "id": "offer:flash-chat:pair-a",
                    "title": "Flash chat",
                    "operation": "text.generate",
                    "input_modalities": ["text/plain"],
                    "output_modalities": ["text/plain"],
                    "policy": {
                        "concurrency_limit": 1,
                        "input_bytes_limit": 1024,
                        "inline_output_bytes_limit": 2048,
                        "event_bytes_limit": 4096,
                        "runtime_ms_limit": 1000,
                        "retention_secs": 60,
                        "cancel_settlement_timeout_ms": 1000
                    },
                    "adapter": {
                        "kind": "open_ai_compatible_text",
                        "api_url": "https://example.invalid/v1/chat/completions",
                        "api_key": "Bearer super-secret",
                        "model": "pair-a"
                    }
                },
                {
                    "id": "offer:nested-invalid",
                    "title": "Broken nested config",
                    "operation": "text.generate",
                    "input_modalities": ["text/plain"],
                    "output_modalities": ["text/plain"],
                    "policy": {
                        "concurrency_limit": 1,
                        "input_bytes_limit": 1024,
                        "inline_output_bytes_limit": 2048,
                        "event_bytes_limit": 4096,
                        "runtime_ms_limit": 1000,
                        "retention_secs": 60,
                        "cancel_settlement_timeout_ms": 1000
                    },
                    "adapter": {
                        "kind": "open_ai_compatible_text"
                    }
                }
            ]
        });
        write_model_provider_operator_config(&tempdir, &raw.to_string());

        let config = model_provider_bridge_config(tempdir.path()).unwrap();

        let mut expected = raw["offers"].clone();
        expected[0]["adapter"]
            .as_object_mut()
            .unwrap()
            .remove("api_key");
        assert_eq!(config.extra["offers"], expected);
        assert!(!config.extra.to_string().contains("super-secret"));
    }

    #[test]
    fn model_provider_bridge_config_rejects_invalid_top_level_shape_without_echoing_secrets() {
        let tempdir = TempDir::new().unwrap();
        let cases = [
            r#"{"offers":[],"extra":"nope"}"#,
            r#"{"offers":[],"offers":[]}"#,
            r#"{"offers":{"id":"not-an-array"}}"#,
            r#"["not-an-object"]"#,
        ];
        for raw in cases {
            write_model_provider_operator_config(&tempdir, raw);
            let error = model_provider_bridge_config(tempdir.path()).unwrap_err();
            assert!(!error.to_string().contains("super-secret"));
            fs::remove_file(model_provider_config_path(tempdir.path())).unwrap();
        }
        write_model_provider_operator_config(
            &tempdir,
            r#"{"offers":[],"authorization":"Bearer super-secret"}"#,
        );
        let error = model_provider_bridge_config(tempdir.path()).unwrap_err();
        assert!(!error.to_string().contains("Bearer super-secret"));
    }

    #[test]
    fn model_provider_bridge_config_has_no_env_fallback_and_is_read_only() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "ELASTOS_MODEL_PROVIDER_CONFIG",
            "ELASTOS_MODEL_PROVIDER_CONFIG_PATH",
        ]);
        std::env::set_var(
            "ELASTOS_MODEL_PROVIDER_CONFIG",
            r#"{"offers":[{"id":"offer:env"}]}"#,
        );
        std::env::set_var("ELASTOS_MODEL_PROVIDER_CONFIG_PATH", "/tmp/not-used.json");
        let tempdir = TempDir::new().unwrap();

        let config = model_provider_bridge_config(tempdir.path()).unwrap();

        assert_eq!(config.extra["offers"], serde_json::json!([]));
        assert!(!model_provider_config_path(tempdir.path()).exists());
    }

    #[test]
    fn model_provider_bridge_config_repeated_reads_leave_operator_config_unchanged() {
        let tempdir = TempDir::new().unwrap();
        let path = write_model_provider_operator_config(&tempdir, r#"{"offers":[]}"#);
        let original_bytes = fs::read(&path).unwrap();
        let original_metadata = fs::metadata(&path).unwrap();

        let first = model_provider_bridge_config(tempdir.path()).unwrap();
        let second = model_provider_bridge_config(tempdir.path()).unwrap();

        assert_eq!(first.extra["offers"], serde_json::json!([]));
        assert_eq!(second.extra["offers"], serde_json::json!([]));
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        let final_metadata = fs::metadata(&path).unwrap();
        assert_eq!(final_metadata.len(), original_metadata.len());
        #[cfg(unix)]
        assert_eq!(
            final_metadata.permissions().mode() & 0o777,
            original_metadata.permissions().mode() & 0o777
        );
    }

    #[test]
    fn model_provider_bridge_config_rejects_oversized_operator_config() {
        let tempdir = TempDir::new().unwrap();
        let oversized = format!(
            "{{\"offers\":[],\"padding\":\"{}\"}}",
            "x".repeat(MODEL_PROVIDER_CONFIG_MAX_BYTES)
        );
        write_model_provider_operator_config(&tempdir, &oversized);

        let error = model_provider_bridge_config(tempdir.path()).unwrap_err();

        assert!(error.to_string().contains("byte limit"));
    }

    #[cfg(unix)]
    #[test]
    fn model_provider_bridge_config_rejects_insecure_or_nonregular_operator_config() {
        use std::os::unix::fs::symlink;

        let tempdir = TempDir::new().unwrap();
        let path = write_model_provider_operator_config(&tempdir, r#"{"offers":[]}"#);

        fs::set_permissions(
            tempdir.path().join("providers"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(model_provider_bridge_config(tempdir.path()).is_err());
        fs::set_permissions(
            tempdir.path().join("providers"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();

        fs::set_permissions(
            model_provider_root_dir(tempdir.path()),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(model_provider_bridge_config(tempdir.path()).is_err());
        fs::set_permissions(
            model_provider_root_dir(tempdir.path()),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(model_provider_bridge_config(tempdir.path()).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        fs::remove_file(&path).unwrap();
        symlink(tempdir.path().join("missing.json"), &path).unwrap();
        assert!(model_provider_bridge_config(tempdir.path()).is_err());
    }

    #[test]
    fn setup_source_home_does_not_seed_model_provider_operator_config() {
        let script = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../..")
                .join("scripts")
                .join("setup-source-home.sh"),
        )
        .unwrap();

        assert!(!script.contains("providers/model-provider/config.json"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nested_model_provider_config_reaches_spawn_and_provider_exits_without_registration() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let tempdir = TempDir::new().unwrap();
        write_model_provider_operator_config(
            &tempdir,
            &serde_json::json!({
                "offers": [{
                    "id": "offer:nested-invalid",
                    "title": "Broken",
                    "operation": "text.generate",
                    "input_modalities": ["text/plain"],
                    "output_modalities": ["text/plain"],
                    "policy": {
                        "concurrency_limit": 1,
                        "input_bytes_limit": 1024,
                        "inline_output_bytes_limit": 2048,
                        "event_bytes_limit": 4096,
                        "runtime_ms_limit": 1000,
                        "retention_secs": 60,
                        "cancel_settlement_timeout_ms": 1000
                    },
                    "adapter": {
                        "kind": "open_ai_compatible_text"
                    }
                }]
            })
            .to_string(),
        );
        let script_path = tempdir.path().join("fake-model-provider.sh");
        let pid_path = tempdir.path().join("fake-model-provider.pid");
        crate::test_support::write_from_child(
            &script_path,
            format!(
                "#!/bin/sh\nprintf '%s' $$ > '{}'\nIFS= read -r _line || exit 0\nprintf '{{\"status\":\"error\",\"code\":\"invalid_config\",\"message\":\"invalid configuration\"}}\\n'\ntrap 'exit 0' TERM INT\nwhile :; do sleep 1; done\n",
                pid_path.display()
            ),
            0o700,
        );

        let error =
            match crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_stdio(
                &crate::test_support::fixture_executable(&script_path),
                model_provider_bridge_config(tempdir.path()).unwrap(),
            ))
            .await
            {
                Ok(_) => panic!("nested invalid config should not initialize a provider bridge"),
                Err(error) => error,
            };

        assert!(error.to_string().contains("invalid configuration"));
        let pid = fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse::<libc::pid_t>()
            .unwrap();
        assert_pid_absent(pid);
    }

    struct EnvGuard {
        keys: &'static [&'static str],
    }

    impl EnvGuard {
        fn new(keys: &'static [&'static str]) -> Self {
            for key in keys {
                std::env::remove_var(key);
            }
            Self { keys }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for key in self.keys {
                std::env::remove_var(key);
            }
        }
    }

    #[test]
    fn availability_provider_config_uses_explicit_json() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "ELASTOS_AVAILABILITY_PROVIDER_CONFIG",
            "ELASTOS_AVAILABILITY_ENSURE_URL",
        ]);
        std::env::set_var(
            "ELASTOS_AVAILABILITY_PROVIDER_CONFIG",
            r#"{"targets":[{"id":"test","ensure_url":"https://example.invalid/ensure"}]}"#,
        );

        let config = availability_provider_config_from_env().unwrap();
        assert_eq!(config["targets"][0]["id"], "test");
    }

    #[test]
    fn availability_provider_config_uses_env_endpoint() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "ELASTOS_AVAILABILITY_PROVIDER_CONFIG",
            "ELASTOS_AVAILABILITY_ENSURE_URL",
            "ELASTOS_AVAILABILITY_PROVIDER_ID",
            "ELASTOS_AVAILABILITY_AUTHORIZATION",
        ]);
        std::env::set_var(
            "ELASTOS_AVAILABILITY_ENSURE_URL",
            "https://example.invalid/ensure",
        );
        std::env::set_var("ELASTOS_AVAILABILITY_PROVIDER_ID", "elacity");
        std::env::set_var("ELASTOS_AVAILABILITY_AUTHORIZATION", "Bearer secret");

        let config = availability_provider_config_from_env().unwrap();
        assert_eq!(config["targets"][0]["id"], "elacity");
        assert_eq!(
            config["targets"][0]["ensure_url"],
            "https://example.invalid/ensure"
        );
        assert_eq!(config["targets"][0]["authorization"], "Bearer secret");
    }

    #[test]
    fn carrier_peer_attestation_exchange_config_uses_explicit_json() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_CONFIG",
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_URL",
        ]);
        std::env::set_var(
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_CONFIG",
            r#"{"url":"https://attest.example.invalid/exchange","authorization":"Bearer attest","timeout_secs":8}"#,
        );

        let config = carrier_peer_attestation_exchange_config_from_env().unwrap();
        assert_eq!(config["url"], "https://attest.example.invalid/exchange");
        assert_eq!(config["authorization"], "Bearer attest");
        assert_eq!(config["timeout_secs"], 8);
    }

    #[test]
    fn carrier_peer_attestation_exchange_config_uses_env_endpoint() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_CONFIG",
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_URL",
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_AUTHORIZATION",
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_TIMEOUT_SECS",
        ]);
        std::env::set_var(
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_URL",
            "http://127.0.0.1:9799/peer-attestation/exchange",
        );
        std::env::set_var(
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_AUTHORIZATION",
            "Bearer local-attest",
        );
        std::env::set_var(
            "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_TIMEOUT_SECS",
            "10",
        );

        let config = carrier_peer_attestation_exchange_config_from_env().unwrap();
        assert_eq!(
            config["url"],
            "http://127.0.0.1:9799/peer-attestation/exchange"
        );
        assert_eq!(config["authorization"], "Bearer local-attest");
        assert_eq!(config["timeout_secs"], 10);
    }

    #[test]
    fn content_repair_scheduler_is_opt_in() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            CONTENT_REPAIR_SCHEDULER_ENV,
            CONTENT_REPAIR_SCHEDULER_INTERVAL_ENV,
            CONTENT_REPAIR_SCHEDULER_LIMIT_ENV,
            CONTENT_REPAIR_SCHEDULER_MAX_ATTEMPTS_ENV,
            CONTENT_REPAIR_SCHEDULER_FAILURE_BUDGET_ENV,
            CONTENT_REPAIR_SCHEDULER_INCLUDE_HEALTHY_ENV,
        ]);

        assert!(content_repair_scheduler_config_from_env().is_none());
    }

    #[test]
    fn content_repair_scheduler_config_clamps_operator_env() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&[
            CONTENT_REPAIR_SCHEDULER_ENV,
            CONTENT_REPAIR_SCHEDULER_INTERVAL_ENV,
            CONTENT_REPAIR_SCHEDULER_LIMIT_ENV,
            CONTENT_REPAIR_SCHEDULER_MAX_ATTEMPTS_ENV,
            CONTENT_REPAIR_SCHEDULER_FAILURE_BUDGET_ENV,
            CONTENT_REPAIR_SCHEDULER_INCLUDE_HEALTHY_ENV,
        ]);
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_ENV, "true");
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_INTERVAL_ENV, "5");
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_LIMIT_ENV, "1000");
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_MAX_ATTEMPTS_ENV, "999");
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_FAILURE_BUDGET_ENV, "999");
        std::env::set_var(CONTENT_REPAIR_SCHEDULER_INCLUDE_HEALTHY_ENV, "yes");

        let config = content_repair_scheduler_config_from_env().unwrap();
        assert_eq!(
            config.interval_secs,
            CONTENT_REPAIR_SCHEDULER_MIN_INTERVAL_SECS
        );
        assert_eq!(config.limit, 100);
        assert_eq!(config.max_attempts, 25);
        assert_eq!(config.failure_budget, 100);
        assert!(config.include_healthy_check);
    }

    #[test]
    fn exit_provider_config_prefers_explicit_json() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["ELASTOS_EXIT_PROVIDER_CONFIG"]);
        std::env::set_var(
            "ELASTOS_EXIT_PROVIDER_CONFIG",
            r#"{"backends":[{"id":"local","kind":"http_fetch","allowed_hosts":["example.com"]}]}"#,
        );

        let data_dir = crate::sources::default_data_dir();
        let config = exit_provider_config_from_env(&data_dir).unwrap();
        assert_eq!(config["backends"][0]["id"], "local");
        assert_eq!(config["backends"][0]["kind"], "http_fetch");
    }

    #[test]
    fn browser_engine_adapter_config_prefers_explicit_json() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG"]);
        std::env::set_var(
            "ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG",
            r#"{"adapters":[{"id":"linux-proof","kind":"contract_proof","display_modes":["webrtc_remote_display"]}]}"#,
        );

        let data_dir = crate::sources::default_data_dir();
        let platform = elastos_server::setup::detect_platform();
        let config = elastos_server::setup::admit_browser_host_programs(
            &data_dir,
            &platform,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(config["adapters"][0]["id"], "linux-proof");
        assert_eq!(config["adapters"][0]["kind"], "contract_proof");
        assert_eq!(
            config["adapters"][0]["display_modes"][0],
            "webrtc_remote_display"
        );
    }

    #[test]
    fn browser_local_exit_config_prefers_explicit_json() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _guard = EnvGuard::new(&["ELASTOS_BROWSER_LOCAL_EXIT_CONFIG"]);
        std::env::set_var(
            "ELASTOS_BROWSER_LOCAL_EXIT_CONFIG",
            r#"{"schema":"elastos.browser.local-exit.config/v1","relay_ipc_path":"/tmp/elastos-browser-local-exit.sock","allowed_hosts":["*"],"replace_existing_socket":true}"#,
        );

        let data_dir = crate::sources::default_data_dir();
        let config = browser_local_exit_config_from_env(&data_dir).unwrap();
        assert_eq!(config["schema"], "elastos.browser.local-exit.config/v1");
        assert_eq!(config["allowed_hosts"][0], "*");
    }

    #[test]
    fn browser_local_exit_relay_path_rejects_relative_and_whitespace_paths() {
        let relative = serde_json::json!({
            "relay_ipc_path": "relative.sock"
        });
        assert!(browser_local_exit_relay_path(&relative).is_err());

        let whitespace = serde_json::json!({
            "relay_ipc_path": "/tmp/elastos browser.sock"
        });
        assert!(browser_local_exit_relay_path(&whitespace).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn browser_local_exit_replace_existing_socket_refuses_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let relay_path = dir.path().join("relay.sock");
        std::fs::write(&relay_path, b"not a socket").unwrap();

        let err = check_existing_browser_local_exit_socket(&relay_path).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "refusing to remove browser-local-exit relay_ipc_path because it is not a Unix socket: {}",
                relay_path.display()
            )
        );
        assert!(relay_path.exists());
        assert_eq!(std::fs::read(&relay_path).unwrap(), b"not a socket");
    }

    /// Bindable socket paths must stay under `SUN_LEN`, which `tempfile::tempdir`
    /// paths can overrun on macOS.
    #[cfg(unix)]
    fn bindable_relay_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ele-srv-{}-{tag}.sock", std::process::id()))
    }

    #[cfg(unix)]
    #[test]
    fn browser_local_exit_leaves_stale_socket_for_the_verified_helper() {
        let relay_path = bindable_relay_path("stale");
        let _ = std::fs::remove_file(&relay_path);
        let listener = std::os::unix::net::UnixListener::bind(&relay_path).unwrap();
        // Rust does not unlink the path on drop, so this leaves the exact shape a
        // hard-killed helper leaves behind: a socket file with nothing serving it.
        drop(listener);
        assert!(relay_path.exists());

        check_existing_browser_local_exit_socket(&relay_path).unwrap();
        assert!(relay_path.exists());
        assert!(!browser_local_exit_socket_ready(&relay_path).unwrap());
        std::fs::remove_file(relay_path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn browser_local_exit_replace_existing_socket_refuses_a_live_listener() {
        let relay_path = bindable_relay_path("live");
        let _ = std::fs::remove_file(&relay_path);
        let listener = std::os::unix::net::UnixListener::bind(&relay_path).unwrap();

        // Silently unlinking here is what stranded helpers one per launch: the
        // incumbent keeps serving an unlinked socket that nothing can reach again.
        let err = check_existing_browser_local_exit_socket(&relay_path).unwrap_err();
        assert!(
            err.to_string().contains("still served by a live helper"),
            "unexpected error: {err}"
        );
        assert!(relay_path.exists(), "a live helper's socket must survive");

        drop(listener);
        let _ = std::fs::remove_file(&relay_path);
    }

    #[test]
    fn browser_local_exit_socket_ready_requires_socket() {
        let dir = tempfile::tempdir().unwrap();
        let relay_path = dir.path().join("relay.sock");
        assert!(!browser_local_exit_socket_ready(&relay_path).unwrap());
        std::fs::write(&relay_path, b"not a socket").unwrap();
        #[cfg(unix)]
        {
            let err = browser_local_exit_socket_ready(&relay_path).unwrap_err();
            assert!(err.to_string().contains("not a Unix socket"), "{err}");
        }
        #[cfg(not(unix))]
        {
            let err = browser_local_exit_socket_ready(&relay_path).unwrap_err();
            assert_eq!(
                err.downcast_ref::<std::io::Error>()
                    .map(std::io::Error::kind),
                Some(std::io::ErrorKind::Unsupported)
            );
            assert!(
                err.to_string().contains("unsupported on this platform"),
                "{err}"
            );
        }
    }

    #[tokio::test]
    async fn carrier_runtime_service_shutdown_releases_endpoint_for_restart() {
        let dir = tempfile::tempdir().unwrap();
        let device_key = elastos_identity::load_or_create_device_key(dir.path()).unwrap();
        let (signing_key, did) = elastos_identity::derive_did(&device_key);

        let node = elastos_server::carrier::start_carrier_node_with_registry(
            &signing_key,
            &did,
            dir.path().to_path_buf(),
            None,
        )
        .await
        .unwrap();
        assert!(
            !node.endpoint.bound_sockets().is_empty(),
            "carrier endpoint should be bound before readiness is published"
        );

        let mut service = elastos_server::carrier::CarrierRuntimeService::new(node);
        service.shutdown().await.unwrap();

        let restarted = elastos_server::carrier::start_carrier_node_with_registry(
            &signing_key,
            &did,
            dir.path().to_path_buf(),
            None,
        )
        .await
        .unwrap();
        let mut restarted_service = elastos_server::carrier::CarrierRuntimeService::new(restarted);
        restarted_service.shutdown().await.unwrap();
    }

    // ---------------------------------------------------------------------
    // `elastos run <native-provider>` standalone provider host.
    //
    // These exercise the real composition: a real custody-provider process on
    // the Runtime-only `custody` target, the in-process content plane that
    // serves a Carrier replica `import_exact`, and a real Carrier node, with
    // no HTTP or TLS surface anywhere.
    // ---------------------------------------------------------------------

    #[cfg(unix)]
    #[test]
    fn chain_runtime_issuer_feature_boundary() {
        let temp = TempDir::new().unwrap();
        let data_dir = fs::canonicalize(temp.path()).unwrap();
        let device_key = elastos_identity::load_or_create_device_key(&data_dir).unwrap();
        let expected = derive_protected_content_runtime_issuer(&device_key).unwrap();
        assert_eq!(
            elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&data_dir)
                .unwrap(),
            expected
        );

        #[cfg(feature = "product-bundle")]
        {
            let state_root =
                elastos_server::protected_content_runtime::inactive_custody_state_root(&data_dir);
            owner_only_test_dir(state_root.parent().unwrap());
            let trusted = derive_protected_content_runtime_issuer(&[0x71; 32]).unwrap();
            custody_provider::provision_state_root(&state_root, trusted).unwrap();
            assert_eq!(
                elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&data_dir)
                    .unwrap(),
                trusted
            );
        }
        #[cfg(not(feature = "product-bundle"))]
        {
            let custody_temp = TempDir::new().unwrap();
            let custody = fs::canonicalize(custody_temp.path()).unwrap();
            let state_root =
                elastos_server::protected_content_runtime::inactive_custody_state_root(&custody);
            owner_only_test_dir(&state_root);
            let error =
                elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&custody)
                    .unwrap_err();
            let message = error.to_string();
            assert!(message.contains("runtime_issuer_unavailable"), "{message}");
            assert!(message.contains("product-bundle"), "{message}");
            assert!(!custody.join("identity").exists());
        }
    }

    #[cfg(unix)]
    const PROVIDER_HOST_TEST_CUSTODY_BIN_ENV: &str = "ELASTOS_TEST_CUSTODY_PROVIDER_BIN";

    /// A CID the mock ipfs-provider returns for every add, so the content
    /// plane's exact import check sees a matching import.
    #[cfg(unix)]
    const PROVIDER_HOST_TEST_CID: &str =
        "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    #[cfg(unix)]
    fn required_provider_host_test_binary(env_name: &str) -> PathBuf {
        let path = PathBuf::from(
            std::env::var_os(env_name)
                .unwrap_or_else(|| panic!("missing test binary env: {env_name}")),
        );
        assert!(
            path.is_file(),
            "test binary is not a file: {}",
            path.display()
        );
        path
    }

    #[cfg(unix)]
    fn owner_only_test_dir(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// A data dir shaped exactly like `elastos protected-content-config
    /// provision-custody-node` leaves it: owner-only, with a provisioned
    /// inactive custody state root bound to this home's Runtime issuer.
    /// Protected content is explicitly enabled for the provider-host tests.
    #[cfg(unix)]
    #[cfg(feature = "product-bundle")]
    fn provisioned_provider_host_data_dir(temp: &TempDir) -> PathBuf {
        let data_dir = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data_dir);
        let state_root = data_dir.join("protected-content/custody-provider/inactive");
        owner_only_test_dir(state_root.parent().unwrap());
        let device_key = elastos_identity::load_or_create_device_key(&data_dir).unwrap();
        let issuer = derive_protected_content_runtime_issuer(&device_key).unwrap();
        custody_provider::provision_state_root(&state_root, issuer).unwrap();
        fs::write(data_dir.join("config.toml"), "protected_content = true\n").unwrap();
        data_dir
    }

    /// Install `source` as this Home's `custody-provider` under a signed
    /// release, as `elastos setup` would.
    #[cfg(unix)]
    fn install_signed_custody_provider(data_dir: &Path, source: &Path) -> PathBuf {
        install_signed_providers(data_dir, &[("custody-provider", source)]).remove(0)
    }

    /// Install each `(name, source)` as this Home's native provider under one
    /// signed release, as `elastos setup` would. Every native provider start
    /// admits its executable against the served Home's signed release.
    #[cfg(unix)]
    pub(crate) fn install_signed_providers(
        data_dir: &Path,
        providers: &[(&str, &Path)],
    ) -> Vec<PathBuf> {
        use sha2::{Digest as _, Sha256};
        let bin_dir = data_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let mut external = serde_json::Map::new();
        let mut installed = Vec::new();
        for (name, source) in providers {
            let binary = bin_dir.join(name);
            let bytes = fs::read(source).unwrap();
            crate::test_support::write_from_child(&binary, &bytes, 0o700);
            let provider_runtime = match *name {
                "custody-provider" => serde_json::json!({
                    "role": "provider", "substrate": "native",
                    "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
                    "provides": "custody", "runtime_only": true
                }),
                "ipfs-provider" => serde_json::json!({
                    "role": "provider", "substrate": "native",
                    "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
                    "provides": "elastos://ipfs/*"
                }),
                other => panic!("no fixture provider_runtime for {other}"),
            };
            external.insert(
                name.to_string(),
                serde_json::json!({
                    "install_path": format!("bin/{name}"),
                    "provider_runtime": provider_runtime,
                    "platforms": {(elastos_server::setup::detect_platform()): {
                        "install_path": format!("bin/{name}"),
                        "checksum": format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))
                    }}
                }),
            );
            installed.push(binary);
        }
        // A release that ships ipfs-provider ships the kubo it starts.
        if external.contains_key("ipfs-provider") {
            let kubo = b"#!/bin/sh\nexit 1\n";
            crate::test_support::write_from_child(&bin_dir.join("kubo"), kubo, 0o700);
            external.insert(
                "kubo".to_string(),
                serde_json::json!({
                    "install_path": "bin/kubo",
                    "platforms": {(elastos_server::setup::detect_platform()): {
                        "install_path": "bin/kubo",
                        "checksum": format!("sha256:{}", hex::encode(Sha256::digest(kubo)))
                    }}
                }),
            );
        }
        let components = serde_json::to_vec(&serde_json::json!({
            "external": external, "capsules": {}, "profiles": {}
        }))
        .unwrap();
        fs::write(data_dir.join("components.json"), &components).unwrap();
        sign_test_home(data_dir);
        installed
    }

    /// Sign this Home's current components.json into a publisher-signed
    /// release with a trusted source, as an installed Home has. Native
    /// provider starts admit their executable against this release.
    #[cfg(unix)]
    pub(crate) fn sign_test_home(data_dir: &Path) {
        sign_test_home_except(data_dir, &[]);
    }

    /// Sign the Home as [`sign_test_home`] does, and leave each name in `omit`
    /// without a signed capsule record.
    #[cfg(unix)]
    pub(crate) fn sign_test_home_except(data_dir: &Path, omit: &[&str]) {
        use elastos_common::localhost::{
            publisher_release_head_path, publisher_release_manifest_path,
        };
        use sha2::{Digest as _, Sha256};
        let components_path = data_dir.join("components.json");
        let mut components: serde_json::Value =
            serde_json::from_slice(&fs::read(&components_path).unwrap()).unwrap();
        let cid = |bytes: &[u8]| {
            cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
            )
            .to_string()
        };
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid": cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()
            })
        };
        let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
        let signed = |payload: serde_json::Value, domain: &str| {
            let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
                &key,
                domain,
                &serde_json::to_vec(&payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload, "signature": signature, "signer_did": signer_did
            }))
            .unwrap()
        };
        let runtime = data_dir.join("runtime");
        // A test that runs Home has put its own program there.
        if !runtime.exists() {
            fs::write(&runtime, b"fixture runtime").unwrap();
        }
        let runtime_bytes = fs::read(&runtime).unwrap();
        // These native rows use fixture bytes in place of published artifacts.
        // A real signed release carries a signed capsule record for each
        // native provider the Home starts. Sign that row without requiring a
        // capsule root in the Home before startup.
        let platform = elastos_server::setup::detect_platform();
        let mut records = Vec::new();
        for name in [
            "object-provider",
            "did-provider",
            "wallet-provider",
            "ipfs-provider",
            "kubo",
            "content-block-graph-provider",
            "availability-provider",
            "custody-provider",
            "model-provider",
        ] {
            if omit.contains(&name) {
                continue;
            }
            let Some(component) = components
                .get_mut("external")
                .and_then(|rows| rows.get_mut(name))
            else {
                continue;
            };
            let version = component["version"].clone();
            let row = &mut component["platforms"][&platform];
            let bytes = fs::read(data_dir.join("bin").join(name)).unwrap();
            row["release_path"] = serde_json::json!(format!("{name}-{platform}"));
            row["cid"] = serde_json::json!(cid(&bytes));
            row["size"] = serde_json::json!(bytes.len());
            records.push((name, version, row.clone()));
        }
        // A capsule member has a separate archive record, as does each dependency.
        for (name, component) in components["external"].as_object().unwrap() {
            for section in [component, &component["capsule_metadata"]] {
                let row = &section["platforms"][&platform];
                if row["extract_path"].is_string() && !omit.contains(&name.as_str()) {
                    records.push((name.as_str(), component["version"].clone(), row.clone()));
                }
            }
        }
        let (mut v1, mut v2) = (Vec::new(), Vec::new());
        for (name, version, row) in records {
            let payload = serde_json::json!({
                "schema": "elastos.capsule.record/v1",
                "name": name, "platform": platform, "capsule_version": version,
                "sha256": row["checksum"].as_str().unwrap().strip_prefix("sha256:").unwrap(),
                "cid": row["cid"], "size": row["size"], "release_path": row["release_path"],
                "signer_did": elastos_server::crypto::encode_signing_key_did(&key)
            });
            v1.push(
                serde_json::from_slice::<serde_json::Value>(&signed(
                    payload.clone(),
                    "elastos.capsule.record.v1",
                ))
                .unwrap(),
            );
            let mut payload = payload;
            payload["schema"] = serde_json::json!("elastos.capsule.record/v2");
            payload["bundle_cid"] = row.get("bundle_cid").unwrap_or(&row["cid"]).clone();
            v2.push(
                serde_json::from_slice::<serde_json::Value>(&signed(
                    payload,
                    "elastos.capsule.record.v2",
                ))
                .unwrap(),
            );
        }
        let components = serde_json::to_vec(&components).unwrap();
        fs::write(components_path, &components).unwrap();
        let release = signed(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable",
                "capsule_records": v1, "capsule_records_v2": v2,
                "platforms": {(elastos_server::update::detect_release_platform()): {
                    "binary": descriptor(&runtime_bytes), "components": descriptor(&components)
                }}
            }),
            "elastos.release.v1",
        );
        let head = signed(
            serde_json::json!({
                "schema": "elastos.release.head/v1", "version": "0.7.0", "channel": "stable",
                "latest_release_cid": cid(&release),
                "release_sha256": hex::encode(Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
        );
        let head_path = publisher_release_head_path(data_dir);
        fs::create_dir_all(head_path.parent().unwrap()).unwrap();
        fs::write(head_path, &head).unwrap();
        fs::write(publisher_release_manifest_path(data_dir), &release).unwrap();
        fs::write(
            data_dir.join("sources.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.trusted-sources/v1", "default_source": "fixture", "sources": [{
                    "name": "fixture",
                    "publisher_dids": [elastos_server::crypto::encode_signing_key_did(&key)],
                    "channel": "stable", "installed_version": "0.7.0",
                    "install_path": runtime, "head_cid": cid(&head)
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    /// A stdio provider that answers every request with the fixed import CID,
    /// standing in for a kubo-backed ipfs-provider install.
    #[cfg(unix)]
    fn write_mock_ipfs_provider(temp: &Path) -> PathBuf {
        let bin_dir = temp.join("mock-bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let path = bin_dir.join("ipfs-provider");
        crate::test_support::write_from_child(
            &path,
            format!(
                "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in *'\"op\":\"shutdown\"'*) printf '{{\"status\":\"ok\"}}\\n'; exit 0 ;; esac\n  printf '{{\"status\":\"ok\",\"data\":{{\"cid\":\"%s\"}}}}\\n' '{PROVIDER_HOST_TEST_CID}'\ndone\n"
            ),
            0o700,
        );
        path
    }

    #[cfg(unix)]
    #[cfg(feature = "product-bundle")]
    fn custody_status_invocation() -> ProviderInvocation {
        ProviderInvocation {
            // The Runtime is the only source the custody route accepts.
            source: "runtime".to_string(),
            target: "custody".to_string(),
            op: "status".to_string(),
            request: serde_json::json!({"op": "status"}),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: elastos_runtime::provider::ProviderInvocationTransport::Local,
        }
    }

    /// The exact request a Carrier peer's `provider_invoke` dispatch hands to
    /// `ProviderRegistry::send_raw("content", ..)` for a replica receive.
    #[cfg(unix)]
    #[cfg(feature = "product-bundle")]
    fn carrier_replica_import_exact_request(source_endpoint_did: &str) -> serde_json::Value {
        serde_json::json!({
            "op": "import_exact",
            "cid": PROVIDER_HOST_TEST_CID,
            "data": "ZWxhc3Rvcy1yZXBsaWNh",
            "_runtime_invocation": {
                "schema": "elastos.provider.invocation/v1",
                "source": "carrier-availability",
                "target": "content",
                "op": "import_exact",
                "capability": "provider:carrier-availability->content:import_exact",
                "transport": "carrier-provider-plane",
                "carrier": {"source_endpoint_did": source_endpoint_did},
                "transfer": "json",
                "range": serde_json::Value::Null,
                "progress": serde_json::Value::Null,
                "abi": {
                    "schema": "elastos.provider.transfer-abi/v1",
                    "transfer": "json",
                    "transport": "carrier-provider-plane",
                    "range_supported": false,
                    "progress_supported": false,
                    "progress_mode": "none",
                    "transport_native_stream": false,
                    "backpressure": "not_applicable",
                    "cancel_supported": false,
                },
            },
        })
    }

    #[cfg(unix)]
    async fn settle_provider_host_registry(
        registry: &Arc<provider::ProviderRegistry>,
    ) -> anyhow::Result<()> {
        let mut errors = Vec::new();
        for target in ["custody", "custody-pool"] {
            if let Err(error) = registry.unregister_runtime_provider_target(target).await {
                errors.push(format!("{target}: {error}"));
            }
        }
        for target in ["content", "ipfs", "availability", "chain"] {
            if let Err(error) = registry.unregister_sub_provider(target).await {
                errors.push(format!("{target}: {error}"));
            }
        }
        anyhow::ensure!(
            errors.is_empty(),
            "provider host cleanup: {}",
            errors.join("; ")
        );
        Ok(())
    }

    #[cfg(unix)]
    struct TestProviderHost {
        host: Option<crate::provider_host::ProviderHost>,
        permit: crate::test_support::HeavyTestPermit,
    }

    #[cfg(unix)]
    impl TestProviderHost {
        async fn compose(
            permit: &crate::test_support::HeavyTestPermit,
            temp: &Arc<TempDir>,
            plan: &crate::provider_host::ProviderHostPlan,
        ) -> anyhow::Result<Self> {
            permit.keep_until_released(temp.clone());
            let observed = Arc::new(std::sync::Mutex::new(None));
            let settling = observed.clone();
            // Register before compose: a partial registration and a panic both
            // retain the registry until its children have settled and reaped.
            permit.on_release(async move {
                let registry = settling
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                if let Some(registry) = registry {
                    settle_provider_host_registry(&registry).await.unwrap();
                }
            });
            let _observer =
                crate::provider_host::observe_compose_registry(observed.clone(), permit.clone());
            let result =
                crate::test_support::on_provider_runtime(crate::provider_host::compose(plan)).await;
            match result {
                Ok(host) => {
                    observed
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take();
                    Ok(Self {
                        host: Some(host),
                        permit: permit.clone(),
                    })
                }
                Err(error) => {
                    let registry = observed
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone();
                    if let Some(registry) = registry {
                        settle_provider_host_registry(&registry).await?;
                    }
                    observed
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .take();
                    Err(error)
                }
            }
        }

        async fn shutdown(mut self) -> anyhow::Result<()> {
            // Keep ownership on unwind until the complete shutdown future runs.
            let host = self.host.take().unwrap();
            let (done, completed) = tokio::sync::oneshot::channel();
            // Spawn on the persistent runtime, so cancellation of this waiter
            // still leaves the full host shutdown covered by admission.
            let task = crate::test_support::spawn_on_provider_runtime(async move {
                let settled = settle_provider_host_registry(host.registry()).await;
                let stopped = host.shutdown().await;
                let _ = done.send(settled.and(stopped));
            });
            self.permit.on_release(async move {
                task.await.unwrap();
            });
            completed.await?
        }
    }

    #[cfg(unix)]
    impl std::ops::Deref for TestProviderHost {
        type Target = crate::provider_host::ProviderHost;
        fn deref(&self) -> &Self::Target {
            self.host.as_ref().unwrap()
        }
    }

    #[cfg(unix)]
    impl Drop for TestProviderHost {
        fn drop(&mut self) {
            if let Some(host) = self.host.take() {
                self.permit.on_release(async move {
                    let settled = settle_provider_host_registry(host.registry()).await;
                    let stopped = host.shutdown().await;
                    settled.unwrap();
                    stopped.unwrap();
                });
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn provider_host_rejects_outside_paths_for_target_and_extra() {
        use crate::provider_host::ProviderHostPlan;
        let temp = TempDir::new().unwrap();
        let data = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data);
        let outside = write_mock_ipfs_provider(temp.path());
        let installed = install_signed_providers(
            &data,
            &[("ipfs-provider", &outside), ("custody-provider", &outside)],
        );
        // Keep the signed bytes, basename and bin parent. Only the Home differs.
        let alias = data.parent().unwrap().join("other/bin/ipfs-provider");
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        fs::copy(&installed[0], &alias).unwrap();
        for target in ["ipfs-provider", installed[0].to_str().unwrap()] {
            let plan = ProviderHostPlan::resolve(data.clone(), target, &[], None).unwrap();
            assert_eq!(plan.provider_names(), ["ipfs-provider"]);
            let extras = [target.to_owned()];
            ProviderHostPlan::resolve(data.clone(), "custody-provider", &extras, None).unwrap();
        }
        for path in [&alias, &outside] {
            let path = path.to_str().unwrap();
            for (target, extras) in [(path, vec![]), ("custody-provider", vec![path.to_owned()])] {
                let err = ProviderHostPlan::resolve(data.clone(), target, &extras, None)
                    .expect_err("the outside copy is not the installed provider path");
                assert!(format!("{err:#}").contains("provider path"), "{err:#}");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provider_host_rechecks_extras_before_composition_and_bytes_at_spawn() {
        use crate::provider_host::ProviderHostPlan;
        let permit = crate::test_support::enter_heavy_test().await;
        let temp = Arc::new(TempDir::new().unwrap());
        let data = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data);
        // Satisfy the custody prerequisite without creating a host identity.
        let custody = elastos_server::protected_content_runtime::inactive_custody_state_root(&data);
        owner_only_test_dir(&custody);
        fs::write(data.join("config.toml"), "protected_content = false\n").unwrap();
        let source = write_mock_ipfs_provider(temp.path());
        let installed = install_signed_providers(
            &data,
            &[("ipfs-provider", &source), ("custody-provider", &source)],
        );
        let plan = ProviderHostPlan::resolve(
            data.clone(),
            "custody-provider",
            &["ipfs-provider".into()],
            None,
        )
        .unwrap();
        let binary = &installed[0];
        fs::write(binary, b"changed after resolution").unwrap();
        let error = TestProviderHost::compose(&permit, &temp, &plan)
            .await
            .err()
            .expect("composition must refuse the changed extra");
        for path in [
            "host-process.lock",
            "identity",
            "run/provider-host.ready.json",
        ] {
            assert!(
                !data.join(path).exists(),
                "composition created {path} before refusal: {error:#}"
            );
        }
        assert!(
            format!("{error:#}").contains("differs from signed release digest"),
            "{error:#}"
        );

        fs::copy(&source, binary).unwrap();
        ProviderHostPlan::resolve(data.clone(), binary.to_str().unwrap(), &[], None).unwrap();
        let checked = checked_native_provider_with_data_dir(&data, binary);
        checked.verify_at_spawn().unwrap();
        fs::write(binary, b"changed after admission").unwrap();
        assert_eq!(
            checked.verify_at_spawn().unwrap_err(),
            "provider executable differs from verified release checksum"
        );
        let registry = Arc::new(provider::ProviderRegistry::new());
        let err = crate::test_support::on_provider_runtime(register_ipfs_provider_plane(
            &registry, binary, &data,
        ))
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("provider signed release admission refused"),
            "{err:#}"
        );
    }

    fn install_host_capsule(
        data: &Path,
        manifest: serde_json::Value,
        files: &[(&str, &[u8])],
    ) -> serde_json::Value {
        use sha2::{Digest as _, Sha256};
        let name = manifest["name"].as_str().unwrap();
        let folder = data.join("capsules").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        for (path, bytes) in files {
            fs::write(folder.join(path), bytes).unwrap();
        }
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        tar.append_dir_all("pkg", &folder).unwrap();
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let digest = hex::encode(Sha256::digest(&archive));
        let cid = raw_artifact_cid(&archive);
        let cache = data.join("capsules/.archives");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join(&digest), &archive).unwrap();
        fs::write(folder.join(".elastos-cid"), format!("{cid}\n")).unwrap();
        fs::write(
            folder.join(".elastos-artifact-sha256"),
            format!("{digest}\n"),
        )
        .unwrap();
        serde_json::json!({"platforms": {(elastos_server::setup::detect_platform()): {
            "release_path": format!("{name}-capsule.tar.gz"), "extract_path": "pkg",
            "install_path": format!("capsules/{name}"), "checksum": format!("sha256:{digest}"),
            "size": archive.len(), "cid": cid, "bundle_cid": elastos_server::stage_cmd::bundle_cid(&folder).unwrap()
        }}})
    }

    #[test]
    fn provider_host_refuses_a_changed_dependency_of_a_signed_member() {
        use crate::provider_host::ProviderHostPlan;
        let temp = TempDir::new().unwrap();
        let data = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data);
        let name = "ipfs-provider";
        let source = write_mock_ipfs_provider(temp.path());
        let installed = install_signed_providers(&data, &[(name, &source)]);
        let path = data.join("components.json");
        let mut components: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../capsules/ipfs-provider/capsule.json"
        ))
        .unwrap();
        manifest["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
        components["external"][name]["capsule_metadata"] =
            install_host_capsule(&data, manifest, &[]);
        let dep = serde_json::json!({"schema":"elastos.capsule/v1","name":"dep","version":"0.1.0",
            "role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin","requires":[]});
        components["external"]["dep"] =
            install_host_capsule(&data, dep, &[("payload.bin", b"dep")]);
        fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
        sign_test_home(&data);
        let targets = [name, installed[0].to_str().unwrap()];
        for target in targets {
            ProviderHostPlan::resolve(data.clone(), target, &[], None).unwrap();
        }
        fs::write(data.join("capsules/dep/payload.bin"), b"bad").unwrap();
        for target in targets {
            let err = ProviderHostPlan::resolve(data.clone(), target, &[], None)
                .expect_err("a changed dependency must stop provider resolution");
            let message = format!("{err:#}");
            assert!(
                message.contains("dep") && message.contains("installed bytes differ"),
                "{message}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn provider_host_refuses_a_corrupt_release_even_in_dev_mode() {
        let temp = TempDir::new().unwrap();
        let data = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data);
        let source = write_mock_ipfs_provider(temp.path());
        let installed = install_signed_providers(&data, &[("ipfs-provider", &source)]);
        fs::write(data.join("config.toml"), "dev_mode = true").unwrap();
        fs::write(
            elastos_common::localhost::publisher_release_manifest_path(&data),
            b"bad",
        )
        .unwrap();
        for target in ["ipfs-provider", installed[0].to_str().unwrap()] {
            let err =
                crate::provider_host::ProviderHostPlan::resolve(data.clone(), target, &[], None)
                    .unwrap_err();
            assert!(
                format!("{err:#}").contains("Installed release envelope verification failed"),
                "{err:#}"
            );
        }
    }

    /// The provider host admits each native provider against the signed
    /// release. A release that lists records and omits this provider's record
    /// is refused, and the refusal names that provider.
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_host_without_its_signed_capsule_record_is_refused_by_name() {
        use sha2::{Digest as _, Sha256};
        let permit = crate::test_support::enter_heavy_test().await;
        let temp = Arc::new(TempDir::new().unwrap());
        let data_dir = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data_dir);
        let source = write_mock_ipfs_provider(temp.path());
        let bytes = fs::read(&source).unwrap();
        let binary = data_dir.join("bin/ipfs-provider");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        crate::test_support::write_from_child(&binary, &bytes, 0o700);
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        let components = serde_json::json!({
            "external": {
                "ipfs-provider": {
                    "install_path": "bin/ipfs-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "elastos://ipfs/*"
                    },
                    "platforms": {
                        (elastos_server::setup::detect_platform()): {
                            "install_path": "bin/ipfs-provider",
                            "checksum": checksum
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        sign_test_home(&data_dir);
        let plan = crate::provider_host::ProviderHostPlan::resolve(
            data_dir.clone(),
            binary.to_str().unwrap(),
            &[],
            Some("127.0.0.1:0"),
        )
        .unwrap();
        // The new release omits the provider. Check a fresh plan and the one already resolved.
        sign_test_home_except(&data_dir, &["ipfs-provider"]);
        let error =
            crate::provider_host::ProviderHostPlan::resolve(data_dir, "ipfs-provider", &[], None)
                .unwrap_err();
        assert!(
            format!("{error:#}").contains("no signed capsule record for ipfs-provider"),
            "{error:#}"
        );
        let error = match TestProviderHost::compose(&permit, &temp, &plan).await {
            Ok(_) => panic!("a provider host without the provider's record must be refused"),
            Err(error) => error,
        };
        let message = format!("{error:#}");
        assert!(
            message.contains("no signed capsule record for ipfs-provider"),
            "{message}"
        );
    }

    /// The Linux model-startup probe signs its Home through `sign_test_home`.
    /// That release admits model-provider by its signed capsule record. The
    /// probe never reaches Init when the signer omits that name.
    #[cfg(unix)]
    #[test]
    fn model_startup_home_admits_its_signed_model_provider_record() {
        use sha2::{Digest as _, Sha256};
        let temp = TempDir::new().unwrap();
        let data_dir = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data_dir);
        let binary = data_dir.join("bin/model-provider");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        let bytes = b"model-provider-fixture";
        fs::write(&binary, bytes).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let components = serde_json::json!({
            "external": {
                "model-provider": {
                    "version": "test",
                    "install_path": "bin/model-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "elastos://model/*"
                    },
                    "platforms": {
                        (elastos_server::setup::detect_platform()): {
                            "checksum": checksum,
                            "source": binary.to_string_lossy(),
                            "strategy": "local-copy"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        let capsule = data_dir.join("capsules/model-provider");
        fs::create_dir_all(&capsule).unwrap();
        fs::write(
            capsule.join("capsule.json"),
            include_str!("../../../../capsules/model-provider/capsule.json"),
        )
        .unwrap();
        sign_test_home(&data_dir);
        let admitted = elastos_server::binaries::AdmittedProvider::admit_path(
            &data_dir,
            "model-provider",
            &binary,
        )
        .unwrap_or_else(|error| panic!("model-provider admission refused: {error:#}"));
        assert!(
            admitted.is_some(),
            "model-provider admission returned no row"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provider_host_failure_and_panic_settle_before_release() {
        struct ReapedBeforeRelease {
            pid: libc::pid_t,
            receipt: PathBuf,
            log: PathBuf,
            _storage: Arc<TempDir>,
            endpoint: Option<iroh::Endpoint>,
            done: Option<tokio::sync::oneshot::Sender<bool>>,
        }
        impl Drop for ReapedBeforeRelease {
            fn drop(&mut self) {
                let absent = unsafe { libc::kill(self.pid, 0) } == -1
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
                let shutdown = fs::read_to_string(&self.log)
                    .unwrap_or_default()
                    .contains(r#""op":"shutdown""#);
                let _ = self.done.take().unwrap().send(
                    absent
                        && shutdown
                        && !self.receipt.exists()
                        && self.endpoint.as_ref().is_none_or(iroh::Endpoint::is_closed),
                );
            }
        }
        for (fail_receipt, panic_after_compose, panic_during_compose) in [
            (true, false, false),
            (false, true, false),
            (false, false, false),
            (false, false, true),
        ] {
            let permit = crate::test_support::enter_heavy_test().await;
            let temp = Arc::new(TempDir::new().unwrap());
            let evidence = TempDir::new().unwrap();
            let data_dir = fs::canonicalize(temp.path()).unwrap().join("data");
            owner_only_test_dir(&data_dir);
            let binary = write_mock_ipfs_provider(temp.path());
            let pid_file = evidence.path().join("pid");
            let log = evidence.path().join("requests");
            let script = fs::read_to_string(&binary)
                .unwrap()
                .replacen(
                    "#!/bin/sh\n",
                    &format!(
                        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\n",
                        pid_file.display()
                    ),
                    1,
                )
                .replace(
                    "  case",
                    &format!("  printf '%s\\n' \"$line\" >> '{}'\n  case", log.display()),
                );
            let resume = evidence.path().join("resume");
            let script = if panic_during_compose {
                script.replace("  case", &format!(
                    "  case \"$line\" in *'\"op\":\"ensure_started\"'*) while [ ! -e '{}' ]; do sleep 0.01; done ;; esac\n  case", resume.display()))
            } else {
                script
            };
            crate::test_support::write_from_child(&binary, script, 0o700);
            let binary =
                install_signed_providers(&data_dir, &[("ipfs-provider", &binary)]).remove(0);
            let plan = crate::provider_host::ProviderHostPlan::resolve(
                data_dir.clone(),
                binary.to_str().unwrap(),
                &[],
                Some("127.0.0.1:0"),
            )
            .unwrap();
            if fail_receipt {
                fs::write(data_dir.join("run"), b"planted receipt failure").unwrap();
            }
            let mut endpoint = None;
            if panic_during_compose {
                let mut composing = Box::pin(TestProviderHost::compose(&permit, &temp, &plan));
                tokio::select! {
                    _ = &mut composing => panic!("compose must wait at the planted provider barrier"),
                    _ = async {
                        tokio::time::timeout(std::time::Duration::from_secs(10), async {
                            while !fs::read_to_string(&log).unwrap_or_default().contains("ensure_started") {
                                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                            }
                        }).await.unwrap();
                    } => {}
                }
                assert!(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        let _composing = composing;
                        panic!("planted panic during partial compose");
                    }))
                    .is_err()
                );
                fs::write(resume, b"settle provider").unwrap();
            } else {
                let result = TestProviderHost::compose(&permit, &temp, &plan).await;
                if fail_receipt {
                    assert!(
                        result.is_err(),
                        "receipt fault must fail after provider startup"
                    );
                    assert_eq!(
                        result.as_ref().err().unwrap().to_string(),
                        format!("failed to create {}", data_dir.join("run").display()),
                        "the planted fault must reach readiness publication"
                    );
                } else {
                    let host = result.unwrap();
                    endpoint = Some(host.carrier_endpoint());
                    assert!(host.receipt_path().exists());
                    // Exercise the normal shutdown API in this build shape too.
                    if !panic_after_compose {
                        host.shutdown().await.unwrap();
                    } else {
                        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                            move || {
                                let _host = host;
                                panic!("planted post-compose panic");
                            }
                        ))
                        .is_err());
                    }
                }
            }
            let pid = read_pid(&pid_file);
            let (done, completed) = tokio::sync::oneshot::channel();
            permit.keep_until_released(ReapedBeforeRelease {
                pid,
                receipt: data_dir.join("run/provider-host.ready.json"),
                log,
                _storage: temp.clone(),
                endpoint,
                done: Some(done),
            });
            drop(temp);
            drop(permit);
            assert!(tokio::time::timeout(std::time::Duration::from_secs(10), completed).await.unwrap().unwrap(),
                "provider must shut down cleanly, be reaped, and retract its receipt before release");
        }
    }

    #[cfg(all(unix, feature = "product-bundle"))]
    #[tokio::test]
    async fn provider_host_cleanup_reports_errors_and_reaps_all_sub_providers() {
        let heavy = crate::test_support::enter_heavy_test().await;
        for fail_content_shutdown in [false, true] {
            let temp = Arc::new(TempDir::new().unwrap());
            let registry = Arc::new(provider::ProviderRegistry::new());
            let settling = registry.clone();
            heavy.keep_until_released(temp.clone());
            heavy.on_release(async move {
                settle_provider_host_registry(&settling).await.unwrap();
            });
            let mut pids = Vec::new();
            for target in ["content", "ipfs"] {
                let root = temp.path().join(target);
                fs::create_dir_all(&root).unwrap();
                let binary = write_mock_ipfs_provider(&root);
                let pid_file = temp.path().join(format!("{target}.pid"));
                let mut script = fs::read_to_string(&binary).unwrap().replacen(
                    "#!/bin/sh\n",
                    &format!(
                        "#!/bin/sh\nprintf '%s\\n' \"$$\" > '{}'\n",
                        pid_file.display()
                    ),
                    1,
                );
                if fail_content_shutdown && target == "content" {
                    script = script.replace(
                        r#"{"status":"ok"}"#,
                        r#"{"status":"error","code":"shutdown_failed","message":"denied"}"#,
                    );
                }
                crate::test_support::write_from_child(&binary, script, 0o700);
                let bridge = Arc::new(
                    crate::test_support::on_provider_runtime(
                        provider::ProviderBridge::spawn_stdio(
                            &crate::test_support::fixture_executable(&binary),
                            Default::default(),
                        ),
                    )
                    .await
                    .unwrap(),
                );
                registry
                    .register_sub_provider(
                        target,
                        Arc::new(provider::CapsuleProvider::with_scheme(bridge, target)),
                    )
                    .await
                    .unwrap();
                registry
                    .send_raw(target, &serde_json::json!({"op":"status"}))
                    .await
                    .unwrap();
                pids.push(read_pid(&pid_file));
            }
            let result = settle_provider_host_registry(&registry).await;
            let reaped_by_helper = pids.iter().all(|pid| {
                let result = unsafe { libc::kill(*pid, 0) };
                result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            });
            // Preserve process cleanup even when a regression breaks the helper.
            for target in ["content", "ipfs"] {
                registry.unregister_sub_provider(target).await.unwrap();
            }
            for pid in pids {
                assert_pid_absent(pid);
            }
            assert!(
                reaped_by_helper,
                "cleanup must reap every child before returning"
            );
            if fail_content_shutdown {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("content"), "{error}");
                assert!(error.contains("shutdown_failed"), "{error}");
            } else {
                result.unwrap();
            }
            settle_provider_host_registry(&registry).await.unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    #[cfg(feature = "product-bundle")]
    async fn provider_host_keeps_custody_unregistered_when_protected_content_is_off() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let custody_binary = required_provider_host_test_binary(PROVIDER_HOST_TEST_CUSTODY_BIN_ENV);
        for config in [None, Some("protected_content = false\n")] {
            let temp = Arc::new(TempDir::new().unwrap());
            let data_dir = provisioned_provider_host_data_dir(&temp);
            let config_path = data_dir.join("config.toml");
            match config {
                Some(config) => fs::write(&config_path, config).unwrap(),
                None => fs::remove_file(&config_path).unwrap(),
            }
            let custody_binary = install_signed_custody_provider(&data_dir, &custody_binary);
            let plan = crate::provider_host::ProviderHostPlan::resolve(
                data_dir,
                custody_binary.to_str().unwrap(),
                &[],
                Some("127.0.0.1:0"),
            )
            .unwrap();
            let host = TestProviderHost::compose(&_heavy, &temp, &plan)
                .await
                .unwrap();
            let status = host
                .registry()
                .invoke_provider(custody_status_invocation())
                .await;
            settle_provider_host_registry(host.registry())
                .await
                .unwrap();
            host.shutdown().await.unwrap();
            assert!(matches!(
                status,
                Err(provider::ProviderError::NoProvider(target)) if target == "custody"
            ));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    #[cfg(feature = "product-bundle")]
    async fn provider_host_registers_custody_plane_and_publishes_ready_receipt_without_http() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let custody_binary = required_provider_host_test_binary(PROVIDER_HOST_TEST_CUSTODY_BIN_ENV);
        let temp = Arc::new(TempDir::new().unwrap());
        let data_dir = provisioned_provider_host_data_dir(&temp);
        let custody_binary = install_signed_custody_provider(&data_dir, &custody_binary);

        let plan = crate::provider_host::ProviderHostPlan::resolve(
            data_dir.clone(),
            custody_binary.to_str().unwrap(),
            &[],
            Some("127.0.0.1:0"),
        )
        .unwrap();
        assert_eq!(plan.provider_names(), vec!["custody-provider"]);

        let host = TestProviderHost::compose(&_heavy, &temp, &plan)
            .await
            .unwrap();
        let receipt_path = host.receipt_path().to_path_buf();

        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
        let (_signing_key, did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        assert_eq!(receipt["did"], serde_json::Value::String(did));
        assert_eq!(
            receipt["providers"],
            serde_json::json!(["custody-provider"])
        );
        assert!(receipt["carrier_bound"]
            .as_str()
            .unwrap()
            .parse::<std::net::SocketAddr>()
            .is_ok());
        assert!(receipt["started_at"].as_u64().unwrap() > 0);
        assert_eq!(
            fs::metadata(&receipt_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let status = host
            .registry()
            .invoke_provider(custody_status_invocation())
            .await
            .unwrap();
        assert_eq!(status["status"], "ok");
        assert_eq!(status["data"]["provider"], "custody");

        // The provider host stands up no HTTP or TLS surface at all.
        assert!(!data_dir.join("tls.pem").exists());
        assert!(!data_dir.join("ca.pem").exists());
        assert!(!data_dir.join("runtime-coords.json").exists());

        settle_provider_host_registry(host.registry())
            .await
            .unwrap();
        host.shutdown().await.unwrap();
        assert!(!receipt_path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[cfg(feature = "product-bundle")]
    async fn provider_host_with_content_replica_set_answers_custody_and_content_targets() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let custody_binary = required_provider_host_test_binary(PROVIDER_HOST_TEST_CUSTODY_BIN_ENV);
        let temp = Arc::new(TempDir::new().unwrap());
        let data_dir = provisioned_provider_host_data_dir(&temp);
        let ipfs_binary = write_mock_ipfs_provider(temp.path());
        let installed = install_signed_providers(
            &data_dir,
            &[
                ("custody-provider", custody_binary.as_path()),
                ("ipfs-provider", ipfs_binary.as_path()),
            ],
        );
        let (custody_binary, ipfs_binary) = (installed[0].clone(), installed[1].clone());

        let plan = crate::provider_host::ProviderHostPlan::resolve(
            data_dir.clone(),
            custody_binary.to_str().unwrap(),
            std::slice::from_ref(&ipfs_binary.to_string_lossy().into_owned()),
            Some("127.0.0.1:0"),
        )
        .unwrap();
        assert_eq!(
            plan.provider_names(),
            vec!["custody-provider", "ipfs-provider"]
        );

        let host = TestProviderHost::compose(&_heavy, &temp, &plan)
            .await
            .unwrap();
        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(host.receipt_path()).unwrap()).unwrap();
        assert_eq!(
            receipt["providers"],
            serde_json::json!(["custody-provider", "ipfs-provider"])
        );

        let status = host
            .registry()
            .invoke_provider(custody_status_invocation())
            .await
            .unwrap();
        assert_eq!(status["status"], "ok");

        let (_signing_key, did) = elastos_identity::load_or_create_did(&data_dir).unwrap();
        let import = host
            .registry()
            .send_raw("content", &carrier_replica_import_exact_request(&did))
            .await
            .unwrap();
        assert_eq!(import["status"], "ok", "{import}");

        let content_status = host
            .registry()
            .send_raw(
                "content",
                &serde_json::json!({"op": "status", "cid": PROVIDER_HOST_TEST_CID}),
            )
            .await
            .unwrap();
        assert_eq!(content_status["status"], "ok", "{content_status}");
        assert_eq!(
            content_status["data"]["availability"]["policy"],
            "carrier_exact_import"
        );

        settle_provider_host_registry(host.registry())
            .await
            .unwrap();
        host.shutdown().await.unwrap();
    }

    #[test]
    fn provider_host_plan_rejects_an_unknown_provider_naming_the_supported_set() {
        let temp = TempDir::new().unwrap();
        let error = crate::provider_host::ProviderHostPlan::resolve(
            temp.path().to_path_buf(),
            "nonexistent-provider",
            &[],
            None,
        )
        .expect_err("an unknown provider name must fail closed");
        let message = error.to_string();
        assert!(message.contains("nonexistent-provider"), "{message}");
        assert!(message.contains("custody-provider"), "{message}");
        assert!(message.contains("availability-provider"), "{message}");
        assert!(message.contains("ipfs-provider"), "{message}");
        assert!(message.contains("chain-provider"), "{message}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provider_host_custody_without_provisioned_state_names_the_provisioning_command() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let custody_binary = required_provider_host_test_binary(PROVIDER_HOST_TEST_CUSTODY_BIN_ENV);
        let temp = TempDir::new().unwrap();
        let data_dir = fs::canonicalize(temp.path()).unwrap().join("data");
        owner_only_test_dir(&data_dir);

        let custody_binary = install_signed_custody_provider(&data_dir, &custody_binary);
        let plan = crate::provider_host::ProviderHostPlan::resolve(
            data_dir,
            custody_binary.to_str().unwrap(),
            &[],
            Some("127.0.0.1:0"),
        )
        .unwrap();
        let error =
            match crate::test_support::on_provider_runtime(crate::provider_host::compose(&plan))
                .await
            {
                Ok(_) => panic!("an unprovisioned custody node must fail closed"),
                Err(error) => error,
            };
        let message = format!("{error:#}");
        assert!(
            message.contains("elastos protected-content-config provision-custody-node"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn serve_capability_store_keeps_revoke_all_after_restart() {
        let data_dir = TempDir::new().unwrap();
        let resource = capability::ResourceId::new("elastos://content/fetch");
        let token = {
            let store = serve_capability_store(data_dir.path())
                .await
                .expect("serve store");
            let manager = capability::CapabilityManager::load_or_generate(
                data_dir.path(),
                store,
                Arc::new(primitives::audit::AuditLog::new()),
                Arc::new(primitives::metrics::MetricsManager::new()),
            )
            .unwrap();
            let token = manager.grant(
                "test-capsule",
                resource.clone(),
                capability::Action::Read,
                capability::TokenConstraints::default(),
                None,
            );
            manager
                .validate(
                    &token,
                    "test-capsule",
                    capability::Action::Read,
                    &resource,
                    None,
                )
                .await
                .expect("grant still validates before revoke");
            manager.revoke_all("test restart revoke").unwrap();
            token
        };

        let store = serve_capability_store(data_dir.path())
            .await
            .expect("reopened serve store");
        let manager = capability::CapabilityManager::load_or_generate(
            data_dir.path(),
            store,
            Arc::new(primitives::audit::AuditLog::new()),
            Arc::new(primitives::metrics::MetricsManager::new()),
        )
        .unwrap();
        let result = manager
            .validate(
                &token,
                "test-capsule",
                capability::Action::Read,
                &resource,
                None,
            )
            .await;
        assert!(
            matches!(
                result,
                Err(capability::manager::ValidationError::TokenRevoked)
            ),
            "revoked token must stay revoked after restart: {result:?}"
        );
    }

    /// A3-R S3 fix 2: the Home's start applies the pending revocation list.
    /// An end's revoke the store could not save is refused by the restarted
    /// Home's capability store.
    #[tokio::test]
    async fn serve_capability_store_applies_pending_revocations() {
        use elastos_server::api::handlers::settle;
        let data_dir = TempDir::new().unwrap();
        let resource = capability::ResourceId::new("elastos://content/fetch");
        let plane = |store| {
            capability::CapabilityManager::load_or_generate(
                data_dir.path(),
                store,
                Arc::new(primitives::audit::AuditLog::new()),
                Arc::new(primitives::metrics::MetricsManager::new()),
            )
            .unwrap()
        };
        let store = serve_capability_store(data_dir.path()).await.unwrap();
        let manager = plane(store);
        let pending = capability::pending::PendingRequestStore::new(manager.audit_log().clone());
        let session = session::SessionId::from_string("ended-capsule");
        let request = pending
            .create_request(session, resource.clone(), capability::Action::Read)
            .await;
        let token = manager.grant(
            "ended-capsule",
            resource.clone(),
            capability::Action::Read,
            capability::TokenConstraints::default(),
            None,
        );
        pending
            .grant_request(
                request.id.as_str(),
                token.clone(),
                capability::GrantDuration::Session,
            )
            .await
            .unwrap();
        let store_dir = settle::capability_store_dir(data_dir.path());
        fs::create_dir(store_dir.join("revoked_tokens.tmp")).unwrap();
        let settled = settle::settle_and_revoke(
            &pending,
            &manager,
            Some(data_dir.path()),
            "ended-capsule",
            "trapped",
        )
        .await;
        assert!(settled.is_err(), "the save failed: {settled:?}");

        let restarted = plane(serve_capability_store(data_dir.path()).await.unwrap());
        let result = restarted
            .validate(
                &token,
                "ended-capsule",
                capability::Action::Read,
                &resource,
                None,
            )
            .await;
        assert_eq!(
            result,
            Err(capability::manager::ValidationError::TokenRevoked),
            "the restarted Home refuses the unsaved revoke"
        );
    }

    #[test]
    fn model_provider_confinement_refuses_unsupported_os() {
        for os in ["macos", "linux"] {
            assert!(
                super::model_provider_confinement(os).is_ok(),
                "{os} must start the model provider behind its egress filter"
            );
        }
        for os in ["freebsd", "windows", ""] {
            match super::model_provider_confinement(os) {
                Err(elastos_runtime::provider::bridge::BridgeError::InitFailed(reason)) => {
                    assert_eq!(
                        reason, "provider confinement unavailable on this OS",
                        "{os} reason"
                    )
                }
                other => panic!("{os} must refuse model startup, got {other:?}"),
            }
        }
    }

    /// Fix one scratch directory's mode so it does not follow the operator umask.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn set_scratch_mode(directory: &Path, mode: u32) {
        fs::set_permissions(directory, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Install the probe as the model provider below one scratch data root. The
    /// startup path verifies the binary against that root's manifest and reads
    /// the operator model config below it, so it reaches only scratch files.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn staged_model_probe() -> StagedModelProbe {
        let scratch = TempDir::new().unwrap();
        // Startup refuses an identity root writable by others, so the probe's
        // own scratch roots are 0700 whatever the operator umask is.
        set_scratch_mode(scratch.path(), 0o700);
        let root = second_host_data_dir(scratch.path(), &scratch.path().join("data"));
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for directory in root.ancestors().take_while(|path| *path != scratch.path()) {
            set_scratch_mode(directory, 0o700);
        }
        let probe = bin.join("model-provider");
        let source = scratch.path().join("probe.rs");
        #[cfg(target_os = "linux")]
        let program =
            include_str!("../../elastos-runtime/tests/fixtures/linux_model_seccomp_probe.rs");
        #[cfg(target_os = "macos")]
        let program = r##"
            use std::io::{self, BufRead as _, Write as _};

            fn main() {
                let mut stdout = io::stdout().lock();
                let (mut fails, mut hangs) = (false, false);
                for line in io::stdin().lock().lines() {
                    let line = line.unwrap();
                    if let Some((_, rest)) = line.split_once("\"journal_dir\"") {
                        // As in the probe for Linux.
                        let journal = std::path::Path::new(rest.split('"').nth(1).unwrap());
                        if let Ok(wish) = std::fs::read_to_string(journal.join("fail_starts")) {
                            let (count, at) = wish.trim().split_once(' ').unwrap();
                            let starts = journal.join("starts");
                            let all = std::fs::read_to_string(&starts).unwrap_or_default() + "start\n";
                            fails = all.lines().count() <= count.parse().unwrap();
                            std::fs::write(&starts, all).unwrap();
                            if fails && at == "init" { return; }
                            hangs = at == "hang";
                        }
                    }
                    if fails && line.contains("\"status\"") {
                        if hangs { continue; }
                        return;
                    }
                    writeln!(stdout, "{}", r#"{"status":"ok","data":{"provider":"model-provider","protocol_version":"elastos.model-provider/v1"}}"#).unwrap();
                    stdout.flush().unwrap();
                    if line.contains("shutdown") { break; }
                }
            }
        "##;
        fs::write(&source, program).unwrap();
        let built = tokio::time::timeout(
            Duration::from_secs(60),
            tokio::process::Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&probe)
                .arg(&source)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("model probe build timed out")
        .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&probe).unwrap()))
        );
        // The startup path verifies this manifest entry before it spawns.
        let manifest = serde_json::json!({"external": {"model-provider": {
            "version": "test",
            "install_path": "bin/model-provider",
            "provider_runtime": {
                "role": "provider",
                "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider",
                "provides": "elastos://model/*",
            },
            "platforms": {&elastos_server::setup::detect_platform(): {
                "checksum": checksum,
                "source": probe.to_string_lossy(),
                "strategy": "local-copy",
            }},
        }}, "capsules": {}, "profiles": {}});
        fs::write(
            root.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        // Startup admits model-provider against this Home's signed release
        // (binaries::resolve_verified_native_provider_binary), as on an
        // installed Home; without one, admission refuses before spawn.
        let capsule = root.join("capsules/model-provider");
        fs::create_dir_all(&capsule).unwrap();
        fs::set_permissions(&capsule, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            capsule.join("capsule.json"),
            include_str!("../../../../capsules/model-provider/capsule.json"),
        )
        .unwrap();
        fs::set_permissions(
            capsule.join("capsule.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        sign_test_home(&root);
        // One hosted offer answers status without a local model slot.
        let config_root = root.join("providers/model-provider");
        fs::create_dir_all(&config_root).unwrap();
        fs::set_permissions(root.join("providers"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&config_root, fs::Permissions::from_mode(0o700)).unwrap();
        let config = config_root.join("config.json");
        fs::write(
            &config,
            br#"{"offers":[{"id":"offer:test","adapter":{"kind":"open_ai_compatible_text"}}]}"#,
        )
        .unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        StagedModelProbe { scratch, root }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    struct StagedModelProbe {
        scratch: TempDir,
        root: PathBuf,
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn managed_child_and_gateway_spawn_exactly_one_model_provider() {
        use elastos_common::localhost::{
            publisher_release_head_path, publisher_release_manifest_path,
        };
        const PROBE: &str = "ELASTOS_TEST_MODEL_GATEWAY";

        // Run each startup in a fresh process so the Home, role and spawn count are private.
        async fn run(home: &Path, gateway: &Path, subordinate: bool) {
            let xdg = home.join(if subordinate { ".local/share" } else { "data" });
            let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(PROBE, gateway)
                .kill_on_drop(true);
            if subordinate {
                crate::runtime_control::configure_subordinate_runtime(
                    command.as_std_mut(),
                    gateway,
                    home,
                );
            } else {
                command
                    .env_remove("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST")
                    .env("HOME", home)
                    .env("XDG_DATA_HOME", &xdg)
                    .env("ELASTOS_CAPSULE_BIN_DIR", gateway.join("bin"));
            }
            let limit = Duration::from_secs(if subordinate { 15 } else { 30 });
            let result = tokio::time::timeout(limit, command.output())
                .await
                .expect("model startup timed out")
                .unwrap();
            assert!(
                result.status.success(),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            let count = second_host_data_dir(home, &xdg).join(".model-spawns");
            assert_eq!(
                fs::read_to_string(count).unwrap(),
                if subordinate { "0" } else { "1" },
                "unexpected model-provider spawn count for {home:?}"
            );
        }

        let Some(gateway) = std::env::var_os(PROBE).map(PathBuf::from) else {
            // The probe replaces the serve arguments. Keep its environment writer
            // tied to the command that ensure_managed_runtime actually starts.
            let writer = include_str!("runtime_control.rs")
                .split_once("async fn ensure_managed_runtime(")
                .unwrap()
                .1
                .split_once("prepared.attach_std(&mut child")
                .unwrap()
                .0;
            assert!(writer.contains("configure_subordinate_runtime(&mut child,"));
            let _heavy = crate::test_support::enter_heavy_test().await;
            let probe = staged_model_probe().await;
            run(probe.scratch.path(), &probe.root, false).await;
            return;
        };
        let data = default_data_dir();
        let home = gateway.join("managed-runtimes/home/home");
        let child = second_host_data_dir(&home, &home.join(".local/share"));
        let owner = data == gateway;
        assert!(owner || data == child);
        assert!(binaries::AdmittedProvider::admit(&data, MODEL_PROVIDER_ID)
            .unwrap()
            .is_some());
        elastos_server::tls_provider::install_process_provider().unwrap();
        // Both profiles run the same model startup without the unrelated localhost helper.
        let mut infra = if owner {
            setup_gateway_infrastructure()
        } else {
            setup_control_plane_infrastructure()
        }
        .await
        .unwrap();
        let route = infra
            .provider_registry
            .registration_for_uri("elastos://model/offers")
            .await
            .map(|registration| registration.route);
        if owner {
            // Project the signed release and operator offer, sharing the gateway's bin/.
            for source in [
                gateway.join("components.json"),
                gateway.join("sources.json"),
                publisher_release_head_path(&gateway),
                publisher_release_manifest_path(&gateway),
                gateway.join("capsules/model-provider/capsule.json"),
                model_provider_config_path(&gateway),
            ] {
                let destination = child.join(source.strip_prefix(&gateway).unwrap());
                owner_only_test_dir(destination.parent().unwrap());
                fs::copy(source, destination).unwrap();
            }
            owner_only_test_dir(&child.join("providers"));
            run(&home, &gateway, true).await;
        }
        if route.is_some() {
            infra
                .provider_registry
                .unregister_sub_provider("model")
                .await
                .unwrap();
        }
        if let Some(carrier) = infra.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        let spawns = MODEL_PROVIDER_SPAWNS.load(std::sync::atomic::Ordering::Relaxed);
        fs::write(data.join(".model-spawns"), spawns.to_string()).unwrap();
        if owner {
            assert_eq!(route.as_deref(), Some("model"), "gateway model route");
        } else {
            assert!(
                route.is_none(),
                "the managed child registered the model route"
            );
            assert!(
                binaries::resolve_verified_native_provider_binary(MODEL_PROVIDER_ID)
                    .unwrap()
                    .is_none(),
                "the managed child selected a second model provider"
            );
        }
    }

    /// A real helper in its box that ends before its first answer, or before it
    /// says what it is. Once: Home has it after the second start. Always: there
    /// is no third start, and Home opens without it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn an_ai_helper_that_did_not_start_is_started_once_more() {
        const ANSWER: &str = "ELASTOS_TEST_MODEL_SECOND_START";
        if let Some(answer) = std::env::var_os(ANSWER) {
            elastos_server::tls_provider::install_process_provider().unwrap();
            let log = tracing_subscriber::fmt().with_writer(std::io::stderr);
            log.with_max_level(tracing::Level::WARN).init();
            let mut infra = setup_gateway_infrastructure().await.unwrap();
            let registry = &infra.provider_registry;
            let found = registry.registration_for_uri("elastos://model/offers");
            let there = found.await.is_some_and(|found| found.route == "model");
            if there {
                registry.unregister_sub_provider("model").await.unwrap();
            }
            if let Some(carrier) = infra.carrier_service.as_mut() {
                carrier.shutdown().await.unwrap();
            }
            fs::write(answer, there.to_string()).unwrap();
            return;
        }
        let _heavy = crate::test_support::enter_heavy_test().await;
        let probe = staged_model_probe().await;
        let journal = model_provider_journal_dir(&probe.root);
        fs::create_dir(&journal).unwrap();
        set_scratch_mode(&journal, 0o700);
        let (starts, answer) = (journal.join("starts"), probe.scratch.path().join("answer"));
        for (wish, there, begun) in [
            ("0 init", "true", 1),
            ("1 init", "true", 2),
            ("1 status", "true", 2),
            ("9 init", "false", 2),
            ("9 status", "false", 2),
            ("9 hang", "false", 1),
            // Last: another program than the one of the release has no start, and no
            // second one.
            ("0 refused", "false", 0),
        ] {
            if begun == 0 {
                fs::write(probe.root.join("bin/model-provider"), "another").unwrap();
            }
            fs::write(journal.join("fail_starts"), wish).unwrap();
            let home = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg(std::thread::current().name().unwrap())
                .env(ANSWER, &answer)
                .env_remove("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST")
                .env("HOME", probe.scratch.path())
                .env("XDG_DATA_HOME", probe.scratch.path().join("data"))
                .env("ELASTOS_CAPSULE_BIN_DIR", probe.root.join("bin"))
                .kill_on_drop(true)
                .output();
            let home = tokio::time::timeout(Duration::from_secs(60), home);
            let home = home.await.expect("Home did not start").unwrap();
            assert!(home.status.success(), "{wish}: {home:?}");
            assert_eq!(fs::read_to_string(&answer).unwrap(), there, "{wish}");
            let count = fs::read_to_string(&starts).unwrap_or_default();
            assert_eq!(count.lines().count(), begun, "{wish}");
            let log = String::from_utf8_lossy(&home.stderr);
            let again = log.matches("Starting model-provider once more").count();
            assert_eq!(again, usize::from(begun == 2), "{wish}: {log}");
            assert_eq!(
                log.contains("Skipping model-provider"),
                wish != "0 init",
                "{log}"
            );
            fs::remove_file(&answer).unwrap();
            let _ = fs::remove_file(&starts);
        }
    }

    /// The pause, no third start, and none for a Home that is to stop: before the
    /// pause or during it.
    #[tokio::test(start_paused = true)]
    async fn the_second_start_comes_after_a_pause_and_only_when_it_helps() {
        const STOPS: &str = "ELASTOS_TEST_SECOND_START_STOPS";
        let starts = |fails: bool, takes: u64| async move {
            let (begun, at) = (tokio::time::Instant::now(), std::sync::Mutex::new(vec![]));
            second_start::start_or_once_more(|| async {
                at.lock().unwrap().push(begun.elapsed().as_secs());
                tokio::time::sleep(Duration::from_secs(takes)).await;
                fails
            })
            .await;
            let at = at.into_inner().unwrap();
            (at, begun.elapsed().as_secs())
        };
        if let Some(stops) = std::env::var_os(STOPS) {
            // A stop is for the whole process, so this one has it alone.
            let stops = stops.to_str().unwrap().parse().unwrap();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(stops)).await;
                elastos_server::stop_request::note_stop();
            });
            assert_eq!(starts(true, 1).await, (vec![0], stops.max(1)));
            return;
        }
        assert_eq!(starts(false, 1).await, (vec![0], 1));
        assert_eq!(starts(true, 0).await, (vec![0, 2], 2));
        assert_eq!(starts(true, 4).await, (vec![0, 6], 10));
        // As slow as its checks may be.
        assert_eq!(starts(true, 60).await, (vec![0, 62], 122));
        for stops in ["0", "2"] {
            let own = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(STOPS, stops)
                .output()
                .unwrap();
            assert!(own.status.success(), "{stops}: {own:?}");
        }
    }

    #[cfg(target_os = "linux")]
    async fn model_probe_report(root: &Path) -> String {
        // The fixture publishes here from Init's journal_dir before its ACK.
        let path = model_provider_journal_dir(root).join("observed");
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match fs::read_to_string(&path) {
                    Ok(report) => return report,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("model probe report {}: {error}", path.display()),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("model provider wrote no observations at {}", path.display()))
    }

    /// Prove the real Linux startup path starts the model provider through the
    /// egress-filtered spawn: the child it starts reports NO_NEW_PRIVS=1, SECCOMP
    /// mode 2, and an AF_INET socket refused with EACCES. Falsifier B swaps the
    /// call at server_infra.rs:1082 for the plain `spawn`, which installs no
    /// filter, and this test then fails at its `no_new_privs` assertion.
    ///
    /// The child half is the `linux_model_startup_probe` test below: this test
    /// starts one real startup composition in a child process against the
    /// scratch Home that `staged_model_probe` writes.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_model_startup_starts_provider_through_the_egress_filtered_spawn() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let probe = staged_model_probe().await;
        let root = probe.root.clone();
        let Output {
            status,
            stdout,
            stderr,
        } = Command::new(std::env::current_exe().unwrap())
            // The child half is `#[ignore]`d so a plain suite run skips it;
            // this parent names it with `--ignored`.
            .args([
                "--exact",
                "--ignored",
                "--nocapture",
                "server_infra::tests::linux_model_startup_probe",
            ])
            .env("ELASTOS_LINUX_MODEL_PROBE_ROOT", &root)
            .current_dir(probe.scratch.path())
            .env("HOME", probe.scratch.path())
            .env("XDG_DATA_HOME", probe.scratch.path().join("data"))
            .env("TMPDIR", probe.scratch.path())
            .env("ELASTOS_CAPSULE_BIN_DIR", root.join("bin"))
            .env_remove("ELASTOS_MODEL_PROVIDER_CONFIG")
            .env_remove("ELASTOS_MODEL_PROVIDER_CONFIG_PATH")
            // Keep startup warnings: a refused model startup names its cause.
            .env("RUST_LOG", "elastos=warn")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&stderr);
        assert!(
            status.success() && !stderr.contains("panicked") && !stderr.contains("FAILED"),
            "startup probe process failed ({status}): {stderr}"
        );
        let stdout = String::from_utf8(stdout).unwrap();
        // --nocapture puts the child test's own verdict on its stdout.
        assert!(!stdout.contains("FAILED"), "startup probe test failed");
        let facts: serde_json::Value = serde_json::from_str(
            stdout
                .lines()
                .find(|line| line.starts_with('{'))
                .unwrap_or_else(|| panic!("startup probe reported no facts: {stdout}\n{stderr}")),
        )
        .unwrap();
        assert_eq!(facts["data_root"], serde_json::json!(&root));
        // Absent here means startup never registered `elastos://model`.
        assert_eq!(
            facts["registered_route"],
            serde_json::json!("model"),
            "startup did not register the model target\n{stderr}"
        );
        // The child writes one `name=value` line per kernel observation.
        let report = model_probe_report(&root).await;
        let inherited = report
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect::<std::collections::BTreeMap<_, _>>();
        let kernel_status = facts["kernel_status"].as_str().unwrap();
        assert!(
            kernel_status.lines().any(|line| line == "NoNewPrivs:\t1"),
            "{kernel_status}"
        );
        assert!(
            kernel_status.lines().any(|line| line == "Seccomp:\t2"),
            "{kernel_status}"
        );
        assert_eq!(
            inherited.get("inet_socket"),
            Some(&"EACCES"),
            "startup child could open an Internet socket: {report}"
        );
    }

    /// model provider here, so the probe's own file records what that route
    /// bound.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "child half of linux_model_startup_starts_provider_through_the_egress_filtered_spawn; run by the parent"]
    async fn linux_model_startup_probe() {
        // `main` installs the crypto provider before startup; the test process starts there.
        elastos_server::tls_provider::install_process_provider().unwrap();
        drop(
            tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
                .try_init(),
        );
        // The parent passes the exact scratch root, so this process cannot fall
        // back to the real Home.
        let data_dir = PathBuf::from(
            std::env::var_os("ELASTOS_LINUX_MODEL_PROBE_ROOT")
                .expect("probe needs ELASTOS_LINUX_MODEL_PROBE_ROOT"),
        );
        // The gateway profile runs the same startup function and the same model
        // block, without the Home-only host provider this fixture does not stage.
        let mut infrastructure = match setup_gateway_infrastructure().await {
            Ok(infrastructure) => infrastructure,
            Err(error) => panic!("startup failed in {}: {error:#}", data_dir.display()),
        };
        let registration = infrastructure
            .provider_registry
            .registration_for_uri("elastos://model/offers")
            .await
            .map(|registration| registration.route);
        let report = model_probe_report(&data_dir).await;
        let pid: u32 = report
            .lines()
            .find_map(|line| line.strip_prefix("provider_pid="))
            .unwrap()
            .parse()
            .unwrap();
        let kernel_status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let hosted = report
            .lines()
            .find_map(|line| line.strip_prefix("hosted_socket="))
            .unwrap();
        let registry = &infrastructure.provider_registry;
        let mut config = model_provider_bridge_config(&data_dir).unwrap();
        assert!(config.extra.get("runtime_hosted_socket").is_none());
        let refreshed = registry
            .refresh_local_model_configuration(&config, false)
            .await
            .unwrap();
        assert!(refreshed.extra["runtime_local_aliases"].is_object());
        assert_eq!(refreshed.extra["runtime_hosted_socket"], hosted);
        assert_eq!(model_probe_report(&data_dir).await, report);

        // A listener alone can queue a connection. The broker must accept and
        // close one of another program before reading any request bytes.
        let program = "import socket, sys\nclient = socket.socket(socket.AF_UNIX)\nclient.settimeout(3)\nclient.connect(sys.argv[1])\nsys.exit(len(client.recv(1)))";
        let stranger = tokio::process::Command::new("python3")
            .args(["-c", program, hosted])
            .kill_on_drop(true)
            .status();
        assert!(stranger.await.unwrap().success());
        // Home opens the provider's connections itself. One of its own is
        // heard, and what no provider would send is refused.
        let mut own = tokio::net::UnixStream::connect(hosted).await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut own, b"GET / HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut answer = String::new();
        let read = tokio::io::AsyncReadExt::read_to_string(&mut own, &mut answer);
        tokio::time::timeout(Duration::from_secs(3), read)
            .await
            .unwrap()
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 403 Forbidden"), "{answer}");
        registry.unregister_sub_provider("model").await.unwrap();
        assert!(!Path::new(hosted).exists());
        registry
            .set_local_model_sockets(Default::default(), vec![])
            .await;
        registry
            .apply_local_model_sockets(&mut config)
            .await
            .unwrap();
        assert!(config.extra.get("runtime_hosted_socket").is_none());
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            serde_json::json!({"data_root": data_dir, "registered_route": registration, "kernel_status": kernel_status})
        );
    }

    /// The localhost binary this row starts.
    ///
    /// A set `CARGO_BIN_EXE_localhost_provider` that names a file is that
    /// binary. Otherwise the file is
    /// `target/fence-localhost-provider/debug/localhost-provider`, which
    /// `just prepare-providers` builds. A missing file panics and names that
    /// command. This function does not run Cargo.
    fn prepared_localhost_provider() -> PathBuf {
        let env_key = "CARGO_BIN_EXE_localhost_provider";
        if let Some(value) = std::env::var_os(env_key) {
            let path = PathBuf::from(value);
            if path.is_file() {
                return path;
            }
            panic!("{env_key} is set but {} is not a file", path.display());
        }
        let repo =
            std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."))
                .expect("repo root");
        let binary = repo.join("target/fence-localhost-provider/debug/localhost-provider");
        if !binary.is_file() {
            panic!(
                "localhost-provider is not at {}. Run `just prepare-providers` before these tests. That command builds the helper binaries; the tests do not download crates.",
                binary.display()
            );
        }
        binary
    }

    /// Read and append a plain `localhost://Users` file at the localhost
    /// provider, and refuse a file past the hard limit before its body is
    /// read. The provider proxy no longer reaches a user area for any session,
    /// the owner's shell included (upstream v2.0.2: the plain localhost route
    /// has no principal-root protection), so the same Users requests are first
    /// shown refused there before dispatch, and the provider is then asked the
    /// way the in-Runtime bridge asks it: the rooted path, through the registry.
    #[tokio::test]
    async fn a_plain_users_file_is_read_and_appended_by_the_provider_and_refused_at_the_proxy() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        use axum::extract::{Path, State};
        use axum::http::HeaderMap;
        use axum::{Extension, Json};
        use elastos_runtime::session::{Session, SessionType};
        use sha2::Digest as _;

        let binary = prepared_localhost_provider();
        let root = Arc::new(TempDir::new().unwrap());
        fs::create_dir_all(root.path().join("Users")).unwrap();
        let plain = b"hello-plain";
        let note = root.path().join("Users/plain.txt");
        fs::write(&note, plain).unwrap();
        let huge = root.path().join("Users/huge.bin");
        fs::write(&huge, b"not-loaded").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&huge)
            .unwrap()
            .set_len(localhost_provider::SEALED_READ_HARD_LIMIT + 1)
            .unwrap();
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(&binary).unwrap()))
        );
        let checked = provider::CheckedExecutable::pinned(&binary, &checksum)
            .unwrap()
            .with_home_data_dir(root.path());
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
            "../../../capsules/localhost-provider/capsule.json"
        ))
        .expect("localhost capsule manifest");
        let authority = manifest.authority.expect("localhost authority");
        elastos_common::localhost::ensure_file_backed_roots(root.path())
            .expect("localhost file roots");
        let key = (0u8..32).collect::<Vec<_>>();
        let confined =
            crate::test_support::on_provider_runtime(provider::ProviderBridge::spawn_path_allow(
                "localhost-provider",
                &authority,
                &checked,
                root.path(),
                provider::BridgeProviderConfig {
                    base_path: root.path().to_string_lossy().to_string(),
                    allowed_paths: vec!["*".to_string()],
                    read_only: false,
                    encryption_key: hex::encode(&key),
                    extra: serde_json::json!({ "file_key": true }),
                },
            ))
            .await
            .unwrap_or_else(|error| panic!("localhost-provider did not start: {error}"));
        let bridge = confined.bridge().clone();
        let settling = bridge.clone();
        let temp_hold = root.clone();
        _heavy.keep_until_released(temp_hold);
        _heavy.on_release(async move {
            settling.shutdown().await.expect("test provider cleanup");
        });
        let registry = Arc::new(provider::ProviderRegistry::new());
        claims::replace_builtin(
            &registry,
            "test",
            Arc::new(provider::CapsuleProvider::new(Arc::clone(&bridge))),
        )
        .await
        .expect("test provider claim");
        let state = elastos_server::api::handlers::provider::ProviderProxyState {
            registry: Arc::clone(&registry),
            capability_manager: None,
            data_dir: root.path().to_path_buf(),
        };
        for (op, body) in [
            ("read", serde_json::json!({"path": "Users/plain.txt"})),
            (
                "write",
                serde_json::json!({
                    "path": "Users/plain.txt",
                    "append": true,
                    "content": b"-more".to_vec(),
                }),
            ),
            ("read", serde_json::json!({"path": "Users/huge.bin"})),
        ] {
            let (code, message) =
                provider_proxy_refusal(state.clone(), op.to_string(), body.to_string()).await;
            assert_eq!(code, axum::http::StatusCode::FORBIDDEN, "{op}: {message}");
            assert_eq!(
                message, "Capsules cannot access a localhost user area root",
                "{op}"
            );
        }
        assert_eq!(
            fs::read(&note).unwrap(),
            plain,
            "the proxy refused before dispatch"
        );
        // The provider's own answer, with the proxy's mapping of a provider
        // error into an error answer.
        let ask = |op: &str, mut body: serde_json::Value| {
            let registry = Arc::clone(&registry);
            body["op"] = serde_json::Value::String(op.to_string());
            async move {
                registry
                    .send_raw("localhost", &body)
                    .await
                    .unwrap_or_else(|error| {
                        serde_json::json!({
                            "status": "error",
                            "code": "provider_error",
                            "message": error.to_string(),
                        })
                    })
            }
        };
        let read = ask(
            "read",
            serde_json::json!({"path": "localhost://Users/plain.txt"}),
        )
        .await;
        assert_eq!(read["status"], "ok", "{read}");
        assert_eq!(read["data"]["content"], serde_json::json!(plain.to_vec()));
        assert_eq!(fs::read(&note).unwrap(), plain);
        let appended = ask(
            "write",
            serde_json::json!({
                "path": "localhost://Users/plain.txt",
                "append": true,
                "content": b"-more".to_vec(),
            }),
        )
        .await;
        assert_eq!(appended["status"], "ok", "{appended}");
        let again = ask(
            "read",
            serde_json::json!({"path": "localhost://Users/plain.txt"}),
        )
        .await;
        assert_eq!(again["status"], "ok", "{again}");
        assert_eq!(
            again["data"]["content"],
            serde_json::json!(b"hello-plain-more".to_vec())
        );
        // A new file and one in place of it, whole each time.
        for text in [b"first".to_vec(), b"second".to_vec()] {
            let path = "localhost://Local/whole.txt";
            let write = serde_json::json!({"path": path, "append": false, "content": text});
            let saved = ask("write", write).await;
            assert_eq!(saved["status"], "ok", "{saved}");
            let read = ask("read", serde_json::json!({"path": path})).await;
            assert_eq!(read["data"]["content"], serde_json::json!(text), "{read}");
        }
        let refused = ask(
            "read",
            serde_json::json!({"path": "localhost://Users/huge.bin"}),
        )
        .await;
        let message = refused["message"].as_str().unwrap_or("");
        assert!(
            message.contains("is larger than this process can read. Move it out of the folder."),
            "{refused}"
        );
        bridge
            .shutdown()
            .await
            .expect("localhost-provider shutdown");

        async fn provider_proxy_refusal(
            state: elastos_server::api::handlers::provider::ProviderProxyState,
            op: String,
            body: String,
        ) -> (axum::http::StatusCode, String) {
            match elastos_server::api::handlers::provider::provider_proxy(
                State(state),
                Extension(Session::new(SessionType::Shell, None)),
                Path(("localhost".to_string(), op)),
                HeaderMap::new(),
                body,
            )
            .await
            {
                Ok(Json(value)) => panic!("the proxy dispatched a user area request: {value}"),
                Err(refusal) => refusal,
            }
        }
    }

    /// All five roots absent, a mismatched marker, and identity mode 0500.
    /// Startup reports the refusal and leaves ElastOS absent.
    #[test]
    fn refused_prepare_leaves_elastos_absent_on_startup() {
        let _heavy = crate::test_support::enter_heavy_test_blocking();
        use sha2::Digest as _;
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().unwrap();
        let scratch = TempDir::new().unwrap();
        fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let home = scratch.path().join("home");
        let xdg = scratch.path().join("xdg");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&xdg).unwrap();
        for directory in [&home, &xdg] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let data = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/elastos")
        } else {
            xdg.join("elastos")
        };
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        if cfg!(target_os = "macos") {
            for part in ["Library", "Library/Application Support"] {
                fs::set_permissions(home.join(part), fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        let device_key = [0x22u8; 32];
        plant_device_key(&data, &device_key);
        fs::set_permissions(
            data.join("identity/device.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        elastos_identity::load_or_create_device_key(&data).unwrap();
        let marker = crate::localhost_file_migration::localhost_marker_record(
            &expected_localhost_file_key(&[0xabu8; 32]),
        );
        fs::write(data.join("identity/localhost-file-key-v1"), &marker).unwrap();
        let bin = data.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let mut external = serde_json::Map::new();
        for (name, provides) in [
            ("localhost-provider", "localhost://*"),
            ("object-provider", "elastos://object/*"),
            ("webspace-provider", "localhost://WebSpaces/*"),
        ] {
            let source = scratch.path().join(format!("{name}.rs"));
            fs::write(
                &source,
                r#"use std::io::{BufRead, Write};
fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        if line.is_err() { break; }
        if writeln!(out, "{{\"status\":\"ok\"}}").is_err() { break; }
        let _ = out.flush();
    }
}
"#,
            )
            .unwrap();
            let probe = bin.join(name);
            let built = Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&probe)
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "{name} probe failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
            let checksum = format!(
                "sha256:{}",
                hex::encode(sha2::Sha256::digest(fs::read(&probe).unwrap()))
            );
            external.insert(
                name.to_string(),
                serde_json::json!({
                    "version": "test",
                    "install_path": format!("bin/{name}"),
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": provides,
                    },
                    "platforms": {elastos_server::setup::detect_platform(): {
                        "checksum": checksum,
                        "source": probe.to_string_lossy(),
                        "strategy": "local-copy",
                    }},
                }),
            );
        }
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": external,
                "capsules": {},
                "profiles": {"home": {"components": ["localhost-provider", "object-provider", "webspace-provider"]}},
            }))
            .unwrap(),
        )
        .unwrap();
        sign_test_home(&data);
        // The publisher release lives under ElastOS. Copy it to the consumed
        // installation pair, then remove that root so startup begins with all
        // five roots absent and the object helper is still admitted.
        let installed_head = elastos_common::localhost::installation_release_head_path(&data);
        let installed_release =
            elastos_common::localhost::installation_release_manifest_path(&data);
        fs::create_dir_all(installed_head.parent().unwrap()).unwrap();
        fs::set_permissions(
            installed_head.parent().unwrap(),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(
            &installed_head,
            fs::read(elastos_common::localhost::publisher_release_head_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &installed_release,
            fs::read(elastos_common::localhost::publisher_release_manifest_path(
                &data,
            ))
            .unwrap(),
        )
        .unwrap();
        for path in [&installed_head, &installed_release] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::remove_dir_all(data.join("ElastOS")).unwrap();
        struct RestoreMode(PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        let identity = data.join("identity");
        let _restore = RestoreMode(identity.clone());
        fs::set_permissions(&identity, fs::Permissions::from_mode(0o500)).unwrap();
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data.join(name)).is_err(),
                "{name} existed before startup"
            );
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--ignored",
                "--nocapture",
                "server_infra::tests::refused_prepare_startup_probe",
            ])
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("TMPDIR", scratch.path())
            .env("RUST_LOG", "elastos=info")
            .env("ELASTOS_FENCE_HOME_ROOT", &data)
            .env_remove("ELASTOS_CAPSULE_BIN_DIR")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let log = format!("{stderr}\n{stdout}");
        assert!(
            output.status.success() && !log.contains("FAILED") && !log.contains("panicked"),
            "startup probe failed ({}): {log}",
            output.status
        );
        let facts: serde_json::Value = serde_json::from_str(
            stdout
                .lines()
                .rev()
                .find(|line| line.starts_with('{'))
                .unwrap_or_else(|| panic!("startup probe reported no facts: {log}")),
        )
        .unwrap();
        assert_eq!(facts["ok"], true, "{facts}");
        assert_eq!(facts["elastos"], false, "{facts}");
        let sentence = facts["refusal"].as_str().unwrap_or("");
        assert!(sentence.contains("could not be written"), "{sentence}");
        assert!(sentence.contains("localhost-file-key.lock"), "{sentence}");
        assert!(
            log.contains("Local apps are off."),
            "startup did not report the refusal: {log}"
        );
        assert!(
            log.contains(
                "object-provider stays stopped while a refused prepare left ElastOS unmade"
            ),
            "object-provider was not skipped: {log}"
        );
        assert!(
            log.contains(
                "webspace-provider stays stopped while a refused prepare left ElastOS unmade"
            ),
            "webspace-provider was not skipped: {log}"
        );
        assert!(
            log.contains(
                "published CID reconcile stays stopped while a refused prepare left ElastOS unmade"
            ),
            "published CID reconcile was not skipped: {log}"
        );
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data.join(name)).is_err(),
                "{name} was created"
            );
        }
    }

    #[tokio::test]
    #[ignore = "child half of refused_prepare_leaves_elastos_absent_on_startup; the parent runs it"]
    async fn refused_prepare_startup_probe() {
        elastos_server::tls_provider::install_process_provider().unwrap();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .try_init()
            .expect("tracing subscriber");
        let data_dir = crate::sources::default_data_dir();
        let expected = PathBuf::from(
            std::env::var_os("ELASTOS_FENCE_HOME_ROOT").expect("ELASTOS_FENCE_HOME_ROOT"),
        );
        assert_eq!(data_dir, expected);
        assert!(
            elastos_server::binaries::AdmittedProvider::admit(&data_dir, "object-provider")
                .expect("object admission")
                .is_some(),
            "object-provider was not admitted, so a missing skip would not create ElastOS"
        );
        assert!(
            elastos_server::binaries::resolve_verified_native_provider_binary("webspace-provider")
                .expect("WebSpace binary verification")
                .is_some(),
            "The startup guard test requires a verified WebSpace binary"
        );
        let mut infrastructure =
            setup_server_infrastructure_impl(true, elastos_server::ipfs::IpfsHostRole::User, None)
                .await
                .unwrap_or_else(|error| panic!("Home did not start: {error:#}"));
        let started = std::time::Instant::now();
        let sentence = loop {
            match elastos_server::local_apps::local_apps_refusal(&data_dir) {
                Some(text) if text != elastos_server::local_apps::LOCAL_APPS_CHECKING => {
                    break text
                }
                _ => {
                    assert!(
                        started.elapsed() < std::time::Duration::from_secs(30),
                        "the refusal did not settle"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        };
        let elastos = std::fs::symlink_metadata(data_dir.join("ElastOS")).is_ok();
        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
            assert!(
                std::fs::symlink_metadata(data_dir.join(name)).is_err(),
                "{name} was created"
            );
        }
        if let Some(carrier) = infrastructure.carrier_service.as_mut() {
            carrier.shutdown().await.unwrap();
        }
        drop(infrastructure);
        println!(
            "{}",
            elastos_server::local_apps::local_apps_health_line(&sentence)
        );
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "elastos": elastos,
                "refusal": sentence,
            })
        );
    }

    /// Answers `ensure_started` with a canned envelope and records every op it
    /// was asked for, so a test can pin both the request and the reading of
    /// the reply.
    struct EnsureStartedProvider {
        response: serde_json::Value,
        ops: std::sync::Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl provider::Provider for EnsureStartedProvider {
        async fn handle(
            &self,
            _request: provider::ResourceRequest,
        ) -> Result<provider::ResourceResponse, provider::ProviderError> {
            Err(provider::ProviderError::Provider(
                "this double serves raw operations only".into(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            Vec::new()
        }

        fn name(&self) -> &'static str {
            "ensure-started-test-provider"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, provider::ProviderError> {
            let op = request
                .get("op")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            self.ops.lock().unwrap().push(op);
            Ok(self.response.clone())
        }
    }

    async fn ensure_started_against(response: serde_json::Value) -> (Option<String>, Vec<String>) {
        let ops = std::sync::Arc::new(Mutex::new(Vec::new()));
        let registry = std::sync::Arc::new(provider::ProviderRegistry::new());
        registry
            .register_sub_provider(
                "ipfs",
                std::sync::Arc::new(EnsureStartedProvider {
                    response,
                    ops: std::sync::Arc::clone(&ops),
                }),
            )
            .await
            .unwrap();
        let peer_id = ensure_ipfs_started(&registry).await;
        let seen = ops.lock().unwrap().clone();
        (peer_id, seen)
    }

    #[tokio::test]
    async fn eager_start_asks_the_ipfs_plane_for_ensure_started_and_reads_the_peer_id() {
        let (peer_id, ops) = ensure_started_against(serde_json::json!({
            "status": "ok",
            "data": { "peer_id": "12D3KooWTestPeerIdentity", "swarm_addrs": [] }
        }))
        .await;
        assert_eq!(ops, vec!["ensure_started".to_string()]);
        assert_eq!(peer_id.as_deref(), Some("12D3KooWTestPeerIdentity"));
    }

    #[tokio::test]
    async fn eager_start_reports_no_identity_when_the_plane_refuses() {
        // Non-fatal by contract: the gateway keeps serving, and the caller
        // learns only that there is no warm daemon to speak of.
        let (peer_id, ops) = ensure_started_against(serde_json::json!({
            "status": "error",
            "code": "kubo_unavailable",
            "message": "no kubo binary"
        }))
        .await;
        assert_eq!(ops, vec!["ensure_started".to_string()]);
        assert_eq!(peer_id, None);
    }

    #[tokio::test]
    async fn eager_start_treats_a_missing_peer_id_as_no_identity() {
        // `ensure_started` never reports success without an identity, so this
        // is protocol drift. It must not read as a started daemon.
        let (peer_id, _) = ensure_started_against(serde_json::json!({
            "status": "ok",
            "data": { "swarm_addrs": [] }
        }))
        .await;
        assert_eq!(peer_id, None);

        let (peer_id, _) = ensure_started_against(serde_json::json!({
            "status": "ok",
            "data": { "peer_id": "" }
        }))
        .await;
        assert_eq!(peer_id, None, "an empty peer id is not an identity");
    }
}

// The signed fixtures in server_infra::tests are shared with publish.rs.
// Scope the probe separately so it can use the private test module header
// that main.rs requires when checking production restart marker uses.
#[cfg(all(test, unix))]
macro_rules! test_fixture {
    ($name:ident, $helper:ident, $module:item) => {
        mod $name {
            $module
            pub(super) use tests::$helper;
        }
    };
}

#[cfg(all(test, unix))]
test_fixture! { grant_free_home, run_probe,
#[cfg(test)]
mod tests {
    use super::super::tests::ENV_LOCK;
    use std::path::Path;
    use tempfile::TempDir;

    pub(in super::super) fn run_probe(
        scratch: &TempDir,
        home: &Path,
        xdg: &Path,
        data: &Path,
    ) -> (String, String) {
        let _guard = ENV_LOCK.lock().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--nocapture",
                "server_infra::tests::grant_free_home_approved_provider_runtime_probe",
            ])
            .env("HOME", home)
            .env("XDG_DATA_HOME", xdg)
            .env("XDG_CONFIG_HOME", scratch.path().join("config"))
            .env("XDG_STATE_HOME", scratch.path().join("state"))
            .env("XDG_CACHE_HOME", scratch.path().join("cache"))
            .env("TMPDIR", scratch.path())
            .env("RUST_LOG", "elastos=warn")
            .env("ELASTOS_FENCE_HOME_ROOT", data)
            .env("ELASTOS_GRANT_FREE_RUNTIME_PROBE", "1")
            .env_remove("ELASTOS_CAPSULE_BIN_DIR")
            .env_remove("ELASTOS_UPDATE_RESTART")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let log = format!("{stderr}\n{stdout}");
        assert!(
            output.status.success() && !log.contains("FAILED") && !log.contains("panicked"),
            "home probe failed ({}): {log}",
            output.status
        );
        (stdout, log)
    }
}
}

#[cfg(all(test, unix))]
mod checked_bytes_swap_tests {
    use super::*;

    #[tokio::test]
    async fn swapped_program_refuses_before_spawn() {
        crate::test_support::assert_prepared_spawn(
            include_str!("server_infra.rs"),
            "spawn_browser_local_exit",
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("program");
        let marker = temp.path().join("started");
        crate::test_support::write_from_child(&path, b"#!/bin/sh\nexit 0\n", 0o700);
        let checked =
            crate::test_support::fixture_executable(&path).with_home_data_dir(temp.path());
        // Replace the directory entry after admission, before the production spawn.
        let replacement = temp.path().join("replacement");
        crate::test_support::write_from_child(
            &replacement,
            format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
            0o700,
        );
        std::fs::rename(replacement, &path).unwrap();
        let run = temp.path().join("run");
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        let relay = run.join("relay.sock");
        drop(std::os::unix::net::UnixListener::bind(&relay).unwrap());
        let config = serde_json::json!({"relay_ipc_path":relay,"replace_existing_socket":true});
        let error = spawn_browser_local_exit(&checked, &config, temp.path()).unwrap_err();
        assert!(
            relay.exists(),
            "a rejected executable must leave the socket alone"
        );
        let expected = if cfg!(all(
            not(elastos_unsupported_os_check),
            any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )
        )) {
            "provider executable differs from verified release checksum"
        } else {
            "helper start refused: this operating system has no confinement, so the helper binary does not start"
        };
        assert_eq!(
            error.to_string(),
            format!("browser-local-exit start refused: {expected}")
        );
        assert!(!marker.exists(), "replaced executable started");
    }
}

#[cfg(all(
    test,
    unix,
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod browser_local_exit_confine_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn generated_local_exit_directories_are_private_and_refuse_substitution() {
        use std::os::unix::fs::{symlink, MetadataExt};
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let platform = elastos_server::setup::detect_platform();
        for role in ["exit-relay", "wc-relay"] {
            let relay = elastos_server::setup::runtime_socket_path(data, &platform, role);
            let dir = relay.parent().unwrap();
            prepare_local_exit_directory(data, &relay).unwrap();
            prepare_local_exit_directory(data, &relay).unwrap();
            let meta = fs::symlink_metadata(dir).unwrap();
            assert!(meta.is_dir());
            assert_eq!(meta.mode() & 0o777, 0o700);
            assert_eq!(meta.uid(), unsafe { libc::geteuid() });
            let refuse = || {
                assert_eq!(prepare_local_exit_directory(data, &relay).unwrap_err().to_string(),
                "local Exit needs a private relay directory owned by the current user with mode 0700")
            };
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
            refuse();
            assert_eq!(fs::metadata(dir).unwrap().mode() & 0o777, 0o755);
            fs::remove_dir(dir).unwrap();
            symlink(data, dir).unwrap();
            refuse();
            fs::remove_file(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn confined_helper_wait_preserves_natural_exit() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().canonicalize().unwrap();
        let run = data.join("run");
        fs::create_dir(&run).unwrap();
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
        let checked = compile_local_exit_probe(&data);
        let config = serde_json::json!({"natural_exit": true});
        let mut child =
            confined_browser_local_exit(&checked, &config, &run.join("relay.sock")).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(child.wait().unwrap().code(), Some(23));
    }

    // The base returns a separate executable guard. The confined child owns it.
    // Keep the same test runnable on both signatures, with both guards held until reap.
    trait ProbeStart<C, Guard> {
        fn launch(
            self,
            exe: &provider::CheckedExecutable,
            config: &serde_json::Value,
            data: &Path,
        ) -> anyhow::Result<(C, Guard)>;
    }

    impl<F, C> ProbeStart<C, provider::PreparedExecutable> for F
    where
        F: FnOnce(
            &provider::CheckedExecutable,
            &serde_json::Value,
        ) -> anyhow::Result<(C, provider::PreparedExecutable)>,
    {
        fn launch(
            self,
            exe: &provider::CheckedExecutable,
            config: &serde_json::Value,
            _: &Path,
        ) -> anyhow::Result<(C, provider::PreparedExecutable)> {
            self(exe, config)
        }
    }

    impl<F, C> ProbeStart<C, ()> for F
    where
        F: FnOnce(&provider::CheckedExecutable, &serde_json::Value, &Path) -> anyhow::Result<C>,
    {
        fn launch(
            self,
            exe: &provider::CheckedExecutable,
            config: &serde_json::Value,
            data: &Path,
        ) -> anyhow::Result<(C, ())> {
            self(exe, config, data).map(|child| (child, ()))
        }
    }

    fn compile_local_exit_probe(data: &Path) -> provider::CheckedExecutable {
        let source = data.join("probe.c");
        let probe = data.join("probe");
        std::fs::write(
            &source,
            r#"
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
int main(void) {
    const char *cfg = getenv("ELASTOS_BROWSER_LOCAL_EXIT_CONFIG");
    if (!cfg) return 2;
    if (strstr(cfg, "\"natural_exit\":true")) {
        usleep(250000);
        return 23;
    }
    const char *cursor = strstr(cfg, "\"relay_ipc_path\":\"");
    if (!cursor) return 3;
    cursor += 18;
    char relay[400];
    size_t length = 0;
    while (cursor[length] && cursor[length] != '"' && length + 1 < sizeof relay) {
        relay[length] = cursor[length];
        length++;
    }
    relay[length] = 0;
    char root[400];
    snprintf(root, sizeof root, "%s", relay);
    char *slash = strrchr(root, '/');
    if (!slash) return 4;
    *slash = 0;
    slash = strrchr(root, '/');
    if (!slash) return 5;
    *slash = 0;
    char path[500];
    snprintf(path, sizeof path, "%s/identity/device.key", root);
    if (open(path, O_RDONLY) >= 0) {
        snprintf(path, sizeof path, "%s/run/key-readable", root);
        if (open(path, O_CREAT | O_WRONLY, 0600) < 0) return 12;
        return 9;
    }
    if (errno != EACCES && errno != EPERM) return 10;
    unlink(relay);
    int sock = socket(AF_UNIX, SOCK_STREAM, 0);
    if (sock < 0) return 6;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, relay, sizeof addr.sun_path - 1);
    if (bind(sock, (struct sockaddr *)&addr, sizeof addr) != 0) return 7;
    if (listen(sock, 4) != 0) return 8;
    char byte;
    return read(STDIN_FILENO, &byte, 1) == 0 ? 0 : 11;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::test_support::fixture_executable(&probe)
    }

    /// The probe can bind only after the key read fails with a permission error.
    #[tokio::test]
    async fn browser_local_exit_denies_device_key_while_relay_ready() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let data = temp.path().canonicalize().unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = data.join("identity");
        let run = data.join("run");
        std::fs::create_dir_all(&identity).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        std::fs::set_permissions(&identity, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(identity.join("device.key"), b"canary-secret").unwrap();
        fs::set_permissions(
            identity.join("device.key"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let checked = compile_local_exit_probe(&data);
        let exercise = |relay: &Path| {
            assert!(
                relay.as_os_str().len() < 104,
                "relay path is too long for a Unix socket: {}",
                relay.display()
            );
            let config = serde_json::json!({
                "relay_ipc_path": relay,
                "replace_existing_socket": true,
                "allowed_hosts": ["*"],
            });
            let started = spawn_browser_local_exit.launch(&checked, &config, &data);
            assert!(
                !run.join("key-readable").exists(),
                "helper read the device key"
            );
            let (mut child, _guard) =
                started.expect("helper must deny the key before it can replace the stale relay");
            assert!(
                browser_local_exit_socket_ready(relay).unwrap(),
                "relay socket must become ready"
            );
            child.kill().unwrap();
            child.wait().unwrap();
        };
        exercise(&run.join("fresh.sock"));
        let relay = run.join("relay.sock");
        drop(std::os::unix::net::UnixListener::bind(&relay).unwrap());
        exercise(&relay);
    }

    /// The helper `just prepare-providers` built, in its box: it opens a
    /// connection for this Home, and its socket is private to the account.
    #[tokio::test]
    async fn the_real_local_exit_answers_its_home_from_its_box() {
        use std::io::{Read as _, Write as _};
        let built = std::env::var_os("CARGO_BIN_EXE_browser_local_exit").map_or_else(
            || {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../target/provider-fence-tests/debug/browser-local-exit")
            },
            PathBuf::from,
        );
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let data = temp.path().canonicalize().unwrap();
        let run = data.join("run");
        fs::create_dir(&run).unwrap();
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
        let program = data.join("browser-local-exit");
        let copied = fs::copy(&built, &program);
        copied.unwrap_or_else(|error| {
            panic!(
                "{}: {error}. Run `just prepare-providers`.",
                built.display()
            )
        });
        let checked = crate::test_support::fixture_executable(&program);

        let site = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = site.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for visit in site.incoming() {
                visit.unwrap().write_all(b"reached").unwrap();
            }
        });
        let relay = run.join("relay.sock");
        let config = serde_json::json!({
            "schema": "elastos.browser.local-exit.config/v1",
            "relay_ipc_path": relay,
            "allowed_hosts": ["127.0.0.1"],
            "allowed_schemes": ["tcp"],
            "allowed_ports": [port],
            "allow_private_targets": true,
            "replace_existing_socket": true,
        });
        let mut child = spawn_browser_local_exit(&checked, &config, &data).unwrap();
        let mode = fs::metadata(&relay).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let mut stream = std::os::unix::net::UnixStream::connect(&relay).unwrap();
        let limit = Some(Duration::from_secs(10));
        stream.set_read_timeout(limit).unwrap();
        let open = serde_json::json!({
            "schema": "elastos.exit.relay-open/v1",
            "stream_id": "stream:one",
            "target": format!("tcp://127.0.0.1:{port}"),
        });
        writeln!(stream, "{open}").unwrap();
        let mut answer = [0; 7];
        let read = stream.read_exact(&mut answer);
        assert_eq!((read.ok(), &answer), (Some(()), b"reached"));
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
