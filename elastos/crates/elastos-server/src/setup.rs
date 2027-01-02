//! `elastos setup` — Default component provisioning
//!
//! Downloads and installs external components into `~/.local/share/elastos/`.
//! Assistant acquires its signed engine on demand; model directories use the
//! bounded preparation path, not this archive installer.

use crate::api::capsule_inventory::MAX_MODEL_CATALOG_BYTES;
pub mod walletconnect;
use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
#[cfg(unix)]
use std::io::Write as _;
use std::path::{Path, PathBuf};
#[cfg(all(test, unix))]
use std::process::Command;

mod browser_config;
#[cfg(unix)]
mod catalogue_release_cache;
#[cfg(windows)]
#[path = "setup/catalogue_release_cache_windows.rs"]
mod catalogue_release_cache;
pub(crate) use browser_config::host_setup_message;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use browser_config::linux_host_setup_message_with_kvm;
pub(crate) use browser_config::repair_browser_host_components_for_open;
pub(crate) use browser_config::upgrade_local_exit_paths_for_platform;
pub use browser_config::{
    browser_available, runtime_socket_path, upgrade_local_exit_paths, upgrade_vm_control_paths,
    ToolsRead as BrowserToolsRead,
};
pub(crate) use browser_config::{
    names_own_engine as names_own_browser_engine,
    own_engine_selected as own_browser_engine_selected, BrowserToolRefused,
    START_HOME_AGAIN as BROWSER_NEEDS_A_START,
};
#[cfg(unix)]
pub(crate) use catalogue_release_cache::catalogue_release_signers;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use catalogue_release_cache::verification_count as catalogue_release_verification_count;
#[cfg(not(unix))]
pub(crate) use installed_release_signers as catalogue_release_signers;
#[cfg(unix)]
mod browser_linux;
#[cfg(windows)]
#[path = "setup/browser_linux_windows.rs"]
mod browser_linux;
#[cfg(unix)]
mod browser_tools;
#[cfg(all(test, unix))]
pub(crate) use browser_config::tests::unpack_tool as unpack_browser_tool;
#[cfg(all(test, unix))]
pub(crate) use browser_linux::KVM_MESSAGE as BROWSER_KVM_MESSAGE;
#[cfg(all(test, unix))]
pub(crate) use browser_linux::SETUP_MESSAGE as BROWSER_SETUP_MESSAGE;
#[cfg(all(test, unix))]
pub(crate) use browser_tools::times_read as browser_file_times_read;
#[cfg(unix)]
mod browser_vm_image;
#[cfg(windows)]
#[path = "setup/browser_vm_image_windows.rs"]
mod browser_vm_image;
#[cfg(all(test, unix))]
pub(crate) use browser_vm_image::fixture::install_signed_browser_vm_image_fixture;
#[cfg(all(
    unix,
    feature = "browser-vm-joined-launch",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(crate) use browser_vm_image::fixture::{
    discard_process_admission_cache, install_signed_browser_vm_image_files,
};
#[cfg(all(test, windows))]
pub(crate) use browser_vm_image::install_signed_browser_vm_image_fixture;
pub(crate) use browser_vm_image::{excluded_from_update, BrowserVmImageInvalid};
#[cfg(unix)]
pub mod verified_executable;
#[cfg(windows)]
#[path = "setup/verified_executable_windows.rs"]
pub mod verified_executable;
pub(crate) use browser_vm_image::start_background_verification as start_browser_image_verification;
pub(crate) use browser_vm_image::verified_launch_image;

/// Every Browser host program a local Engine starts is this Home's signed
/// release copy. Returns the Engine selection that was checked. What `read` holds
/// already is not read again.
pub fn admit_browser_host_programs(
    data: &Path,
    platform: &str,
    read: &BrowserToolsRead,
) -> anyhow::Result<Option<serde_json::Value>> {
    #[cfg(unix)]
    return browser_config::admit_host_programs(data, platform, read);
    #[cfg(not(unix))]
    {
        let _ = (data, platform, read);
        anyhow::bail!(say!("cli.browser_host_programs_are_unavailable_on_this"))
    }
}

/// The same check for a running Home, before it asks its Engine anything that
/// makes the host programs run. The Engine keeps the selection it was started
/// with, so a selection that is gone or empty by now refuses it: there is
/// nothing left to hold it to.
pub(crate) async fn admit_browser_host_use(
    data: &Path,
    read: &BrowserToolsRead,
) -> anyhow::Result<()> {
    let (data, read) = (data.to_path_buf(), read.clone());
    let admitted = tokio::task::spawn_blocking(move || {
        let selection = admit_browser_host_programs(&data, &detect_platform(), &read)?;
        let named = selection
            .as_ref()
            .and_then(|selection| selection["adapters"].as_array())
            .is_some_and(|adapters| !adapters.is_empty());
        anyhow::ensure!(
            named || installed_release_source(&data)?.is_none(),
            "this Home selects no Browser Engine"
        );
        Ok(())
    })
    .await?;
    if let Err(error) = &admitted {
        tracing::warn!("Browser Engine refused: {error:#}");
    }
    admitted
}
pub(crate) type VerifiedBrowserImage = (
    elastos_common::browser_vm_seed::BrowserVmSeedIdentity,
    [String; 2],
);
#[cfg(unix)]
pub(crate) mod local_model_engine_receipt;
#[cfg(windows)]
#[path = "setup/local_model_engine_receipt_windows.rs"]
pub(crate) mod local_model_engine_receipt;
#[cfg(unix)]
mod one_check;
mod replacement;
#[cfg(all(test, unix))]
pub(crate) use replacement::copy_dir_recursive;
pub(crate) use replacement::{atomic_copy_dir, remove_tree};
use replacement::{
    refuse_reserved_install_targets, remove_replacement_leftovers, REPLACEMENT_SUFFIX,
};
#[cfg(unix)]
use replacement::{
    remove_path, replace_directory, replacement_leftovers, stage_local_model_engine,
};
#[cfg(unix)]
pub(crate) use replacement::{remove_replacement_leftover, replacement_scratch};
mod progress;
use progress::components_summary;
#[cfg(all(test, unix))]
pub(crate) mod release_closure_tests;
mod release_lists;
#[cfg(not(all(test, unix)))]
use crate::carrier as setup_transport;
#[cfg(all(test, unix))]
use release_closure_tests::transport as setup_transport;

const DEFAULT_SETUP_PROFILE: &str = "home";
const CACHED_CID_FILE: &str = ".elastos-cid";
pub(crate) const CACHED_ARTIFACT_SHA_FILE: &str = ".elastos-artifact-sha256";
/// sha256 of a single-file archive component's executable, bound at extraction.
const CACHED_EXECUTABLE_SHA_FILE: &str = ".elastos-executable-sha256";
const PROVIDER_ICON_SIZES: [u16; 4] = [32, 64, 128, 256];

#[cfg(windows)]
fn windows_unsupported(operation: &'static str) -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!("{operation} is unsupported on Windows"),
    )
    .into()
}

// ── Manifest types ──────────────────────────────────────────────────

#[derive(Deserialize, Serialize, Clone)]
pub struct ComponentsManifest {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    /// Setup-materialized artifacts: external tools, provider binaries, and
    /// first-party app bundles installed into the runtime data directory.
    #[serde(deserialize_with = "release_names")]
    pub external: HashMap<String, Component>,

    /// Capsule registry (CID-based entries). Defaults empty when a manifest has no capsules.
    /// Consumed by supervisor in M2+ (ensure_capsule, launch_capsule).
    #[serde(default, deserialize_with = "release_names")]
    pub capsules: HashMap<String, CapsuleEntry>,

    pub profiles: HashMap<String, Profile>,

    /// Operator-pinned signed model catalog. Absence keeps installed inventory
    /// unchanged; catalog entries cannot supply their own trust configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_catalog: Option<ModelCatalogConfig>,

    /// Release-pinned default collaboration network. Absence leaves the
    /// Home's collaboration configuration unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration_network:
        Option<crate::collaboration_release_network::CollaborationNetworkPin>,
}

/// The Home's signed bundle store, `capsules/by-cid`.
pub(crate) const BUNDLE_STORE: &str = "by-cid";
/// The Home's install-CID ledger, `capsules/install-cids.json`.
pub(crate) const INSTALL_CID_LEDGER: &str = "install-cids.json";
/// The Runtime's own binary, `bin/elastos` on a source or live Home.
pub(crate) const RUNTIME_BINARY: &str = "elastos";

/// A name the Runtime itself keeps directly under `capsules/` or `bin/`: the
/// bundle store, the install-CID ledger, the Runtime binary, and every dot
/// name (the install lock, the update journal, the release archive cache, the
/// ledger's lock). A Mac or Windows Home ignores case, so `BY-CID` is the
/// bundle store: the owned names match ASCII case-insensitively.
fn runtime_owned_name(name: &str) -> bool {
    name.starts_with('.')
        || [BUNDLE_STORE, INSTALL_CID_LEDGER, RUNTIME_BINARY]
            .iter()
            .any(|owned| name.eq_ignore_ascii_case(owned))
}

/// One plain lowercase ASCII path part, `[a-z0-9][a-z0-9._-]*`: no
/// separator, NUL, leading dot, capital or other letter a case-insensitive
/// Home could fold onto another name.
fn plain_name(name: &str) -> bool {
    let plain = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    name.as_bytes().first().is_some_and(plain)
        && name
            .bytes()
            .all(|byte| plain(&byte) || matches!(byte, b'.' | b'_' | b'-'))
}

/// A release list's component and capsule names become file and folder names
/// (`bin/<name>`, `capsules/<name>`), so each is one plain name and never a
/// name the Runtime owns. Every parse of a release list refuses another name
/// by name, before any writer joins it.
fn release_names<'de, D, T>(deserializer: D) -> Result<HashMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let names = HashMap::<String, T>::deserialize(deserializer)?;
    if let Some(name) = names
        .keys()
        .find(|name| !plain_name(name) || runtime_owned_name(name))
    {
        return Err(serde::de::Error::custom(format!(
            "release name {name:?} is refused: a name is plain lowercase ASCII the Runtime does not own"
        )));
    }
    Ok(names)
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ModelCatalogConfig {
    pub head_cid: String,
    pub publisher_dids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_use: Option<ModelLocalUseConfig>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ModelLocalUseConfig {
    #[serde(deserialize_with = "deserialize_model_local_use_budget")]
    pub max_cache_bytes: u64,
    #[serde(deserialize_with = "deserialize_model_local_use_budget")]
    pub max_model_memory_bytes: u64,
}

fn deserialize_model_local_use_budget<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u64::deserialize(deserializer)?;
    if value == 0 || value > i64::MAX as u64 {
        return Err(serde::de::Error::custom(
            "model local-use budget is out of range",
        ));
    }
    Ok(value)
}

/// A setup-materialized component.
///
/// Published artifacts use signed release paths over Carrier; every installed
/// platform entry needs one. Local development uses the explicit source-build
/// and local-copy strategies.
#[derive(Deserialize, Serialize, Clone)]
pub struct Component {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_runtime: Option<ProviderRuntime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capsule_metadata: Option<ComponentCapsuleMetadata>,
    pub platforms: HashMap<String, PlatformInfo>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct ComponentCapsuleMetadata {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_path: Option<String>,
    pub platforms: HashMap<String, PlatformInfo>,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderRuntime {
    pub role: ProviderRuntimeRole,
    pub substrate: ProviderRuntimeSubstrate,
    pub runtime_abi: ProviderRuntimeAbi,
    pub execution: ProviderRuntimeExecution,
    pub provides: String,
    #[serde(default)]
    pub runtime_only: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProviderRuntimeRole {
    Provider,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProviderRuntimeSubstrate {
    Native,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub enum ProviderRuntimeAbi {
    #[serde(rename = "elastos.provider-stdio/v1")]
    ProviderStdioV1,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderRuntimeExecution {
    NativeProvider,
}

/// A capsule registry entry (CID-based, resolved via IPFS gateways).
/// Consumed by supervisor in M2+ (ensure_capsule, launch_capsule).
#[derive(Deserialize, Serialize, Clone)]
pub struct CapsuleEntry {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    pub cid: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct PlatformInfo {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    /// Legacy artifact hint; setup never fetches this URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// IPFS CID for content-addressed downloads (used instead of url).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_path: Option<String>,
    /// Executable path inside a directory-valued extracted bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Local filesystem path to copy from (for "local-copy" strategy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Profile {
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub components: Vec<String>,
}

pub fn validate_provider_runtime<'a>(
    name: &str,
    component: &'a Component,
) -> anyhow::Result<&'a ProviderRuntime> {
    let runtime = component.provider_runtime.as_ref().ok_or_else(|| {
        anyhow::anyhow!("component '{}' is missing provider runtime metadata", name)
    })?;
    let provides = runtime.provides.trim();
    if provides.is_empty() {
        anyhow::bail!(
            "component '{}' provider runtime provides must not be empty",
            name
        );
    }
    if provides != runtime.provides {
        anyhow::bail!(
            "component '{}' provider runtime provides must not contain surrounding whitespace",
            name
        );
    }
    if runtime.runtime_only {
        if provides.starts_with('-')
            || provides.ends_with('-')
            || !provides
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            anyhow::bail!(
                "component '{}' Runtime-only provider target is invalid",
                name
            );
        }
    } else if !(provides.starts_with("elastos://") || provides.starts_with("localhost://")) {
        anyhow::bail!(
            "component '{}' provider runtime provides must use elastos:// or localhost://",
            name
        );
    }
    Ok(runtime)
}

// ── Entry point ─────────────────────────────────────────────────────

/// Explicit Linux Browser opt-in; normal setup keeps the image on demand.
pub async fn enable_browser_for_data_dir(data_dir: &Path) -> anyhow::Result<()> {
    browser_linux::enable(data_dir, &detect_platform()).await
}

/// Explicit Linux Browser opt-in; normal setup keeps the image on demand.
pub async fn enable_browser() -> anyhow::Result<()> {
    enable_browser_for_data_dir(&data_dir()?).await
}

pub async fn run(
    profile: Option<String>,
    with: Vec<String>,
    without: Vec<String>,
    list: bool,
    prerequisites_only: bool,
    media_tools_dir: Option<PathBuf>,
) -> anyhow::Result<()> {
    let data_dir = data_dir()?;
    run_with_data_dir(
        data_dir,
        profile,
        with,
        without,
        list,
        prerequisites_only,
        media_tools_dir,
    )
    .await
}

pub async fn run_with_data_dir(
    data_dir: PathBuf,
    profile: Option<String>,
    with: Vec<String>,
    without: Vec<String>,
    list: bool,
    prerequisites_only: bool,
    media_tools_dir: Option<PathBuf>,
) -> anyhow::Result<()> {
    if media_tools_dir.is_some() && !prerequisites_only {
        anyhow::bail!(say!("cli.media_tools_dir_requires_prerequisites_only"));
    }
    let _writer = if list {
        None
    } else {
        crate::install_transaction::acquire_installed_writer(&data_dir)?
    };
    // A setup with no installed release still excludes other writers of its data
    // root while it removes leftovers and replaces support.
    let _fresh = if list || _writer.is_some() {
        None
    } else {
        fs::create_dir_all(&data_dir)?;
        Some(crate::install_transaction::InstallationGuard::acquire(
            &fs::canonicalize(&data_dir)?,
        )?)
    };
    let platform = detect_platform();
    // First, so a slow or blocked connection below never starts in silence.
    tell_error!(
        "cli.elastos_v_env_setup_for_platform",
        env = env!("ELASTOS_VERSION"),
        platform = platform
    );
    let signed_setup = if list {
        None
    } else {
        admit_installed_setup_metadata(&data_dir, _writer.as_ref()).await?
    };
    let (manifest_path, manifest, signed_setup) = match signed_setup {
        Some((manifest, metadata)) => (data_dir.join("components.json"), manifest, Some(metadata)),
        None => {
            let (path, manifest) = load_manifest_with_path()?;
            (path, manifest, None)
        }
    };

    if list {
        list_components(&manifest, &data_dir, &platform);
        return Ok(());
    }
    remove_replacement_leftovers(&data_dir, &manifest, &platform)?;
    #[cfg(unix)]
    if let Some(source) = installed_release_source(&data_dir)? {
        remove_cut_update(&data_dir, Path::new(&source.install_path));
    }

    let selected_profile = profile.as_deref().or({
        if with.is_empty() {
            Some(DEFAULT_SETUP_PROFILE)
        } else {
            None
        }
    });

    if selected_profile == Some(DEFAULT_SETUP_PROFILE) {
        tell!("cli.installing_home");
        println!();
    }

    let mut components = resolve_components(&manifest, selected_profile, &with, &without)?;
    if signed_setup.is_some() && selected_profile.is_some() {
        let beside = stale_beside_profile(&manifest, &data_dir, &platform, &components);
        components.extend(beside.into_iter().filter(|name| !without.contains(name)));
    }
    skip_unsupported_local_engine(&mut components, || verify_arm64_model_host(&platform))?;

    if components.iter().any(|name| name == browser_vm_image::NAME) {
        browser_vm_image::component_info(&manifest, &platform)?;
    }
    // Every selected destination is checked before setup's first write.
    // Capsule metadata is a second destination of the same component.
    for name in &components {
        let component = &manifest.external[name];
        if let Some(path) =
            resolve_install_path(component, resolve_platform_info(component, &platform))
        {
            refuse_unsafe_install_path(name, path)?;
        }
        capsule_metadata_target(name, component, &platform)?;
    }

    if components.is_empty() {
        tell!("cli.no_components_selected");
        tell!("cli.use_with_to_add_components_or_list_to_see");
        return Ok(());
    }

    if let Some(metadata) = &signed_setup {
        metadata.install(&data_dir, &manifest)?;
    }

    // A Home without a signed release installs from its local manifest.
    let unsigned;
    let admission = match &signed_setup {
        Some(metadata) => &metadata.admission,
        None => {
            unsigned = crate::capsule_record::Admission::unsigned_home(&data_dir, &manifest)?;
            &unsigned
        }
    };
    prepare_selected_component_prerequisites(
        &data_dir,
        &manifest,
        &platform,
        &components,
        media_tools_dir.as_deref(),
        admission,
        FirstPartyCarrierContext::Setup,
    )
    .await?;
    if prerequisites_only {
        tell!("cli.selected_component_prerequisites_are_ready");
        return Ok(());
    }

    let (pending_count, pending_bytes) =
        pending_install_summary(&manifest, admission, &data_dir, &components, &platform).await;
    let browser_bytes = browser_config::pending_download_bytes(
        &data_dir,
        &manifest,
        &platform,
        components.iter().any(|name| name == "browser"),
    );
    println!(
        "{}",
        components_summary(
            components.len(),
            pending_count,
            pending_bytes,
            browser_bytes
        )
    );
    println!();

    let mode = progress::OutputMode::detect();
    let name_width = components
        .iter()
        .map(|name| name.chars().count())
        .max()
        .unwrap_or(0)
        .min(progress::NAME_WIDTH_LIMIT);
    let setup_started = std::time::Instant::now();
    let mut installed_count = 0u32;
    let mut skipped_count = 0u32;

    for (index, name) in components.iter().enumerate() {
        let comp = &manifest.external[name];
        let platform_info = resolve_platform_info(comp, &platform);
        let (binary_install_state, metadata_install_state, reinstall) =
            selected_install_states(&manifest, admission, &data_dir, name, &platform).await;
        let line = progress::ComponentProgress::new(
            mode,
            index + 1,
            components.len(),
            name,
            name_width,
            pending_signed_size(
                comp,
                platform_info,
                &binary_install_state,
                metadata_install_state.as_ref(),
                &platform,
            ),
        );
        match effective_component_install_state_for_name(
            &manifest,
            &data_dir,
            name,
            comp,
            platform_info,
            &platform,
        ) {
            InstallState::Installed if !reinstall => {
                if let Some(platform_info) = platform_info {
                    if let Err(error) =
                        ensure_bundle_executable_link(&data_dir, name, platform_info)
                    {
                        line.failed();
                        return Err(error);
                    }
                }
                line.note("already installed");
                skipped_count += 1;
                continue;
            }
            InstallState::Stale(reason) => {
                line.refreshing(&reason);
            }
            InstallState::Missing | InstallState::Installed => {}
        }

        let mut changed = false;
        let platform_info = match platform_info {
            Some(info) => info,
            None => {
                line.note(&format!("skipped: not available for {platform}"));
                skipped_count += 1;
                continue;
            }
        };

        if platform_info.strategy.as_deref() == Some("source-build") {
            let note = platform_info
                .note
                .as_deref()
                .unwrap_or(say!("cli.source_build_required"));
            line.note(&format!("skipped: {note}"));
            skipped_count += 1;
            continue;
        }

        if platform_info.strategy.as_deref() == Some("local-copy")
            && !matches!(binary_install_state, InstallState::Installed)
        {
            let source = match &platform_info.source {
                Some(s) => PathBuf::from(s),
                None => {
                    line.note("skipped: local-copy strategy but no source path");
                    skipped_count += 1;
                    continue;
                }
            };
            if !source.is_file() {
                let note = platform_info
                    .note
                    .as_deref()
                    .unwrap_or(say!("cli.local_source_file_not_found"));
                line.note(&format!(
                    "skipped: {} (expected: {})",
                    note,
                    source.display()
                ));
                skipped_count += 1;
                continue;
            }
            let install_path = match resolve_install_path(comp, Some(platform_info)) {
                Some(p) => p,
                None => {
                    line.note("skipped: no install_path configured");
                    skipped_count += 1;
                    continue;
                }
            };
            let dest = data_dir.join(install_path);
            let copied = atomic_copy_file(&source, &dest).and_then(|()| {
                set_local_copy_permissions(&source, &dest)?;
                write_cache_metadata(&manifest, Some(platform_info), &platform, name, &dest)
            });
            if let Err(error) = copied {
                line.failed();
                return Err(error);
            }
            record_installed_capsule_folder(&data_dir, &dest);
            changed = true;
        } else if !matches!(binary_install_state, InstallState::Installed) {
            let install_path = match resolve_install_path(comp, Some(platform_info)) {
                Some(p) => p,
                None => {
                    line.note("skipped: no install_path configured");
                    skipped_count += 1;
                    continue;
                }
            };
            let dest = data_dir.join(install_path);
            let row = admission.row(name, platform_info)?;
            line.track(async {
                download_component(&data_dir, &row, &dest, FirstPartyCarrierContext::Setup).await?;
                write_cache_metadata(&manifest, Some(platform_info), &platform, name, &dest)
            })
            .await?;
            if comp.capsule_metadata.is_none() {
                record_installed_component_folders(&data_dir, comp, &platform, Some(platform_info));
            } else {
                record_installed_capsule_folder(&data_dir, &dest);
            }
            changed = true;
        }

        if matches!(
            metadata_install_state,
            Some(InstallState::Missing | InstallState::Stale(_))
        ) {
            line.track(ensure_component_capsule_metadata(
                &data_dir,
                name,
                comp,
                &platform,
                admission,
                FirstPartyCarrierContext::Setup,
            ))
            .await?;
            changed = true;
        }

        if changed {
            line.done();
            installed_count += 1;
        } else {
            line.note("already installed");
            skipped_count += 1;
        }
    }

    let stamped = if signed_setup.is_some() {
        // Signed component bytes include fields unknown to this Runtime. Their
        // release descriptor remains authoritative after setup.
        Vec::new()
    } else {
        let stamped = write_installed_manifest(&data_dir, &manifest, &platform)?;
        install_signed_model_catalog(&data_dir, &manifest, &manifest_path)?;
        install_release_collaboration_network(&data_dir, &manifest, &manifest_path)?;
        stamped
    };

    browser_config::prepare_home(
        &data_dir,
        &manifest,
        &platform,
        components.iter().any(|name| name == "browser"),
    )
    .await;

    println!();
    if !stamped.is_empty() {
        tell!(
            "cli.stamped_installed_manifest_checksums_stamped",
            stamped = stamped.join(", ")
        );
    }
    tell!(
        "cli.done_installed_count_installed_skipped_count",
        installed_count = installed_count,
        skipped_count = skipped_count,
        elapsed = progress::format_elapsed(setup_started.elapsed())
    );

    Ok(())
}

/// True when the component loop in `run` skips this component before any
/// effect. Keep in step with that loop's skip branches.
fn skipped_before_install(
    component: &Component,
    platform_info: Option<&PlatformInfo>,
    binary: &InstallState,
) -> bool {
    let Some(info) = platform_info else {
        return true;
    };
    if info.strategy.as_deref() == Some("source-build") {
        return true;
    }
    if matches!(binary, InstallState::Installed) {
        return false;
    }
    let source_ready = if info.strategy.as_deref() == Some("local-copy") {
        info.source
            .as_deref()
            .is_some_and(|source| Path::new(source).is_file())
    } else {
        // A release download that lacks its source stops setup in
        // `download_component`; the loop does not skip it.
        true
    };
    !source_ready || resolve_install_path(component, Some(info)).is_none()
}

/// Signed bytes setup fetches for a component in its current state: the
/// artifact when it is not installed, plus capsule metadata when that is
/// missing or stale. `None` when a fetched artifact has no signed size.
fn pending_signed_size(
    component: &Component,
    platform_info: Option<&PlatformInfo>,
    binary: &InstallState,
    metadata: Option<&InstallState>,
    platform: &str,
) -> Option<u64> {
    let mut sizes = Vec::new();
    if !matches!(binary, InstallState::Installed) {
        sizes.push(platform_info.and_then(|info| info.size));
    }
    if matches!(
        metadata,
        Some(InstallState::Missing | InstallState::Stale(_))
    ) {
        sizes.push(
            component
                .capsule_metadata
                .as_ref()
                .and_then(|metadata| {
                    resolve_component_capsule_metadata_platform_info(metadata, platform)
                })
                .and_then(|info| info.size),
        );
    }
    if sizes.is_empty() {
        return None;
    }
    sizes
        .into_iter()
        .try_fold(0u64, |total, size| Some(total.saturating_add(size?)))
}

// ── Manifest loading ────────────────────────────────────────────────

const COMPONENTS_MANIFEST_ENV: &str = "ELASTOS_COMPONENTS_MANIFEST";

struct SignedSetupMetadata {
    components: Vec<u8>,
    catalog: Option<Vec<u8>>,
    /// The signed components admitted against the release's capsule records.
    admission: crate::capsule_record::Admission,
    network: Option<Vec<u8>>,
}

impl SignedSetupMetadata {
    fn install(&self, data_dir: &Path, manifest: &ComponentsManifest) -> anyhow::Result<()> {
        // Admission of every input precedes the first metadata or component write.
        if let Some(bytes) = &self.catalog {
            write_model_catalog_file(&data_dir.join(MODEL_CATALOG_FILE), bytes)?;
        }
        report_release_network(
            crate::collaboration_release_network::install_fetched_release_network(
                data_dir,
                manifest.collaboration_network.as_ref(),
                self.network.as_deref(),
            )?,
        );
        atomic_write_file(&data_dir.join("components.json"), &self.components)
    }
}

/// What a signed release says about its components for this computer, with
/// their CID and size.
fn signed_components(
    release: &serde_json::Value,
) -> anyhow::Result<(&serde_json::Value, &str, usize)> {
    let descriptor =
        &release["payload"]["platforms"][crate::update::detect_release_platform()]["components"];
    let size = descriptor["size"]
        .as_u64()
        .filter(|size| (1..=4 * 1024 * 1024).contains(size))
        .ok_or_else(|| anyhow::anyhow!("signed components size is missing or exceeds its bound"))?;
    let cid = descriptor["cid"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("signed components CID is missing"))?;
    Ok((descriptor, cid, size as usize))
}

/// Keep the verified list for setup before install.sh stops the old Home.
/// Leave its active components.json in place until setup admits the release.
pub async fn ask_source_before_replacing(
    data_dir: &Path,
    sources: &Path,
    release: &Path,
) -> anyhow::Result<()> {
    let Ok(installed) = fs::read(data_dir.join("components.json")) else {
        return Ok(());
    };
    // An installer that brought every part has their list beside the release.
    let beside = release.parent().unwrap_or(data_dir);
    let release: serde_json::Value = serde_json::from_slice(&fs::read(release)?)?;
    let (descriptor, cid, size) = signed_components(&release)?;
    if release_lists::admit(descriptor, &installed).is_ok()
        || release_lists::kept(beside, descriptor, size)
    {
        return Ok(());
    }
    let sources: crate::sources::TrustedSourcesConfig =
        serde_json::from_slice(&fs::read(sources)?)?;
    let source = sources
        .default_source()
        .ok_or_else(missing_trusted_source_error)?;
    tell!("cli.asking_the_release_source_for_the_other_parts");
    let asked = async {
        let client = setup_transport::CarrierClient::connect_trusted_source(source, 15).await?;
        let components = client.fetch_content_bounded(cid, size).await;
        client.close().await;
        release_lists::keep(data_dir, source, descriptor, &components?)
    };
    asked.await.map_err(|error| {
        tracing::debug!("release source: {error:#}");
        anyhow::Error::msg(if crate::carrier::is_trusted_source_unreachable(&error) {
            say!("cli.the_release_source_did_not_hand_over_the").into()
        } else {
            format!(
                say!("cli.home_could_not_take_its_other_parts_from_the"),
                error = error
            )
        })
    })
}

async fn admit_installed_setup_metadata(
    data_dir: &Path,
    guard: Option<&crate::install_transaction::InstallationGuard>,
) -> anyhow::Result<Option<(ComponentsManifest, SignedSetupMetadata)>> {
    let Some(source) = installed_release_source(data_dir)? else {
        return Ok(None);
    };
    let source = &source;
    let guard =
        guard.ok_or_else(|| anyhow::anyhow!("installed setup requires its installation writer"))?;
    let binary = fs::canonicalize(&source.install_path)?;
    let admitted = crate::installed_release::read_for_setup(data_dir, &binary, source, guard)?;
    let release: serde_json::Value = serde_json::from_slice(&admitted.release)?;
    let (signed, cid, size) = signed_components(&release)?;
    // The live source names only its newest release; a signed CID names this one.
    let mut lists = release_lists::ReleaseLists::new(data_dir, source);
    let result = async {
        let components = lists.fetch(cid, signed["sha256"].as_str(), size).await?;
        // The release verifies, binds these components, and each capsule record
        // verifies and matches its row before setup writes.
        let (manifest, admission) = crate::capsule_record::admit_release(
            &admitted.release,
            &source.publisher_dids,
            &components,
            crate::update::detect_release_platform(),
        )?;
        let catalog = if let Some(trust) = &manifest.model_catalog {
            let bytes = lists
                .pinned(&trust.head_cid, MAX_MODEL_CATALOG_BYTES)
                .await?;
            verify_pinned_model_catalog(trust, &bytes)?;
            Some(bytes)
        } else {
            None
        };
        // The pinned CID names exact bytes; the release name could serve
        // newer ones, so setup fetches by CID as update does.
        let network = crate::collaboration_release_network::fetch_release_network(
            data_dir,
            manifest.collaboration_network.as_ref(),
            |pin| {
                let cid = pin.head_cid.clone();
                let lists = &mut lists;
                async move {
                    lists
                        .pinned(&cid, crate::collaboration_startup::MAX_STARTUP_CONFIG_BYTES)
                        .await
                }
            },
        )
        .await?;
        Ok::<_, anyhow::Error>((
            manifest,
            SignedSetupMetadata {
                components,
                catalog,
                admission,
                network,
            },
        ))
    }
    .await;
    lists.close().await;
    let metadata = result?;
    // The same private pair and writer still own the destination after transport.
    let current = crate::installed_release::read_for_setup(data_dir, &binary, source, guard)?;
    anyhow::ensure!(
        current.head == admitted.head && current.release == admitted.release,
        "installed release inputs changed during setup"
    );
    Ok(Some(metadata))
}

#[cfg(unix)]
#[cfg(test)]
fn load_manifest() -> anyhow::Result<ComponentsManifest> {
    Ok(load_manifest_with_path()?.1)
}

fn load_manifest_with_path() -> anyhow::Result<(PathBuf, ComponentsManifest)> {
    if let Some(path) = explicit_components_manifest_path() {
        let manifest = load_manifest_from_path(&path)?;
        return Ok((path, manifest));
    }

    let exe_path = std::env::current_exe().ok();
    let manifest_paths = [
        // Source checkout layout: <repo>/elastos/target/{debug,release}/elastos.
        // Source-run commands should test the checkout, not a stale installed manifest.
        exe_path.as_deref().and_then(source_checkout_manifest_path),
        // Exe-relative (release tarball)
        exe_path
            .as_deref()
            .and_then(|p| p.parent().map(|d| d.join("components.json"))),
        // Installed layout
        dirs::data_dir().map(|d| d.join("elastos/components.json")),
    ];

    for path in manifest_paths.iter().flatten() {
        if let Ok(content) = fs::read_to_string(path) {
            return parse_manifest_at(path, &content).map(|manifest| (path.clone(), manifest));
        }
    }

    anyhow::bail!("{}", missing_manifest_message())
}

fn explicit_components_manifest_path() -> Option<PathBuf> {
    std::env::var_os(COMPONENTS_MANIFEST_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn load_manifest_from_path(path: &Path) -> anyhow::Result<ComponentsManifest> {
    let content = fs::read_to_string(path).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.failed_to_read_components_json_at_path_value"),
            path = path.display(),
            value = e
        )
    })?;
    parse_manifest_at(path, &content)
}

fn parse_manifest_at(path: &Path, content: &str) -> anyhow::Result<ComponentsManifest> {
    serde_json::from_str(content).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_components_json_at_path_value"),
            path = path.display(),
            value = e
        )
    })
}

fn data_dir() -> anyhow::Result<PathBuf> {
    let dir = dirs::data_dir()
        .map(|d| d.join("elastos"))
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(home).join(".local/share/elastos")
        });
    Ok(dir)
}

fn source_checkout_manifest_path(exe_path: &Path) -> Option<PathBuf> {
    let exe_dir = exe_path.parent()?;
    let parent = exe_dir.parent()?;
    let grandparent = parent.parent()?;
    let great_grandparent = grandparent.parent()?;

    if parent.file_name()?.to_str()? == "target" && grandparent.file_name()?.to_str()? == "elastos"
    {
        return Some(great_grandparent.join("components.json"));
    }

    if exe_dir.file_name()?.to_str()? == "deps"
        && grandparent.file_name()?.to_str()? == "target"
        && great_grandparent.file_name()?.to_str()? == "elastos"
    {
        return Some(great_grandparent.parent()?.join("components.json"));
    }

    None
}

fn missing_manifest_message() -> String {
    say!("cli.components_json_not_found_searched_elastos").to_string()
}

/// The owner's explicit opt-in: `dev_mode = true` (a TOML bool) in a regular,
/// non-symlink `{data_dir}/config.toml`. Read-only; anything else is no opt-in.
pub(crate) fn source_home_dev_mode(data_dir: &Path) -> bool {
    const MAX_CONFIG: u64 = 64 * 1024;
    #[cfg(windows)]
    {
        // No O_NOFOLLOW read on Windows yet: no opt-in, so a source Home never starts unchecked.
        let _ = (data_dir, MAX_CONFIG);
        false
    }
    #[cfg(unix)]
    let read = || -> anyhow::Result<bool> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(data_dir.join("config.toml"))?;
        anyhow::ensure!(file.metadata()?.is_file() && file.metadata()?.len() <= MAX_CONFIG);
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(file, MAX_CONFIG + 1), &mut text)?;
        anyhow::ensure!(text.len() as u64 <= MAX_CONFIG);
        let config: toml::Table = toml::from_str(&text)?;
        Ok(config.get("dev_mode").and_then(toml::Value::as_bool) == Some(true))
    };
    #[cfg(unix)]
    read().unwrap_or(false)
}

pub(crate) fn missing_trusted_source_error() -> anyhow::Error {
    anyhow::anyhow!(say!("cli.no_trusted_source_configured_elastos_setup_2"))
}

/// The trusted source of this Home's installed signed release; `None` for a Home
/// without one, such as a source or CI Home.
pub(crate) fn installed_release_source(
    data_dir: &Path,
) -> anyhow::Result<Option<crate::sources::TrustedSource>> {
    installed_release_source_from(data_dir, crate::sources::load_trusted_sources(data_dir)?)
}

fn installed_release_source_from(
    data_dir: &Path,
    sources: crate::sources::TrustedSourcesConfig,
) -> anyhow::Result<Option<crate::sources::TrustedSource>> {
    let source = sources.default_source();
    let has_consumed = match fs::symlink_metadata(data_dir.join("installation")) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if !has_consumed && source.is_none_or(|source| source.install_path.is_empty()) {
        return Ok(None);
    }
    source
        .cloned()
        .map(Some)
        .ok_or_else(missing_trusted_source_error)
}

#[cfg(unix)]
fn set_local_copy_permissions(source: &Path, dest: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mode = match fs::metadata(source) {
        Ok(metadata) if metadata.permissions().mode() & 0o111 != 0 => 0o755,
        Ok(_) => 0o644,
        Err(_) => 0o644,
    };
    let _ = fs::set_permissions(dest, fs::Permissions::from_mode(mode));
    Ok(())
}

#[cfg(windows)]
fn set_local_copy_permissions(_source: &Path, _dest: &Path) -> anyhow::Result<()> {
    Err(windows_unsupported("local copy permission admission"))
}

// ── Platform detection ──────────────────────────────────────────────

pub fn detect_platform() -> String {
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "unknown"
    };

    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "unknown"
    };

    format!("{}-{}", os, arch)
}

struct InstalledComponentEntry {
    install_root: PathBuf,
    manifest_path: PathBuf,
    component: Component,
    platform: String,
    platform_info: PlatformInfo,
    checksum: String,
}

fn installed_component_entry(
    data_dir: &Path,
    name: &str,
    path: &Path,
    signed_bytes: Option<&[u8]>,
) -> anyhow::Result<InstalledComponentEntry> {
    let Some(install_root) = installed_component_root_for_path(data_dir, name, path) else {
        anyhow::bail!(
            "{} must resolve from an installed runtime path, got dev/override path {}",
            name,
            path.display()
        );
    };

    let manifest_path = install_root.join("components.json");
    let manifest_bytes = match signed_bytes {
        Some(bytes) => bytes.to_vec(),
        None => fs::read(&manifest_path).map_err(|e| {
            anyhow::anyhow!(
                "cannot verify installed component '{}' at {}: failed to read {}: {}",
                name,
                path.display(),
                manifest_path.display(),
                e
            )
        })?,
    };
    let mut manifest: ComponentsManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|e| {
            anyhow::anyhow!(
                "cannot verify installed component '{}' at {}: invalid {}: {}",
                name,
                path.display(),
                manifest_path.display(),
                e
            )
        })?;
    let component = manifest.external.remove(name).ok_or_else(|| {
        anyhow::anyhow!(
            "cannot verify installed component '{}' at {}: missing entry in {}",
            name,
            path.display(),
            manifest_path.display()
        )
    })?;
    let platform = detect_platform();
    let platform_info = resolve_platform_info(&component, &platform)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "cannot verify installed component '{}' at {}: no platform entry for {}",
                name,
                path.display(),
                platform
            )
        })?;
    let checksum = platform_info
        .checksum
        .clone()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "cannot verify installed component '{}' at {}: missing checksum for {} in {}",
                name,
                path.display(),
                platform,
                manifest_path.display()
            )
        })?;
    Ok(InstalledComponentEntry {
        install_root,
        manifest_path,
        component,
        platform,
        platform_info,
        checksum,
    })
}

/// Whether the file at `candidate` is what `data_dir`'s own manifest names for
/// its installed `bin/<name>`, so it may be put there.
#[cfg(unix)]
pub(crate) fn verify_replacement_binary(
    data_dir: &Path,
    name: &str,
    candidate: &Path,
) -> anyhow::Result<()> {
    let installed = data_dir.join("bin").join(name);
    let entry = installed_component_entry(data_dir, name, &installed, None)?;
    verify_installed_component_bytes(name, candidate, &entry)
}

/// Verify an installed program whose bytes carry the signed checksum. A program
/// extracted from a signed archive is refused: its checksum names the archive.
pub fn verify_installed_component_binary(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<String> {
    let entry = installed_component_entry(data_dir, name, path, None)?;
    verify_installed_component_bytes(name, path, &entry)?;
    Ok(entry.checksum)
}

fn verify_installed_component_bytes(
    name: &str,
    path: &Path,
    entry: &InstalledComponentEntry,
) -> anyhow::Result<()> {
    if entry.platform_info.extract_path.is_some() {
        anyhow::bail!(
            "installed component '{}' at {} is extracted from a signed archive, not a signed binary",
            name,
            path.display()
        );
    }
    if !file_matches_checksum(path, &entry.checksum)? {
        let said = format!(
            "installed component '{}' at {} failed checksum verification against {}",
            name,
            path.display(),
            entry.manifest_path.display()
        );
        return Err(crate::changed_part::Differs(said.into()).into());
    }
    Ok(())
}

/// Whether an installed component is the signed release: a plain binary by its
/// bytes, a binary extracted from a signed archive by the receipts bound when
/// setup verified and extracted that archive into the component's capsule metadata.
pub fn verify_installed_component(data_dir: &Path, name: &str, path: &Path) -> anyhow::Result<()> {
    let entry = installed_component_entry(data_dir, name, path, None)?;
    verify_installed_component_with_entry(name, path, &entry)
}

/// Admit executable bytes from the current publisher-signed installed release.
/// Call immediately before an installed component starts. A source Home has no
/// release; it starts the file unchecked only when its owner set `dev_mode = true`.
pub fn verify_installed_component_start(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<verified_executable::VerifiedExecutable> {
    let Some(source) = installed_release_source(data_dir)? else {
        if !source_home_dev_mode(data_dir) {
            return Err(missing_trusted_source_error());
        }
        tracing::warn!("dev_mode = true: starting source Home component '{name}' unchecked");
        return verified_executable::VerifiedExecutable::unchecked(path);
    };
    let runtime = fs::canonicalize(&source.install_path)?;
    let (release, manifest) =
        crate::installed_release::read_signed_release(data_dir, &runtime, &source, false, true)?;
    let prepared = prepare_installed_component(data_dir, name, path, &manifest)?;
    admit_installed_native_component(
        data_dir,
        name,
        path,
        Some((&release, &manifest, &source.publisher_dids)),
    )?;
    Ok(prepared)
}

/// The guest kernel in Home's folder is a part of the signed release, as the
/// machine program that starts it is.
pub fn verify_guest_kernel(kernel: &Path) -> Result<(), String> {
    let data_dir = crate::sources::default_data_dir();
    verify_guest_kernel_in(&data_dir, kernel).map_err(|error| format!("{error:#}"))
}

pub(crate) fn verify_guest_kernel_in(data_dir: &Path, kernel: &Path) -> anyhow::Result<()> {
    verify_installed_component_start(data_dir, "vmlinux", kernel)
        .map(drop)
        .context("the guest kernel is not from the signed release")
}

/// The digest this Home's signed release names for an installed program, or
/// `None` for a source Home in `dev_mode` without a release. It does not read
/// the program: the caller pins this digest, and the start checks it on the
/// very bytes it runs.
#[cfg(unix)]
pub(crate) fn installed_component_digest(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<Option<String>> {
    let Some(source) = installed_release_source(data_dir)? else {
        if !source_home_dev_mode(data_dir) {
            return Err(missing_trusted_source_error());
        }
        tracing::warn!("dev_mode = true: starting source Home component '{name}' unchecked");
        return Ok(None);
    };
    let runtime = fs::canonicalize(&source.install_path)?;
    let (release, manifest) =
        crate::installed_release::read_signed_release(data_dir, &runtime, &source, false, true)?;
    let (_, checksum) = installed_component_pin(data_dir, name, path, &manifest)?;
    // The check of every other installed program that Home starts.
    admit_installed_native_component(
        data_dir,
        name,
        path,
        Some((&release, &manifest, &source.publisher_dids)),
    )?;
    Ok(Some(checksum))
}

/// Catalogue presentation reuses only a verified release envelope. The
/// executable is still held and checked against its signed digest on each read.
pub(crate) fn verify_installed_component_catalogue(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<verified_executable::VerifiedExecutable> {
    let Some(source) =
        installed_release_source_from(data_dir, crate::sources::load_catalogue_sources(data_dir)?)?
    else {
        return verify_installed_component_start(data_dir, name, path);
    };
    let runtime = fs::canonicalize(&source.install_path)?;
    let manifest = catalogue_release_cache::verified_components(data_dir, &runtime, &source)?;
    prepare_installed_component(data_dir, name, path, &manifest)
}

fn prepare_installed_component(
    data_dir: &Path,
    name: &str,
    path: &Path,
    manifest: &[u8],
) -> anyhow::Result<verified_executable::VerifiedExecutable> {
    let (path, checksum) = installed_component_pin(data_dir, name, path, manifest)?;
    verified_executable::VerifiedExecutable::prepare(&path, &checksum).with_context(|| {
        format!(
            say!("cli.installed_component_name_binary_verification"),
            name = name
        )
    })
}

/// Resolve the release-owned path and digest without making an executable copy.
/// The caller holds and verifies these bytes when it prepares the process.
fn installed_component_pin(
    data_dir: &Path,
    name: &str,
    path: &Path,
    manifest: &[u8],
) -> anyhow::Result<(PathBuf, String)> {
    let entry = installed_component_entry(data_dir, name, path, Some(manifest))
        .context(say!("cli.installed_component_manifest_verification"))?;
    let checksum = if entry.platform_info.extract_path.is_some() {
        // The archive receipt is separate from the executable's bytes. The
        // held descriptor below makes the only executable byte check at start.
        if name == "home-cli" && path == entry.install_root.join("capsules/home-cli/bin/home-cli") {
            verify_home_cli_receipts(&entry)
                .context(say!("cli.installed_component_binary_verification"))?;
        } else if name != "node" {
            anyhow::bail!(say!("cli.installed_component_binary_verification_2"));
        }
        signed_executable_checksum(&entry.platform_info)
            .ok_or_else(|| anyhow::anyhow!("installed archive executable has no signed digest"))?
    } else {
        &entry.checksum
    };
    let resolved;
    let path = if name == "node" {
        resolved = fs::canonicalize(path)?;
        let relative = entry
            .platform_info
            .install_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!(say!("cli.node_install_path_is_missing")))?;
        let binary = entry.platform_info.binary_path.as_deref().unwrap_or("");
        anyhow::ensure!(
            resolved
                == entry
                    .install_root
                    .canonicalize()?
                    .join(relative)
                    .join(binary),
            say!("cli.node_executable_differs_from_its_signed")
        );
        resolved.as_path()
    } else {
        path
    };
    Ok((path.to_path_buf(), checksum.to_owned()))
}

/// Check a host plan against this Home's signed release. Registration takes
/// its own checked executable from the original installed path at start.
#[cfg(unix)]
pub fn verify_provider_host_target(data_dir: &Path, name: &str, path: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        path.file_name().and_then(|file| file.to_str()) == Some(name)
            && name.ends_with("-provider")
            && path.as_os_str() == data_dir.join("bin").join(name).as_os_str()
            && !path.is_symlink(),
        "provider path must be this Home's installed bin/{name}"
    );
    checked_installed_component_start(data_dir, name, path)?;
    Ok(())
}

#[cfg(unix)]
fn checked_installed_component_start(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    checked_native_snapshot(data_dir, name, path).map(|(pin, _)| pin)
}

/// The release check before Home starts its chain helper again. The answer is
/// final only where the bytes were read and are not the signed ones, or where
/// the signed ones name another authority. Every other error may come from a
/// file that could not be read, so a later request checks again.
#[cfg(unix)]
pub(crate) fn check_chain_restart(
    data: &Path,
    path: &Path,
    authority: &elastos_common::ProviderAuthority,
) -> Result<elastos_runtime::provider::CheckedExecutable, elastos_runtime::provider::RestartFailure>
{
    use crate::bundle_admission::BundleRefusal;
    use elastos_runtime::provider::RestartFailure::{Final, Retry};
    let (pin, member) = checked_native_snapshot(data, "chain-provider", path).map_err(|error| {
        let folder = error.downcast_ref::<BundleRefusal>();
        let read = error.to_string().ends_with(CHANGED_EXECUTABLE)
            || folder.is_some_and(|refusal| refusal.code() == "bundle_cid_mismatch");
        let reason = format!("chain restart admission refused: {error:#}");
        if read {
            Final(reason)
        } else {
            Retry(reason)
        }
    })?;
    let bytes = member.ok_or_else(|| {
        Final("chain restart requires a signed chain-provider capsule member".into())
    })?;
    let manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&bytes).map_err(|error| Final(error.to_string()))?;
    manifest.validate().map_err(Final)?;
    if manifest.name != "chain-provider" || manifest.authority.as_ref() != Some(authority) {
        return Err(Final(
            "chain restart authority differs from the original authority".into(),
        ));
    }
    Ok(pin)
}

/// Pin a release program that a provider program starts itself, installed at
/// `path` beside that provider. The program passes the same admission as a
/// native start: its release row, its publisher, and for a program extracted
/// from an archive the signed capsule folder of that archive. A refusal stays
/// in the returned pin, which refuses the provider at its start.
#[cfg(unix)]
pub(crate) fn checked_host_tool(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> elastos_runtime::provider::CheckedExecutable {
    use elastos_runtime::provider::CheckedExecutable;
    let admit = || {
        let source =
            installed_release_source(data_dir)?.ok_or_else(missing_trusted_source_error)?;
        anyhow::ensure!(
            path.is_file(),
            say!("cli.name_is_not_installed_run_elastos_setup_with"),
            name = name
        );
        let runtime = fs::canonicalize(&source.install_path)?;
        let (release, manifest) = crate::installed_release::read_signed_release(
            data_dir, &runtime, &source, false, true,
        )?;
        let entry = installed_component_entry(data_dir, name, path, Some(&manifest))?;
        admit_installed_native_component(
            data_dir,
            name,
            path,
            Some((&release, &manifest, &source.publisher_dids)),
        )?;
        // The fingerprint comes from the release or from its signed archive.
        // No receipt beside the program is read, wherever the program lies.
        let checksum = match entry.platform_info.extract_path.as_deref() {
            None => entry.checksum,
            Some(member) => {
                let pins = launch_pins_from_release(&release, &manifest, &source.publisher_dids)?;
                let store = crate::runtime_control::managed_native_capsule_owner(data_dir, name)
                    .filter(|_| !data_dir.join("capsules").join(name).exists())
                    .unwrap_or(data_dir);
                let digest = futures_lite::future::block_on(
                    crate::release_closure::Session::new(store, None)
                        .member_sha256(&pins.resolve(name, true)?, Path::new(member)),
                )?;
                format!("sha256:{digest}")
            }
        };
        CheckedExecutable::pinned(path, &checksum).map_err(anyhow::Error::msg)
    };
    admit().unwrap_or_else(|error: anyhow::Error| {
        CheckedExecutable::refused(path, format!("signed release admission refused: {error:#}"))
    })
}

#[cfg(unix)]
const CHANGED_EXECUTABLE: &str = "installed executable differs from signed release digest";

/// Bind both the executable and any capsule manifest to one signed release read.
#[cfg(unix)]
fn checked_native_snapshot(
    data_dir: &Path,
    name: &str,
    path: &Path,
) -> anyhow::Result<(
    elastos_runtime::provider::CheckedExecutable,
    Option<Vec<u8>>,
)> {
    let source = installed_release_source(data_dir)?.ok_or_else(|| {
        if name.ends_with("-provider") {
            anyhow::anyhow!(
                say!("cli.no_trusted_source_configured_name_requires_a"),
                name = name
            )
        } else {
            missing_trusted_source_error()
        }
    })?;
    let runtime = fs::canonicalize(&source.install_path)?;
    let (release, manifest) =
        crate::installed_release::read_signed_release(data_dir, &runtime, &source, false, true)?;
    let (path, checksum) = installed_component_pin(data_dir, name, path, &manifest)?;
    anyhow::ensure!(
        file_matches_checksum(&path, &checksum)?,
        "{name}: {CHANGED_EXECUTABLE}"
    );
    let member = admit_installed_native_component(
        data_dir,
        name,
        &path,
        Some((&release, &manifest, &source.publisher_dids)),
    )?;
    let checked = elastos_runtime::provider::CheckedExecutable::pinned(&path, &checksum)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data_dir);
    Ok((checked, member))
}

fn verify_installed_component_with_entry(
    name: &str,
    path: &Path,
    entry: &InstalledComponentEntry,
) -> anyhow::Result<()> {
    if entry.platform_info.extract_path.is_none() {
        return verify_installed_component_bytes(name, path, entry);
    }
    if name == "home-cli" && path == entry.install_root.join("capsules/home-cli/bin/home-cli") {
        let file = fs::symlink_metadata(path)?;
        anyhow::ensure!(
            file.file_type().is_file(),
            say!("cli.home_cli_executable_is_not_a_regular_file")
        );
        let executable_checksum = verify_home_cli_receipts(entry)?;
        anyhow::ensure!(
            bare_sha256(&compute_sha256_checksum(path)?) == bare_sha256(executable_checksum),
            say!("cli.home_cli_executable_differs_from_its_signed")
        );
        return Ok(());
    }
    let metadata = entry.component.capsule_metadata.as_ref().ok_or_else(|| {
        anyhow::anyhow!("archive component '{name}' has no capsule metadata receipt")
    })?;
    let metadata_info = resolve_component_capsule_metadata_platform_info(metadata, &entry.platform)
        .filter(|info| archive_executable_in_capsule_metadata(&entry.platform_info, info).is_some())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "archive component '{name}' executable is not bound to its capsule metadata"
            )
        })?;
    let relative = resolve_component_capsule_metadata_install_path(metadata, Some(metadata_info))
        .ok_or_else(|| {
        anyhow::anyhow!("archive component '{name}' metadata path is missing")
    })?;
    validate_capsule_component_install_path(name, relative)?;
    let receipts = entry.install_root.join(relative);
    anyhow::ensure!(
        read_artifact_sha256_receipt(&receipts)? == bare_sha256(&entry.checksum),
        "archive component '{name}' receipt differs from the signed archive checksum"
    );
    let executable_sha = fs::read_to_string(receipts.join(CACHED_EXECUTABLE_SHA_FILE))?;
    let file = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        file.permissions().mode() & 0o111 != 0
    };
    #[cfg(windows)]
    let executable = {
        let named_executable = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        let mut signature = [0u8; 2];
        named_executable
            && std::fs::File::open(path)
                .and_then(|mut file| file.read_exact(&mut signature))
                .is_ok()
            && signature == *b"MZ"
    };
    anyhow::ensure!(
        file.file_type().is_file() && executable,
        "archive component '{name}' at {} is not a regular executable file",
        path.display()
    );
    anyhow::ensure!(
        bare_sha256(&compute_sha256_checksum(path)?) == executable_sha.trim(),
        "archive component '{name}' at {} differs from the executable extracted from its signed archive",
        path.display()
    );
    Ok(())
}

fn signed_executable_checksum(info: &PlatformInfo) -> Option<&str> {
    info.extra.get("executable_checksum")?.as_str()
}

/// The signed digest of the list of files that this package carries.
#[cfg(unix)]
fn signed_files_checksum(info: &PlatformInfo) -> Option<&str> {
    info.extra.get("files_checksum")?.as_str()
}

/// Whether setup writes this file into the folder of an unpacked package.
#[cfg(unix)]
fn is_archive_receipt(name: &str) -> bool {
    [CACHED_CID_FILE, CACHED_ARTIFACT_SHA_FILE].contains(&name)
}

fn verify_home_cli_receipts(entry: &InstalledComponentEntry) -> anyhow::Result<&str> {
    let bundle = entry.install_root.join("capsules/home-cli");
    let executable_checksum = signed_executable_checksum(&entry.platform_info)
        .ok_or_else(|| anyhow::anyhow!(say!("cli.home_cli_signed_executable_digest_is_missing")))?;
    // Older installs predate the archive receipt. Its presence is checked,
    // while the signed executable digest admits the held bytes either way.
    match read_artifact_sha256_receipt(&bundle) {
        Ok(receipt) => anyhow::ensure!(
            receipt == bare_sha256(&entry.checksum),
            say!("cli.home_cli_archive_receipt_differs_from_its")
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(executable_checksum)
}

/// Where a single-file archive component's executable lies inside its capsule
/// metadata, when setup extracts that metadata from the same signed archive.
fn archive_executable_in_capsule_metadata(
    component_info: &PlatformInfo,
    metadata_info: &PlatformInfo,
) -> Option<PathBuf> {
    if component_info.binary_path.is_some() {
        return None;
    }
    let checksum = component_info
        .checksum
        .as_deref()
        .filter(|value| !value.is_empty())?;
    if metadata_info.checksum.as_deref().map(bare_sha256) != Some(bare_sha256(checksum)) {
        return None;
    }
    let relative = Path::new(component_info.extract_path.as_deref()?)
        .strip_prefix(metadata_info.extract_path.as_deref()?)
        .ok()?;
    let safe = relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)));
    (safe && !relative.as_os_str().is_empty()).then(|| relative.to_path_buf())
}

/// Bind the executable a single-file archive component installs to the archive
/// setup has just verified and extracted as the component's capsule metadata.
fn write_archive_executable_receipt(
    component: &Component,
    platform: &str,
    metadata_info: &PlatformInfo,
    dest: &Path,
) -> anyhow::Result<()> {
    let Some(relative) = resolve_platform_info(component, platform)
        .and_then(|info| archive_executable_in_capsule_metadata(info, metadata_info))
    else {
        return Ok(());
    };
    let executable = dest.join(relative);
    anyhow::ensure!(
        fs::symlink_metadata(&executable)?.file_type().is_file(),
        "archive executable {} is not a regular file",
        executable.display()
    );
    let checksum = compute_sha256_checksum(&executable)?;
    fs::write(
        dest.join(CACHED_EXECUTABLE_SHA_FILE),
        format!("{}\n", bare_sha256(&checksum)),
    )?;
    Ok(())
}

fn installed_component_root_for_path(data_dir: &Path, name: &str, path: &Path) -> Option<PathBuf> {
    if name == "home-cli" && path == data_dir.join("capsules/home-cli/bin/home-cli") {
        return Some(data_dir.to_path_buf());
    }
    // Browser host setup executes this exact release-owned script through Python.
    if name == "browser-vm-linux-network"
        && path == data_dir.join("scripts/browser-vm-linux-network.py")
    {
        return Some(data_dir.to_path_buf());
    }

    let installed_bin = data_dir.join("bin").join(name);
    if path == installed_bin {
        return Some(data_dir.to_path_buf());
    }

    let installed_capsule = data_dir.join("capsules").join(name).join(name);
    if path == installed_capsule {
        return Some(data_dir.to_path_buf());
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let exe_root = exe_dir.join("../share/elastos");
            if path == exe_root.join("bin").join(name) {
                return Some(exe_root);
            }
        }
    }

    if path.file_name().and_then(|value| value.to_str()) != Some(name) {
        return None;
    }

    let parent = path.parent()?;
    if parent.file_name().and_then(|value| value.to_str()) == Some("bin") {
        return parent.parent().map(Path::to_path_buf);
    }

    let capsule_dir = parent;
    if capsule_dir.file_name().and_then(|value| value.to_str()) != Some(name) {
        return None;
    }
    let capsules_root = capsule_dir.parent()?;
    if capsules_root.file_name().and_then(|value| value.to_str()) != Some("capsules") {
        return None;
    }
    capsules_root.parent().map(Path::to_path_buf)
}

// ── Component status ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum InstallState {
    Missing,
    Installed,
    Stale(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapsuleComponentEnsure {
    pub name: String,
    pub status: String,
    pub detail: Option<String>,
}

/// Prepare only the image dependency of an explicitly selected local Engine.
/// Host helper admission and page allocation remain with the Engine adapter.
pub async fn ensure_browser_vm_image_for_local_engine(data_dir: &Path) -> anyhow::Result<()> {
    ensure_browser_vm_image_in_context(data_dir, FirstPartyCarrierContext::Runtime).await
}

async fn ensure_browser_vm_image_in_context(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    ensure_browser_vm_image_in_context_for_platform(data_dir, context, detect_platform()).await
}

async fn ensure_browser_vm_image_in_context_for_platform(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
    platform: String,
) -> anyhow::Result<()> {
    if !source_home_dev_mode(data_dir) || installed_release_source(data_dir)?.is_some() {
        if matches!(context, FirstPartyCarrierContext::Runtime)
            && installed_browser_vm_image_is_current(data_dir, &platform)
        {
            return Ok(());
        }
        let admitted = admit_browser_vm_image_release(data_dir, context)?;
        let info = browser_vm_image::component_info(&admitted.manifest, &platform)
            .map_err(BrowserVmImageInvalid::new)?;
        match browser_vm_image::signed_image(info) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(BrowserVmImageInvalid::new(anyhow::anyhow!(say!(
                    "cli.browser_local_engine_requires_a_signed_vm"
                )))
                .into())
            }
            Err(error) => return Err(BrowserVmImageInvalid::new(error).into()),
        }
        let dest = data_dir.join(browser_vm_image::INSTALL_PATH);
        if browser_vm_image::verify_installed(data_dir, info, &platform).is_ok() {
            return Ok(());
        }
        let row = admitted_row(
            data_dir,
            Some(&admitted),
            &admitted.manifest,
            browser_vm_image::NAME,
            info,
        )?;
        return download_component(data_dir, &row, &dest, context).await;
    }
    let check_dir = data_dir.to_path_buf();
    let check_platform = platform.clone();
    let pending =
        tokio::task::spawn_blocking(move || -> anyhow::Result<Option<ComponentsManifest>> {
            let platform = check_platform;
            let manifest_path = check_dir.join("components.json");
            if !manifest_path.exists() {
                browser_vm_image::verify_legacy_or_missing_release(&check_dir, &platform)?;
                return Ok(None);
            }
            let manifest = load_manifest_from_path(&manifest_path)?;
            if !manifest.external.contains_key(browser_vm_image::NAME) {
                browser_vm_image::verify_legacy_or_missing_release(&check_dir, &platform)?;
                return Ok(None);
            }
            let info = browser_vm_image::component_info(&manifest, &platform)
                .map_err(BrowserVmImageInvalid::new)?;
            let missing = browser_vm_image::verify_installed(&check_dir, info, &platform).is_err();
            Ok(missing.then_some(manifest))
        })
        .await??;
    let Some(local) = pending else {
        return Ok(());
    };
    // The image row comes from the admitted release, not the earlier read; a
    // Runtime caller holds the writer until the image is written.
    let admitted = admit_installed_components(data_dir, context)?;
    let manifest = admitted
        .as_ref()
        .map_or(&local, |admitted| &admitted.manifest);
    let info = browser_vm_image::component_info(manifest, &platform)
        .map_err(BrowserVmImageInvalid::new)?;
    if browser_vm_image::verify_installed(data_dir, info, &platform).is_ok() {
        return Ok(());
    }
    let row = admitted_row(
        data_dir,
        admitted.as_ref(),
        &local,
        browser_vm_image::NAME,
        info,
    )?;
    let dest = data_dir.join(browser_vm_image::INSTALL_PATH);
    download_component(data_dir, &row, &dest, context).await
}

/// Read and admit the installed signed release before accepting even a cached
/// image. Its components bytes are checked on every local launch. A pre-records
/// release still supplies this image; capsule launch stays refused.
fn admit_browser_vm_image_release(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<AdmittedComponents> {
    match admit_installed_components(data_dir, context) {
        Ok(Some(admitted)) => Ok(admitted),
        Ok(None) => anyhow::bail!(say!("cli.browser_local_engine_requires_an_installed")),
        Err(error) if error.is::<crate::capsule_record::UpdateRequired>() => {
            admit_pre_records_browser_image(data_dir, context)
        }
        Err(error) => Err(error),
    }
}

/// Whether the installed image is the one the installed signed release names.
/// The check only reads, so it does not ask for the installation writer, which
/// an update holds while it downloads. Every other answer, and an update whose
/// files are not in place yet, is left to the caller that takes the writer.
fn installed_browser_vm_image_is_current(data_dir: &Path, platform: &str) -> bool {
    let check = || -> anyhow::Result<bool> {
        let binary = crate::install_transaction::installed_binary(
            data_dir,
            crate::update_controller::installed_writer_binary(data_dir)?,
        )?
        .context("no installed release")?;
        anyhow::ensure!(
            !crate::install_transaction::InstallTransaction::has_pending_recovery(&binary),
            "an update has files to finish"
        );
        let admitted = admit_browser_vm_image_release(data_dir, FirstPartyCarrierContext::Setup)?;
        let info = browser_vm_image::component_info(&admitted.manifest, platform)?;
        browser_vm_image::signed_image(info)?.context("no signed image entry")?;
        browser_vm_image::verify_installed(data_dir, info, platform)?;
        Ok(true)
    };
    check().unwrap_or(false)
}

/// The installed signed release's components after every capsule record it lists
/// verified against the publisher DIDs and matched its row. Downloads take their
/// rows from `manifest`. A Runtime caller holds the installation writer from
/// admission until this value is dropped; setup already holds it.
pub(crate) struct AdmittedComponents {
    pub(crate) bytes: Vec<u8>,
    pub(crate) manifest: ComponentsManifest,
    pub(crate) admission: crate::capsule_record::Admission,
    _writer: Option<crate::install_transaction::InstallationGuard>,
}

/// `None` for a Home without a signed release (a source or CI Home).
pub(crate) fn admit_installed_components(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<Option<AdmittedComponents>> {
    let Some(source) = installed_release_source(data_dir)? else {
        return Ok(None);
    };
    let writer = match context {
        FirstPartyCarrierContext::Runtime => Some(
            crate::install_transaction::acquire_installed_writer(data_dir)?.ok_or_else(|| {
                anyhow::anyhow!("capsule acquisition requires its installation writer")
            })?,
        ),
        FirstPartyCarrierContext::Setup => None,
    };
    let binary = fs::canonicalize(&source.install_path)?;
    let (release, bytes) =
        crate::installed_release::read_signed_release(data_dir, &binary, &source, false, false)
            .context(crate::installed_release::REPAIR)?;
    let (manifest, admission) = crate::capsule_record::admit_release(
        &release,
        &source.publisher_dids,
        &bytes,
        crate::update::detect_release_platform(),
    )?;
    Ok(Some(AdmittedComponents {
        bytes,
        manifest,
        admission,
        _writer: writer,
    }))
}

/// The Browser image from a signed release that predates capsule records.
/// The signature is still checked. Capsule launch does not use this reader.
fn admit_pre_records_browser_image(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<AdmittedComponents> {
    let source = installed_release_source(data_dir)?
        .context(say!("cli.browser_local_engine_requires_an_installed"))?;
    let writer = match context {
        FirstPartyCarrierContext::Runtime => Some(
            crate::install_transaction::acquire_installed_writer(data_dir)?.ok_or_else(|| {
                anyhow::anyhow!("capsule acquisition requires its installation writer")
            })?,
        ),
        FirstPartyCarrierContext::Setup => None,
    };
    let binary = fs::canonicalize(&source.install_path)?;
    let (_release, bytes) =
        crate::installed_release::read_signed_release(data_dir, &binary, &source, false, false)
            .context(crate::installed_release::REPAIR)?;
    let manifest: ComponentsManifest = serde_json::from_slice(&bytes)?;
    let admission = crate::capsule_record::Admission::pre_records_browser_image(&manifest)?;
    Ok(AdmittedComponents {
        bytes,
        manifest,
        admission,
        _writer: writer,
    })
}

/// A Home started by an older update controller can have the new provider but
/// still lack its private tool pair. The controller owns the writer through
/// readiness and rollback. Only the accepted Home may import this prerequisite.
pub async fn prepare_installed_home_media(data_dir: &Path) -> anyhow::Result<()> {
    let Some(source) = installed_release_source(data_dir)? else {
        return Ok(());
    };
    let binary = Path::new(&source.install_path);
    let admitted = loop {
        if !crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
            match admit_installed_components(data_dir, FirstPartyCarrierContext::Runtime) {
                Ok(Some(admitted)) => break admitted,
                Ok(None) => return Ok(()),
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
                        || crate::install_transaction::InstallTransaction::has_pending_recovery(
                            binary,
                        ) => {}
                Err(error) => return Err(error),
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    };
    if crate::protected_content_runtime::protected_content_enabled(data_dir)
        && home_profile_includes_media(&admitted.manifest)
    {
        let platform = detect_platform();
        let mut wait = std::time::Duration::from_millis(500);
        while let Err(error) = prepare_selected_component_prerequisites(
            data_dir,
            &admitted.manifest,
            &platform,
            &[String::from("media-provider")],
            None,
            &admitted.admission,
            FirstPartyCarrierContext::Runtime,
        )
        .await
        {
            // A tool that did not answer yet is not a broken one. Nobody waits
            // here, so Home asks again, each time after a longer rest.
            if !crate::protected_content_runtime::media_tool_gave_no_answer(&error) {
                return Err(error);
            }
            tracing::info!("{error}; asking again in {wait:?}");
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(std::time::Duration::from_secs(60));
        }
    }
    Ok(())
}

fn home_profile_includes_media(manifest: &ComponentsManifest) -> bool {
    manifest.profiles.get("home").is_some_and(|profile| {
        profile
            .components
            .iter()
            .any(|name| name == "media-provider")
    })
}

/// Each component of the installed signed release whose row for this platform
/// matches its capsule record, with the publisher DID that signed the record.
/// Empty for a source Home. A signed release must provide v2 records.
pub(crate) fn installed_release_signers(
    data_dir: &Path,
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let Some(source) = installed_release_source(data_dir)? else {
        return Ok(Default::default());
    };
    let binary = fs::canonicalize(&source.install_path)?;
    let (release, components) =
        crate::installed_release::read_signed_release(data_dir, &binary, &source, false, true)?;
    let (manifest, admission) = crate::capsule_record::admit_release(
        &release,
        &source.publisher_dids,
        &components,
        crate::update::detect_release_platform(),
    )?;
    let records = admission
        .records()
        .ok_or(crate::capsule_record::UpdateRequired)?;
    let platform = detect_platform();
    Ok(manifest
        .external
        .iter()
        .filter_map(|(name, component)| {
            let info = resolve_platform_info(component, &platform)?;
            Some((name.clone(), records.signer(name, info)?.to_owned()))
        })
        .collect())
}

/// The admitted row `name`/`info` of `admitted`, or, on a Home shown to have no
/// signed release, of its local manifest `local`.
pub(crate) fn admitted_row(
    data_dir: &Path,
    admitted: Option<&AdmittedComponents>,
    local: &ComponentsManifest,
    name: &str,
    info: &PlatformInfo,
) -> anyhow::Result<crate::capsule_record::AdmittedRow> {
    match admitted {
        Some(admitted) => admitted.admission.row(name, info),
        None => crate::capsule_record::Admission::unsigned_home(data_dir, local)?.row(name, info),
    }
}

#[derive(Debug)]
pub(crate) struct CapsuleAdmissionRefused(pub(crate) anyhow::Error);

impl std::fmt::Display for CapsuleAdmissionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for CapsuleAdmissionRefused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Admission failures stay a named refusal, except a pre-records Home.
/// Callers match `UpdateRequired` on the error they receive. Wrapping that
/// type would hide it: `anyhow`'s downcast sees the outer error only.
pub(crate) fn capsule_admission_error(err: anyhow::Error) -> anyhow::Error {
    if err.is::<crate::capsule_record::UpdateRequired>() {
        err
    } else {
        CapsuleAdmissionRefused(err).into()
    }
}

pub(crate) async fn ensure_capsule_component_for_home_launch(
    data_dir: &Path,
    name: &str,
) -> anyhow::Result<CapsuleComponentEnsure> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("capsule component name is required");
    }

    let manifest_path = data_dir.join("components.json");
    let manifest_bytes = match fs::read(&manifest_path) {
        Ok(bytes) => bytes,
        Err(_) => {
            verify_installed_launch_closure(data_dir, name)
                .await
                .map_err(capsule_admission_error)?;
            return Ok(CapsuleComponentEnsure {
                name: name.to_string(),
                status: "skipped".to_string(),
                detail: Some(
                    "installed components manifest unavailable; using local capsule tree"
                        .to_string(),
                ),
            });
        }
    };
    let manifest: ComponentsManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| anyhow::anyhow!("invalid {}: {}", manifest_path.display(), err))?;

    let Some(component) = manifest.external.get(name) else {
        verify_installed_launch_closure(data_dir, name)
            .await
            .map_err(capsule_admission_error)?;
        return Ok(CapsuleComponentEnsure {
            name: name.to_string(),
            status: "skipped".to_string(),
            detail: Some("not a setup-managed capsule component".to_string()),
        });
    };
    let platform = detect_platform();
    let platform_info = resolve_platform_info(component, &platform).ok_or_else(|| {
        anyhow::anyhow!("capsule component '{name}' is not available for {platform}")
    })?;
    let install_path = resolve_install_path(component, Some(platform_info))
        .ok_or_else(|| anyhow::anyhow!("capsule component '{name}' is missing install_path"))?;
    validate_capsule_component_install_path(name, install_path)?;

    // Launch reads the complete signed closure, including on upgraded Homes.
    // An installed capsule is judged in place. A missing archive, a folder, a
    // link, or a special file is a failed closure, not a fresh install.
    let install_state =
        component_install_state_for_name(&manifest, data_dir, name, component, Some(platform_info));
    if matches!(install_state, InstallState::Installed) {
        verify_installed_launch_closure(data_dir, name)
            .await
            .map_err(capsule_admission_error)?;
        if name == "browser" {
            browser_config::ensure_host_components_for_window(data_dir, &manifest, &platform)
                .await?;
        }
        return Ok(CapsuleComponentEnsure {
            name: name.to_string(),
            status: "installed".to_string(),
            detail: None,
        });
    }

    let admitted = admit_installed_components(data_dir, FirstPartyCarrierContext::Runtime)
        .map_err(capsule_admission_error)?;

    validate_capsule_package_identity(name, manifest.capsules.get(name), platform_info)?;
    if platform_info.strategy.as_deref() == Some("source-build") {
        anyhow::bail!(
            "capsule component '{name}' requires a source build and cannot be JIT materialized"
        );
    }
    if platform_info.strategy.as_deref() == Some("local-copy") {
        anyhow::bail!("capsule component '{name}' uses local-copy and cannot be JIT materialized");
    }
    // The row comes from the admitted bytes; the writer keeps them installed
    // until this capsule is written.

    anyhow::ensure!(
        admitted
            .as_ref()
            .is_none_or(|admitted| admitted.bytes == manifest_bytes),
        say!("cli.installed_components_differ_from_the_signed")
    );

    let row = admitted_row(data_dir, admitted.as_ref(), &manifest, name, platform_info)
        .map_err(capsule_admission_error)?;
    let dest = data_dir.join(install_path);
    download_component(data_dir, &row, &dest, FirstPartyCarrierContext::Runtime).await?;
    write_cache_metadata(&manifest, Some(platform_info), &platform, name, &dest)?;
    record_install_cid(data_dir, &dest, &dest);
    // A first install is admitted only when the folder matches the signed
    // record, the same comparison an already-installed launch makes.
    verify_installed_launch_closure(data_dir, name)
        .await
        .map_err(capsule_admission_error)?;
    drop(admitted);

    let installed_manifest = dest.join("capsule.json");
    let manifest_bytes =
        elastos_common::capsule_manifest_file::read(&installed_manifest).map_err(|err| {
            anyhow::anyhow!("materialized capsule '{name}' is missing capsule.json: {err}")
        })?;
    let capsule_manifest =
        crate::bundle_admission::ordinary_manifest(&manifest_bytes).map_err(|err| {
            anyhow::anyhow!("materialized capsule '{name}' has invalid capsule.json: {err}")
        })?;
    capsule_manifest.validate().map_err(|err| {
        anyhow::anyhow!("materialized capsule '{name}' failed manifest validation: {err}")
    })?;
    if capsule_manifest.name != name {
        anyhow::bail!(
            "materialized capsule name mismatch: requested '{}', package declared '{}'",
            name,
            capsule_manifest.name
        );
    }
    if name == "browser" {
        browser_config::ensure_host_components_for_window(data_dir, &manifest, &platform).await?;
    }

    Ok(CapsuleComponentEnsure {
        name: name.to_string(),
        status: "materialized".to_string(),
        detail: match install_state {
            InstallState::Missing => Some("installed package was missing".to_string()),
            InstallState::Stale(reason) => Some(format!("installed package was stale: {reason}")),
            InstallState::Installed => None,
        },
    })
}

async fn ensure_component_capsule_metadata(
    data_dir: &Path,
    name: &str,
    component: &Component,
    platform: &str,
    admission: &crate::capsule_record::Admission,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    let Some((platform_info, install_path)) = capsule_metadata_target(name, component, platform)?
    else {
        return Ok(());
    };
    let dest = data_dir.join(install_path);
    if !progress::reporting() {
        println!("[install] {} capsule metadata ...", name);
    }
    let row = admission.row(name, platform_info)?;
    download_component(data_dir, &row, &dest, carrier_context).await?;
    write_platform_cache_metadata(platform_info, &dest)?;
    write_archive_executable_receipt(component, platform, platform_info, &dest)?;
    refuse_stale_capsule_metadata(name, component, &dest)?;
    record_installed_capsule_folder(data_dir, &dest);
    Ok(())
}

/// The in-place writer's verdict on written capsule metadata. With capsule
/// records (on Unix), a CLI update's pre-write stage applies it to the staged
/// copy first, so the two refuse alike; without records the writer's verdict,
/// after the artifact write, is the only one.
fn refuse_stale_capsule_metadata(
    name: &str,
    component: &Component,
    dest: &Path,
) -> anyhow::Result<()> {
    match installed_component_capsule_metadata_stale_reason(name, component, dest) {
        Some(reason) => {
            anyhow::bail!("installed capsule metadata '{name}' failed validation: {reason}")
        }
        None => Ok(()),
    }
}

/// The capsule metadata row and destination the writer installs, or the
/// writer's refusal. The pre-write stage reads the same, so the two agree.
fn capsule_metadata_target<'a>(
    name: &str,
    component: &'a Component,
    platform: &str,
) -> anyhow::Result<Option<(&'a PlatformInfo, &'a str)>> {
    let Some(metadata) = component.capsule_metadata.as_ref() else {
        return Ok(None);
    };
    let platform_info = resolve_component_capsule_metadata_platform_info(metadata, platform)
        .ok_or_else(|| {
            anyhow::anyhow!("provider capsule metadata '{name}' is not available for {platform}")
        })?;
    let install_path =
        resolve_component_capsule_metadata_install_path(metadata, Some(platform_info)).ok_or_else(
            || anyhow::anyhow!("provider capsule metadata '{name}' is missing install_path"),
        )?;
    validate_capsule_component_install_path(name, install_path)?;
    if platform_info.strategy.as_deref() == Some("source-build") {
        anyhow::bail!(
            "provider capsule metadata '{name}' requires a source build and cannot be setup-managed"
        );
    }
    if platform_info.strategy.as_deref() == Some("local-copy") {
        anyhow::bail!(
            "provider capsule metadata '{name}' uses local-copy and cannot be setup-managed"
        );
    }
    Ok(Some((platform_info, install_path)))
}

fn validate_capsule_package_identity(
    name: &str,
    entry: Option<&CapsuleEntry>,
    platform_info: &PlatformInfo,
) -> anyhow::Result<()> {
    let registry_cid = entry.map(|entry| entry.cid.trim()).unwrap_or_default();
    let platform_cid = platform_info
        .cid
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    let cid = if platform_cid.is_empty() {
        registry_cid
    } else {
        platform_cid
    };
    if cid.is_empty() {
        anyhow::bail!("capsule component '{name}' is missing package CID");
    }
    if cid::Cid::try_from(cid).is_err() {
        anyhow::bail!("capsule component '{name}' has invalid package CID");
    }
    if !registry_cid.is_empty() && !platform_cid.is_empty() && platform_cid != registry_cid {
        anyhow::bail!(
            "capsule component '{name}' platform package CID does not match registry CID"
        );
    }
    let platform_checksum = platform_info
        .checksum
        .as_deref()
        .map(str::trim)
        .filter(|checksum| !checksum.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("capsule component '{name}' is missing platform archive checksum")
        })?;
    let Some(platform_sha256) = platform_checksum.strip_prefix("sha256:") else {
        anyhow::bail!("capsule component '{name}' platform archive checksum must be sha256");
    };
    if let Some(entry) = entry {
        if entry.sha256.trim().is_empty() {
            anyhow::bail!("capsule component '{name}' is missing package archive sha256");
        }
        let registry_sha256 = entry
            .sha256
            .trim()
            .strip_prefix("sha256:")
            .unwrap_or_else(|| entry.sha256.trim());
        if registry_sha256 != platform_sha256 {
            anyhow::bail!(
                "capsule component '{name}' package sha256 does not match platform archive checksum"
            );
        }
    }
    Ok(())
}

pub(crate) fn capsule_component_has_release_identity(data_dir: &Path, name: &str) -> bool {
    let Ok(manifest_bytes) = fs::read(data_dir.join("components.json")) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_slice::<ComponentsManifest>(&manifest_bytes) else {
        return false;
    };
    let Some(component) = manifest.external.get(name) else {
        return false;
    };
    let platform = detect_platform();
    let Some(platform_info) = resolve_platform_info(component, &platform) else {
        return false;
    };
    package_identity_is_present(manifest.capsules.get(name), platform_info)
}

/// Admit an unsigned capsule at `dir` only when setup installed it there from
/// this Home's signed release: `components.json` matches the publisher-signed
/// release, and its folder walk CID matches its signed capsule record.
pub(crate) fn verify_installed_release_capsule(
    data_dir: &Path,
    name: &str,
    dir: &Path,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        futures_lite::future::block_on(admit_installed_release_capsule(data_dir, name, dir))
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, name, dir);
        anyhow::bail!(say!("cli.signed_capsule_launch_verification_is"))
    }
}

/// Verify the signed release folder and its pinned closure before a launch.
#[cfg(unix)]
pub(crate) async fn admit_installed_release_capsule(
    data_dir: &Path,
    name: &str,
    dir: &Path,
) -> anyhow::Result<()> {
    let pins = installed_launch_release_pins(data_dir)
        .map_err(|error| {
            if error.is::<crate::capsule_record::UpdateRequired>() {
                let sentence = error.to_string();
                error.context(format!("capsule '{name}': {sentence}"))
            } else {
                error
            }
        })?
        .ok_or(crate::bundle_admission::BundleRefusal::Unsigned)?;
    let row = pins.resolve(name, false)?;
    let signed = data_dir.join(
        row.info()
            .install_path
            .as_deref()
            .context("signed capsule has no install path")?,
    );
    let signed = crate::capsule_record::canonical_install_path(&signed)
        .context("capsule is outside its signed destination")?;
    let asked = crate::capsule_record::canonical_install_path(dir)
        .context("capsule is outside its signed destination")?;
    anyhow::ensure!(signed == asked, "capsule is outside its signed destination");
    judge_installed_closure(data_dir, data_dir, &row, &pins)
        .await
        .map(|_| ())
}

fn package_identity_is_present(entry: Option<&CapsuleEntry>, platform_info: &PlatformInfo) -> bool {
    let cid_present = platform_info
        .cid
        .as_deref()
        .map(str::trim)
        .is_some_and(|value| !value.is_empty())
        || entry
            .map(|entry| !entry.cid.trim().is_empty())
            .unwrap_or(false);
    let checksum_present = platform_info
        .checksum
        .as_deref()
        .map(str::trim)
        .is_some_and(|value| !value.is_empty())
        || entry
            .map(|entry| !entry.sha256.trim().is_empty())
            .unwrap_or(false);
    cid_present && checksum_present
}

fn validate_capsule_component_install_path(name: &str, install_path: &str) -> anyhow::Result<()> {
    let path = Path::new(install_path);
    if path.is_absolute() {
        anyhow::bail!("capsule component '{name}' install_path must be relative");
    }
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        anyhow::bail!("capsule component '{name}' install_path must not escape data_dir");
    }
    let mut components = path.components();
    if components.next() != Some(std::path::Component::Normal("capsules".as_ref())) {
        anyhow::bail!("capsule component '{name}' install_path must be under capsules/");
    }
    if path.file_name().and_then(|value| value.to_str()) != Some(name) {
        anyhow::bail!("capsule component '{name}' install_path must end with the capsule name");
    }
    // A capsule lies inside capsules/, never the whole folder.
    refuse_unsafe_install_path(name, install_path)?;
    Ok(())
}

fn effective_component_install_state_for_name(
    manifest: &ComponentsManifest,
    data_dir: &Path,
    name: &str,
    component: &Component,
    platform_info: Option<&PlatformInfo>,
    platform: &str,
) -> InstallState {
    let state =
        component_install_state_for_name(manifest, data_dir, name, component, platform_info);
    if !matches!(state, InstallState::Installed) {
        return state;
    }
    match capsule_metadata_install_state_for_name(data_dir, name, component, platform) {
        Some(InstallState::Installed) | None => InstallState::Installed,
        Some(InstallState::Missing) => InstallState::Stale(
            "provider capsule metadata missing from installed bundle".to_string(),
        ),
        Some(InstallState::Stale(reason)) => InstallState::Stale(reason),
    }
}

fn component_install_state_for_name(
    manifest: &ComponentsManifest,
    data_dir: &Path,
    name: &str,
    component: &Component,
    platform_info: Option<&PlatformInfo>,
) -> InstallState {
    if name == browser_vm_image::NAME {
        if !data_dir.join(browser_vm_image::INSTALL_PATH).exists() {
            return InstallState::Missing;
        }
        return match browser_vm_image::component_info(manifest, &detect_platform())
            .and_then(|info| browser_vm_image::verify_installed(data_dir, info, &detect_platform()))
        {
            Ok(()) => InstallState::Installed,
            Err(err) => InstallState::Stale(format!(
                say!("cli.browser_image_set_requires_repair_err"),
                err = err
            )),
        };
    }
    #[cfg(unix)]
    if name == "llama-server"
        && platform_info
            .and_then(|info| info.binary_path.as_ref())
            .is_some()
    {
        let Some(path) = resolve_install_path(component, platform_info) else {
            return InstallState::Missing;
        };
        let bundle = data_dir.join(path);
        if !bundle.exists() {
            return InstallState::Missing;
        }
        let result = local_model_engine_receipt_args(component, platform_info.unwrap()).and_then(
            |(version, checksum, binary)| {
                local_model_engine_receipt::verify(
                    &bundle,
                    version,
                    &detect_platform(),
                    checksum,
                    binary,
                )
            },
        );
        return match result {
            Ok(()) => InstallState::Installed,
            Err(err) => {
                InstallState::Stale(format!("llama-server bundle verification failed: {err}"))
            }
        };
    }

    let base = component_install_state(data_dir, component, platform_info);
    if !matches!(base, InstallState::Installed) {
        return base;
    }

    let Some(path) = resolve_install_path(component, platform_info) else {
        return base;
    };
    let install_root = data_dir.join(path);
    if !install_root.is_dir() {
        return base;
    }
    // Ordinary tool bundles retain archive identity without capsule metadata.
    if !manifest.capsules.contains_key(name) && !Path::new(path).starts_with("capsules") {
        return base;
    }
    if !install_root.join("capsule.json").is_file() {
        return InstallState::Stale("capsule metadata missing from installed bundle".to_string());
    }
    if let Some(reason) = installed_capsule_bundle_stale_reason(name, &install_root) {
        return InstallState::Stale(reason);
    }

    let Some(entry) = manifest.capsules.get(name) else {
        return base;
    };

    let cached_cid = fs::read_to_string(install_root.join(CACHED_CID_FILE))
        .ok()
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if cached_cid != entry.cid {
        return InstallState::Stale("capsule cache CID metadata missing or stale".to_string());
    }

    if !entry.sha256.is_empty() {
        let cached_sha = read_artifact_sha256_receipt(&install_root).unwrap_or_default();
        if cached_sha != entry.sha256 {
            return InstallState::Stale(
                "capsule cache checksum metadata missing or stale".to_string(),
            );
        }
    }

    base
}

fn capsule_metadata_install_state_for_name(
    data_dir: &Path,
    name: &str,
    component: &Component,
    platform: &str,
) -> Option<InstallState> {
    let metadata = component.capsule_metadata.as_ref()?;
    let Some(platform_info) = resolve_component_capsule_metadata_platform_info(metadata, platform)
    else {
        return Some(InstallState::Stale(format!(
            "provider capsule metadata is not available for {platform}"
        )));
    };
    let install_path =
        resolve_component_capsule_metadata_install_path(metadata, Some(platform_info))
            .unwrap_or_default();
    if install_path.is_empty() {
        return Some(InstallState::Stale(
            "provider capsule metadata install_path is missing".to_string(),
        ));
    }
    if let Err(err) = validate_capsule_component_install_path(name, install_path) {
        return Some(InstallState::Stale(format!(
            "provider capsule metadata path is invalid: {err}"
        )));
    }

    let install_root = data_dir.join(install_path);
    if !install_root.exists() {
        return Some(InstallState::Missing);
    }
    if !install_root.is_dir() {
        return Some(InstallState::Stale(
            "provider capsule metadata install path is not a directory".to_string(),
        ));
    }
    if let Some(reason) =
        extracted_bundle_cache_stale_reason(&install_root, platform_info).or_else(|| {
            installed_component_capsule_metadata_stale_reason(name, component, &install_root)
        })
    {
        return Some(InstallState::Stale(reason));
    }
    if archive_executable_receipt_missing(data_dir, name, component, platform) {
        return Some(InstallState::Stale(
            "archive executable receipt missing".to_string(),
        ));
    }
    Some(InstallState::Installed)
}

/// Whether the capsule metadata of a single-file archive component lacks the
/// executable record that setup binds when it extracts the verified archive.
fn archive_executable_receipt_missing(
    data_dir: &Path,
    name: &str,
    component: &Component,
    platform: &str,
) -> bool {
    let Some(metadata) = component.capsule_metadata.as_ref() else {
        return false;
    };
    let Some(metadata_info) = resolve_component_capsule_metadata_platform_info(metadata, platform)
        .filter(|metadata_info| {
            resolve_platform_info(component, platform)
                .and_then(|info| archive_executable_in_capsule_metadata(info, metadata_info))
                .is_some()
        })
    else {
        return false;
    };
    let Some(install_path) =
        resolve_component_capsule_metadata_install_path(metadata, Some(metadata_info))
            .filter(|path| validate_capsule_component_install_path(name, path).is_ok())
    else {
        return false;
    };
    !data_dir
        .join(install_path)
        .join(CACHED_EXECUTABLE_SHA_FILE)
        .is_file()
}

fn installed_capsule_bundle_stale_reason(name: &str, install_root: &Path) -> Option<String> {
    let manifest_bytes =
        match elastos_common::capsule_manifest_file::read(&install_root.join("capsule.json")) {
            Ok(bytes) => bytes,
            Err(err) => return Some(format!("capsule metadata is unreadable: {err}")),
        };
    let manifest = match crate::bundle_admission::ordinary_manifest(&manifest_bytes) {
        Ok(manifest) => manifest,
        Err(err) => return Some(format!("capsule metadata is invalid: {err}")),
    };
    if let Err(err) = manifest.validate() {
        return Some(format!("capsule metadata failed validation: {err}"));
    }
    if manifest.name != name {
        return Some(format!(
            "capsule metadata name mismatch: expected '{}', found '{}'",
            name, manifest.name
        ));
    }
    if matches!(
        manifest.execution_type(),
        elastos_common::CapsuleType::Wasm
            | elastos_common::CapsuleType::WebProjection
            | elastos_common::CapsuleType::Data
    ) && !install_root.join(&manifest.entrypoint).is_file()
    {
        return Some(format!(
            "capsule entrypoint missing from installed bundle: {}",
            manifest.entrypoint
        ));
    }
    None
}

fn installed_component_capsule_metadata_stale_reason(
    name: &str,
    component: &Component,
    install_root: &Path,
) -> Option<String> {
    let manifest_bytes =
        match elastos_common::capsule_manifest_file::read(&install_root.join("capsule.json")) {
            Ok(bytes) => bytes,
            Err(err) => return Some(format!("capsule metadata is unreadable: {err}")),
        };
    let manifest = match crate::bundle_admission::ordinary_manifest(&manifest_bytes) {
        Ok(manifest) => manifest,
        Err(err) => return Some(format!("capsule metadata is invalid: {err}")),
    };
    if let Err(err) = manifest.validate() {
        return Some(format!("capsule metadata failed validation: {err}"));
    }
    if manifest.name != name {
        return Some(format!(
            "capsule metadata name mismatch: expected '{}', found '{}'",
            name, manifest.name
        ));
    }
    if name == "shell" && component.provider_runtime.is_none() {
        // The native shell lives in bin/. Its metadata archive carries the
        // shell contract, not a second executable or a MicroVM image.
        if manifest.role != elastos_common::CapsuleRole::Shell {
            return Some("shell capsule metadata role must be shell".to_string());
        }
        return None;
    }
    if component.provider_runtime.is_none() {
        // Content metadata describes bytes, not a provider or an execution grant.
        if !manifest.active_fields().is_empty() {
            return Some("capsule metadata must be passive content/data".to_string());
        }
        if let Err(err) = elastos_common::validate_model_content_path(&manifest.entrypoint) {
            return Some(format!("passive capsule entrypoint is invalid: {err}"));
        }
        let mut entrypoint = install_root.to_path_buf();
        for part in Path::new(&manifest.entrypoint).components() {
            entrypoint.push(part);
            match fs::symlink_metadata(&entrypoint) {
                Ok(metadata) if !metadata.file_type().is_symlink() => {}
                _ => return Some("passive capsule entrypoint is missing or aliased".to_string()),
            }
        }
        if !entrypoint.is_file() {
            return Some("passive capsule entrypoint is not a regular file".to_string());
        }
        return None;
    }
    if manifest.role != elastos_common::CapsuleRole::Provider {
        return Some("capsule metadata role must be provider".to_string());
    }
    if manifest.execution_type() != elastos_common::CapsuleType::NativeProvider {
        return Some("provider capsule metadata type must be native-provider".to_string());
    }
    let Some(icon_dir) = manifest
        .icon
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Some("provider capsule metadata icon path is missing".to_string());
    };
    if Path::new(icon_dir).components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Some("provider capsule metadata icon path escapes the capsule".to_string());
    }
    for size in PROVIDER_ICON_SIZES {
        let icon_path = install_root.join(icon_dir).join(format!("icon-{size}.png"));
        if !icon_path.is_file() {
            return Some(format!(
                "provider capsule metadata icon asset is missing: {}",
                icon_path
                    .strip_prefix(install_root)
                    .unwrap_or(&icon_path)
                    .display()
            ));
        }
    }
    None
}

fn write_cache_metadata(
    manifest: &ComponentsManifest,
    platform_info: Option<&PlatformInfo>,
    platform: &str,
    name: &str,
    dest: &Path,
) -> anyhow::Result<()> {
    #[cfg(not(unix))]
    let _ = platform;
    #[cfg(unix)]
    let staged = dest
        .parent()
        .zip(dest.file_name())
        .filter(|_| name == "llama-server")
        .map(|(parent, leaf)| replacement_scratch(parent, leaf))
        .filter(|scratch| scratch.is_dir());
    #[cfg(not(unix))]
    let staged: Option<PathBuf> = None;
    if !dest.is_dir() && staged.is_none() {
        return Ok(());
    }
    if name == "home-cli" {
        let executable = dest.join("bin/home-cli");
        anyhow::ensure!(
            executable.is_file(),
            say!("cli.home_cli_executable_missing_from_signed")
        );
        fs::write(
            dest.join(CACHED_EXECUTABLE_SHA_FILE),
            format!("{}\n", bare_sha256(&compute_sha256_checksum(&executable)?)),
        )?;
    }

    #[cfg(unix)]
    if name == "llama-server"
        && platform_info
            .and_then(|info| info.binary_path.as_ref())
            .is_some()
    {
        let component = manifest.external.get(name).ok_or_else(|| {
            anyhow::anyhow!("llama-server is missing from the component manifest")
        })?;
        let (version, checksum, binary) =
            local_model_engine_receipt_args(component, platform_info.unwrap())?;
        let tree = staged.as_deref().unwrap_or(dest);
        if platform == "linux-arm64" && platform_info.unwrap().release_path.is_some() {
            let executable_checksum = signed_executable_checksum(platform_info.unwrap())
                .ok_or_else(|| {
                    anyhow::anyhow!(say!("cli.arm64_model_engine_signed_executable_digest"))
                })?;
            let checked = elastos_runtime::provider::CheckedExecutable::pinned(
                &tree.join(binary),
                executable_checksum,
            )
            .map_err(anyhow::Error::msg)?;
            #[cfg(not(target_os = "linux"))]
            let checked = checked.with_home_data_dir(tree);
            probe_arm64_model_engine(&checked, arm64_model_probe_timeout(staged.is_some()))?;
        }
        if staged.is_none()
            && dest.is_dir()
            && local_model_engine_receipt::verify(dest, version, platform, checksum, binary).is_ok()
        {
            let install_path = resolve_install_path(component, platform_info)
                .ok_or_else(|| anyhow::anyhow!("local model engine install path is unavailable"))?;
            protect_local_model_engine_install_parents(dest, install_path)?;
            return Ok(());
        }
        local_model_engine_receipt::write(tree, version, platform, checksum, binary)?;
        if let Some(scratch) = staged.as_deref() {
            sync_path(scratch)?;
            replace_directory(scratch, dest)?;
            if let Some(parent) = dest.parent() {
                sync_path(parent)?;
            }
            remove_path(scratch)?;
        }
        let install_path = resolve_install_path(component, platform_info)
            .ok_or_else(|| anyhow::anyhow!("local model engine install path is unavailable"))?;
        protect_local_model_engine_install_parents(dest, install_path)?;
        return Ok(());
    }

    if let Some(entry) = manifest.capsules.get(name) {
        if entry.cid.trim().is_empty() || !dest.join("capsule.json").is_file() {
            return Ok(());
        }

        fs::write(
            dest.join(CACHED_CID_FILE),
            format!("{}\n", entry.cid.trim()),
        )?;
        if !entry.sha256.trim().is_empty() {
            write_artifact_sha256_receipt(dest, &entry.sha256)?;
        }
        return Ok(());
    }

    let Some(platform_info) = platform_info else {
        return Ok(());
    };
    write_platform_cache_metadata(platform_info, dest)
}

// Linux AArch64 HWCAP: FP16 scalar, FP16 SIMD and dot product.
#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), all(test, unix)))]
const ARM64_MODEL_HWCAP: u64 = (1 << 9) | (1 << 10) | (1 << 20);

#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), all(test, unix)))]
fn arm64_model_cpu_features_available(hwcap: u64) -> bool {
    hwcap & ARM64_MODEL_HWCAP == ARM64_MODEL_HWCAP
}

#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), all(test, unix)))]
fn arm64_model_elf_compatible(header: &[u8]) -> bool {
    header.len() >= 20
        && header.starts_with(b"\x7fELF\x02\x01\x01")
        && matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3)
        && u16::from_le_bytes([header[18], header[19]]) == 183
}

/// Public reasons an admitted model cannot run now. Each keeps the admitted
/// bytes; the UI names the next action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalModelExecutionUnavailable {
    UnsupportedHost,
    SourceEngineRequired,
    /// The admission is bound to an earlier catalogue head; one Use rebinds it
    /// to the current head without a new download.
    CatalogUpdated,
}

impl LocalModelExecutionUnavailable {
    #[cfg(unix)]
    pub(crate) fn public_class(self) -> &'static str {
        match self {
            Self::UnsupportedHost => "unsupported_host",
            Self::SourceEngineRequired => "source_engine_required",
            Self::CatalogUpdated => "catalog_updated",
        }
    }
}

impl std::fmt::Display for LocalModelExecutionUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnsupportedHost => "admitted model host profile is unavailable",
            Self::SourceEngineRequired => say!("cli.this_source_checkout_home_has_no_local_ai"),
            Self::CatalogUpdated => "catalog changed during preparation",
        })
    }
}

impl std::error::Error for LocalModelExecutionUnavailable {}

#[cfg(unix)]
fn local_model_engine_acquisition_refusal(
    info: &PlatformInfo,
) -> Option<LocalModelExecutionUnavailable> {
    matches!(
        info.strategy.as_deref(),
        Some("source-build") | Some("local-copy")
    )
    .then_some(LocalModelExecutionUnavailable::SourceEngineRequired)
}

#[cfg(any(all(target_os = "linux", target_arch = "aarch64"), all(test, unix)))]
fn require_arm64_model_cpu_features(hwcap: u64) -> anyhow::Result<()> {
    if !arm64_model_cpu_features_available(hwcap) {
        return Err(
            anyhow::anyhow!(say!("cli.arm64_llama_server_requires_dot_product_and"))
                .context(LocalModelExecutionUnavailable::UnsupportedHost),
        );
    }
    Ok(())
}

/// Parts that no profile names and that this Home has from another release. A model
/// brings the local AI engine like this. An update in System renews them, so the
/// install command does too: else such a part stays, and this release refuses it.
fn stale_beside_profile(
    manifest: &ComponentsManifest,
    data_dir: &Path,
    platform: &str,
    selected: &[String],
) -> Vec<String> {
    let mut beside: Vec<_> = manifest
        .external
        .iter()
        .filter(|(name, component)| {
            let info = resolve_platform_info(component, platform);
            *name != browser_vm_image::NAME
                && !selected.contains(name)
                && info
                    .is_some_and(|info| matches!(info.strategy.as_deref(), None | Some("prebuilt")))
                && matches!(
                    effective_component_install_state_for_name(
                        manifest, data_dir, name, component, info, platform,
                    ),
                    InstallState::Stale(_)
                )
        })
        .map(|(name, _)| name.clone())
        .collect();
    beside.sort();
    beside
}

/// A host without the engine's CPU profile still gets a working Home: setup
/// drops the local engine and Marketplace reports `unsupported_host` instead.
fn skip_unsupported_local_engine(
    components: &mut Vec<String>,
    verify_host: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if !components.iter().any(|name| name == "llama-server") {
        return Ok(());
    }
    match verify_host() {
        Ok(()) => Ok(()),
        Err(error)
            if error.downcast_ref::<LocalModelExecutionUnavailable>()
                == Some(&LocalModelExecutionUnavailable::UnsupportedHost) =>
        {
            tell!("cli.local_ai_is_not_supported_on_this_device");
            components.retain(|name| name != "llama-server");
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn verify_arm64_model_host(platform: &str) -> anyhow::Result<()> {
    if platform != "linux-arm64" {
        return Ok(());
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        let available = unsafe { libc::getauxval(libc::AT_HWCAP) } as u64;
        require_arm64_model_cpu_features(available)?;
    }
    Ok(())
}

#[cfg(unix)]
fn arm64_model_probe_timeout(staged: bool) -> std::time::Duration {
    if staged {
        crate::update::INSTALLED_BINARY_VERSION_TIMEOUT
    } else {
        std::time::Duration::from_secs(10)
    }
}

#[cfg(unix)]
fn probe_arm64_model_engine(
    checked: &elastos_runtime::provider::CheckedExecutable,
    timeout: std::time::Duration,
) -> anyhow::Result<()> {
    #[cfg(test)]
    checked_bytes_swap_tests::PROBE_LIMIT.set(Some(timeout));
    let prepared = checked.verify_at_spawn().map_err(anyhow::Error::msg)?;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        let path = checked.path();
        verify_arm64_model_host("linux-arm64")?;
        let check_elf = |file: &Path| -> anyhow::Result<()> {
            let mut header = [0_u8; 20];
            fs::File::open(file)?.read_exact(&mut header)?;
            anyhow::ensure!(
                arm64_model_elf_compatible(&header),
                say!("cli.arm64_model_engine_bundle_contains_an"),
                file = file.display()
            );
            Ok(())
        };
        check_elf(path)?;
        let mut libraries = 0;
        for entry in fs::read_dir(
            path.parent()
                .ok_or_else(|| anyhow::anyhow!("engine path has no parent"))?,
        )? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().contains(".so") || !entry.file_type()?.is_file()
            {
                continue;
            }
            check_elf(&entry.path())?;
            libraries += 1;
        }
        anyhow::ensure!(
            libraries > 0,
            say!("cli.arm64_model_engine_libraries_are_missing")
        );
        let engine = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("engine path has no parent"))?;
        let plan = elastos_runtime::provider::FencePlan::helper(
            None,
            elastos_runtime::provider::HelperGrants {
                reads: vec![engine.to_path_buf()],
                ..Default::default()
            },
        )
        .map_err(anyhow::Error::msg)?;
        let mut command = tokio::process::Command::from(
            plan.command(prepared.exec_path())
                .map_err(anyhow::Error::msg)?,
        );
        command
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        prepared.configure_command(&mut command);
        let mut child =
            crate::install_transaction::retry_text_file_busy(|| command.as_std_mut().spawn())
                .map_err(|error| {
                    anyhow::anyhow!(
                        say!("cli.arm64_model_engine_cannot_start_error"),
                        error = error
                    )
                })?;
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                anyhow::ensure!(
                    status.success(),
                    say!("cli.arm64_model_engine_or_host_libraries_are")
                );
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!(say!("cli.arm64_model_engine_compatibility_probe_timed"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    #[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
    {
        let _ = (prepared, timeout);
        Ok(())
    }
}

#[cfg(unix)]
fn local_model_engine_receipt_args<'a>(
    component: &'a Component,
    platform_info: &'a PlatformInfo,
) -> anyhow::Result<(&'a str, &'a str, &'a str)> {
    Ok((
        component
            .version
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("llama-server bundle version is missing"))?,
        platform_info
            .checksum
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("llama-server bundle checksum is missing"))?,
        platform_info
            .binary_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("llama-server bundle binary path is missing"))?,
    ))
}

/// A read-only confinement boundary, separate from engine verification and
/// offer admission. It can precede installation of the exact pinned bundle.
#[cfg(unix)]
pub(crate) fn local_model_engine_confinement_bundle(
    data_dir: &Path,
    manifest: &ComponentsManifest,
) -> anyhow::Result<Option<PathBuf>> {
    let Some(component) = manifest.external.get("llama-server") else {
        return Ok(None);
    };
    let platform = detect_platform();
    let Some(info) = component.platforms.get(&platform) else {
        return Ok(None);
    };
    let (version, checksum, _) = local_model_engine_receipt_args(component, info)?;
    anyhow::ensure!(
        Path::new(version).components().count() == 1
            && Path::new(version)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            && checksum.strip_prefix("sha256:").is_some_and(
                |value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            ),
        "local model engine pin is invalid"
    );
    let expected = format!("libexec/llama.cpp/{version}/{platform}");
    // No Seatbelt read is granted over a version or platform part that is not
    // a plain name, such as `B10516` or `.cache`.
    refuse_unsafe_install_path("llama-server", &expected)?;
    anyhow::ensure!(
        resolve_install_path(component, Some(info)) == Some(expected.as_str()),
        "local model engine confinement path is invalid"
    );
    Ok(Some(data_dir.canonicalize()?.join(expected)))
}

#[cfg(unix)]
#[derive(PartialEq)]
pub(crate) struct LocalModelEngineIdentity {
    pub path: PathBuf,
    pub sha256: String,
    pub receipt_sha256: String,
}

/// Clear group/other write on install_path directories under the data dir.
/// Call this from the owned install/repair path only. Verification stays read-only.
#[cfg(unix)]
fn protect_local_model_engine_install_parents(
    bundle: &Path,
    install_path: &str,
) -> anyhow::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    use std::os::unix::io::AsRawFd;
    let relative = Path::new(install_path);
    anyhow::ensure!(
        !install_path.is_empty()
            && install_path.len() <= 4096
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
        "local model engine install path is invalid"
    );
    let mut data_dir = if bundle.is_absolute() {
        bundle.to_path_buf()
    } else {
        std::env::current_dir()?.join(bundle)
    };
    anyhow::ensure!(
        data_dir.ends_with(relative),
        "model engine parent is not protected"
    );
    for _ in relative.components() {
        data_dir = data_dir
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| anyhow::anyhow!("model engine parent is not protected"))?;
    }
    let data_dir = fs::canonicalize(data_dir)?;
    let mut path = data_dir.clone();
    for part in relative.components() {
        path.push(part.as_os_str());
        anyhow::ensure!(
            path.starts_with(&data_dir),
            "model engine parent is not protected"
        );
        let dir = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|_| anyhow::anyhow!("model engine parent is not protected"))?;
        let metadata = dir.metadata()?;
        anyhow::ensure!(
            metadata.is_dir() && metadata.uid() == unsafe { libc::geteuid() },
            "model engine parent is not protected"
        );
        let mode = metadata.mode();
        if mode & 0o022 != 0 {
            let rc =
                unsafe { libc::fchmod(dir.as_raw_fd(), (mode as libc::mode_t & 0o7777) & !0o022) };
            anyhow::ensure!(rc == 0, "model engine parent is not protected");
        }
        let after = dir.metadata()?;
        anyhow::ensure!(
            after.is_dir()
                && after.uid() == unsafe { libc::geteuid() }
                && after.mode() & 0o022 == 0,
            "model engine parent is not protected"
        );
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn local_model_engine_receipt_identity(
    data_dir: &Path,
    manifest: &ComponentsManifest,
) -> anyhow::Result<LocalModelEngineIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let component = manifest
        .external
        .get("llama-server")
        .ok_or_else(|| anyhow::anyhow!("local model engine is unavailable"))?;
    let platform = detect_platform();
    let info = component
        .platforms
        .get(&platform)
        .ok_or_else(|| anyhow::anyhow!("local model engine platform is unavailable"))?;
    let install_path = resolve_install_path(component, Some(info))
        .ok_or_else(|| anyhow::anyhow!("local model engine install path is unavailable"))?;
    let relative = Path::new(install_path);
    anyhow::ensure!(
        !install_path.is_empty()
            && install_path.len() <= 4096
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
        "local model engine install path is invalid"
    );
    let mut bundle = data_dir.canonicalize()?;
    for part in relative.components() {
        bundle.push(part.as_os_str());
        let metadata = fs::symlink_metadata(&bundle).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                if let Some(refusal) = local_model_engine_acquisition_refusal(info) {
                    return anyhow::Error::new(error).context(refusal);
                }
            }
            error.into()
        })?;
        anyhow::ensure!(
            !metadata.file_type().is_symlink()
                && metadata.is_dir()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o022 == 0,
            "model engine parent is not protected"
        );
    }
    anyhow::ensure!(
        bundle.canonicalize()? == bundle,
        "local model engine bundle is aliased"
    );
    let (version, archive, binary) = local_model_engine_receipt_args(component, info)?;
    let (sha256, receipt_sha256) =
        local_model_engine_receipt::identity(&bundle, version, &platform, archive, binary)?;
    let path = bundle.join(binary);
    anyhow::ensure!(
        path.canonicalize()? == path,
        "local model engine executable is aliased"
    );
    Ok(LocalModelEngineIdentity {
        path,
        sha256,
        receipt_sha256,
    })
}

/// Acquire only a missing engine. A present, invalid bundle requires repair;
/// it must never be silently replaced or admitted for execution.
#[cfg(unix)]
pub(crate) async fn ensure_local_model_engine(
    data_dir: &Path,
    manifest_bytes: &[u8],
) -> anyhow::Result<LocalModelEngineIdentity> {
    use std::os::unix::fs::MetadataExt as _;

    let manifest: ComponentsManifest = serde_json::from_slice(manifest_bytes)?;
    let component = manifest
        .external
        .get("llama-server")
        .ok_or_else(|| anyhow::anyhow!("local model engine is unavailable"))?;
    let platform = detect_platform();
    let info = component
        .platforms
        .get(&platform)
        .ok_or_else(|| anyhow::anyhow!("local model engine platform is unavailable"))?;
    let install_path = resolve_install_path(component, Some(info))
        .ok_or_else(|| anyhow::anyhow!("local model engine install path is unavailable"))?;
    // The on-demand engine is in no profile: its path is refused by name
    // before anything is read, fetched or written.
    refuse_unsafe_install_path("llama-server", install_path)?;
    // An installed engine is verified against its receipt and used without
    // the installation writer, so a running update does not block model offers.
    match fs::symlink_metadata(data_dir.join(install_path)) {
        Ok(_) => return verified_local_model_engine(data_dir, &manifest),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // Source setup owns missing engines. Its recipe can have no release
    // archive, and reporting that prerequisite needs no installation writer.
    if let Some(refusal) = local_model_engine_acquisition_refusal(info) {
        return Err(refusal.into());
    }
    // URL-only engines are refused before record admission. A release that
    // lists a record for a path this row does not use is a different fault.
    info.release_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "llama-server must come from the signed release; URL-only engines are refused"
            )
        })?;
    let writer = crate::install_transaction::acquire_installed_writer(data_dir)?;
    let installed = if let Some(source) = installed_release_source(data_dir)? {
        let guard = writer.as_ref().ok_or_else(|| {
            anyhow::anyhow!("engine acquisition requires its installation writer")
        })?;
        let binary = fs::canonicalize(&source.install_path)?;
        let admitted = crate::installed_release::read_for_setup(data_dir, &binary, &source, guard)?;
        // The engine row, like every row, has exactly its signed capsule record.
        let (_, admission) = crate::capsule_record::admit_release(
            &admitted.release,
            &source.publisher_dids,
            manifest_bytes,
            crate::update::detect_release_platform(),
        )?;
        Some((source, binary, admitted, admission))
    } else {
        None
    };
    anyhow::ensure!(
        matches!(info.strategy.as_deref(), None | Some("prebuilt")) && info.extract_path.is_some(),
        "on-demand llama-server requires a signed prebuilt bundle"
    );
    let (source, binary, admitted, admission) = installed.ok_or_else(|| {
        anyhow::anyhow!("engine acquisition requires an installed signed release")
    })?;
    let guard = writer.as_ref().unwrap();
    let bundle = local_model_engine_confinement_bundle(data_dir, &manifest)?
        .ok_or_else(|| anyhow::anyhow!("local model engine is unavailable"))?;
    verify_arm64_model_host(&platform)?;
    let row = admission.row("llama-server", info)?;
    let bytes =
        fetch_first_party_component_via_carrier(data_dir, &row, FirstPartyCarrierContext::Runtime)
            .await?;
    let current = crate::installed_release::read_for_setup(data_dir, &binary, &source, guard)?;
    anyhow::ensure!(
        current.head == admitted.head
            && current.release == admitted.release
            && crate::api::capsule_inventory::read_model_catalog_file(
                data_dir,
                "components.json",
                4 * 1024 * 1024
            )? == manifest_bytes,
        "installed release inputs changed during engine acquisition"
    );
    // Check each parent before the archive installer can create descendants.
    let mut parent = data_dir.canonicalize()?;
    for part in Path::new(install_path).parent().unwrap().components() {
        parent.push(part.as_os_str());
        match fs::create_dir(&parent) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&parent)?;
        anyhow::ensure!(
            metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o022 == 0,
            "model engine parent is not protected"
        );
    }
    extract_from_tarball(data_dir, &bytes, &bundle, &row)?;
    write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle)?;
    verified_local_model_engine(data_dir, &manifest)
}

#[cfg(unix)]
pub(crate) fn verified_local_model_engine(
    data_dir: &Path,
    manifest: &ComponentsManifest,
) -> anyhow::Result<LocalModelEngineIdentity> {
    let identity = local_model_engine_receipt_identity(data_dir, manifest)?;
    let component = manifest
        .external
        .get("llama-server")
        .ok_or_else(|| anyhow::anyhow!("local model engine is unavailable"))?;
    let platform = detect_platform();
    let info = component
        .platforms
        .get(&platform)
        .ok_or_else(|| anyhow::anyhow!("local model engine platform is unavailable"))?;
    let (version, archive, binary) = local_model_engine_receipt_args(component, info)?;
    let install_path = resolve_install_path(component, Some(info))
        .ok_or_else(|| anyhow::anyhow!("local model engine install path is unavailable"))?;
    let relative = Path::new(install_path);
    anyhow::ensure!(
        !install_path.is_empty()
            && install_path.len() <= 4096
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
        "local model engine install path is invalid"
    );
    let bundle = data_dir.canonicalize()?.join(relative);
    anyhow::ensure!(
        identity.path == bundle.join(binary)
            && bundle.canonicalize()? == bundle
            && identity.path.canonicalize()? == identity.path,
        "local model engine install path is unavailable"
    );
    local_model_engine_receipt::verify(&bundle, version, &platform, archive, binary)?;
    verify_arm64_model_host(&platform)?;
    anyhow::ensure!(
        local_model_engine_receipt_identity(data_dir, manifest)? == identity
            && compute_sha256_checksum(&identity.path)? == identity.sha256,
        "model engine changed during verification"
    );
    Ok(identity)
}

fn extracted_bundle_cache_stale_reason(
    install_root: &Path,
    platform_info: &PlatformInfo,
) -> Option<String> {
    // Only an extracted bundle can be stale.
    platform_info.extract_path.as_ref()?;

    if let Some(expected_cid) = platform_info
        .cid
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        let cached_cid = fs::read_to_string(install_root.join(CACHED_CID_FILE))
            .ok()
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        if cached_cid != expected_cid {
            return Some("extracted bundle CID metadata missing or stale".to_string());
        }
    }
    if let Some(expected_checksum) = platform_info
        .checksum
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        let cached_sha = read_artifact_sha256_receipt(install_root).unwrap_or_default();
        if cached_sha != bare_sha256(expected_checksum) {
            return Some("extracted bundle checksum metadata missing or stale".to_string());
        }
    }
    None
}

/// Archive receipts hold the bare sha256 hex digest, as registry capsule entries do.
pub(crate) fn write_artifact_sha256_receipt(dir: &Path, checksum: &str) -> std::io::Result<()> {
    fs::write(
        dir.join(CACHED_ARTIFACT_SHA_FILE),
        format!("{}\n", bare_sha256(checksum.trim())),
    )
}

pub(crate) fn read_artifact_sha256_receipt(dir: &Path) -> std::io::Result<String> {
    let receipt = fs::read_to_string(dir.join(CACHED_ARTIFACT_SHA_FILE))?;
    // Installed Homes keep receipts that earlier releases wrote with the `sha256:` prefix.
    Ok(bare_sha256(receipt.trim()).to_string())
}

fn bare_sha256(checksum: &str) -> &str {
    checksum.strip_prefix("sha256:").unwrap_or(checksum)
}

/// The file beside the installed capsule folder `dir` that holds the CID the
/// Runtime's bundle walk gave for that folder when an install wrote it. It
/// sits outside the folder, so a later walk of the folder names the same bytes.
pub(crate) fn install_cid_record(dir: &Path) -> anyhow::Result<PathBuf> {
    let name = folder_name(dir)
        .ok_or_else(|| anyhow::anyhow!("capsule folder {} has no name", dir.display()))?;
    let mut record = std::ffi::OsString::from(".");
    record.push(name);
    record.push(".elastos-install-cid");
    if dir.file_name().is_none() {
        Ok(fs::canonicalize(dir)?.with_file_name(record))
    } else {
        Ok(dir.with_file_name(record))
    }
}

/// Whether an install writes this file about the folders beside it: the CID
/// beside a folder, the Home's list of them, its lock, or a copy of one that a
/// stop left behind. The last step of an update writes them again from the
/// folders it placed, so they are not part of the support that it freezes. A
/// start does read the Home's list, but only beside a fresh walk of the folder.
pub(crate) fn is_install_record(name: &str) -> bool {
    let list = name.strip_prefix('.').unwrap_or(name);
    list.starts_with("install-cids.")
        || (name.starts_with('.') && name.contains(".elastos-install-cid"))
}

/// The last name of `dir`, with `.` and a trailing separator resolved, so a
/// folder named as the current directory still has one.
fn folder_name(dir: &Path) -> Option<std::ffi::OsString> {
    fs::canonicalize(dir)
        .ok()
        .and_then(|canonical| canonical.file_name().map(|name| name.to_owned()))
        .or_else(|| dir.file_name().map(|name| name.to_owned()))
}

/// The Home's own record of installed capsule folders: for each one, its
/// canonical path and the walk CID its install recorded. The Home reads this
/// file, not a file beside the folder, so the folder's parent directory alone
/// cannot name an install.
#[cfg(unix)]
fn install_cid_ledger(data_dir: &Path) -> PathBuf {
    data_dir.join("capsules").join(INSTALL_CID_LEDGER)
}

/// The canonical path of `dir`, whether or not it exists yet: a path whose
/// last name does not exist is keyed under its canonical parent.
#[cfg(unix)]
fn canonical_install_folder(dir: &Path) -> Option<PathBuf> {
    fs::canonicalize(dir).ok().or_else(|| {
        let parent = fs::canonicalize(dir.parent()?).ok()?;
        Some(parent.join(dir.file_name()?))
    })
}

#[cfg(unix)]
fn read_install_cid_ledger(data_dir: &Path) -> std::collections::BTreeMap<String, String> {
    fs::read_to_string(install_cid_ledger(data_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The CID an install of `dir` recorded in the Home at `data_dir`, matched on
/// that Home's canonical path for the folder. An absent or unreadable ledger,
/// and one with no row for the folder, give `None`.
#[cfg(unix)]
pub(crate) fn recorded_install_cid(data_dir: &Path, dir: &Path) -> Option<String> {
    let key = canonical_install_folder(dir)?;
    read_install_cid_ledger(data_dir)
        .get(key.to_string_lossy().as_ref())
        .cloned()
}

#[cfg(windows)]
pub(crate) fn recorded_install_cid(_data_dir: &Path, _dir: &Path) -> Option<String> {
    // An unprotected ledger cannot establish an installed capsule identity.
    None
}

/// Points the Home's ledger row for `dir` at `cid`, or removes the row when
/// `cid` is `None`. The file is written from a new, randomly named file in one
/// rename, so a link at the path is replaced, not followed.
#[cfg(unix)]
fn write_install_cid_ledger(data_dir: &Path, dir: &Path, cid: Option<&str>) -> anyhow::Result<()> {
    let path = install_cid_ledger(data_dir);
    let parent = path.parent().context("install CID ledger has no parent")?;
    fs::create_dir_all(parent)?;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let _lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(parent.join(".install-cids.lock"))?;
    if unsafe { libc::flock(_lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let key = canonical_install_folder(dir)
        .context("install CID ledger has no folder key")?
        .to_string_lossy()
        .into_owned();
    let mut entries = read_install_cid_ledger(data_dir);
    match cid {
        Some(cid) => entries.insert(key, cid.to_string()),
        None => entries.remove(&key),
    };
    let mut scratch = tempfile::Builder::new()
        .prefix("install-cids.")
        .tempfile_in(parent)?;
    serde_json::to_writer_pretty(&mut scratch, &entries)?;
    scratch.as_file().sync_all()?;
    scratch.persist(&path).map_err(|err| err.error)?;
    sync_path(parent)?;
    Ok(())
}

#[cfg(windows)]
fn write_install_cid_ledger(
    _data_dir: &Path,
    _dir: &Path,
    _cid: Option<&str>,
) -> anyhow::Result<()> {
    Err(windows_unsupported("installed CID ledger locking"))
}

/// Records the walk CID of `walked`, its extracted bytes and receipts, as the
/// install CID of `dir`, the folder the install places them at, in the Home at
/// `data_dir`. The install goes on when the record cannot be written, and then
/// keeps no record.
pub(crate) fn record_install_cid(data_dir: &Path, walked: &Path, dir: &Path) {
    if let Err(err) = write_install_cid(data_dir, walked, dir) {
        tell_error!(
            "cli.no_install_cid_record_for_dir_err",
            dir = dir.display(),
            err = format_args!("{:#}", err)
        );
        if let Ok(record) = install_cid_record(dir) {
            let _ = fs::remove_file(record);
        }
        let _ = write_install_cid_ledger(data_dir, dir, None);
    }
}

/// Records the walk CID of an installed component folder after an install wrote
/// it. A destination that is not a capsule folder keeps no record.
pub(crate) fn record_installed_capsule_folder(data_dir: &Path, dest: &Path) {
    if dest.join("capsule.json").is_file() {
        record_install_cid(data_dir, dest, dest);
    }
}

/// Records both folders a component install can write: the artifact at its
/// install path and the capsule metadata at its own path.
fn record_installed_component_folders(
    data_dir: &Path,
    component: &Component,
    platform: &str,
    platform_info: Option<&PlatformInfo>,
) {
    if let Some(install_path) = resolve_install_path(component, platform_info) {
        record_installed_capsule_folder(data_dir, &data_dir.join(install_path));
    }
    if let Some(metadata) = component.capsule_metadata.as_ref() {
        if let Some(metadata_info) =
            resolve_component_capsule_metadata_platform_info(metadata, platform)
        {
            if let Some(install_path) =
                resolve_component_capsule_metadata_install_path(metadata, Some(metadata_info))
            {
                record_installed_capsule_folder(data_dir, &data_dir.join(install_path));
            }
        }
    }
}

/// Writes the Home's ledger row and the file beside the folder, the Home's
/// record being the one a start reads. A folder the walk refuses keeps no
/// record.
#[cfg(unix)]
pub(crate) fn write_install_cid(data_dir: &Path, walked: &Path, dir: &Path) -> anyhow::Result<()> {
    let cid = match write_install_record(walked, dir) {
        Ok(cid) => Some(cid),
        // An individual component may use its signed archive when the folder walk refuses it.
        Err(error) if error.is::<elastos_bundle_identity::Refusal>() => {
            match fs::remove_file(install_cid_record(dir)?) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            }
            None
        }
        Err(error) => return Err(error),
    };
    write_install_cid_ledger(data_dir, dir, cid.as_deref())
}

#[cfg(unix)]
pub(crate) fn walk_install_bundle(
    folder: &Path,
) -> Result<elastos_bundle_identity::CheckedBundle, elastos_bundle_identity::Refusal> {
    use crate::bundle_admission::BUNDLE_WALK_BUDGET;
    elastos_bundle_identity::checked_bundle_within(folder, BUNDLE_WALK_BUDGET)
}

#[cfg(unix)]
pub(crate) fn write_install_record(walked: &Path, dir: &Path) -> anyhow::Result<String> {
    let bundle = walk_install_bundle(walked)?;
    let record = install_cid_record(dir)?;
    let parent = record
        .parent()
        .context("install CID record has no parent")?;
    let mut prefix = record.file_name().unwrap_or_default().to_os_string();
    prefix.push(".");
    let mut scratch = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(parent)?;
    writeln!(scratch, "{}", bundle.cid())?;
    scratch.as_file().sync_all()?;
    scratch.persist(&record).map_err(|err| err.error)?;
    sync_path(parent)?;
    Ok(bundle.cid().to_string())
}

#[cfg(windows)]
pub(crate) fn write_install_cid(
    _data_dir: &Path,
    _walked: &Path,
    _dir: &Path,
) -> anyhow::Result<()> {
    Err(windows_unsupported("installed capsule identity ledger"))
}

/// Receipts the signed bundle CID hashes, written on the staged tree before
/// it is swapped into place. A crash before the swap leaves the installed
/// folder unchanged. A `capsule_metadata` row gets the companion executable
/// receipt the signer hashes, and `home-cli` then gets `bin/home-cli`.
#[cfg(unix)]
pub(crate) fn write_recorded_receipts(
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
    pins: Option<&crate::capsule_record::ReleasePins>,
) -> anyhow::Result<()> {
    if !dest.is_dir() {
        return Ok(());
    }
    write_platform_cache_metadata(row.info(), dest)?;
    if let Some(pins) = pins {
        write_metadata_executable_receipt(pins, row, dest)?;
    }
    if row.name() != "home-cli" {
        return Ok(());
    }
    let executable = dest.join("bin/home-cli");
    anyhow::ensure!(
        executable.is_file(),
        say!("cli.home_cli_executable_missing_from_signed")
    );
    fs::write(
        dest.join(CACHED_EXECUTABLE_SHA_FILE),
        format!("{}\n", bare_sha256(&compute_sha256_checksum(&executable)?)),
    )?;
    Ok(())
}

/// The signer hashes one `.elastos-executable-sha256` into a metadata folder
/// when a component platform has no `binary_path`, the same checksum, and an
/// extract path under the metadata extract path. One distinct hash is written.
/// Several distinct hashes are a refusal, the same rule the signer uses.
#[cfg(unix)]
fn write_metadata_executable_receipt(
    pins: &crate::capsule_record::ReleasePins,
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
) -> anyhow::Result<()> {
    let Some(component) = pins.component(row.name()) else {
        return Ok(());
    };
    let Some(metadata) = component.capsule_metadata.as_ref() else {
        return Ok(());
    };
    let info = row.info();
    let metadata_row = metadata.platforms.values().any(|platform| {
        platform.release_path == info.release_path
            && platform.extract_path == info.extract_path
            && platform.checksum == info.checksum
            && platform.cid == info.cid
    });
    if !metadata_row {
        return Ok(());
    }
    let prefix = format!("{}/", info.extract_path.as_deref().unwrap_or(""));
    let checksum = info.checksum.as_deref().unwrap_or("");
    let mut hashes = std::collections::BTreeSet::new();
    for binary in component.platforms.values() {
        if binary.binary_path.is_some() || binary.checksum.as_deref() != Some(checksum) {
            continue;
        }
        let Some(path) = binary.extract_path.as_deref() else {
            continue;
        };
        if !path.starts_with(&prefix) {
            continue;
        }
        let relative = Path::new(&path[prefix.len()..]);
        anyhow::ensure!(
            !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
            "archive executable path is not inside the metadata folder"
        );
        let executable = dest.join(relative);
        anyhow::ensure!(
            fs::symlink_metadata(&executable)?.file_type().is_file(),
            "archive executable {} is not a regular file",
            executable.display()
        );
        hashes.insert(bare_sha256(&compute_sha256_checksum(&executable)?).to_owned());
    }
    if hashes.len() > 1 {
        anyhow::bail!("metadata executable receipts differ across platforms");
    }
    if let Some(hash) = hashes.iter().next() {
        fs::write(dest.join(CACHED_EXECUTABLE_SHA_FILE), format!("{hash}\n"))?;
    }
    Ok(())
}

pub(crate) fn write_platform_cache_metadata(
    platform_info: &PlatformInfo,
    dest: &Path,
) -> anyhow::Result<()> {
    if !dest.is_dir() || platform_info.extract_path.is_none() {
        return Ok(());
    }

    if let Some(cid) = platform_info
        .cid
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        fs::write(dest.join(CACHED_CID_FILE), format!("{}\n", cid))?;
    }
    if let Some(checksum) = platform_info
        .checksum
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        write_artifact_sha256_receipt(dest, checksum)?;
    }
    Ok(())
}

fn component_install_state(
    data_dir: &Path,
    component: &Component,
    platform_info: Option<&PlatformInfo>,
) -> InstallState {
    match resolve_install_path(component, platform_info) {
        Some(path) => {
            let candidate = data_dir.join(path);
            if !candidate.exists() {
                return InstallState::Missing;
            }
            if candidate.is_dir() {
                if let Some(reason) = platform_info
                    .and_then(|info| extracted_bundle_cache_stale_reason(&candidate, info))
                {
                    return InstallState::Stale(reason);
                }
                return InstallState::Installed;
            }

            let Some(platform_info) = platform_info else {
                return InstallState::Installed;
            };

            if platform_info.strategy.as_deref() == Some("source-build")
                || platform_info.extract_path.is_some()
            {
                return InstallState::Installed;
            }

            if platform_info.strategy.as_deref() == Some("local-copy") {
                if let Some(source) = platform_info.source.as_ref().map(PathBuf::from) {
                    if source.is_file() {
                        let source_len = fs::metadata(&source).ok().map(|m| m.len());
                        let candidate_len = fs::metadata(&candidate).ok().map(|m| m.len());
                        if source_len != candidate_len {
                            return InstallState::Stale(format!(
                                "size mismatch against local source {}",
                                source.display()
                            ));
                        }
                    }
                }
            }

            if let Some(expected_size) = platform_info.size.filter(|size| *size > 0) {
                match fs::metadata(&candidate) {
                    Ok(meta) if meta.len() == expected_size => {}
                    Ok(meta) => {
                        return InstallState::Stale(format!(
                            "size mismatch (have {} bytes, expected {})",
                            meta.len(),
                            expected_size
                        ));
                    }
                    Err(err) => {
                        return InstallState::Stale(format!("metadata read failed: {}", err));
                    }
                }
            }

            if let Some(expected) = platform_info
                .checksum
                .as_deref()
                .filter(|checksum| !checksum.is_empty())
            {
                match file_matches_checksum(&candidate, expected) {
                    Ok(true) => InstallState::Installed,
                    Ok(false) => InstallState::Stale("checksum mismatch".to_string()),
                    Err(err) => {
                        InstallState::Stale(format!("checksum verification failed: {}", err))
                    }
                }
            } else {
                InstallState::Installed
            }
        }
        None => InstallState::Missing,
    }
}

fn file_matches_checksum(path: &Path, expected: &str) -> anyhow::Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut buf = [0u8; 8192];

    if let Some(expected_sha256) = expected.strip_prefix("sha256:") {
        let digest = crate::running_executable::sha256_of_file(&mut file)?;
        return Ok(digest == expected_sha256.to_lowercase());
    }

    if let Some(expected_sha512) = expected.strip_prefix("sha512:") {
        let mut hasher = sha2::Sha512::new();
        loop {
            let read = file.read(&mut buf)?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
        }
        return Ok(hex::encode(hasher.finalize()) == expected_sha512.to_lowercase());
    }

    anyhow::bail!(
        say!("cli.unknown_checksum_format_for_path_expected"),
        path = path.display()
    );
}

/// Resolve install_path: platform-specific overrides component-level.
pub(crate) fn resolve_install_path<'a>(
    component: &'a Component,
    platform_info: Option<&'a PlatformInfo>,
) -> Option<&'a str> {
    resolve_install_path_parts(component.install_path.as_deref(), platform_info)
}

pub(crate) fn resolve_platform_info<'a>(
    component: &'a Component,
    platform: &str,
) -> Option<&'a PlatformInfo> {
    resolve_platform_info_from_map(&component.platforms, platform)
}

fn resolve_platform_info_mut<'a>(
    component: &'a mut Component,
    platform: &str,
) -> Option<&'a mut PlatformInfo> {
    if component.platforms.contains_key(platform) {
        return component.platforms.get_mut(platform);
    }

    for alias in platform_aliases(platform) {
        if component.platforms.contains_key(alias) {
            return component.platforms.get_mut(alias);
        }
    }

    component.platforms.get_mut("*")
}

fn resolve_install_path_parts<'a>(
    component_install_path: Option<&'a str>,
    platform_info: Option<&'a PlatformInfo>,
) -> Option<&'a str> {
    platform_info
        .and_then(|p| p.install_path.as_deref())
        .or(component_install_path)
}

fn resolve_platform_info_from_map<'a>(
    platforms: &'a HashMap<String, PlatformInfo>,
    platform: &str,
) -> Option<&'a PlatformInfo> {
    platforms
        .get(platform)
        .or_else(|| platform_aliases(platform).find_map(|alias| platforms.get(alias)))
        .or_else(|| platforms.get("*"))
}

fn resolve_component_capsule_metadata_install_path<'a>(
    component: &'a ComponentCapsuleMetadata,
    platform_info: Option<&'a PlatformInfo>,
) -> Option<&'a str> {
    resolve_install_path_parts(component.install_path.as_deref(), platform_info)
}

fn resolve_component_capsule_metadata_platform_info<'a>(
    component: &'a ComponentCapsuleMetadata,
    platform: &str,
) -> Option<&'a PlatformInfo> {
    resolve_platform_info_from_map(&component.platforms, platform)
}

/// Setup platform -> release platform pairs, shared with
/// scripts/components-release-integrity-check.py.
static RELEASE_PLATFORM_PAIRS: std::sync::LazyLock<std::collections::BTreeMap<String, String>> =
    std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../../scripts/release-platforms.json"))
            .expect("scripts/release-platforms.json is a string map")
    });

fn platform_aliases(platform: &str) -> impl Iterator<Item = &'static str> + '_ {
    RELEASE_PLATFORM_PAIRS
        .iter()
        .filter_map(move |(setup, release)| {
            if setup == platform {
                Some(release.as_str())
            } else if release == platform {
                Some(setup.as_str())
            } else {
                None
            }
        })
}

fn compute_sha256_checksum(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    Ok(format!(
        "sha256:{}",
        crate::running_executable::sha256_of_file(&mut file)?
    ))
}

fn stamp_installed_file_metadata(
    manifest: &mut ComponentsManifest,
    data_dir: &Path,
    platform: &str,
) -> anyhow::Result<Vec<String>> {
    let mut stamped = Vec::new();

    for (name, component) in manifest.external.iter_mut() {
        let component_install_path = component.install_path.clone();
        let Some(platform_info) = resolve_platform_info_mut(component, platform) else {
            continue;
        };
        if platform_info.strategy.as_deref() == Some("source-build") {
            continue;
        }

        let install_path = platform_info
            .install_path
            .clone()
            .or(component_install_path);
        let Some(install_path) = install_path else {
            continue;
        };

        let installed_path = data_dir.join(install_path);
        if !installed_path.exists() || installed_path.is_dir() {
            continue;
        }

        let force_runtime_checksum = platform_info.strategy.as_deref() == Some("local-copy");
        let needs_checksum = force_runtime_checksum
            || platform_info
                .checksum
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty();
        let needs_size = force_runtime_checksum || platform_info.size.unwrap_or(0) == 0;
        if !needs_checksum && !needs_size {
            continue;
        }

        let metadata = fs::metadata(&installed_path)?;
        let mut touched = false;
        if needs_size {
            platform_info.size = Some(metadata.len());
            touched = true;
        }
        if needs_checksum {
            platform_info.checksum = Some(compute_sha256_checksum(&installed_path)?);
            touched = true;
        }
        if touched {
            stamped.push(name.clone());
        }
    }

    stamped.sort();
    stamped.dedup();
    Ok(stamped)
}

pub fn write_installed_manifest(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    platform: &str,
) -> anyhow::Result<Vec<String>> {
    let mut installed_manifest = manifest.clone();
    let stamped = stamp_installed_file_metadata(&mut installed_manifest, data_dir, platform)?;
    fs::create_dir_all(data_dir)?;
    let manifest_bytes = serde_json::to_vec_pretty(&installed_manifest)?;
    atomic_write_file(&data_dir.join("components.json"), &manifest_bytes)?;
    Ok(stamped)
}

const MODEL_CATALOG_FILE: &str = "model-catalog.json";

pub(crate) fn catalog_head_cid(bytes: &[u8]) -> anyhow::Result<String> {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &sha2::Sha256::digest(bytes))
        .map_err(|err| anyhow::anyhow!("model catalog digest is not a SHA-256 multihash: {err}"))?;
    Ok(cid::Cid::new_v1(0x55, hash).to_string())
}

#[cfg(unix)]
fn verify_catalog_head(head_cid: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let actual = catalog_head_cid(bytes)?;
    if actual != head_cid {
        anyhow::bail!(
            "model catalog head {actual} does not match the pinned raw SHA-256 CIDv1 {head_cid}"
        );
    }
    Ok(())
}

#[cfg(unix)]
fn resolve_model_catalog_source(manifest_path: &Path, dest: &Path) -> anyhow::Result<PathBuf> {
    let sibling = manifest_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("components manifest has no parent directory"))?
        .join(MODEL_CATALOG_FILE);
    if sibling.is_file() {
        return Ok(sibling);
    }
    if dest.is_file() {
        return Ok(dest.to_path_buf());
    }
    anyhow::bail!(
        "model catalog pin is present but {MODEL_CATALOG_FILE} is missing beside {} and in the data directory",
        manifest_path.display()
    );
}

/// #388 A1: whether this host is WCI-operated, as the operator sets it with
/// `elastos setup --host-trust`. It takes effect at the next clean start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostTrustChoice {
    Everyday,
    WciOperated,
}

/// Records the operator's host trust choice for this Home's data dir. A
/// WCI-operated host also records its storage maximum (Plan B POOL-MINT).
pub fn choose_host_trust(
    choice: HostTrustChoice,
    max_storage_bytes: Option<u64>,
) -> anyhow::Result<()> {
    choose_host_trust_for_data_dir(&data_dir()?, choice, max_storage_bytes)
}

/// Records the operator's host trust choice for a specific `data_dir`. A
/// WCI-operated host also records its storage maximum (Plan B POOL-MINT).
pub fn choose_host_trust_for_data_dir(
    data_dir: &Path,
    choice: HostTrustChoice,
    max_storage_bytes: Option<u64>,
) -> anyhow::Result<()> {
    let mode = match choice {
        HostTrustChoice::Everyday => crate::host_trust::HostTrustModeV1::Everyday,
        HostTrustChoice::WciOperated => crate::host_trust::HostTrustModeV1::WciOperated,
    };
    choose_host_trust_mode(data_dir, mode, max_storage_bytes)?;
    tell!(
        "cli.host_trust_set_to_choice_it_takes_effect_when",
        choice = match choice {
            HostTrustChoice::Everyday => told!("cli.everyday"),
            HostTrustChoice::WciOperated => "wci-operated",
        }
    );
    Ok(())
}

/// The writer behind [`choose_host_trust`]: atomic and owner-only. A
/// WCI-operated host needs a storage maximum above zero; an everyday host
/// keeps none.
pub(crate) fn choose_host_trust_mode(
    data_dir: &Path,
    mode: crate::host_trust::HostTrustModeV1,
    max_storage_bytes: Option<u64>,
) -> anyhow::Result<()> {
    let max_storage_bytes = match mode {
        crate::host_trust::HostTrustModeV1::WciOperated => match max_storage_bytes {
            Some(max) if max > 0 => Some(max),
            _ => anyhow::bail!(say!("cli.a_wci_operated_host_needs_a_storage_maximum")),
        },
        crate::host_trust::HostTrustModeV1::Everyday => None,
    };
    crate::host_trust::write_host_trust(data_dir, mode, max_storage_bytes)
}

/// Records the person's choice to keep this Home out of the shared
/// Community room inside the selected `data_dir`.
pub fn choose_isolated_collaboration_for_data_dir(data_dir: &Path) -> anyhow::Result<()> {
    crate::collaboration_release_network::choose_isolated(data_dir)
}

/// Records the person's choice to keep this Home out of the shared
/// Community room. Setup then leaves the release network uninstalled.
pub fn choose_isolated_collaboration() -> anyhow::Result<()> {
    choose_isolated_collaboration_for_data_dir(&data_dir()?)
}

/// Joins the release-pinned Community network unless this Home is isolated.
fn install_release_collaboration_network(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    manifest_path: &Path,
) -> anyhow::Result<()> {
    use crate::collaboration_release_network as release_network;
    let release_copy = manifest_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("components manifest has no parent directory"))?
        .join(release_network::RELEASE_COLLABORATION_NETWORK_FILE);
    report_release_network(release_network::install_release_network(
        data_dir,
        manifest.collaboration_network.as_ref(),
        &release_copy,
    )?);
    Ok(())
}

fn report_release_network(outcome: crate::collaboration_release_network::ReleaseNetworkOutcome) {
    if let Some(line) = outcome.summary_line() {
        println!("{}", crate::words::again(line));
    }
}

#[cfg(unix)]
pub(crate) fn install_signed_model_catalog(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    manifest_path: &Path,
) -> anyhow::Result<()> {
    let Some(trust) = &manifest.model_catalog else {
        return Ok(());
    };
    if trust.head_cid.is_empty() || trust.head_cid.len() > 128 {
        anyhow::bail!("model catalog trust head is invalid");
    }
    let dest = data_dir.join(MODEL_CATALOG_FILE);
    let source = resolve_model_catalog_source(manifest_path, &dest)?;
    let bytes = fs::read(&source)?;
    if bytes.len() > MAX_MODEL_CATALOG_BYTES {
        anyhow::bail!(
            "model catalog exceeds its {}-byte bound",
            MAX_MODEL_CATALOG_BYTES
        );
    }
    verify_catalog_head(&trust.head_cid, &bytes)?;
    if source != dest {
        atomic_write_file(&dest, &bytes)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o600))?;
    }
    tell!(
        "cli.installed_signed_model_catalog_dest",
        dest = dest.display()
    );
    Ok(())
}

#[cfg(windows)]
pub(crate) fn install_signed_model_catalog(
    _data_dir: &Path,
    manifest: &ComponentsManifest,
    _manifest_path: &Path,
) -> anyhow::Result<()> {
    if manifest.model_catalog.is_none() {
        Ok(())
    } else {
        Err(windows_unsupported(
            "signed model catalogue private installation",
        ))
    }
}

const MODEL_CATALOG_UNAVAILABLE: &str = say!("cli.the_signed_model_catalogue_for_this_release_2");

/// Installed custody keeps the pinned signed snapshot; offer discovery checks expiry
/// at the current time.
pub(crate) fn verify_pinned_model_catalog(
    trust: &ModelCatalogConfig,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let envelope: serde_json::Value = serde_json::from_slice(bytes)?;
    let published_at = envelope["payload"]["published_at"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("model catalog publication time is missing"))?;
    crate::api::capsule_inventory::verify_model_catalog(trust, bytes, published_at)?;
    Ok(())
}

#[cfg(unix)]
fn installed_model_catalog_matches(path: &Path, trust: &ModelCatalogConfig) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_MODEL_CATALOG_BYTES as u64)
        && fs::read(path).is_ok_and(|bytes| verify_catalog_head(&trust.head_cid, &bytes).is_ok())
}

#[cfg(windows)]
fn installed_model_catalog_matches(_path: &Path, _trust: &ModelCatalogConfig) -> bool {
    false
}

#[cfg(unix)]
fn write_model_catalog_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    atomic_write_file(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(windows)]
fn write_model_catalog_file(_path: &Path, _bytes: &[u8]) -> anyhow::Result<()> {
    Err(windows_unsupported(
        "model catalogue owner-only publication",
    ))
}

async fn fetch_pinned_model_catalog(
    trust: &ModelCatalogConfig,
    fetch: &crate::update::FetchFn,
) -> anyhow::Result<Vec<u8>> {
    let bytes = fetch(trust.head_cid.clone())
        .await
        .map_err(|error| error.context(MODEL_CATALOG_UNAVAILABLE))?;
    verify_pinned_model_catalog(trust, &bytes)?;
    Ok(bytes)
}

/// How repair obtains a missing or mismatched pinned catalogue.
pub(crate) enum CatalogueRepair<'a> {
    /// Update and Undo require it, from their own fetch.
    Required(&'a crate::update::FetchFn),
    /// Home starts without it; Local AI reports it unavailable until a fetch succeeds.
    Optional,
}

const MODEL_CATALOG_UNAVAILABLE_FOR_LOCAL_AI: &str =
    say!("cli.the_signed_model_catalogue_for_local_ai_could_2");

/// The pinned catalogue by CID, verified and written owner-only. The caller holds
/// the installation writer.
async fn restore_model_catalog(data_dir: &Path, trust: &ModelCatalogConfig) -> anyhow::Result<()> {
    let bytes = fetch_model_catalog_via_carrier(data_dir, &trust.head_cid).await?;
    verify_pinned_model_catalog(trust, &bytes)?;
    write_model_catalog_file(&data_dir.join(MODEL_CATALOG_FILE), &bytes)
}

/// Local AI retries an unavailable pinned catalogue at most this often.
const MODEL_CATALOG_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

/// Local AI's retry after Home started without the pinned catalogue. A busy
/// installation writer, such as a running update, defers the retry.
pub(crate) async fn retry_model_catalog(data_dir: &Path) -> anyhow::Result<()> {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Ok(components) = crate::api::capsule_inventory::read_model_catalog_file(
        data_dir,
        "components.json",
        4 * 1024 * 1024,
    ) else {
        return Ok(());
    };
    let manifest: ComponentsManifest = serde_json::from_slice(&components)?;
    let Some(trust) = &manifest.model_catalog else {
        return Ok(());
    };
    if installed_model_catalog_matches(&data_dir.join(MODEL_CATALOG_FILE), trust) {
        return Ok(());
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|at| at.elapsed() < MODEL_CATALOG_RETRY) {
            anyhow::bail!(MODEL_CATALOG_UNAVAILABLE_FOR_LOCAL_AI);
        }
        *last = Some(std::time::Instant::now());
    }
    let Some(_writer) = crate::install_transaction::acquire_installed_writer(data_dir)? else {
        return Ok(());
    };
    // The writer now excludes updates; the pin is re-read under it.
    if crate::api::capsule_inventory::read_model_catalog_file(
        data_dir,
        "components.json",
        4 * 1024 * 1024,
    )? != components
    {
        return Ok(());
    }
    restore_model_catalog(data_dir, trust)
        .await
        .map_err(|error| error.context(MODEL_CATALOG_UNAVAILABLE_FOR_LOCAL_AI))
}

/// The installed release's own rows, checked against its own records. A repair
/// restores them.
fn installed_support_rows(
    data_dir: &Path,
    binary: &Path,
    source: &crate::sources::TrustedSource,
    repair_version: bool,
) -> anyhow::Result<(ComponentsManifest, crate::capsule_record::UpdateRecords)> {
    let (release, components) = crate::installed_release::read_signed_release(
        data_dir,
        binary,
        source,
        repair_version,
        false,
    )?;
    let (manifest, admission) = crate::capsule_record::admit_release(
        &release,
        &source.publisher_dids,
        &components,
        crate::update::detect_release_platform(),
    )?;
    let records = crate::capsule_record::UpdateRecords {
        installed: None,
        next: admission,
    };
    Ok((manifest, records))
}

/// True when [`repair_installed_support`] would change nothing. This makes the
/// same checks of every installed component and only reads: pages open meanwhile,
/// and a page is refused when a file of its app changes in any way. The folders of
/// an update that was cut off are no part of it: they go with the next update.
#[cfg(unix)]
pub(crate) async fn installed_support_is_whole(
    data_dir: &Path,
    binary: &Path,
    source: &crate::sources::TrustedSource,
) -> anyhow::Result<bool> {
    #[cfg(test)]
    run_during(&DURING_INSTALLED_SUPPORT_CHECK, data_dir);
    let (manifest, records) = installed_support_rows(data_dir, binary, source, false)?;
    let platform = detect_platform();
    let catalogue = data_dir.join(MODEL_CATALOG_FILE);
    if !replacement_leftovers(data_dir, &manifest, &platform)?.is_empty()
        || (manifest.model_catalog.as_ref())
            .is_some_and(|trust| !installed_model_catalog_matches(&catalogue, trust))
    {
        return Ok(false);
    }
    let home = crate::api::browser_capsules::installed_home_document(data_dir).is_some();
    let plan = plan_update_support(data_dir, &manifest, &manifest, &platform, home, &records)?;
    if !plan.is_empty() {
        return Ok(false);
    }
    let replaced = std::collections::BTreeSet::new();
    verify_kept_release_closures(data_dir, None, &manifest, &replaced, &records).await?;
    Ok(unlisted_release_apps(data_dir, &manifest, &records.next).is_empty())
}

/// The apps of this release that run in the app Runtime and that this Home's list
/// of installed folders lacks, or holds with another CID. A start refuses such an
/// app. Release 2.0.2 has no such list, so its updater places them and notes none.
/// Only a folder that is the signed one counts.
#[cfg(unix)]
fn unlisted_release_apps(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    admission: &crate::capsule_record::Admission,
) -> Vec<PathBuf> {
    let Some(pins) = admission.pins.as_deref() else {
        return Vec::new();
    };
    let unlisted = |name: &String| {
        let row = pins.resolve(name, false).ok()?;
        let folder = data_dir.join(row.info().install_path.as_deref()?);
        let signed = &pins.record(&row).ok()?.bundle_cid;
        (recorded_install_cid(data_dir, &folder).as_ref() != Some(signed)
            && unlisted_app(data_dir, &folder).as_ref() == Some(signed))
        .then_some(folder)
    };
    manifest.external.keys().filter_map(unlisted).collect()
}

/// The CID of an app that runs in the app Runtime, when a start would refuse it
/// because this Home's list of installed folders does not name the folder with it.
#[cfg(unix)]
pub(crate) fn unlisted_app(data_dir: &Path, folder: &Path) -> Option<String> {
    let app = elastos_common::capsule_manifest_file::read(&folder.join("capsule.json")).ok()?;
    let app = crate::bundle_admission::ordinary_manifest(&app).ok()?;
    if !app.is_component_capsule() {
        return None;
    }
    let cid = walk_install_bundle(folder).ok()?.cid().to_string();
    (recorded_install_cid(data_dir, folder).as_ref() != Some(&cid)).then_some(cid)
}

/// Apps whose files are whole and that Home could not write into its list of
/// installed folders. They stay closed, and the repair is not finished.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct AppsNotListed(String);

#[cfg(unix)]
impl std::fmt::Display for AppsNotListed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            say!("cli.these_apps_do_not_open_because_home_could_not"),
            value = self.0
        )
    }
}

#[cfg(unix)]
impl std::error::Error for AppsNotListed {}

/// Home opens, updates and goes back to its earlier version also with apps that
/// it could not list. It says so, and its next start tries again.
pub(crate) fn go_on_without_listed_apps(error: anyhow::Error) -> anyhow::Result<bool> {
    #[cfg(unix)]
    if error.is::<AppsNotListed>() {
        eprintln!("  {error:#}");
        return Ok(false);
    }
    Err(error)
}

/// Completes the installed release's own support before admission: an older updater
/// left out its pinned catalogue or kept the previous one, or an interrupted Undo or
/// replacement left another release's component, or none. Only the signed components
/// name what is fetched, by CID from the trusted source. The caller holds the
/// installation writer. Returns whether repair refreshed a signed capsule
/// archive. A catalogue or standalone host file does not require a Home restart.
pub(crate) async fn repair_installed_support(
    data_dir: &Path,
    binary: &Path,
    source: &crate::sources::TrustedSource,
    repair_version: bool,
    catalogue: CatalogueRepair<'_>,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<bool> {
    let (manifest, records) = installed_support_rows(data_dir, binary, source, repair_version)?;
    remove_replacement_leftovers(data_dir, &manifest, &detect_platform())?;
    #[cfg(unix)]
    remove_cut_update(data_dir, binary);
    if let Some(trust) = &manifest.model_catalog {
        let dest = data_dir.join(MODEL_CATALOG_FILE);
        if !installed_model_catalog_matches(&dest, trust) {
            let restored = match catalogue {
                CatalogueRepair::Required(fetch) => {
                    let bytes = fetch_pinned_model_catalog(trust, fetch).await?;
                    write_model_catalog_file(&dest, &bytes)?;
                    true
                }
                CatalogueRepair::Optional => match restore_model_catalog(data_dir, trust).await {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!("  {MODEL_CATALOG_UNAVAILABLE_FOR_LOCAL_AI} ({error:#})");
                        false
                    }
                },
            };
            if restored {
                tell!(
                    "cli.restored_the_signed_model_catalogue_for_this",
                    dest = dest.display()
                );
            }
        }
    }
    // Repair keeps this installation's Home profile selection. A signed release
    // can also belong to an installation that has no Home document.
    let home = crate::api::browser_capsules::installed_home_document(data_dir).is_some();
    // Boxed: the update state machine already carries the target's own refresh.
    let repaired = Box::pin(refresh_support(
        data_dir,
        &manifest,
        &manifest,
        &detect_platform(),
        home,
        &records,
        carrier_context,
    ))
    .await?;
    if !repaired.is_empty() {
        tell!(
            "cli.repaired_installed_support_from_this_release",
            repaired = repaired.join(", ")
        );
    }
    #[cfg(unix)]
    {
        let mut failed = Vec::new();
        for folder in unlisted_release_apps(data_dir, &manifest, &records.next) {
            if let Err(error) = write_install_cid(data_dir, &folder, &folder) {
                failed.push(format!("{} ({error:#})", folder.display()));
            }
        }
        if !failed.is_empty() {
            return Err(AppsNotListed(failed.join(", ")).into());
        }
    }
    #[cfg(unix)]
    return Ok(repaired
        .iter()
        .any(|name| installed_archived_row(&records.next, data_dir, name).is_some()));
    #[cfg(not(unix))]
    Ok(false)
}

/// The target release's catalogue joins its staged support, so Undo restores the
/// previous file. A target without a pin removes a present file.
#[cfg(unix)]
pub(crate) async fn stage_model_catalog(
    data_dir: &Path,
    new: &ComponentsManifest,
    stage: &Path,
    fetch: &crate::update::FetchFn,
) -> anyhow::Result<Option<(PathBuf, PathBuf)>> {
    let relative = PathBuf::from(MODEL_CATALOG_FILE);
    let installed = data_dir.join(MODEL_CATALOG_FILE);
    let Some(trust) = &new.model_catalog else {
        return Ok(fs::symlink_metadata(&installed)
            .is_ok()
            .then(|| (relative, PathBuf::new())));
    };
    if installed_model_catalog_matches(&installed, trust) {
        return Ok(None);
    }
    let bytes = fetch_pinned_model_catalog(trust, fetch).await?;
    let dest = stage.join(MODEL_CATALOG_FILE);
    write_model_catalog_file(&dest, &bytes)?;
    Ok(Some((relative, dest)))
}

// ── List mode ───────────────────────────────────────────────────────

fn list_components(manifest: &ComponentsManifest, data_dir: &Path, platform: &str) {
    tell!("cli.platform_platform", platform = platform);
    println!();
    println!("Components:");

    let mut names: Vec<_> = manifest.external.keys().collect();
    names.sort();

    for name in &names {
        let comp = &manifest.external[*name];
        let platform_info = resolve_platform_info(comp, platform);
        let install_state =
            component_install_state_for_name(manifest, data_dir, name, comp, platform_info);
        let available = platform_info.is_some();
        let source_build =
            platform_info.and_then(|p| p.strategy.as_deref()) == Some("source-build");

        let status = if matches!(install_state, InstallState::Installed) {
            "[installed]"
        } else if matches!(install_state, InstallState::Stale(_)) {
            "[stale]"
        } else if source_build {
            "[source-build]"
        } else if available {
            "[available]"
        } else {
            "[n/a]"
        };

        let version = comp.version.as_deref().unwrap_or("");
        let size = comp
            .size_mb
            .map(|s| format!(" (~{} MB)", s))
            .unwrap_or_default();
        let desc = comp.description.as_deref().unwrap_or("");
        println!("  {:14} {:20} {}{}", status, name, version, size);
        if !desc.is_empty() {
            println!("  {:14} {:20} {}", "", "", desc);
        }
    }

    let mut profiles: Vec<_> = manifest.profiles.keys().collect();
    profiles.sort();
    println!();
    println!("Profiles:");
    for name in profiles {
        print_profile_line(name, &manifest.profiles[name]);
    }
}

fn print_profile_line(name: &str, profile: &Profile) {
    let desc = profile.description.as_deref().unwrap_or("");
    let comps = if profile.components.is_empty() {
        "(none)".to_string()
    } else {
        profile.components.join(", ")
    };
    println!("  {:20} {} [{}]", name, desc, comps);
}

// ── Component resolution ────────────────────────────────────────────

fn resolve_components(
    manifest: &ComponentsManifest,
    profile: Option<&str>,
    with: &[String],
    without: &[String],
) -> anyhow::Result<Vec<String>> {
    let profile_name = profile.unwrap_or_default().to_string();

    let mut components: Vec<String> = if profile_name.is_empty() {
        Vec::new()
    } else {
        anyhow::ensure!(
            profile_name != "browser-host",
            "browser-host is installed automatically"
        );
        let profile = manifest.profiles.get(&profile_name).ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.unknown_profile_profile_name"),
                profile_name = profile_name
            )
        })?;
        // Setup reads each selected name from `external`, whose keys passed
        // the release name rule, so a profile names only those keys.
        if let Some(name) = profile
            .components
            .iter()
            .find(|name| !manifest.external.contains_key(*name))
        {
            anyhow::bail!(
                "profile {profile_name} names component {name:?}, which the release does not list"
            );
        }
        profile.components.clone()
    };

    // Add --with components
    for name in with {
        if !manifest.external.contains_key(name) {
            anyhow::bail!(say!("cli.unknown_component_name"), name = name);
        }
        if !components.contains(name) {
            components.push(name.clone());
        }
    }

    // Remove --without components (validate names first)
    for name in without {
        if !manifest.external.contains_key(name) {
            anyhow::bail!(say!("cli.unknown_component_in_without_name"), name = name);
        }
    }
    components.retain(|c| !without.contains(c));

    Ok(components)
}

async fn prepare_selected_component_prerequisites(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    platform: &str,
    components: &[String],
    supplied_tools: Option<&Path>,
    admission: &crate::capsule_record::Admission,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    use crate::protected_content_runtime::{
        prepare_runtime_media_provider_prerequisite, runtime_media_import_differs, MediaToolsTrust,
    };

    if components.iter().any(|name| name == "media-provider") {
        if let Some(tools) = supplied_tools {
            // Operator-supplied tools have no signed provenance.
            return prepare_runtime_media_provider_prerequisite(
                data_dir,
                tools,
                MediaToolsTrust::MustMatch,
            );
        }
        let name = "media-tools";
        let component = manifest.external.get(name).ok_or_else(|| {
            anyhow::anyhow!(say!("cli.home_media_tools_component_is_missing_run_the"))
        })?;
        let info = resolve_platform_info(component, platform).ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.home_media_tools_are_unavailable_for_platform"),
                platform = platform
            )
        })?;
        if resolve_install_path(component, Some(info)) != Some("tools/media-tools")
            || info.extract_path.as_deref() != Some("media-tools")
            || info.strategy.is_some()
            || info.release_path.as_deref().is_none_or(str::is_empty)
        {
            anyhow::bail!(say!("cli.home_media_tools_require_a_managed_release"));
        }
        required_release_artifact_checksum(name, info)?;
        #[cfg(unix)]
        crate::protected_content_runtime::ensure_media_provider_directory(
            data_dir,
            "Runtime data root",
        )?;
        #[cfg(unix)]
        crate::protected_content_runtime::ensure_media_provider_directory(
            &data_dir.join("tools"),
            "Runtime managed tools parent",
        )?;
        let dest = data_dir.join("tools/media-tools");
        if !matches!(
            component_install_state(data_dir, component, Some(info)),
            InstallState::Installed
        ) {
            tell!("cli.prerequisite_for_media_provider");
            println!();
            let line = progress::ComponentProgress::new(
                progress::OutputMode::detect(),
                1,
                1,
                name,
                name.chars().count(),
                info.size,
            );
            let row = admission.row(name, info)?;
            line.track(async {
                download_component(data_dir, &row, &dest, carrier_context).await?;
                write_cache_metadata(manifest, Some(info), platform, name, &dest)
            })
            .await?;
            line.done();
            println!();
        }
        // The data root is canonicalized once so a system link in its own prefix
        // (macOS /var) is allowed; the tools are then opened without following links.
        let managed_tools = fs::canonicalize(data_dir)?.join("tools/media-tools/bin");
        // Only the installed signed release may replace a differing private
        // pair, and only with bytes hashed from an archive verified just now.
        let replace_tools =
            admission.is_signed() && runtime_media_import_differs(data_dir, &managed_tools)?;
        let trust = if replace_tools {
            let archive = fetch_first_party_component_via_carrier(
                data_dir,
                &admission.row(name, info)?,
                carrier_context,
            )
            .await?;
            MediaToolsTrust::SignedRelease(signed_media_tool_digests(&archive, "media-tools")?)
        } else {
            MediaToolsTrust::MustMatch
        };
        prepare_runtime_media_provider_prerequisite(data_dir, &managed_tools, trust)?;
    } else if supplied_tools.is_some() {
        anyhow::bail!(say!("cli.media_tools_dir_requires_media_provider"));
    }
    Ok(())
}

/// SHA-256 of `bin/ffmpeg` and `bin/ffprobe` under `extract_path` in a verified
/// media-tools archive. Each must appear exactly once as a regular file.
fn signed_media_tool_digests(
    archive: &[u8],
    extract_path: &str,
) -> anyhow::Result<crate::protected_content_runtime::SignedMediaToolDigests> {
    const MAX_TOOL_BYTES: u64 = 512 << 20;
    let mut ffmpeg = None;
    let mut ffprobe = None;
    let mut entries = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in entries.entries()? {
        let entry = entry?;
        let path = entry.path()?.into_owned();
        let path = path.strip_prefix(".").unwrap_or(&path);
        let slot = if path == Path::new(extract_path).join("bin/ffmpeg") {
            &mut ffmpeg
        } else if path == Path::new(extract_path).join("bin/ffprobe") {
            &mut ffprobe
        } else {
            continue;
        };
        anyhow::ensure!(
            entry.header().entry_type().is_file() && slot.is_none(),
            "signed media-tools archive has an unexpected {}",
            path.display()
        );
        let mut hasher = crate::running_executable::Sha256Stream::new();
        let copied = std::io::copy(&mut entry.take(MAX_TOOL_BYTES + 1), &mut hasher)?;
        anyhow::ensure!(
            copied <= MAX_TOOL_BYTES,
            "signed media-tools archive entry is too large"
        );
        *slot = Some(hasher.finish());
    }
    match (ffmpeg, ffprobe) {
        (Some(ffmpeg), Some(ffprobe)) => {
            Ok(crate::protected_content_runtime::SignedMediaToolDigests { ffmpeg, ffprobe })
        }
        _ => anyhow::bail!("signed media-tools archive lacks ffmpeg or ffprobe"),
    }
}

fn resolve_cid_display_url(cid: &str) -> String {
    // Display-only identity string for content-addressed components.
    format!("elastos://{}", cid)
}

/// Every installed component comes from the signed release over Carrier, by
/// a relative release path whose `/`-separated parts are each a plain name:
/// never absolute, empty, `.`, `..`, a dot name, a capital or a `\`. The one
/// release path check: admission, staging and every fetch run it.
pub(crate) fn required_release_path<'a>(
    name: &str,
    platform_info: &'a PlatformInfo,
) -> anyhow::Result<&'a str> {
    let path = platform_info
        .release_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "component '{name}' must come from the signed release: release_path is required"
            )
        })?;
    anyhow::ensure!(
        !path.is_empty() && path.split('/').all(plain_name),
        "component '{name}' release_path {path:?} is refused: it is relative, with plain parts"
    );
    Ok(path)
}

fn requires_release_artifact_checksum(platform_info: &PlatformInfo) -> bool {
    if matches!(
        platform_info.strategy.as_deref(),
        Some("source-build" | "local-copy")
    ) {
        return false;
    }
    platform_info
        .release_path
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        || platform_info
            .cid
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        || platform_info
            .url
            .as_deref()
            .is_some_and(|value| !value.is_empty())
}

fn required_release_artifact_checksum<'a>(
    name: &str,
    platform_info: &'a PlatformInfo,
) -> anyhow::Result<Option<&'a str>> {
    let checksum = platform_info
        .checksum
        .as_deref()
        .filter(|checksum| !checksum.is_empty());
    if !requires_release_artifact_checksum(platform_info) {
        return Ok(checksum);
    }
    valid_release_artifact_checksum(name, checksum).map(Some)
}

fn valid_release_artifact_checksum<'a>(
    name: &str,
    checksum: Option<&'a str>,
) -> anyhow::Result<&'a str> {
    let checksum = checksum.filter(|value| !value.is_empty()).ok_or_else(|| {
        anyhow::anyhow!(
            "component '{}' release artifact is missing checksum; expected sha256:... or sha512:...",
            name
        )
    })?;
    if checksum.split_once(':').is_some_and(|(algorithm, hash)| {
        let length = match algorithm {
            "sha256" => 64,
            "sha512" => 128,
            _ => return false,
        };
        hash.len() == length && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        Ok(checksum)
    } else {
        anyhow::bail!(
            say!("cli.unknown_checksum_format_for_name_checksum"),
            name = name,
            checksum = checksum
        );
    }
}

/// Strategies this Runtime knows: release kinds, Browser's image and the
/// development strategies setup keeps (which release admission still refuses).
fn known_strategy(info: &PlatformInfo) -> bool {
    matches!(
        info.strategy.as_deref(),
        None | Some("prebuilt" | "source-build" | "local-copy" | browser_vm_image::NAME)
    )
}

/// Admit all applicable release components before downloads or installation.
/// Every check this Runtime understands runs on every known asset first; then
/// the components, sorted, with an asset of a strategy it does not know (a newer
/// release's kind, which only the publisher's install command applies) are
/// returned. Setup retains its explicit development strategies outside release admission.
pub(crate) fn admit_release_components(
    manifest: &ComponentsManifest,
    platform: &str,
) -> anyhow::Result<Vec<String>> {
    let platform = RELEASE_PLATFORM_PAIRS
        .iter()
        .find_map(|(release, setup)| (setup == platform).then_some(release.as_str()))
        .unwrap_or(platform);
    refuse_reserved_install_targets(manifest, platform)?;
    let mut unknown = Vec::new();
    for (name, component) in &manifest.external {
        let assets = [
            resolve_platform_info(component, platform),
            component.capsule_metadata.as_ref().and_then(|metadata| {
                resolve_component_capsule_metadata_platform_info(metadata, platform)
            }),
        ];
        for (index, info) in assets.into_iter().enumerate() {
            let Some(info) = info else { continue };
            // Every row, in a profile or fetched on demand, installs only at
            // a path of plain names inside a support folder.
            let install_path = if index == 0 {
                resolve_install_path(component, Some(info))
            } else {
                component.capsule_metadata.as_ref().and_then(|metadata| {
                    resolve_component_capsule_metadata_install_path(metadata, Some(info))
                })
            };
            if let Some(install_path) = install_path {
                refuse_unsafe_install_path(name, install_path)?;
            }
            if !known_strategy(info) {
                unknown.push(name.clone());
                continue;
            }
            let image = index == 0 && name == browser_vm_image::NAME;
            if image {
                browser_vm_image::component_info(manifest, platform)?;
            }
            anyhow::ensure!(
                image || matches!(info.strategy.as_deref(), None | Some("prebuilt")),
                "component '{name}' has a development or unsupported release strategy"
            );
            required_release_path(name, info)?;
            valid_release_artifact_checksum(name, info.checksum.as_deref())?;
        }
    }
    unknown.sort();
    unknown.dedup();
    Ok(unknown)
}

/// One support component an update installs or refreshes.
struct SupportUpdate<'a> {
    name: &'a str,
    component: &'a Component,
    info: &'a PlatformInfo,
    #[cfg(unix)]
    old: Option<&'a Component>,
    /// Install or replace the component's own artifact.
    artifact: bool,
    /// Install or replace its capsule metadata.
    metadata: bool,
}

/// The program that `ipfs-provider` starts. Home starts only the signed one.
const STORAGE_ENGINE: &str = "kubo";

/// Earlier versions also took this program from another place on the computer.
/// Where `ipfs-provider` is installed without it, the stored content would not
/// open any more, so an update brings it.
fn storage_waits_for(
    data_dir: &Path,
    installed: &ComponentsManifest,
    name: &str,
    platform: &str,
) -> bool {
    const PROVIDER: &str = "ipfs-provider";
    name == STORAGE_ENGINE
        && installed.external.get(PROVIDER).is_some_and(|provider| {
            let info = resolve_platform_info(provider, platform);
            let state =
                component_install_state_for_name(installed, data_dir, PROVIDER, provider, info);
            !matches!(state, InstallState::Missing)
        })
}

/// What to do when the storage program did not arrive.
fn storage_engine_advice(name: &str, error: anyhow::Error) -> anyhow::Error {
    if name != STORAGE_ENGINE {
        return error;
    }
    error.context(say!("cli.the_update_could_not_get_kubo_the_program"))
}

/// The one decision every update path uses: on a Home installation, support the
/// new Home profile requires is installed when missing, and so is the storage
/// program of an installed `ipfs-provider`; installed support is
/// refreshed when its signed description changed, and archive metadata once more
/// when it lacks the executable record. When both releases list capsule records,
/// a changed record also replaces its archive. Components without this platform are skipped.
fn plan_update_support<'a>(
    data_dir: &Path,
    old: &'a ComponentsManifest,
    new: &'a ComponentsManifest,
    platform: &str,
    home: bool,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<Vec<SupportUpdate<'a>>> {
    let mut plan = Vec::new();
    for (name, component) in &new.external {
        if browser_vm_image::excluded_from_update(name) {
            continue;
        }
        let Some(info) = resolve_platform_info(component, platform) else {
            continue;
        };
        let old_component = old.external.get(name);
        let old_info = old_component.and_then(|old| resolve_platform_info(old, platform));
        let required = home
            && new
                .profiles
                .get("home")
                .is_some_and(|profile| profile.components.contains(name))
            || storage_waits_for(data_dir, old, name, platform);
        let state = component_install_state_for_name(
            old,
            data_dir,
            name,
            old_component.unwrap_or(component),
            old_info,
        );
        if matches!(state, InstallState::Missing) && !required {
            continue;
        }
        // An interrupted Undo can leave another release's bytes under an unchanged
        // description; those are replaced like a changed component. So are
        // installed bytes that differ from the cached signed archive.
        let missing = installed_support_needs_repair(&records.next, data_dir, name);
        let artifact = !matches!(state, InstallState::Installed)
            || component_signature(old_component, platform)
                != component_signature(Some(component), platform)
            || records.changed(name, old_info, info)
            || missing && component.capsule_metadata.is_none();
        let metadata_info = |component: &'a Component| {
            component.capsule_metadata.as_ref().and_then(|metadata| {
                resolve_component_capsule_metadata_platform_info(metadata, platform)
            })
        };
        let metadata = component.capsule_metadata.is_some()
            && (artifact
                || component_capsule_metadata_changed(old_component, component, platform)
                || metadata_info(component).is_some_and(|info| {
                    records.changed(name, old_component.and_then(metadata_info), info)
                })
                || archive_executable_receipt_missing(data_dir, name, component, platform)
                || missing);
        if artifact || metadata {
            plan.push(SupportUpdate {
                name,
                component,
                info,
                #[cfg(unix)]
                old: old_component,
                artifact,
                metadata,
            });
        }
    }
    #[cfg(unix)]
    repair_kept_closures(data_dir, old, new, platform, records, &mut plan)?;
    Ok(plan)
}

/// A root the plan leaves in place still has to close over this release.
/// A dependency the new release dropped is refused. A dependency that is in
/// the release and missing on disk, or whose installed bytes differ from its
/// signed archive, is repaired.
#[cfg(unix)]
fn repair_kept_closures<'a>(
    data_dir: &Path,
    old: &'a ComponentsManifest,
    new: &'a ComponentsManifest,
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    plan: &mut Vec<SupportUpdate<'a>>,
) -> anyhow::Result<()> {
    // Planning still checks unsafe paths for all rows. The staged and refresh
    // verifiers require v2 pins before either plan can publish support.
    let Some(pins) = records.next.pins.as_deref() else {
        return Ok(());
    };
    let mut intact = std::collections::BTreeSet::new();
    let mut guard = 0usize;
    loop {
        guard += 1;
        anyhow::ensure!(
            guard <= new.external.len().saturating_add(1),
            "kept closure repair did not settle"
        );
        let mut added = false;
        let planned: Vec<&str> = plan.iter().map(|item| item.name).collect();
        for (name, component) in &new.external {
            if name == browser_vm_image::NAME || planned.contains(&name.as_str()) {
                continue;
            }
            if resolve_platform_info(component, platform).is_none() {
                continue;
            }
            let Ok(row) = pins.resolve(name, false) else {
                continue;
            };
            let Some(install) = row.info().install_path.as_deref() else {
                continue;
            };
            if !data_dir.join(install).join("capsule.json").is_file() {
                continue;
            }
            for requirement in signed_archive_requirements(data_dir, &row)? {
                let Some(dep) = requirement_name(&requirement) else {
                    anyhow::bail!("{name} has a requirement the signed release cannot read");
                };
                let external =
                    requirement.get("kind").and_then(|kind| kind.as_str()) == Some("external");
                if let Err(error) = pins.resolve(dep, external) {
                    anyhow::bail!(
                        "{name} requires {dep}, which is not in the signed release: {error:#}"
                    );
                }
                if external || planned.contains(&dep) || plan.iter().any(|item| item.name == dep) {
                    continue;
                }
                let Some((dep_name, dep_component)) = new.external.get_key_value(dep) else {
                    anyhow::bail!("{name} requires {dep}, which is not in the signed release");
                };
                // An installed dependency is kept only when its bytes are the
                // signed archive's. Different bytes are replaced like a missing one.
                let installed = data_dir
                    .join("capsules")
                    .join(dep)
                    .join("capsule.json")
                    .is_file();
                let stale = installed
                    && !intact.contains(dep)
                    && installed_support_needs_repair(&records.next, data_dir, dep);
                if installed && !stale {
                    intact.insert(dep.to_owned());
                    continue;
                }
                let Some(update) = kept_dependency_update(
                    data_dir,
                    old,
                    dep_name.as_str(),
                    dep_component,
                    platform,
                    records,
                    stale,
                ) else {
                    anyhow::bail!("{name} requires {dep}, which is not in the signed release");
                };
                if update.artifact || update.metadata {
                    plan.push(update);
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn requirement_name(requirement: &serde_json::Value) -> Option<&str> {
    requirement
        .as_object()
        .and_then(|object| object.get("name"))
        .and_then(|name| name.as_str())
        .filter(|name| !name.is_empty())
}

#[cfg(unix)]
fn signed_archive_requirements(
    data_dir: &Path,
    row: &crate::capsule_record::AdmittedRow,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let path = crate::release_closure::archive_path(data_dir, row)?;
    let file = fs::File::open(&path).with_context(|| {
        format!(
            "{} is installed without its signed release archive",
            row.name()
        )
    })?;
    let mut bytes = Vec::new();
    let size = row
        .info()
        .size
        .context("signed release archive has no declared size")?;
    file.take(size.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("{} signed release archive is unreadable", row.name()))?;
    verify_release_bytes(row.name(), &bytes, row.info())?;
    let value: serde_json::Value = match crate::release_closure::SignedTree::of(&bytes, row) {
        Some(signed) => serde_json::from_slice(&signed.manifest)?,
        None => {
            let (_temp, folder) = crate::release_closure::unpack(&bytes, row)?;
            let manifest = fs::read(folder.join("capsule.json"))
                .with_context(|| format!("{} signed archive has no capsule.json", row.name()))?;
            serde_json::from_slice(&manifest)?
        }
    };
    match value.get("requires") {
        None => Ok(Vec::new()),
        Some(list) => list
            .as_array()
            .cloned()
            .with_context(|| format!("{} signed archive requirements are unreadable", row.name())),
    }
}

#[cfg(unix)]
fn kept_dependency_update<'a>(
    data_dir: &Path,
    old: &'a ComponentsManifest,
    name: &'a str,
    component: &'a Component,
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    stale: bool,
) -> Option<SupportUpdate<'a>> {
    let old_component = old.external.get(name);
    let old_info = old_component.and_then(|component| resolve_platform_info(component, platform));
    let state = component_install_state_for_name(
        old,
        data_dir,
        name,
        old_component.unwrap_or(component),
        old_info,
    );
    let info = resolve_platform_info(component, platform)?;
    let missing = stale || release_archive_missing(&records.next, data_dir, name);
    let artifact = !matches!(state, InstallState::Installed)
        || component_signature(old_component, platform)
            != component_signature(Some(component), platform)
        || records.changed(name, old_info, info)
        || missing && component.capsule_metadata.is_none();
    let metadata_info = |component: &'a Component| {
        component.capsule_metadata.as_ref().and_then(|metadata| {
            resolve_component_capsule_metadata_platform_info(metadata, platform)
        })
    };
    let metadata_missing =
        capsule_metadata_install_state_for_name(data_dir, name, component, platform)
            .is_some_and(|state| !matches!(state, InstallState::Installed));
    let metadata = component.capsule_metadata.is_some()
        && (artifact
            || metadata_missing
            || component_capsule_metadata_changed(old_component, component, platform)
            || metadata_info(component).is_some_and(|info| {
                records.changed(name, old_component.and_then(metadata_info), info)
            })
            || archive_executable_receipt_missing(data_dir, name, component, platform)
            || missing);
    Some(SupportUpdate {
        name,
        component,
        info,
        old: old_component,
        artifact,
        metadata,
    })
}

/// Install and refresh support after the updater installs the verified manifest
/// bytes, from standalone setup. The publisher owns that manifest; setup's local
/// stamping stays separate.
#[cfg(unix)]
#[cfg(test)]
pub(crate) async fn refresh_installed_components_for_update(
    data_dir: &Path,
    old_components: Option<&[u8]>,
    new_components: &[u8],
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<Vec<String>> {
    refresh_installed_components_for_update_in_context(
        data_dir,
        old_components,
        new_components,
        platform,
        records,
        FirstPartyCarrierContext::Setup,
    )
    .await
}

#[cfg(all(test, unix))]
pub(crate) async fn refresh_installed_components_for_update_in_context(
    data_dir: &Path,
    old_components: Option<&[u8]>,
    new_components: &[u8],
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<Vec<String>> {
    let new_manifest: ComponentsManifest = serde_json::from_slice(new_components)?;
    let Some(old_bytes) = old_components else {
        return Ok(Vec::new());
    };
    let old_manifest: ComponentsManifest = serde_json::from_slice(old_bytes)?;
    // A records-bearing release requires its Home profile in admission, staging
    // and repair, including before its first Home document has been installed.
    let home = records.next.records().is_some()
        || crate::api::browser_capsules::installed_home_document(data_dir).is_some();
    let refreshed = refresh_support(
        data_dir,
        &old_manifest,
        &new_manifest,
        platform,
        home,
        records,
        carrier_context,
    )
    .await?;
    if home && home_profile_includes_media(&new_manifest) {
        prepare_selected_component_prerequisites(
            data_dir,
            &new_manifest,
            platform,
            &[String::from("media-provider")],
            None,
            &records.next,
            carrier_context,
        )
        .await?;
    }
    Ok(refreshed)
}

/// Every release row a plan fetches has a matching signed capsule record. Checked
/// for the whole plan before its first fetch or write.
fn admit_planned_records(
    plan: &[SupportUpdate<'_>],
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<()> {
    for item in plan {
        if item.artifact && matches!(item.info.strategy.as_deref(), None | Some("prebuilt")) {
            required_release_path(item.name, item.info)?;
            records.next.row(item.name, item.info)?;
        }
        if let Some(info) = item
            .component
            .capsule_metadata
            .as_ref()
            .filter(|_| item.metadata)
            .and_then(|metadata| {
                resolve_component_capsule_metadata_platform_info(metadata, platform)
            })
        {
            required_release_path(item.name, info)?;
            records.next.row(item.name, info)?;
        }
    }
    Ok(())
}

/// Whoever starts Home reads which part could not be fetched again. The storage
/// program has words of its own.
fn repair_not_fetched(name: &str, place: &Path, error: anyhow::Error) -> anyhow::Error {
    if name == STORAGE_ENGINE {
        return error;
    }
    error.context(crate::changed_part::ChangedPart::not_fetched(name, place))
}

async fn refresh_support(
    data_dir: &Path,
    old_manifest: &ComponentsManifest,
    new_manifest: &ComponentsManifest,
    platform: &str,
    home: bool,
    records: &crate::capsule_record::UpdateRecords,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<Vec<String>> {
    let mut refreshed = Vec::new();
    let plan = plan_update_support(
        data_dir,
        old_manifest,
        new_manifest,
        platform,
        home,
        records,
    )?;
    refuse_unwritable_plan(&plan, platform)?;
    admit_planned_records(&plan, platform, records)?;
    // A repair puts the installed release's own parts back. An update brings
    // other ones, and nothing of this Home is damaged when one does not arrive.
    let repairing = std::ptr::eq(old_manifest, new_manifest);
    let not_fetched = |name: &str, place: &Path, error: anyhow::Error| {
        if !repairing {
            return error;
        }
        repair_not_fetched(name, place, error)
    };
    // On Unix the refresh judges the kept roots and staged capsule metadata
    // before the first write. A refusal leaves the data directory unchanged.
    #[cfg(unix)]
    let without_storage = verify_kept_closures_before_refresh(
        data_dir,
        new_manifest,
        platform,
        &plan,
        records,
        home,
        carrier_context,
    )
    .await?;
    #[cfg(not(unix))]
    let without_storage = false;
    for item in &plan {
        let SupportUpdate {
            name,
            component,
            info,
            ..
        } = *item;
        if without_storage && name == STORAGE_ENGINE {
            continue;
        }
        if item.artifact {
            // Development strategies stay with setup; an artifact that cannot be
            // placed here leaves its metadata unchanged as well.
            if info.strategy.as_deref() == Some("source-build") {
                continue;
            }
            let Some(install_path) = resolve_install_path(component, Some(info)) else {
                continue;
            };
            let dest = data_dir.join(install_path);
            if info.strategy.as_deref() == Some("local-copy") {
                let Some(source) = info.source.as_ref().map(PathBuf::from) else {
                    continue;
                };
                if !source.is_file() {
                    continue;
                }
                atomic_copy_file(&source, &dest)?;
                set_local_copy_permissions(&source, &dest)?;
            } else {
                let row = records.next.row(name, info)?;
                let arrived = download_component(data_dir, &row, &dest, carrier_context)
                    .await
                    .map_err(|error| storage_engine_advice(name, error))
                    .map_err(|error| not_fetched(name, &dest, error));
                match arrived {
                    // This Home did without the signed kubo until now, so
                    // everything but its storage still works.
                    Err(advice) if name == STORAGE_ENGINE && !home => {
                        eprintln!("  {advice:#}");
                        continue;
                    }
                    arrived => arrived?,
                };
                write_cache_metadata(new_manifest, Some(info), platform, name, &dest)?;
            }
            record_installed_capsule_folder(data_dir, &dest);
            refreshed.push(name.to_string());
        }
        if item.metadata {
            ensure_component_capsule_metadata(
                data_dir,
                name,
                component,
                platform,
                &records.next,
                carrier_context,
            )
            .await
            .map_err(|error| not_fetched(name, &data_dir.join("capsules").join(name), error))?;
            refreshed.push(name.to_string());
        }
    }
    refreshed.sort();
    refreshed.dedup();
    Ok(refreshed)
}

/// Refuses, by the artifact's name, a destination outside the release support
/// folders before a stage or the data directory joins it. The one check for a
/// release list's install path: setup, the supervisor's download, an update
/// plan and stage, and the Browser host rows run it before their first write.
/// An artifact lies inside a support folder: never a whole folder such as
/// `capsules` or `bin`, nor the model catalogue, nor a name the Runtime owns
/// directly under `capsules/` or `bin/` in any case. Every part is a plain
/// name, so a case-insensitive Home folds no part onto another, and no part is
/// a dot name such as a Runtime receipt beside an install. The Browser image
/// keeps its pinned folder.
pub(crate) fn refuse_unsafe_install_path(name: &str, install_path: &str) -> anyhow::Result<()> {
    if name == browser_vm_image::NAME && install_path == browser_vm_image::INSTALL_PATH {
        return Ok(());
    }
    let path = Path::new(install_path);
    let mut parts = path.components().map(|part| part.as_os_str());
    let runtime_owned = parts
        .next()
        .is_some_and(|folder| folder == "capsules" || folder == "bin")
        && parts
            .next()
            .and_then(|part| part.to_str())
            .is_some_and(runtime_owned_name);
    crate::install_transaction::validate_support_path(path)
        .and_then(|()| {
            anyhow::ensure!(
                path.components().count() >= 2,
                "unsafe release support path"
            );
            anyhow::ensure!(
                install_path.split('/').all(plain_name),
                "every install path part is plain lowercase ASCII"
            );
            anyhow::ensure!(!runtime_owned, "the Runtime owns that name");
            Ok(())
        })
        .with_context(|| format!("{name} install path {install_path} is refused"))
}

/// Every destination a refresh plan writes, refused before its first write,
/// with or without capsule records: an artifact's install path, and the
/// capsule metadata target and refusals of the in-place writer. The writer and
/// its pre-write stage then join only checked paths.
fn refuse_unwritable_plan(plan: &[SupportUpdate<'_>], platform: &str) -> anyhow::Result<()> {
    for item in plan {
        if item.artifact && item.info.strategy.as_deref() != Some("source-build") {
            if let Some(install_path) = resolve_install_path(item.component, Some(item.info)) {
                refuse_unsafe_install_path(item.name, install_path)?;
            }
        }
        if item.metadata {
            capsule_metadata_target(item.name, item.component, platform)?;
        }
    }
    Ok(())
}

/// Hardlink `source` onto `dest`. The closure walk refuses a symlink, so the
/// overlay refuses one too. A directory is created and its children are linked.
/// Without a `dest` this refuses the same names and writes nothing.
#[cfg(unix)]
fn hardlink_tree(source: &Path, dest: Option<&Path>) -> anyhow::Result<()> {
    let kind = fs::symlink_metadata(source)?.file_type();
    anyhow::ensure!(
        !kind.is_symlink(),
        "release overlay refuses a link at {}",
        source.display()
    );
    if kind.is_dir() {
        if let Some(dest) = dest {
            fs::create_dir(dest)?;
        }
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let into = dest.map(|dest| dest.join(entry.file_name()));
            hardlink_tree(&entry.path(), into.as_deref())?;
        }
        return Ok(());
    }
    anyhow::ensure!(
        kind.is_file(),
        "release overlay refuses a special file at {}",
        source.display()
    );
    if let Some(dest) = dest {
        fs::hard_link(source, dest)?;
    }
    Ok(())
}

#[cfg(unix)]
fn discard_overlay_entry(path: &Path) -> anyhow::Result<()> {
    let kind = fs::symlink_metadata(path)?.file_type();
    if kind.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Stage wins when both trees have the same archive name. The installed cache
/// keeps every digest the stage does not replace.
#[cfg(unix)]
fn merge_hardlinked_files(source: &Path, dest: Option<&Path>) -> anyhow::Result<()> {
    if let Some(dest) = dest {
        fs::create_dir_all(dest)?;
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        anyhow::ensure!(
            kind.is_file(),
            "release archive cache holds a non-file at {}",
            entry.path().display()
        );
        let Some(into) = dest.map(|dest| dest.join(entry.file_name())) else {
            continue;
        };
        if into.exists() {
            fs::remove_file(&into)?;
        }
        fs::hard_link(entry.path(), &into)?;
    }
    Ok(())
}

/// A release capsule has a platform row and capsule metadata or a capsule
/// destination. Missing destinations still reach strict signed-row resolution.
#[cfg(unix)]
fn is_release_capsule_member(component: &Component, platform: &str) -> bool {
    let Some(info) = resolve_platform_info(component, platform) else {
        return false;
    };
    component.capsule_metadata.is_some()
        || resolve_install_path(component, Some(info)).is_none_or(|path| {
            Path::new(path)
                .components()
                .next()
                .is_some_and(|part| part.as_os_str() == "capsules")
        })
}

/// Upstream host tools install under `libexec/` and attach passive content
/// metadata for that same archive. Browser setup installs the host tree.
/// Their start binds the signed host row, not an absent `capsules/<name>` folder.
#[cfg(unix)]
fn passive_libexec_content(component: &Component, platform: &str) -> bool {
    if component.provider_runtime.is_some() {
        return false;
    }
    let Some(metadata) = component.capsule_metadata.as_ref() else {
        return false;
    };
    let passive = metadata
        .extra
        .get("role")
        .and_then(serde_json::Value::as_str)
        == Some("content")
        && metadata
            .extra
            .get("type")
            .and_then(serde_json::Value::as_str)
            == Some("data");
    if !passive {
        return false;
    }
    let Some(info) = resolve_platform_info(component, platform) else {
        return false;
    };
    resolve_install_path(component, Some(info)).is_some_and(|path| {
        Path::new(path)
            .components()
            .next()
            .is_some_and(|part| part.as_os_str() == "libexec")
    })
}

/// Only the archive cache and the release's own capsule directories are
/// linked. Store slots and other folders under `capsules/` are not read by the
/// kept-closure check, so they are left out.
#[cfg(unix)]
fn copy_capsule_layer(
    source: &Path,
    dest: Option<&Path>,
    replace: bool,
    release: &ComponentsManifest,
) -> anyhow::Result<()> {
    if !source.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let into = dest.map(|dest| dest.join(&name));
        if name == ".archives" {
            merge_hardlinked_files(&entry.path(), into.as_deref())?;
            continue;
        }
        let member =
            name.to_str().is_some_and(|name| {
                release.external.get(name).is_some_and(|component| {
                    is_release_capsule_member(component, &detect_platform())
                }) || release.capsules.contains_key(name)
            });
        if !member {
            continue;
        }
        if let Some(into) = into.as_deref().filter(|into| into.exists()) {
            if !replace {
                continue;
            }
            discard_overlay_entry(into)?;
        }
        hardlink_tree(&entry.path(), into.as_deref())?;
    }
    Ok(())
}

/// How the names of an update's own folders in the data folder start. The release
/// check `update-hop-compare.py` finds them by `.tmp`.
const UPDATE_FOLDER: &str = ".tmp-update-";

/// A folder in which an update unpacks. It goes with its owner. One that a stop
/// left goes when the next update has the installation lock.
#[cfg(unix)]
fn update_folder(data_dir: &Path) -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(UPDATE_FOLDER)
        .tempdir_in(data_dir)
}

/// Whether an update unpacked in `folder`. 2.0.2 and 2.1 let the system name theirs:
/// `.tmp` and six letters. They cannot delete one that holds the sealed AI engine, so
/// each try that stopped at the engine left 440 MB. Nothing but parts of a release may
/// lie in it, and the engine itself must be there: a folder of that shape with only
/// `scripts` is somebody's own.
fn is_update_folder(folder: &Path, name: &str) -> bool {
    let unnamed = |rest: &str| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric());
    let part = |entry: std::io::Result<fs::DirEntry>| {
        entry.is_ok_and(|entry| {
            let name = entry.file_name();
            crate::install_transaction::validate_support_path(Path::new(&name)).is_ok()
        })
    };
    name.starts_with(UPDATE_FOLDER)
        || name.strip_prefix(".tmp").is_some_and(unnamed)
            && fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
            && folder.join("libexec/llama.cpp").is_dir()
            && fs::read_dir(folder).is_ok_and(|entries| {
                let mut entries = entries.peekable();
                entries.peek().is_some() && entries.all(part)
            })
}

/// Whether `folder` holds parts of a release that an update or an installation has at
/// hand: its copies to go forward and back, or what it left. They belong to nobody else
/// and go with it, so whoever looks for things of this Home passes them.
pub(crate) fn is_installer_folder(folder: &Path, name: &str) -> bool {
    name.starts_with(".elastos.")
        || name.ends_with(REPLACEMENT_SUFFIX)
        || is_update_folder(folder, name)
}

/// Removes the folders and the copies of a new program that an update left when
/// it was cut off. The caller holds the installation writer, so no update uses
/// them. One that cannot be removed stops nothing.
#[cfg(unix)]
pub(crate) fn remove_cut_update(data_dir: &Path, binary: &Path) {
    let remove_left = |folder: &Path, is_left: &dyn Fn(&Path, &str) -> bool| {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if is_left(&entry.path(), &entry.file_name().to_string_lossy()) {
                if let Err(error) = remove_path(&entry.path()) {
                    tell_error!(
                        "cli.left_in_place_path_error",
                        path = entry.path().display(),
                        error = error
                    );
                }
            }
        }
    };
    remove_left(data_dir, &is_update_folder);
    // An update tries the new program before it is the installation writer.
    remove_left(binary.parent().unwrap_or(data_dir), &|path, name| {
        name.starts_with(crate::update::CANDIDATE_CHECK) && !crate::update::is_tried_now(path)
    });
}

/// Installed capsules plus the staged tree, on one volume so the links work.
/// The staged capsule directories replace the installed ones. The archive cache
/// is the union, and a staged digest replaces the installed file of that name.
#[cfg(unix)]
fn overlay_release_capsules(
    data_dir: &Path,
    stage: &Path,
    release: &ComponentsManifest,
) -> anyhow::Result<tempfile::TempDir> {
    let overlay = update_folder(data_dir)?;
    let dest = overlay.path().join("capsules");
    fs::create_dir(&dest)?;
    copy_capsule_layer(&data_dir.join("capsules"), Some(&dest), false, release)?;
    copy_capsule_layer(&stage.join("capsules"), Some(&dest), true, release)?;
    Ok(overlay)
}

/// The one kept-closure check every update path runs before it writes support
/// or commits its release: a staged update, a CLI update and a repair. A root
/// the plan leaves in place is judged against the next release, on the
/// installed capsules overlaid by the staged tree. Planned artifacts were
/// closed when they were extracted. A name the next release cannot resolve is
/// refused when its capsule is part of the checked tree.
///
/// Without a stage nothing is replaced, so the installed capsules are judged
/// where they are. A link to a file changes its link count and time, and a page
/// that Home is opening then finds its own files changed.
#[cfg(unix)]
async fn verify_kept_release_closures(
    data_dir: &Path,
    stage: Option<&Path>,
    new: &ComponentsManifest,
    artifacts: &std::collections::BTreeSet<String>,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<()> {
    let pins = records
        .next
        .pins
        .as_deref()
        .ok_or(crate::capsule_record::UpdateRequired)?;
    let overlay = match stage {
        Some(stage) => Some(overlay_release_capsules(data_dir, stage, new)?),
        None => {
            copy_capsule_layer(&data_dir.join("capsules"), None, false, new)?;
            None
        }
    };
    let store = overlay.as_ref().map_or(data_dir, |overlay| overlay.path());
    for name in new.external.keys() {
        if name == browser_vm_image::NAME {
            continue;
        }
        if artifacts.contains(name) {
            continue;
        }
        let manifest = store.join("capsules").join(name).join("capsule.json");
        if !manifest.is_file() {
            continue;
        }
        // Native-only components can have metadata folders on disk. Only the
        // release's capsule members need strict signed capsule resolution here.
        if new
            .external
            .get(name)
            .is_none_or(|component| !is_release_capsule_member(component, &detect_platform()))
        {
            continue;
        }
        let row = pins.resolve(name, false)?;
        judge_installed_closure(data_dir, store, &row, pins)
            .await
            .map_err(|error| anyhow::anyhow!("{name}: {error:#}"))?;
    }
    Ok(())
}

/// Judge rollback support before replacing the Runtime. The in-place refresh
/// checks the plan again before it publishes support.
#[cfg(unix)]
pub(crate) async fn verify_rollback_support(
    data_dir: &Path,
    old_bytes: &[u8],
    new: &ComponentsManifest,
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    let old = serde_json::from_slice(old_bytes)?;
    let plan = plan_update_support(data_dir, &old, new, platform, true, records)?;
    refuse_unwritable_plan(&plan, platform)?;
    admit_planned_records(&plan, platform, records)?;
    verify_kept_closures_before_refresh(data_dir, new, platform, &plan, records, true, context)
        .await
        .map(|_| ())
}

/// Judge kept roots against the staged support before the first write. `true`
/// when the storage program could not be had and an installation without a Home
/// document goes on without it. It did without the signed kubo until now, so
/// everything but its storage still works.
#[cfg(unix)]
async fn verify_kept_closures_before_refresh(
    data_dir: &Path,
    new: &ComponentsManifest,
    platform: &str,
    plan: &[SupportUpdate<'_>],
    records: &crate::capsule_record::UpdateRecords,
    home: bool,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<bool> {
    let mut without_storage = false;
    if records.next.pins.is_none() {
        return Err(crate::capsule_record::UpdateRequired.into());
    }
    let stage = SupportStage::new(data_dir)?;
    let fetch = carrier_fetch_by_cid(data_dir, records.next.pins.clone(), context);
    for item in plan {
        let (name, component, info) = (item.name, item.component, item.info);
        // As in `refresh_support`: a repair brings the installed release's own row.
        let repairing = (item.old).is_some_and(|old| std::ptr::eq(old, component));
        let not_fetched = |place: &str, error: anyhow::Error| {
            if !repairing {
                return error;
            }
            repair_not_fetched(name, &data_dir.join(place), error)
        };
        // An item the in-place refresh skips is skipped here as well.
        if item.artifact {
            if info.strategy.as_deref() == Some("source-build") {
                continue;
            }
            let Some(install_path) = resolve_install_path(component, Some(info)) else {
                continue;
            };
            let dest = stage.path().join(install_path);
            if info.strategy.as_deref() == Some("local-copy") {
                let Some(source) = info.source.as_deref().map(Path::new) else {
                    continue;
                };
                if !source.is_file() {
                    continue;
                }
                atomic_copy_file(source, &dest)?;
            } else {
                let row = records.next.row(name, info)?;
                let staged =
                    stage_release_row(data_dir, stage.path(), &row, &dest, &fetch, context)
                        .await
                        .map_err(|error| storage_engine_advice(name, error))
                        .map_err(|error| not_fetched(install_path, error));
                match staged {
                    Err(advice) if name == STORAGE_ENGINE && !home => {
                        eprintln!("  {advice:#}");
                        without_storage = true;
                        continue;
                    }
                    staged => staged?,
                }
                write_cache_metadata(new, Some(info), platform, name, &dest)?;
                judge_staged_capsule(data_dir, stage.path(), name, &row, install_path, records)
                    .await?;
            }
        }
        if !item.metadata {
            continue;
        }
        // The in-place writer's own target and refusals, before any write of a
        // release with records; refuse_unwritable_plan checked the target already.
        let Some((info, path)) = capsule_metadata_target(name, component, platform)? else {
            continue;
        };
        let dest = stage.path().join(path);
        let row = records.next.row(name, info)?;
        stage_release_row(data_dir, stage.path(), &row, &dest, &fetch, context)
            .await
            .map_err(|error| not_fetched(path, error))?;
        write_platform_cache_metadata(info, &dest)?;
        write_archive_executable_receipt(component, platform, info, &dest)?;
        refuse_stale_capsule_metadata(name, component, &dest)?;
        judge_staged_capsule(data_dir, stage.path(), name, &row, path, records).await?;
    }
    let artifacts = plan
        .iter()
        .filter(|item| item.artifact)
        .map(|item| item.name.to_string())
        .collect();
    verify_kept_release_closures(data_dir, Some(stage.path()), new, &artifacts, records).await?;
    Ok(without_storage)
}

/// One admitted row fetched over Carrier and written under `stage` as the
/// in-place install writes it under the data directory. Dependencies the
/// closure fetches are published in the stage too.
#[cfg(unix)]
async fn stage_release_row(
    data_dir: &Path,
    stage: &Path,
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
    fetch: &crate::update::FetchFn,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    require_component_not_model(row.name(), dest)?;
    let release_path = required_release_path(row.name(), row.info())?;
    let bytes = Box::pin(fetch_first_party_component_via_carrier(
        data_dir, row, context,
    ))
    .await?;
    if is_release_tarball(release_path, row.info()) {
        extract_release_tarball(stage, data_dir, &bytes, dest, row, Some(fetch)).await
    } else {
        atomic_write_file(dest, &bytes)
    }
}

/// The admitted downloads and removals, fixed before the first payload fetch.
/// Prepared in an isolated tree: the release transaction owns publication and
/// rollback; setup owns archive validation and cache metadata.
#[cfg(unix)]
pub(crate) struct UpdateSupportPlan {
    assets: Vec<UpdateSupportAsset>,
    removals: std::collections::BTreeSet<PathBuf>,
    manifest: ComponentsManifest,
    /// Components whose own artifact the plan replaces; the kept-closure check
    /// judges every other installed root.
    artifacts: std::collections::BTreeSet<String>,
}

#[cfg(unix)]
struct UpdateSupportAsset {
    relative: PathBuf,
    row: crate::capsule_record::AdmittedRow,
    component: Option<Component>,
    metadata: bool,
}

#[cfg(unix)]
impl UpdateSupportPlan {
    pub(crate) fn download_size(&self) -> Option<u64> {
        self.assets.iter().try_fold(0_u64, |total, asset| {
            total.checked_add(asset.row.info().size?)
        })
    }

    /// The same rows to fetch (path, signed name, checksum and CID) and the same
    /// removals, in any order: the manifests are hash maps, so two plans of the
    /// same release list their rows in different orders. The restart owner plans
    /// before the installation writer lock; the plan staged under the lock must
    /// be the one whose total it announced.
    pub(crate) fn same_work(&self, other: &Self) -> bool {
        let rows = |plan: &Self| {
            plan.assets
                .iter()
                .map(|asset| {
                    (
                        asset.relative.clone(),
                        asset.metadata,
                        asset.row.name().to_string(),
                        asset.row.info().checksum.clone(),
                        asset.row.info().cid.clone(),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>()
        };
        self.assets.len() == other.assets.len()
            && rows(self) == rows(other)
            && self.removals == other.removals
    }
}

/// Windows refuses signed update support staging, so it never holds a plan.
#[cfg(windows)]
pub(crate) enum UpdateSupportPlan {}

#[cfg(windows)]
impl UpdateSupportPlan {
    pub(crate) fn download_size(&self) -> Option<u64> {
        match *self {}
    }

    pub(crate) fn same_work(&self, _other: &Self) -> bool {
        match *self {}
    }
}

#[cfg(windows)]
pub(crate) fn plan_update_support_stage(
    _data_dir: &Path,
    _old_bytes: &[u8],
    _new_bytes: &[u8],
    _platform: &str,
    _records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<UpdateSupportPlan> {
    Err(windows_unsupported("signed update support staging"))
}

#[cfg(unix)]
pub(crate) fn plan_update_support_stage(
    data_dir: &Path,
    old_bytes: &[u8],
    new_bytes: &[u8],
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<UpdateSupportPlan> {
    for bytes in [old_bytes, new_bytes] {
        let value: serde_json::Value = serde_json::from_slice(bytes)?;
        anyhow::ensure!(
            value["schema"] == "elastos.components/v1",
            "unsupported release components schema"
        );
    }
    let old: ComponentsManifest = serde_json::from_slice(old_bytes)?;
    let new: ComponentsManifest = serde_json::from_slice(new_bytes)?;
    let plan = plan_update_support(data_dir, &old, &new, platform, true, records)?;
    refuse_unwritable_plan(&plan, platform)?;
    admit_planned_records(&plan, platform, records)?;
    let artifacts = plan
        .iter()
        .filter(|item| item.artifact)
        .map(|item| item.name.to_string())
        .collect();
    // Every planned destination is checked here, before the stage exists and
    // before the first fetch, so a refused path leaves nothing fetched or staged.
    let mut assets = Vec::new();
    let mut removals = std::collections::BTreeSet::new();
    let mut covered = std::collections::BTreeSet::new();
    for item in plan {
        let mut rows = Vec::new();
        if item.artifact {
            let path = resolve_install_path(item.component, Some(item.info))
                .ok_or_else(|| anyhow::anyhow!("support install path missing"))?;
            if let Some(old_path) = item
                .old
                .and_then(|old| resolve_install_path(old, resolve_platform_info(old, platform)))
            {
                if path != old_path {
                    // The moved component's old path is removed: a destination too.
                    refuse_unsafe_install_path(item.name, old_path)?;
                    removals.insert(PathBuf::from(old_path));
                }
            }
            rows.push((PathBuf::from(path), item.info, false));
            if item.info.binary_path.is_some() {
                covered.insert(PathBuf::from("bin").join(item.name));
            }
        }
        if let Some(metadata) = item
            .component
            .capsule_metadata
            .as_ref()
            .filter(|_| item.metadata)
        {
            let info = resolve_component_capsule_metadata_platform_info(metadata, platform)
                .ok_or_else(|| anyhow::anyhow!("support metadata unavailable"))?;
            let path = resolve_component_capsule_metadata_install_path(metadata, Some(info))
                .ok_or_else(|| anyhow::anyhow!("support metadata path missing"))?;
            validate_capsule_component_install_path(item.name, path)?;
            rows.push((PathBuf::from(path), info, true));
        }
        for (relative, info, metadata) in rows {
            refuse_unsafe_install_path(item.name, &relative.to_string_lossy())?;
            covered.insert(relative.clone());
            assets.push(UpdateSupportAsset {
                relative,
                row: records.next.row(item.name, info)?,
                component: Some(item.component.clone()),
                metadata,
            });
        }
    }
    // A component the new release drops has its old path removed, so that
    // path is checked like every other destination.
    for (name, component) in &old.external {
        if !browser_vm_image::excluded_from_update(name) && !new.external.contains_key(name) {
            if let Some(path) =
                resolve_install_path(component, resolve_platform_info(component, platform))
            {
                refuse_unsafe_install_path(name, path)?;
                removals.insert(PathBuf::from(path));
            }
        }
    }
    covered.extend(removals.iter().cloned());
    for name in old.capsules.keys().chain(new.capsules.keys()) {
        let relative = PathBuf::from("capsules").join(name);
        crate::install_transaction::validate_support_path(&relative)?;
        let changed = match (old.capsules.get(name), new.capsules.get(name)) {
            (Some(old), Some(new)) => old.cid != new.cid || old.sha256 != new.sha256,
            _ => true,
        };
        if !changed
            || covered
                .iter()
                .any(|path| path.starts_with(&relative) || relative.starts_with(path))
        {
            continue;
        }
        covered.insert(relative.clone());
        let Some(entry) = new.capsules.get(name) else {
            removals.insert(relative);
            continue;
        };
        if data_dir.join(&relative).exists() {
            assets.push(UpdateSupportAsset {
                relative,
                row: records.next.registry_entry(name, entry)?,
                component: None,
                metadata: false,
            });
        }
    }
    Ok(UpdateSupportPlan {
        assets,
        removals,
        manifest: new,
        artifacts,
    })
}

pub(crate) trait StageProgress: Send {
    #[cfg(unix)]
    fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}
impl<T: crate::update::RestartOwner + ?Sized> StageProgress for T {
    #[cfg(unix)]
    fn progress(&self, phase: &str, message: &str) -> anyhow::Result<()> {
        crate::update::RestartOwner::progress(self, phase, message)
    }
}
impl StageProgress for () {}

/// The private folder of one update's support. It can hold the sealed engine, which a
/// plain temporary folder would leave in the data folder.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct SupportStage(tempfile::TempDir);

/// Windows refuses signed update support staging, so it never holds a stage.
#[cfg(windows)]
#[derive(Debug)]
pub(crate) enum SupportStage {}

#[cfg(unix)]
impl SupportStage {
    fn new(data_dir: &Path) -> std::io::Result<Self> {
        update_folder(data_dir).map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }
}

#[cfg(unix)]
impl Drop for SupportStage {
    fn drop(&mut self) {
        let _ = remove_tree(self.path());
    }
}

pub(crate) async fn stage_update_support(
    data_dir: &Path,
    old_bytes: &[u8],
    new_bytes: &[u8],
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    fetch: &crate::update::FetchFn,
    owner: &mut (impl StageProgress + ?Sized),
) -> anyhow::Result<(SupportStage, Vec<(PathBuf, PathBuf)>)> {
    let plan = plan_update_support_stage(data_dir, old_bytes, new_bytes, platform, records)?;
    stage_planned_update_support(data_dir, plan, platform, records, fetch, owner).await
}

/// Stage exactly the rows that supplied the fixed download total.
#[cfg(unix)]
pub(crate) async fn stage_planned_update_support(
    data_dir: &Path,
    plan: UpdateSupportPlan,
    platform: &str,
    records: &crate::capsule_record::UpdateRecords,
    fetch: &crate::update::FetchFn,
    owner: &mut (impl StageProgress + ?Sized),
) -> anyhow::Result<(SupportStage, Vec<(PathBuf, PathBuf)>)> {
    let stage = SupportStage::new(data_dir)?;
    let mut paths: std::collections::BTreeMap<_, _> = plan
        .removals
        .into_iter()
        .map(|path| (path, PathBuf::new()))
        .collect();
    for asset in plan.assets {
        let UpdateSupportAsset {
            relative,
            row,
            component,
            metadata,
        } = asset;
        let name = row.name();
        let info = row.info();
        tell!(
            "cli.downloading_name_relative",
            name = name,
            relative = relative.display()
        );
        let bytes = fetch_admitted_row(fetch, &row, &mut *owner)
            .await
            .map_err(|error| storage_engine_advice(name, error))?;
        let dest = stage.path().join(&relative);
        if let Some(component) = component {
            if info.extract_path.is_some() {
                extract_release_tarball(stage.path(), data_dir, &bytes, &dest, &row, Some(fetch))
                    .await?;
            } else {
                atomic_write_file(&dest, &bytes)?;
                fs::set_permissions(&dest, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
            }
            if metadata {
                write_platform_cache_metadata(info, &dest)?;
                write_archive_executable_receipt(&component, platform, info, &dest)?;
                anyhow::ensure!(
                    installed_component_capsule_metadata_stale_reason(name, &component, &dest)
                        .is_none(),
                    "support capsule metadata verification failed"
                );
            } else {
                write_cache_metadata(&plan.manifest, Some(info), platform, name, &dest)?;
            }
            let install_path = relative
                .to_str()
                .context("support install path is not Unicode")?;
            judge_staged_capsule(data_dir, stage.path(), name, &row, install_path, records).await?;
            if !metadata && info.binary_path.is_some() {
                let alias = PathBuf::from("bin").join(name);
                crate::install_transaction::validate_support_path(&alias)?;
                let link = stage.path().join(&alias);
                fs::create_dir_all(link.parent().unwrap())?;
                let binary = Path::new(info.binary_path.as_deref().unwrap());
                anyhow::ensure!(
                    !binary.is_absolute()
                        && binary
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_))),
                    "unsafe support executable path"
                );
                anyhow::ensure!(dest.join(binary).is_file(), "support executable missing");
                std::os::unix::fs::symlink(
                    data_dir
                        .join(
                            info.install_path
                                .as_deref()
                                .ok_or_else(|| anyhow::anyhow!("bundle install path missing"))?,
                        )
                        .join(binary),
                    &link,
                )?;
                paths.insert(alias, link);
            }
        } else {
            fs::create_dir_all(&dest)?;
            tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice())).unpack(&dest)?;
            anyhow::ensure!(
                dest.join("capsule.json").is_file(),
                "capsule manifest missing"
            );
            verify_acquired_capsule_closure(data_dir, &dest)?;
            fs::write(
                dest.join(CACHED_CID_FILE),
                format!("{}\n", info.cid.as_deref().unwrap()),
            )?;
            write_artifact_sha256_receipt(
                &dest,
                info.checksum
                    .as_deref()
                    .unwrap()
                    .strip_prefix("sha256:")
                    .unwrap(),
            )?;
        }
        paths.insert(relative, dest);
    }
    // The catalogue pin has no signed size. Hold the payload bar during verification.
    if plan.manifest.model_catalog.as_ref().is_some_and(|trust| {
        !installed_model_catalog_matches(&data_dir.join(MODEL_CATALOG_FILE), trust)
    }) {
        owner.progress(
            "verifying",
            say!("cli.checking_the_update_home_restarts_when_the"),
        )?;
    }
    if let Some((relative, source)) =
        stage_model_catalog(data_dir, &plan.manifest, stage.path(), fetch).await?
    {
        paths.insert(relative, source);
    }
    // The closure may stage dependencies outside the selected update rows.
    if let Ok(capsules) = fs::read_dir(stage.path().join("capsules")) {
        for entry in capsules {
            let path = entry?.path();
            if path.file_name().is_some_and(|name| name == ".archives") {
                for archive in fs::read_dir(&path)? {
                    let archive = archive?.path();
                    paths.insert(archive.strip_prefix(stage.path())?.to_owned(), archive);
                }
            } else if path.is_dir() {
                paths.insert(path.strip_prefix(stage.path())?.to_owned(), path);
            }
        }
    }
    // Journal the first absent parent as one tree. Recovery then removes a new
    // bundle's directories as well as its files, preserving the old support set.
    let mut complete = std::collections::BTreeMap::new();
    for (relative, source) in &paths {
        let mut root = relative.clone();
        if !source.as_os_str().is_empty() {
            while !data_dir.join(root.parent().unwrap()).exists() {
                root = root.parent().unwrap().to_path_buf();
                crate::install_transaction::validate_support_path(&root)?;
            }
        }
        let source = if root == *relative {
            source.clone()
        } else {
            stage.path().join(&root)
        };
        complete.insert(root, source);
    }
    let roots: Vec<_> = complete.keys().cloned().collect();
    complete.retain(|path, _| {
        !roots
            .iter()
            .any(|root| root != path && path.starts_with(root))
    });
    verify_kept_release_closures(
        data_dir,
        Some(stage.path()),
        &plan.manifest,
        &plan.artifacts,
        records,
    )
    .await?;
    Ok((stage, complete.into_iter().collect()))
}

#[cfg(windows)]
pub(crate) async fn stage_planned_update_support(
    _data_dir: &Path,
    plan: UpdateSupportPlan,
    _platform: &str,
    _records: &crate::capsule_record::UpdateRecords,
    _fetch: &crate::update::FetchFn,
    _owner: &mut (impl StageProgress + ?Sized),
) -> anyhow::Result<(SupportStage, Vec<(PathBuf, PathBuf)>)> {
    match plan {}
}

/// The bytes of one admitted release row through an update's fetcher, checked
/// against the row's signed checksum and size before they are used.
#[cfg(unix)]
async fn fetch_admitted_row(
    fetch: &crate::update::FetchFn,
    row: &crate::capsule_record::AdmittedRow,
    owner: &mut (impl StageProgress + ?Sized),
) -> anyhow::Result<Vec<u8>> {
    let (name, asset) = (row.name(), row.info());
    required_release_artifact_checksum(name, asset)?
        .ok_or_else(|| anyhow::anyhow!("signed support checksum missing"))?;
    // A signed CID names exact bytes; a release name may serve newer ones.
    let key = if let Some(cid) = asset.cid.as_ref().filter(|cid| !cid.is_empty()) {
        cid::Cid::try_from(cid.as_str())?;
        cid.clone()
    } else {
        format!("release-path:{}", required_release_path(name, asset)?)
    };
    owner.progress("downloading", crate::update::DOWNLOAD_MESSAGE)?;
    let bytes = fetch(key).await?;
    owner.progress(
        "verifying",
        say!("cli.checking_the_update_home_restarts_when_the"),
    )?;
    verify_release_bytes(name, &bytes, asset)?;
    Ok(bytes)
}

fn component_signature(component: Option<&Component>, platform: &str) -> Option<String> {
    let component = component?;
    let platform_info = resolve_platform_info(component, platform)?;
    // The legacy `url` hint is never fetched, so it does not decide a replacement.
    Some(format!(
        "version={:?}|component_install={:?}|platform_install={:?}|cid={:?}|release_path={:?}|checksum={:?}|extract={:?}|binary={:?}|strategy={:?}|source={:?}",
        component.version,
        component.install_path,
        platform_info.install_path,
        platform_info.cid,
        platform_info.release_path,
        platform_info.checksum,
        platform_info.extract_path,
        platform_info.binary_path,
        platform_info.strategy,
        platform_info.source
    ))
}

fn component_capsule_metadata_changed(
    old_component: Option<&Component>,
    new_component: &Component,
    platform: &str,
) -> bool {
    component_capsule_metadata_signature(old_component, platform)
        != component_capsule_metadata_signature(Some(new_component), platform)
}

fn component_capsule_metadata_signature(
    component: Option<&Component>,
    platform: &str,
) -> Option<String> {
    let metadata = component?.capsule_metadata.as_ref()?;
    let platform_info = resolve_component_capsule_metadata_platform_info(metadata, platform)?;
    // The legacy `url` hint is never fetched, so it does not decide a replacement.
    Some(format!(
        "component_install={:?}|platform_install={:?}|cid={:?}|release_path={:?}|checksum={:?}|extract={:?}|binary={:?}|strategy={:?}|source={:?}|size={:?}",
        metadata.install_path,
        platform_info.install_path,
        platform_info.cid,
        platform_info.release_path,
        platform_info.checksum,
        platform_info.extract_path,
        platform_info.binary_path,
        platform_info.strategy,
        platform_info.source,
        platform_info.size
    ))
}

// ── Download and install ────────────────────────────────────────────

#[derive(Clone, Copy)]
pub(crate) enum FirstPartyCarrierContext {
    /// Standalone setup owns the operator's configured transport address.
    Setup,
    /// In-process downloads choose a temporary port on the configured IP;
    /// the running Runtime retains its listener and closes it at shutdown.
    Runtime,
}

fn first_party_carrier_bind_addr(
    data_dir: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<Option<std::net::SocketAddr>> {
    Ok(
        crate::carrier::configured_carrier_bind_addr(data_dir)?.map(|mut address| {
            if matches!(context, FirstPartyCarrierContext::Runtime) {
                address.set_port(0);
            }
            address
        }),
    )
}

/// The wait before the one retry of a component fetch that found the source
/// unresponsive. Unit tests use a short wait.
const FIRST_PARTY_FETCH_RETRY_DELAY: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 100 } else { 5_000 });

/// The bytes of one admitted release row, checked against the row's signed checksum
/// and size: the archive that this Home keeps, else from the trusted source over
/// Carrier. So a changed app folder is put right without a connection. Component
/// bytes are fetched only through an admitted row. A failed transfer is retried
/// once; bytes that fail the check are not.
pub(crate) async fn fetch_first_party_component_via_carrier(
    data_dir: &Path,
    row: &crate::capsule_record::AdmittedRow,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<Vec<u8>> {
    let (name, info) = (row.name(), row.info());
    let release_path = required_release_path(name, info)?;
    if let Some(bytes) = crate::release_closure::kept_archive(data_dir, row) {
        return Ok(bytes);
    }
    let source = crate::sources::load_trusted_sources(data_dir)?
        .default_source()
        .cloned()
        .ok_or_else(missing_trusted_source_error)?;
    let bind_addr = first_party_carrier_bind_addr(data_dir, context)?;
    let fetch = || {
        setup_transport::fetch_file_from_trusted_source_bound(
            &source,
            info.cid.as_deref().filter(|cid| !cid.is_empty()),
            release_path,
            15,
            bind_addr,
            elastos_common::MAX_WHOLE_CONTENT_BYTES,
        )
    };
    let bytes = match fetch().await {
        Ok(bytes) => bytes,
        Err(error) => {
            tell_error!(
                "cli.download_of_name_failed_retrying_in_as_secs",
                name = name,
                as_secs_f32 = FIRST_PARTY_FETCH_RETRY_DELAY.as_secs_f32(),
                error = format_args!("{:#}", error)
            );
            tokio::time::sleep(FIRST_PARTY_FETCH_RETRY_DELAY).await;
            fetch().await?
        }
    };
    verify_release_bytes(name, &bytes, info)?;
    Ok(bytes)
}

/// The whole catalogue fetch, every transport attempt included.
const MODEL_CATALOG_FETCH_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// The pinned catalogue by CID from the trusted source: 128 KiB and one total deadline.
pub(crate) async fn fetch_model_catalog_via_carrier(
    data_dir: &Path,
    cid: &str,
) -> anyhow::Result<Vec<u8>> {
    let source = crate::sources::load_trusted_sources(data_dir)?
        .default_source()
        .cloned()
        .ok_or_else(missing_trusted_source_error)?;
    let bind_addr = first_party_carrier_bind_addr(data_dir, FirstPartyCarrierContext::Runtime)?;
    tokio::time::timeout(
        MODEL_CATALOG_FETCH_DEADLINE,
        crate::carrier::fetch_file_from_trusted_source_bound(
            &source,
            Some(cid),
            MODEL_CATALOG_FILE,
            15,
            bind_addr,
            MAX_MODEL_CATALOG_BYTES,
        ),
    )
    .await
    .map_err(|_| anyhow::anyhow!("model catalogue fetch exceeded its deadline"))?
}

fn require_component_not_model(name: &str, dest: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        !(name.starts_with("model-") && name != "model-provider")
            && dest.extension().is_none_or(|extension| extension != "gguf"),
        "model capsules require signed directory preparation in Assistant, not archive downloads"
    );
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn install_first_party_component_via_carrier(
    data_dir: &Path,
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
    context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    let (name, platform_info) = (row.name(), row.info());
    require_component_not_model(name, dest)?;
    let release_path = required_release_path(name, platform_info)?;
    if name == browser_vm_image::NAME {
        // The image transfer future is about 66 KiB; boxing keeps it out of every
        // component download, and of setup's own future, which the caller holds.
        return Box::pin(browser_vm_image::install_via_carrier(
            data_dir,
            row,
            dest,
            &detect_platform(),
            context,
        ))
        .await;
    }
    let bytes = Box::pin(fetch_first_party_component_via_carrier(
        data_dir, row, context,
    ))
    .await?;

    let is_model = dest.extension().map(|e| e == "gguf").unwrap_or(false);
    let is_tarball = is_release_tarball(release_path, platform_info);

    require_component_space(dest, &bytes, is_tarball)?;
    if is_tarball {
        let fetch = carrier_fetch_by_cid(data_dir, row.pins.clone(), context);
        extract_release_tarball(data_dir, data_dir, &bytes, dest, row, Some(&fetch)).await?;
    } else {
        atomic_write_file(dest, &bytes)?;
    }

    #[cfg(unix)]
    if !is_model && dest.is_file() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o755));
    }

    Ok(())
}

#[cfg(unix)]
fn is_release_tarball(release_path: &str, info: &PlatformInfo) -> bool {
    release_path.ends_with(".tar.gz")
        || release_path.ends_with(".tgz")
        || info.extract_path.is_some()
}

/// A dependency fetcher over Carrier: a CID is admitted only as a member of
/// the signed release pins.
#[cfg(unix)]
fn carrier_fetch_by_cid(
    data_dir: &Path,
    pins: Option<std::sync::Arc<crate::capsule_record::ReleasePins>>,
    context: FirstPartyCarrierContext,
) -> crate::update::FetchFn {
    let data = data_dir.to_owned();
    Box::new(move |cid| {
        let data = data.clone();
        let pins = pins.clone();
        Box::pin(async move {
            let row = pins
                .ok_or_else(|| anyhow::anyhow!("no signed release pins"))?
                .by_cid(&cid)?;
            fetch_first_party_component_via_carrier(&data, &row, context).await
        })
    })
}

#[cfg(windows)]
pub(crate) async fn install_first_party_component_via_carrier(
    _data_dir: &Path,
    _row: &crate::capsule_record::AdmittedRow,
    _dest: &Path,
    _context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    Err(windows_unsupported("component installation custody"))
}

#[cfg(not(any(unix, windows)))]
pub(crate) async fn install_first_party_component_via_carrier(
    _data_dir: &Path,
    _row: &crate::capsule_record::AdmittedRow,
    _dest: &Path,
    _context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    anyhow::bail!("component installation custody is unsupported on this operating system")
}

async fn download_component(
    data_dir: &Path,
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
    carrier_context: FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    let (name, platform_info) = (row.name(), row.info());
    require_component_not_model(name, dest)?;
    if name == browser_vm_image::NAME {
        browser_vm_image::validate_request(data_dir, platform_info, dest, &detect_platform())?;
        // Refused here, the sentence is not wrapped as a failed fetch.
        browser_vm_image::require_space(dest, platform_info)?;
    }

    // Every component comes from the trusted source over Carrier.
    // A failed Carrier fetch stays a failure.
    let release_path = required_release_path(name, platform_info)?;
    required_release_artifact_checksum(name, platform_info)?;
    let elastos_url = platform_info
        .cid
        .as_deref()
        .filter(|cid| !cid.is_empty())
        .map(resolve_cid_display_url)
        .unwrap_or_else(|| format!("elastos://artifact/{}", release_path));
    if !progress::reporting() {
        tell!(
            "cli.resolving_name_from_elastos_url",
            name = name,
            elastos_url = elastos_url
        );
        tell!(
            "cli.asking_the_release_source_for_elastos_url",
            elastos_url = elastos_url
        );
    }
    install_first_party_component_via_carrier(data_dir, row, dest, carrier_context)
        .await
        .map_err(|err| {
            // An invalid-image refusal keeps its typed error so the gateway's
            // Engine gate reports ArtifactInvalid; only a fetch-phase failure
            // is reported as a Carrier fetch failure.
            if err.downcast_ref::<BrowserVmImageInvalid>().is_some() {
                return err;
            }
            anyhow::anyhow!(
                say!("cli.the_release_source_did_not_hand_over_name"),
                name = name,
                elastos_url = elastos_url,
                err = err
            )
        })?;
    ensure_bundle_executable_link(data_dir, name, platform_info)?;
    if !progress::reporting() {
        tell!("cli.installed_dest", dest = dest.display());
    }
    Ok(())
}

/// Fetched release bytes match the row's signed checksum and, when signed, its size.
pub(crate) fn verify_release_bytes(
    name: &str,
    data: &[u8],
    platform_info: &PlatformInfo,
) -> anyhow::Result<()> {
    verify_checksum(name, data, platform_info)?;
    if let Some(size) = platform_info.size {
        anyhow::ensure!(
            data.len() as u64 == size,
            say!("cli.size_mismatch_for_name_expected_size_bytes"),
            name = name,
            size = size,
            data = data.len()
        );
    }
    Ok(())
}

fn verify_checksum(name: &str, data: &[u8], platform_info: &PlatformInfo) -> anyhow::Result<()> {
    let expected = match required_release_artifact_checksum(name, platform_info)? {
        Some(c) => c,
        None => return Ok(()),
    };

    if expected.starts_with("sha512:") {
        let actual = format!("sha512:{}", hex::encode(sha2::Sha512::digest(data)));
        if actual != *expected {
            anyhow::bail!(
                say!("cli.checksum_mismatch_for_name_expected_expected"),
                name = name,
                expected = expected,
                actual = actual
            );
        }
        if !progress::reporting() {
            tell!("cli.checksum_verified_sha512");
        }
    } else if expected.starts_with("sha256:") {
        let digest = crate::running_executable::sha256_of(data);
        let actual = format!("sha256:{}", hex::encode(digest));
        if actual != *expected {
            anyhow::bail!(
                say!("cli.checksum_mismatch_for_name_expected_expected"),
                name = name,
                expected = expected,
                actual = actual
            );
        }
        if !progress::reporting() {
            tell!("cli.checksum_verified_sha256");
        }
    } else {
        anyhow::bail!(
            say!("cli.unknown_checksum_format_for_name_expected"),
            name = name,
            expected = expected
        );
    }

    Ok(())
}

/// Component installs keep the shared free-space reserve. A tarball is written
/// and unpacked under the system temp directory, then copied to `dest`.
#[cfg(unix)]
pub(crate) fn require_component_space(
    dest: &Path,
    bytes: &[u8],
    is_tarball: bool,
) -> anyhow::Result<()> {
    let temp = is_tarball
        .then(|| crate::install_transaction::volume_space(&std::env::temp_dir()))
        .transpose()?;
    component_space_fits(bytes, temp, crate::install_transaction::volume_space(dest)?)
}

/// `temp` and `dest` are (device, available bytes); `temp` is set for a tarball.
#[cfg(unix)]
fn component_space_fits(
    bytes: &[u8],
    temp: Option<(u64, u128)>,
    dest: (u64, u128),
) -> anyhow::Result<()> {
    let Some(temp) = temp else {
        return Ok(elastos_common::require_free_space(
            dest.1,
            bytes.len() as u128,
        )?);
    };
    let mut unpacked = 0u128;
    for entry in tar::Archive::new(flate2::read::GzDecoder::new(bytes)).entries()? {
        unpacked += u128::from(entry?.size());
    }
    let staged = bytes.len() as u128 + unpacked;
    if temp.0 == dest.0 {
        return Ok(elastos_common::require_free_space(
            dest.1,
            staged + unpacked,
        )?);
    }
    elastos_common::require_free_space(temp.1, staged)?;
    Ok(elastos_common::require_free_space(dest.1, unpacked)?)
}

fn release_archive_missing(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> bool {
    #[cfg(unix)]
    {
        admission
            .pins
            .as_ref()
            .and_then(|pins| pins.resolve(name, false).ok())
            .is_some_and(|row| {
                crate::release_closure::archive_path(data, &row).is_ok_and(|path| !path.is_file())
            })
    }
    #[cfg(not(unix))]
    {
        let _ = (admission, data, name);
        false
    }
}

/// The release row of `name` when its capsule is installed and its signed
/// archive is cached. A missing folder or archive is judged by the caller.
#[cfg(unix)]
fn installed_archived_row(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> Option<crate::capsule_record::AdmittedRow> {
    let row = admission
        .pins
        .as_ref()
        .and_then(|pins| pins.resolve(name, false).ok())?;
    let install = row.info().install_path.as_deref()?;
    (data.join(install).join("capsule.json").is_file()
        && crate::release_closure::archive_path(data, &row).is_ok_and(|path| path.is_file()))
    .then_some(row)
}

/// The summary's pending count and signed bytes for the selected components.
/// It reads the install loop's states, so a closure-driven reinstall counts.
async fn pending_install_summary(
    manifest: &ComponentsManifest,
    admission: &crate::capsule_record::Admission,
    data_dir: &Path,
    components: &[String],
    platform: &str,
) -> (usize, u64) {
    let mut pending_count = 0usize;
    let mut pending_bytes = 0u64;
    for name in components {
        let comp = &manifest.external[name];
        let platform_info = resolve_platform_info(comp, platform);
        let (binary_install_state, metadata_install_state, reinstall) =
            selected_install_states(manifest, admission, data_dir, name, platform).await;
        if !skipped_before_install(comp, platform_info, &binary_install_state)
            && (reinstall
                || !matches!(
                    effective_component_install_state_for_name(
                        manifest,
                        data_dir,
                        name,
                        comp,
                        platform_info,
                        platform,
                    ),
                    InstallState::Installed
                ))
        {
            pending_count += 1;
            pending_bytes = pending_bytes.saturating_add(
                pending_signed_size(
                    comp,
                    platform_info,
                    &binary_install_state,
                    metadata_install_state.as_ref(),
                    platform,
                )
                .unwrap_or(0),
            );
        }
    }
    (pending_count, pending_bytes)
}

/// Setup's install states for one selected component, the artifact's and its
/// capsule metadata's. A missing signed archive, or installed bytes or a
/// closure that fail the check, mark it stale; the flag then says it is
/// installed again. The summary and the install loop both read this.
async fn selected_install_states(
    manifest: &ComponentsManifest,
    admission: &crate::capsule_record::Admission,
    data_dir: &Path,
    name: &str,
    platform: &str,
) -> (InstallState, Option<InstallState>, bool) {
    let comp = &manifest.external[name];
    let platform_info = resolve_platform_info(comp, platform);
    let mut binary =
        component_install_state_for_name(manifest, data_dir, name, comp, platform_info);
    let mut metadata = capsule_metadata_install_state_for_name(data_dir, name, comp, platform);
    let needs_archive = release_archive_missing(admission, data_dir, name);
    let differs = !needs_archive && installed_closure_differs(admission, data_dir, name).await;
    if needs_archive || differs {
        let state = InstallState::Stale(if needs_archive {
            "signed archive verification data is missing".into()
        } else {
            "installed bytes or closure differ from the signed release".into()
        });
        if comp.capsule_metadata.is_some() {
            metadata = Some(state);
        } else {
            binary = state;
        }
    }
    (binary, metadata, needs_archive || differs)
}

/// Setup calls a capsule installed only when the kept-closure check passes on
/// it: its bytes and every dependency's are their signed archives', and the
/// closure resolves in this release. A capsule that fails is installed again,
/// which publishes its dependencies from their verified archives. Fetch is
/// absent here, so the check publishes nothing.
async fn installed_closure_differs(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> bool {
    #[cfg(unix)]
    {
        let (Some(pins), Some(row)) = (
            admission.pins.as_deref(),
            installed_archived_row(admission, data, name),
        ) else {
            return false;
        };
        judge_installed_closure(data, data, &row, pins)
            .await
            .is_err()
    }
    #[cfg(not(unix))]
    {
        let _ = (admission, data, name);
        false
    }
}

/// The installed capsule of `name` is there, and its signed archive is cached,
/// but the folder is not the record: its bytes differ, a receipt the record
/// hashes is absent, or the folder CID is not the signed bundle CID. A missing
/// folder or archive is judged by the caller. Fetch is absent, so nothing is
/// published. Repair and update both use this, so a crash between receipt
/// writes is replaced instead of failing closed on the next start.
fn installed_support_needs_repair(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> bool {
    release_archive_missing(admission, data, name)
        || installed_bytes_differ(admission, data, name)
        || installed_bundle_cid_differs(admission, data, name)
}

/// The installed capsule of `name` is there, its signed archive is cached, and
/// the two hold different bytes. A missing folder or archive is judged by the
/// caller. Fetch is absent, so the comparison publishes nothing.
fn installed_bytes_differ(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> bool {
    #[cfg(unix)]
    {
        let Some(row) = installed_archived_row(admission, data, name) else {
            return false;
        };
        let mut session = crate::release_closure::Session::new(data, None);
        use crate::bundle_admission::BUNDLE_WALK_BUDGET;
        futures_lite::future::block_on(session.open_artifact(&row, BUNDLE_WALK_BUDGET, None))
            .is_err()
    }
    #[cfg(not(unix))]
    {
        let _ = (admission, data, name);
        false
    }
}

/// The installed folder's bundle CID is not the signed record's. An absent
/// receipt changes that CID, because the record hashes the receipts setup
/// writes. A folder past the walk's byte budget is named by its archive CID.
fn installed_bundle_cid_differs(
    admission: &crate::capsule_record::Admission,
    data: &Path,
    name: &str,
) -> bool {
    #[cfg(unix)]
    {
        let Some(pins) = admission.pins.as_deref() else {
            return false;
        };
        let Ok(row) = pins.resolve(name, false) else {
            return false;
        };
        folder_record_cid_differs(data, &row, pins)
    }
    #[cfg(not(unix))]
    {
        let _ = (admission, data, name);
        false
    }
}

/// True when the installed folder is not the record's bundle CID.
#[cfg(unix)]
fn folder_record_cid_differs(
    store: &Path,
    row: &crate::capsule_record::AdmittedRow,
    pins: &crate::capsule_record::ReleasePins,
) -> bool {
    let Some(install) = row.info().install_path.as_deref() else {
        return false;
    };
    let folder = store.join(install);
    if !folder.join("capsule.json").is_file() {
        return false;
    }
    let Ok(record) = pins.record(row) else {
        return true;
    };
    match crate::bundle_admission::folder_or_archive_cid(&folder, row) {
        Ok(named) => named.cid() != record.bundle_cid,
        Err(_) => true,
    }
}

/// A host destination belongs to the exact external row in the signed release.
/// Its archive digest is checked before extraction; capsule folder identities
/// belong to the separate capsule-store rows, including shared upstream archives.
#[cfg(unix)]
fn judge_host_destination(
    data: &Path,
    dest: &Path,
    row: &crate::capsule_record::AdmittedRow,
    pins: &crate::capsule_record::ReleasePins,
) -> anyhow::Result<()> {
    let record = pins.record(row)?;
    let signed = pins.resolve_for_platform(row.name(), true, &record.platform)?;
    let path = signed
        .info()
        .install_path
        .as_deref()
        .context("signed host row has no destination")?;
    refuse_unsafe_install_path(row.name(), path)?;
    anyhow::ensure!(
        serde_json::to_value(row.with_install_path(path).info())?
            == serde_json::to_value(signed.info())?
            && row
                .info()
                .install_path
                .as_deref()
                .is_none_or(|actual| actual == path)
            && crate::capsule_record::canonical_install_path(dest)?
                == crate::capsule_record::canonical_install_path(&data.join(path))?,
        "{} differs from its signed host row or destination",
        row.name()
    );
    Ok(())
}

/// A staged capsule is admitted only when its folder matches the signed record.
/// The signed capsule destinations define this check's members. Host tools
/// keep their archive checks even when their libexec tree has capsule.json.
#[cfg(unix)]
async fn judge_staged_capsule(
    data_dir: &Path,
    stage: &Path,
    name: &str,
    row: &crate::capsule_record::AdmittedRow,
    install_path: &str,
    records: &crate::capsule_record::UpdateRecords,
) -> anyhow::Result<()> {
    let pins = records
        .next
        .pins
        .as_deref()
        .ok_or(crate::capsule_record::UpdateRequired)?;
    if !pins.member(stage, &stage.join(install_path)) {
        return judge_host_destination(stage, &stage.join(install_path), row, pins);
    }
    let row = row.with_install_path(install_path);
    judge_installed_closure(data_dir, stage, &row, pins)
        .await
        .map(|_| ())
        .map_err(|error| anyhow::anyhow!("{name}: {error:#}"))
}

/// A signed inventory entry can name a local installation without shipping
/// a package. It grants no authority to serve files or launch a viewer.
#[derive(Debug)]
pub(crate) struct LocalCapsuleOnly(pub(crate) String);

impl std::fmt::Display for LocalCapsuleOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is not in the signed release", self.0)
    }
}

impl std::error::Error for LocalCapsuleOnly {}

/// An installed root is opened only when its signed archive and every
/// dependency still match. Fetch is absent, so this publishes nothing and
/// takes no installation writer.
pub(crate) async fn verify_installed_launch_closure(
    data_dir: &Path,
    name: &str,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let data = data_dir.to_path_buf();
        let name = name.to_owned();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let data = fs::canonicalize(data)?;
            // A source Home keeps its separate development trust path.
            let Some(pins) = installed_launch_release_pins(&data)? else {
                anyhow::ensure!(source_home_dev_mode(&data), missing_trusted_source_error());
                return Ok(());
            };
            if pins.component(&name).is_some_and(|component| {
                component.platforms.is_empty()
                    && component.capsule_metadata.is_none()
                    && component.provider_runtime.is_none()
                    && component.install_path.as_deref() == Some(&format!("capsules/{name}"))
            }) {
                return Err(LocalCapsuleOnly(name).into());
            }
            let row = pins.resolve(&name, false)?;
            runtime
                .block_on(judge_installed_closure(&data, &data, &row, &pins))
                .map(|_| ())
        })
        .await?
    }
    #[cfg(not(unix))]
    {
        let _ = name;
        if installed_release_source(data_dir)?.is_none() {
            anyhow::ensure!(
                source_home_dev_mode(data_dir),
                missing_trusted_source_error()
            );
            return Ok(());
        }
        installed_release_signers(data_dir)?;
        anyhow::bail!(say!("cli.signed_capsule_launch_verification_is"))
    }
}

// These are the release envelope, components bytes, and configured publishers
// from the same read that pins the executable.
type NativeReleaseSnapshot<'a> = (&'a [u8], &'a [u8], &'a [String]);

/// A native start binds its release row. Capsule members also bind the
/// installed folder and return the manifest whose requirements were judged.
pub(crate) fn admit_installed_native_component(
    data_dir: &Path,
    name: &str,
    path: &Path,
    snapshot: Option<NativeReleaseSnapshot<'_>>,
) -> anyhow::Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    {
        let pins = match snapshot {
            Some((release, components, publishers)) => {
                launch_pins_from_release(release, components, publishers)?
            }
            None => {
                let Some(pins) = installed_launch_release_pins(data_dir)? else {
                    return Ok(None);
                };
                pins
            }
        };
        let component = pins
            .component(name)
            .with_context(|| format!("{name} is not in the signed release"))?;
        let folder = data_dir.join("capsules").join(name);
        let present = |path: &Path| match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
        let folder_node = present(&folder)?;
        let folder_link = folder_node.as_ref().is_some_and(fs::Metadata::is_symlink);
        // The release chooses capsule membership. A separate registry
        // installation does not change a signed host executable's authority.
        // Passive content on a libexec host tool is that host row.
        if is_release_capsule_member(component, &detect_platform())
            && !passive_libexec_content(component, &detect_platform())
        {
            // With separate metadata, the folder and executable have distinct release rows.
            if component.capsule_metadata.is_some() {
                pins.resolve(name, true)?;
            }
            let row = pins.resolve(name, false)?;
            let store = if folder_node.is_none() {
                crate::runtime_control::managed_native_capsule_owner(data_dir, name)
                    .unwrap_or(data_dir)
            } else {
                data_dir
            };
            return futures_lite::future::block_on(judge_installed_closure(
                data_dir, store, &row, &pins,
            ))
            .inspect_err(|_| {
                if component.provider_runtime.is_some() {
                    crate::update_controller::native_provider_refused_at_boot(data_dir);
                }
            })
            .map(Some);
        }
        // Check both the supplied path and its destination through aliases such as /var on macOS.
        use crate::capsule_record::canonical_install_path;
        anyhow::ensure!(
            !folder_link
                && !path.starts_with(&folder)
                && !canonical_install_path(path)?.starts_with(canonical_install_path(&folder)?),
            "{name} is not in the signed release capsule destinations"
        );
        pins.resolve(name, true)?;
        Ok(None)
    }
    #[cfg(not(unix))]
    {
        let _ = (name, path);
        if snapshot.is_none() && installed_release_source(data_dir)?.is_none() {
            return Ok(None);
        }
        anyhow::bail!(say!("cli.signed_capsule_launch_verification_is"))
    }
}

/// An app's recorded inputs changed while Home checked or read it.
#[cfg(unix)]
#[derive(Debug)]
struct InputsChanged(String);

#[cfg(unix)]
impl std::fmt::Display for InputsChanged {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the inputs of {} changed during the check",
            // On a developer's source Home this name comes from the address.
            self.0.escape_debug()
        )
    }
}

#[cfg(unix)]
impl std::error::Error for InputsChanged {}

/// The person sees an app page fail, so say why. The line names the app, and the input by its
/// place in Home's folder.
#[cfg(unix)]
fn report_inputs_changed(error: &anyhow::Error) {
    if let Some(changed) = error.downcast_ref::<InputsChanged>() {
        let input = error.root_cause();
        if CHECKS_AGAIN.try_with(|()| ()).is_ok() {
            tracing::info!(%input, "Home did not serve an app page yet: {changed}.");
        } else {
            tracing::warn!(%input, "Home did not serve an app page: {changed}. Reload the page.");
        }
    }
}

#[cfg(unix)]
tokio::task_local! {
    /// Set while a page request checks its app. The request itself reports its last refusal.
    static CHECKS_AGAIN: ();
}

/// How often one page request checks its app when somebody writes to the inputs meanwhile.
#[cfg(unix)]
const PAGE_CHECKS: usize = 3;

/// Somebody else's write can fall into any check. `check` is a whole page request, from the
/// check to the read that the check allows. After such a change it starts again from the
/// beginning, twice at most, and nothing of the failed one is used.
///
/// Home also answers before the update that started it has ended. The updater still
/// writes its last records and then clears its journal and backups. Until then a
/// page's check can find changed inputs, or a record that admits no start. The
/// page that asked is gone by then and cannot ask again, so Home does, for as long as
/// the update has not ended and a page may wait. Any other refusal ends it at once.
/// Something else can change the inputs too, such as an app that is installed now.
/// Home pauses before each new check, whoever wrote.
#[cfg(unix)]
pub(crate) async fn check_page_until_update_ends<T, F>(
    data_dir: &Path,
    mut check: impl FnMut() -> F,
) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    use crate::install_transaction::UpdateEnding;
    use crate::update_controller::{
        page_wait_deadline, update_has_not_ended, wait_until_update_ends,
        SIGNED_ARCHIVE_REPAIR_POLL,
    };

    let mut deadline = None;
    let mut checks_left = PAGE_CHECKS;
    loop {
        let error = match CHECKS_AGAIN.scope((), check()).await {
            Err(error) if error.is::<InputsChanged>() || error.is::<UpdateEnding>() => error,
            result => return result,
        };
        let deadline = *deadline.get_or_insert_with(page_wait_deadline);
        if error.is::<UpdateEnding>() {
            wait_until_update_ends(data_dir, deadline).await;
        } else {
            if !update_has_not_ended(data_dir) {
                checks_left -= 1;
            }
            if checks_left > 0 {
                // Only a pause: pages can open while an update still runs.
                tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL).await;
            }
        }
        if checks_left == 0 || tokio::time::Instant::now() >= deadline {
            let input = error.root_cause();
            tracing::warn!(%input, "Home did not serve an app page: {error}. Reload the page.");
            return Err(error);
        }
    }
}

/// No page is served from a signed release on this platform.
#[cfg(not(unix))]
pub(crate) async fn check_page_until_update_ends<T, F>(
    _data_dir: &Path,
    mut check: impl FnMut() -> F,
) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    check().await
}

/// A successful admission binds the response to the same installed file state
/// that the verifier read. Recheck it after reading bytes, before responding.
pub(crate) struct BrowserCapsuleAdmission {
    data_dir: PathBuf,
    #[cfg(unix)]
    snapshot: std::sync::Arc<BrowserAdmissionSnapshot>,
    #[cfg(unix)]
    cutover: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

impl BrowserCapsuleAdmission {
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) async fn read_asset(self, path: PathBuf) -> anyhow::Result<Vec<u8>> {
        #[cfg(unix)]
        {
            #[cfg(test)]
            note_browser_asset_read(&self.data_dir);
            tokio::task::spawn_blocking(move || {
                use std::os::unix::fs::OpenOptionsExt;
                let _cutover = self.cutover;
                let bytes = if let Some((folder, _)) = &self.snapshot.release {
                    let relative = path.strip_prefix(folder)?;
                    anyhow::ensure!(
                        !matches!(
                            relative.to_str(),
                            Some(
                                ".elastos-cid"
                                    | ".elastos-artifact-sha256"
                                    | ".elastos-executable-sha256"
                            )
                        ),
                        "install receipts are private"
                    );
                    let expected = self
                        .snapshot
                        .paths
                        .get(&path)
                        .and_then(Option::as_ref)
                        .context("asset is outside the admitted capsule files")?;
                    // The same change as one of another input, so the request checks again.
                    let changed = |how| {
                        anyhow::Error::msg(named_input(&self.data_dir, &path, how))
                            .context(InputsChanged(self.snapshot.app.clone()))
                    };
                    let mut file = fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                        .open(&path)?;
                    let meta = file.metadata()?;
                    let len = meta.len();
                    anyhow::ensure!(
                        meta.is_file()
                            && &catalogue_release_cache::FileState::from(meta) == expected,
                        changed("asset changed after browser admission")
                    );
                    let mut bytes = Vec::new();
                    (&mut file)
                        .take(len.saturating_add(1))
                        .read_to_end(&mut bytes)?;
                    anyhow::ensure!(
                        bytes.len() as u64 == len
                            && &catalogue_release_cache::FileState::from(file.metadata()?)
                                == expected,
                        changed("asset changed while reading")
                    );
                    let digest = crate::running_executable::sha256_of(&bytes);
                    let admitted = self
                        .snapshot
                        .digests
                        .get(&path)
                        .context("admitted asset has no content identity")?;
                    anyhow::ensure!(
                        digest == *admitted,
                        "asset bytes differ from the admitted content"
                    );
                    bytes
                } else {
                    fs::read(path)?
                };
                if !self.snapshot.is_current() {
                    return Err(self.snapshot.inputs_changed(&self.data_dir));
                }
                Ok(bytes)
            })
            .await?
            .inspect_err(report_inputs_changed)
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            anyhow::bail!(say!("cli.browser_capsule_verification_is_unavailable"))
        }
    }
}

#[cfg(all(unix, test))]
static BROWSER_CLOSURE_JUDGMENTS: std::sync::Mutex<Vec<PathBuf>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(all(unix, test))]
fn note_browser_closure_judgment(path: &Path) {
    if let Ok(mut reads) = BROWSER_CLOSURE_JUDGMENTS.lock() {
        reads.push(path.to_path_buf());
    }
    run_during(&DURING_BROWSER_CHECK, path);
}

#[cfg(all(unix, test))]
fn run_during(actions: &DuringChecks, path: &Path) {
    let action = actions.lock().unwrap().remove(path);
    if let Some(action) = action {
        action();
    }
}

#[cfg(all(unix, test))]
type DuringCheck = Box<dyn FnOnce() + Send>;

#[cfg(all(unix, test))]
type DuringChecks = std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, DuringCheck>>>;

#[cfg(all(unix, test))]
static DURING_BROWSER_CHECK: DuringChecks = std::sync::LazyLock::new(Default::default);

#[cfg(all(unix, test))]
static DURING_INSTALLED_SUPPORT_CHECK: DuringChecks = std::sync::LazyLock::new(Default::default);

/// Run `action` once inside the next full check of an app in this Home, after
/// the check recorded its inputs and before it compares them.
#[cfg(all(unix, test))]
pub(crate) fn during_next_browser_check(data: &Path, action: impl FnOnce() + Send + 'static) {
    let data = fs::canonicalize(data).unwrap();
    let mut actions = DURING_BROWSER_CHECK.lock().unwrap();
    actions.insert(data, Box::new(action));
}

#[cfg(all(unix, test))]
static DURING_BROWSER_READ: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, DuringCheck>>> =
    std::sync::LazyLock::new(Default::default);

/// Run `action` once after admission and before the next asset read of this Home.
#[cfg(all(unix, test))]
pub(crate) fn during_next_browser_read(data: &Path, action: impl FnOnce() + Send + 'static) {
    let data = fs::canonicalize(data).unwrap();
    let mut actions = DURING_BROWSER_READ.lock().unwrap();
    actions.insert(data, Box::new(action));
}

#[cfg(all(unix, test))]
fn note_browser_asset_read(data: &Path) {
    let action = DURING_BROWSER_READ.lock().unwrap().remove(data);
    if let Some(action) = action {
        action();
    }
}

/// Run `action` once inside the next look at every component of this Home.
#[cfg(all(unix, test))]
pub(crate) fn during_next_installed_support_check(
    data: &Path,
    action: impl FnOnce() + Send + 'static,
) {
    let data = fs::canonicalize(data).unwrap();
    let mut actions = DURING_INSTALLED_SUPPORT_CHECK.lock().unwrap();
    actions.insert(data, Box::new(action));
}

/// Count full signed closure judgments under `root`, excluding digest comparisons.
#[cfg(all(unix, test))]
pub(crate) fn browser_admission_judgments_under(root: &Path) -> usize {
    let Ok(root) = fs::canonicalize(root) else {
        return 0;
    };
    BROWSER_CLOSURE_JUDGMENTS
        .lock()
        .map(|reads| reads.iter().filter(|path| path.starts_with(&root)).count())
        .unwrap_or(0)
}

#[cfg(unix)]
fn content_digest(path: &Path) -> anyhow::Result<[u8; 32]> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "content identity is not a file");
    let digest = crate::running_executable::sha256_of_file(&mut file)?;
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(digest, &mut bytes)?;
    Ok(bytes)
}

#[cfg(unix)]
fn directory_digest(path: &Path) -> anyhow::Result<[u8; 32]> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        names.push(entry?.file_name());
    }
    names.sort();
    let mut hasher = sha2::Sha256::new();
    for name in names {
        hasher.update(name.as_encoded_bytes());
        hasher.update([0]);
    }
    Ok(hasher.finalize().into())
}

#[cfg(unix)]
fn captured_digest(path: &Path) -> anyhow::Result<Option<[u8; 32]>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(content_digest(path)?)),
        Ok(meta) if meta.is_dir() => Ok(Some(directory_digest(path)?)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// An input by its place in Home's folder, and what happened to it, for the log.
#[cfg(unix)]
fn named_input(data: &Path, path: &Path, how: &str) -> String {
    let name = path
        .strip_prefix(data)
        .map_or("a file outside Home's folder".into(), |name| {
            format!("{:?}", name.display().to_string())
        });
    format!("{name}: {how}")
}

#[cfg(unix)]
#[derive(Default)]
struct BrowserAdmissionSnapshot {
    #[cfg(test)]
    content_checks: std::sync::atomic::AtomicUsize,
    app: String,
    release: Option<(PathBuf, Option<catalogue_release_cache::ReleaseKey>)>,
    /// Signed bundle id for this admission. An empty id is a refusal.
    bundle_cid: Option<String>,
    paths: HashMap<PathBuf, Option<catalogue_release_cache::FileState>>,
    linked_inputs: Vec<(PathBuf, PathBuf)>,
    /// The folders above the revocation file, bound by identity and access.
    state_folders: Vec<(PathBuf, Option<catalogue_release_cache::FileState>)>,
    // Anonymous, verified copies expire with the gateway that fetched them.
    restart_archives: Vec<(PathBuf, std::sync::Weak<fs::File>)>,
    /// Content of each captured file, and the names in each captured directory.
    digests: HashMap<PathBuf, [u8; 32]>,
    /// A symlink or unreadable release input cannot be cached. Admission still runs.
    uncacheable: bool,
}

#[cfg(unix)]
impl BrowserAdmissionSnapshot {
    fn capture(&mut self, path: &Path) -> anyhow::Result<()> {
        self.observe(path, true)
    }

    /// Host configuration can link to a regular file in this Home. Keep it
    /// out of the cache. The signed capsule tree always uses strict capture.
    fn capture_input(&mut self, data: &Path, name: &str) -> anyhow::Result<()> {
        let path = data.join(name);
        if path.is_symlink() && matches!(name, "config.toml" | "sources.json") {
            let target = fs::canonicalize(&path)?;
            anyhow::ensure!(
                target.starts_with(data) && target.is_file(),
                "linked browser input must be a file in this Home"
            );
            self.uncacheable = true;
            self.capture(&target)?;
            self.linked_inputs.push((path, target));
            return Ok(());
        }
        self.observe(&path, false)
    }

    fn observe(&mut self, path: &Path, strict: bool) -> anyhow::Result<()> {
        if self.paths.contains_key(path) {
            return Ok(());
        }
        let Some(state) = catalogue_release_cache::file_state(path) else {
            if strict {
                anyhow::bail!("browser admission input is unreadable or a symbolic link");
            }
            self.uncacheable = true;
            return Ok(());
        };
        if let Some(digest) = captured_digest(path)? {
            self.digests.insert(path.to_path_buf(), digest);
        }
        self.paths.insert(path.to_path_buf(), state);
        Ok(())
    }

    /// The first input that no longer has the state the check saw, and how it differs. The
    /// check and its log both ask here, so the log names what the check refused.
    fn changed_state(&self) -> Option<(&PathBuf, &'static str)> {
        use catalogue_release_cache::{file_state, FileState};
        let archive = self
            .restart_archives
            .iter()
            .find(|(_, file)| file.upgrade().is_none())
            .map(|(path, _)| (path, "missing"));
        archive
            .or_else(|| {
                self.linked_inputs
                    .iter()
                    .find_map(|(link, target)| match fs::canonicalize(link) {
                        Ok(current) if current == *target => None,
                        Ok(_) => Some((link, "replaced")),
                        Err(_) => Some((link, "missing")),
                    })
            })
            .or_else(|| {
                self.state_folders.iter().find_map(|(path, state)| {
                    Some((path, FileState::folder_change(state, &file_state(path))?))
                })
            })
            .or_else(|| {
                self.paths.iter().find_map(|(path, state)| {
                    Some((path, FileState::change(state, &file_state(path))?))
                })
            })
            .or_else(|| self.release.as_ref()?.1.as_ref()?.changed_input())
    }

    /// Check metadata without rereading the closure after an asset read.
    fn is_current(&self) -> bool {
        self.changed_state().is_none()
    }

    fn changed_content(&self) -> Option<(&PathBuf, &'static str)> {
        self.digests
            .iter()
            .find(|(path, digest)| captured_digest(path).ok().flatten().as_ref() != Some(*digest))
            .map(|(path, _)| (path, "content"))
    }

    /// The refusal of this check. Its cause says which input changed and how, for the log.
    fn inputs_changed(&self, data: &Path) -> anyhow::Error {
        let changed = self
            .changed_state()
            .or_else(|| self.changed_content())
            .map_or("it changed back".into(), |(path, how)| {
                named_input(data, path, how)
            });
        anyhow::Error::msg(changed).context(InputsChanged(self.app.clone()))
    }

    fn inputs_match(&self) -> bool {
        #[cfg(test)]
        self.content_checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.is_current() && self.changed_content().is_none() && self.is_current()
    }

    /// A stamp in the current one-second tick can hide a same-size write.
    /// Store no snapshot that still has one. The request just verified is served.
    fn admits_cache_reuse(&self) -> bool {
        self.release.is_some() && !self.uncacheable && !self.stamps_in_current_coarse_tick()
    }

    fn stamps_in_current_coarse_tick(&self) -> bool {
        self.paths
            .values()
            .flatten()
            .any(catalogue_release_cache::FileState::in_current_coarse_tick)
            || self.release.as_ref().is_some_and(|(_, key)| {
                key.as_ref()
                    .is_some_and(catalogue_release_cache::ReleaseKey::stamps_in_current_coarse_tick)
            })
    }

    fn tree(&mut self, root: PathBuf, budget: &mut usize) -> anyhow::Result<()> {
        let limits = crate::bundle_admission::BUNDLE_WALK_BUDGET;
        let mut pending = vec![(root.clone(), 0)];
        while let Some((path, depth)) = pending.pop() {
            let relative = path.strip_prefix(&root)?;
            anyhow::ensure!(
                depth <= limits.max_depth && relative.as_os_str().len() <= limits.max_path_bytes,
                "browser admission snapshot path exceeds the release budget"
            );
            self.capture(&path)?;
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                for entry in fs::read_dir(&path)? {
                    *budget = budget
                        .checked_sub(1)
                        .context("browser admission snapshot is full")?;
                    pending.push((entry?.path(), depth + 1));
                }
            } else {
                anyhow::ensure!(meta.is_file(), "browser capsule contains a special file");
            }
        }
        Ok(())
    }

    fn closure(
        &mut self,
        data: &Path,
        app: &str,
        pins: &crate::capsule_record::ReleasePins,
    ) -> anyhow::Result<()> {
        // Enumerate cache inputs only. Successful admission binds these
        // unchanged files to the CID in the verified release record.
        let mut pending = vec![app.to_owned()];
        let mut seen = std::collections::HashSet::new();
        let mut budget = crate::bundle_admission::BUNDLE_WALK_BUDGET.max_entries;
        let trust_dir = crate::runtime::shared_home_bundle_and_trust_dir(data);
        // An absent file can stay absent across a directory replacement.
        // Bind the same parents as read_store without listing Home's Auth files.
        // Home saves sign-in state in them, so their times say nothing about a
        // revocation. The revocation file below them keeps its full check.
        let mut parent = trust_dir.clone();
        for part in crate::bundle_revocation::PARENTS {
            parent.push(part);
            let state = catalogue_release_cache::file_state(&parent).ok_or_else(|| {
                crate::bundle_admission::BundleRefusal::Store(
                    say!("cli.cannot_verify_the_bundle_revocation_directory").into(),
                )
            })?;
            self.state_folders.push((parent.clone(), state));
        }
        self.capture_input(&trust_dir, crate::bundle_revocation::FILE)?;
        self.capture(&data.join("capsules"))?;
        self.capture(&data.join("capsules/.archives"))?;
        self.capture(&data.join("capsules").join(BUNDLE_STORE))?;
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            budget = budget
                .checked_sub(1)
                .context("browser admission snapshot is full")?;
            let row = pins.resolve(&name, false)?;
            let record = pins.record(&row)?;
            let folder = data.join(
                row.info()
                    .install_path
                    .as_deref()
                    .context("missing install path")?,
            );
            let archive = crate::release_closure::archive_path(data, &row)?;
            self.capture(&archive)?;
            if self.paths[&archive].is_none() {
                if let Some(copy) = crate::release_closure::restart_copy(&archive) {
                    let copy = std::sync::Arc::downgrade(&copy);
                    self.restart_archives.push((archive, copy));
                }
            }
            if let Some(path) =
                crate::bundle_admission::canonical_signature_path(data, &record.bundle_cid)
            {
                self.capture(&path)?;
            }
            self.tree(folder.clone(), &mut budget)?;
            let manifest =
                elastos_common::capsule_manifest_file::read(&folder.join("capsule.json"))?;
            let manifest: serde_json::Value = serde_json::from_slice(&manifest)?;
            if let Some(requirements) = manifest["requires"].as_array() {
                for requirement in requirements {
                    if requirement["kind"].as_str() == Some("external") {
                        continue;
                    }
                    if let Some(cid) = requirement["cid"].as_str() {
                        let cid = cid.parse()?;
                        self.capture(&crate::bundle_admission::bundle_signature_path(data, &cid))?;
                    }
                    let name = requirement["name"]
                        .as_str()
                        .context("missing requirement name")?;
                    pending.push(name.to_owned());
                }
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
const BROWSER_ADMISSION_SHARDS: usize = 16;
#[cfg(unix)]
const BROWSER_ADMISSION_PER_SHARD: usize = 8;
#[cfg(unix)]
type BrowserAdmissionKey = (PathBuf, String);
#[cfg(unix)]
type BrowserAdmissionMap = HashMap<BrowserAdmissionKey, std::sync::Arc<BrowserAdmissionSnapshot>>;
#[cfg(unix)]
type BrowserAdmissionShard = std::sync::Mutex<BrowserAdmissionMap>;
#[cfg(unix)]
type BrowserAdmissionCache = std::sync::LazyLock<[BrowserAdmissionShard; BROWSER_ADMISSION_SHARDS]>;
#[cfg(unix)]
static BROWSER_ADMISSION_CACHE: BrowserAdmissionCache =
    std::sync::LazyLock::new(|| std::array::from_fn(|_| std::sync::Mutex::default()));

#[cfg(unix)]
fn browser_admission_shard(key: &BrowserAdmissionKey) -> usize {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    hash.finish() as usize % BROWSER_ADMISSION_SHARDS
}

/// Copy live metadata onto a cached admission and leave its content digests.
/// A test uses this where a coarse clock did not tick: the stat matches, the
/// bytes do not. Production writes this cache only at admission time.
#[cfg(all(test, unix))]
pub(crate) fn model_unchanged_coarse_stamp_for_test(data_dir: &Path, app: &str) -> bool {
    let Ok(data) = fs::canonicalize(data_dir) else {
        return false;
    };
    let key = (data, app.to_owned());
    let Ok(mut cache) = BROWSER_ADMISSION_CACHE[browser_admission_shard(&key)].lock() else {
        return false;
    };
    let Some(snapshot) = cache.get_mut(&key) else {
        return false;
    };
    let Some(snapshot) = std::sync::Arc::get_mut(snapshot) else {
        return false;
    };
    for (path, state) in snapshot.paths.iter_mut() {
        if let Some(live) = catalogue_release_cache::file_state(path) {
            *state = live;
        }
    }
    true
}

/// True when `path`'s mtime or ctime still falls in the current coarse tick.
#[cfg(all(test, unix))]
pub(crate) fn browser_stamp_in_current_coarse_tick(path: &Path) -> bool {
    matches!(
        catalogue_release_cache::file_state(path),
        Some(Some(state)) if state.in_current_coarse_tick()
    )
}

/// Block until every stamp under `root` is outside the current coarse tick.
/// A clock that was set back takes as long to pass a stamp from before. Such a
/// file gets the time that the clock shows now.
#[cfg(all(test, unix))]
pub(crate) fn wait_until_browser_stamps_are_stable(root: &Path) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !tree_has_coarse_browser_stamp(root) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "browser admission stamps stayed inside the coarse tick at {}",
            root.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(all(test, unix))]
fn tree_has_coarse_browser_stamp(root: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let mut coarse = false;
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        coarse |= browser_stamp_in_current_coarse_tick(&current);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            continue;
        };
        let now = std::time::SystemTime::now();
        let second = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        if !meta.is_symlink() && meta.mtime().max(meta.ctime()) > second {
            let file = fs::File::open(&current).unwrap();
            file.set_modified(now).unwrap();
        }
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            stack.push(entry.path());
        }
    }
    coarse
}

/// Admit the folder shared by the page, scripts and declared asset routes.
/// With no private archives after journal clearance, repair looks at every
/// component of the release. An app whose own files pass opens meanwhile, and
/// one that is refused waits for repair and is then checked again.
/// During readiness, Home can serve the private copies. Keep the same read
/// lock through the asset read even if publication finishes during admission.
/// Cache only stable, successful admissions. The work is off the async executor,
/// and no lock is held during it.
/// A hit checks metadata and content digests without repeating signed admission.
/// The asset read also checks the bytes it will serve. A symlink release input is admitted
/// and not cached. A stamp in the current one-second coarse tick is not cached:
/// a same-size write in that tick can keep mtime and ctime. The request just
/// verified is still served.
pub(crate) async fn admit_browser_capsule_folder(
    data_dir: &Path,
    app: &str,
) -> anyhow::Result<BrowserCapsuleAdmission> {
    admit_browser_capsule(data_dir, app, false).await
}

/// The same for a file of a page, whose own bytes are compared once more by `read_asset`. A page
/// asks for dozens of files at once: all requests that wait when a check begins take its answer,
/// and none takes that of a check that had begun before it asked (`one_check`).
/// Whoever acts on the admission alone, as a viewer that saves, asks for a check of its own.
pub(crate) async fn admit_browser_capsule_page(
    data_dir: &Path,
    app: &str,
) -> anyhow::Result<BrowserCapsuleAdmission> {
    admit_browser_capsule(data_dir, app, true).await
}

async fn admit_browser_capsule(
    data_dir: &Path,
    app: &str,
    shares: bool,
) -> anyhow::Result<BrowserCapsuleAdmission> {
    #[cfg(unix)]
    if crate::update_controller::signed_archive_repair_blocks_browser_admission(data_dir) {
        if let Ok(admission) = admit_present_browser_capsule_folder(data_dir, app, shares).await {
            return Ok(admission);
        }
        crate::update_controller::wait_until_signed_archive_repair_settles(data_dir).await;
    }
    admit_present_browser_capsule_folder(data_dir, app, shares).await
}

/// One whole check of the app's files as they are now.
async fn admit_present_browser_capsule_folder(
    data_dir: &Path,
    app: &str,
    shares: bool,
) -> anyhow::Result<BrowserCapsuleAdmission> {
    #[cfg(unix)]
    {
        use std::sync::Arc;
        let data = tokio::fs::canonicalize(data_dir).await?;
        let cutover = match crate::update_controller::signed_archive_cutover_gate(&data) {
            Some(gate) => Some(gate.read_owned().await),
            None => None,
        };
        static CHECKS: std::sync::LazyLock<
            one_check::OneCheck<BrowserAdmissionKey, Arc<BrowserAdmissionSnapshot>>,
        > = std::sync::LazyLock::new(Default::default);
        // Whoever comes here holds the read lock above, also while it waits.
        let key = (data.clone(), app.to_owned());
        let snapshot = if shares {
            CHECKS
                .ask(&key, || check_browser_capsule_folder(key.clone()))
                .await?
        } else {
            CHECKS
                .alone(&key, || check_browser_capsule_folder(key.clone()))
                .await?
        };
        Ok(BrowserCapsuleAdmission {
            data_dir: data,
            snapshot,
            cutover,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, app, shares);
        anyhow::bail!(say!("cli.browser_capsule_verification_is_unavailable"))
    }
}

/// Only this fixed message can be shown on a refused Home page.
#[derive(Debug)]
pub(crate) struct HomePageRepair;

impl std::fmt::Display for HomePageRepair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.the_files_for_this_page_have_changed"))
    }
}

/// One whole check of an app's page files, from its first input to its last.
#[cfg(unix)]
async fn check_browser_capsule_folder(
    key: BrowserAdmissionKey,
) -> anyhow::Result<std::sync::Arc<BrowserAdmissionSnapshot>> {
    use std::sync::Arc;
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let (data, app) = key.clone();
        let shard = &BROWSER_ADMISSION_CACHE[browser_admission_shard(&key)];
        let cache = || {
            shard
                .lock()
                .map_err(|_| anyhow::anyhow!("browser admission cache unavailable"))
        };
        // Another app's check in the same shard does not wait for this one.
        let known = cache()?.get(&key).cloned();
        if let Some(snapshot) = known {
            if snapshot.inputs_match() {
                return Ok(snapshot);
            }
            cache()?.remove(&key);
        }
        let mut snapshot = BrowserAdmissionSnapshot {
            app: app.clone(),
            ..Default::default()
        };
        for input in [
            "config.toml",
            "sources.json",
            "installation",
            "components.json",
        ] {
            snapshot.capture_input(&data, input)?;
        }
        let sources = crate::sources::load_catalogue_sources(&data)?;
        if let Some(source) = installed_release_source_from(&data, sources)? {
            let binary = fs::canonicalize(&source.install_path)?;
            // None means a symlink or an unreadable input. The catalogue
            // cache treats that as a full read, not a failure.
            let release_key = catalogue_release_cache::inputs_key(&data, &binary, &source);
            if release_key.is_none() {
                snapshot.uncacheable = true;
            }
            let (release, components) =
                crate::installed_release::read_catalogue_release(&data, &binary, &source)?;
            let pins = launch_pins_from_release(&release, &components, &source.publisher_dids)?;
            let row = pins.resolve(&app, false)?;
            let record = pins.record(&row)?;
            let bundle_cid = record.bundle_cid.clone();
            let folder = data.join(
                row.info()
                    .install_path
                    .as_deref()
                    .context("missing install path")?,
            );
            snapshot.release = Some((folder, release_key));
            snapshot.closure(&data, &app, &pins)?;
            if let Err(error) = runtime.block_on(judge_installed_closure(&data, &data, &row, &pins))
            {
                if app == crate::api::gateway::HOME_CAPSULE_ID
                    && folder_record_cid_differs(&data, &row, &pins)
                    && crate::release_closure::kept_archive(&data, &row).is_some()
                {
                    return Err(error.context(HomePageRepair));
                }
                return Err(error);
            }
            snapshot.bundle_cid = Some(bundle_cid);
        } else if !source_home_dev_mode(&data) {
            return Err(missing_trusted_source_error());
        } else if let Some(dir) =
            crate::api::capsule_inventory::installed_active_capsule_dir(&data, &app)
        {
            // A source Home has no release records. An explicit pin is still
            // a store dependency, the same check Home uses before a launch.
            if crate::api::capsule_inventory::load_capsule_manifest(&dir, &app)
                .is_some_and(|manifest| manifest.has_pinned_requirements())
            {
                verify_acquired_capsule_closure(&data, &dir)?;
            }
        }
        if let Some(cid) = snapshot.bundle_cid.as_deref() {
            anyhow::ensure!(!cid.is_empty(), "signed browser capsule has no bundle cid");
        }
        if !snapshot.inputs_match() {
            return Err(snapshot.inputs_changed(&data));
        }
        let snapshot = Arc::new(snapshot);
        if snapshot.admits_cache_reuse() {
            let mut cache = cache()?;
            if cache.len() >= BROWSER_ADMISSION_PER_SHARD {
                cache.clear();
            }
            cache.insert(key, Arc::clone(&snapshot));
        }
        Ok(snapshot)
    })
    .await?
    .inspect_err(report_inputs_changed)
}

/// Open one installed capsule and judge its closure. Fetch is absent, so this
/// publishes nothing. Home owns revocations in `data_dir`. The capsule tree
/// and archive cache in `store` can belong to a stage or overlay.
#[cfg(unix)]
pub(crate) async fn judge_installed_closure(
    data_dir: &Path,
    store: &Path,
    row: &crate::capsule_record::AdmittedRow,
    pins: &crate::capsule_record::ReleasePins,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(test)]
    note_browser_closure_judgment(store);
    let folder = store.join(
        row.info()
            .install_path
            .as_deref()
            .context("signed capsule has no install path")?,
    );
    crate::bundle_admission::admit_capsule(
        data_dir,
        crate::bundle_admission::CapsuleSource::ReleaseFolder(&folder),
        crate::bundle_admission::AdmissionPolicy::Release { pins, row },
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
        store,
    )
    .await
    .map(|admitted| admitted.manifest)
    .map_err(anyhow::Error::new)
}

/// Pins are admitted from the installed release's signed capsule records.
#[cfg(unix)]
pub(crate) fn installed_release_pins(
    data: &Path,
) -> anyhow::Result<Option<std::sync::Arc<crate::capsule_record::ReleasePins>>> {
    Ok(
        admit_installed_components(data, FirstPartyCarrierContext::Setup)?
            .and_then(|release| release.admission.pins),
    )
}

#[cfg(unix)]
pub(crate) fn installed_stage_release_pins(
    data: &Path,
) -> anyhow::Result<Option<std::sync::Arc<crate::capsule_record::ReleasePins>>> {
    let Some(release) = admit_installed_components(data, FirstPartyCarrierContext::Setup)? else {
        return Ok(None);
    };
    Ok(Some(
        release
            .admission
            .pins
            .ok_or(crate::capsule_record::UpdateRequired)?,
    ))
}

/// Launch reads the controller's claimed generation while its restart journal
/// is pending. Acquisition and repair keep the ordinary installed reader above.
#[cfg(unix)]
pub(crate) fn installed_launch_release_pins(
    data: &Path,
) -> anyhow::Result<Option<std::sync::Arc<crate::capsule_record::ReleasePins>>> {
    let Some(source) = installed_release_source(data)? else {
        return Ok(None);
    };
    let binary = fs::canonicalize(&source.install_path)?;
    let (release, components) =
        crate::installed_release::read_signed_release(data, &binary, &source, false, true)?;
    launch_pins_from_release(&release, &components, &source.publisher_dids).map(Some)
}

#[cfg(unix)]
fn launch_pins_from_release(
    release: &[u8],
    components: &[u8],
    publishers: &[String],
) -> anyhow::Result<std::sync::Arc<crate::capsule_record::ReleasePins>> {
    let (_, admission) = crate::capsule_record::admit_release(
        release,
        publishers,
        components,
        crate::update::detect_release_platform(),
    )?;
    admission
        .pins
        .ok_or(crate::capsule_record::UpdateRequired.into())
}

#[cfg(unix)]
pub(crate) fn release_trust(
    data_dir: &Path,
) -> anyhow::Result<elastos_runtime::signature::SignatureVerifier> {
    let mut trust = elastos_runtime::signature::SignatureVerifier::new();
    let Some(source) = installed_release_source(data_dir)? else {
        return Ok(trust);
    };
    let binary = std::fs::canonicalize(&source.install_path)?;
    let (release, _) =
        crate::installed_release::read_signed_release(data_dir, &binary, &source, false, false)?;
    let release: serde_json::Value = serde_json::from_slice(&release)?;
    let Some(signer) = release["signer_did"].as_str() else {
        anyhow::bail!("installed release has no signer");
    };
    trust.add_trusted_key(crate::crypto::decode_did_key(signer)?)?;
    Ok(trust)
}

/// No release records apply only to a source Home: no release pins, the owner's
/// `dev_mode = true`, and no installed signed release. Always asked of the Home
/// (`store`), never of a staging folder. An unpinned name is then not a closure
/// member; an explicit CID is still a store pin. Every other Home refuses it.
#[cfg(unix)]
fn unsigned_source_home_records_absent(
    store: &Path,
    pins: Option<&crate::capsule_record::ReleasePins>,
) -> anyhow::Result<bool> {
    Ok(pins.is_none() && source_home_dev_mode(store) && installed_release_source(store)?.is_none())
}

/// The closure check both legacy registry unpacks use. A recorded release
/// checks direct capsule pins against the signed record's bundle CID and
/// refuses deeper capsule pins. A release without records still
/// refuses an explicit CID whose store slot is missing.
#[cfg(unix)]
pub(crate) fn verify_acquired_capsule_closure(
    data_dir: &Path,
    folder: &Path,
) -> anyhow::Result<()> {
    let pins = installed_release_pins(data_dir)?;
    let records_absent = unsigned_source_home_records_absent(data_dir, pins.as_deref())?;
    let trust = match pins.as_deref() {
        Some(pins) => pins.trust()?,
        None => release_trust(data_dir)?,
    };
    let release =
        crate::bundle_admission::RequirementRelease::from_pins(pins.as_deref(), records_absent);
    crate::bundle_admission::verify_bundle_closure(
        folder,
        &trust,
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
        Some(data_dir),
        release,
    )
    .map(|_| ())
    .map_err(|refusal| anyhow::anyhow!("{refusal}"))
}

/// The one closure check an install makes before it publishes a folder. The
/// legacy registry unpack uses it too. Home's `store` holds the pinned slots
/// and revocations. Fetched dependencies go to `data_dir`, which can be a
/// stage. The signed record admits the artifact's payload bytes. Its tree
/// metadata, manifest and dependencies share the caller's remaining budget.
#[cfg(unix)]
async fn verify_release_folder(
    data_dir: &Path,
    store: &Path,
    folder: &Path,
    budget: elastos_bundle_identity::Budget,
    trust: &elastos_runtime::signature::SignatureVerifier,
    release: crate::bundle_admission::RequirementRelease<'_>,
    fetch: Option<&crate::update::FetchFn>,
) -> anyhow::Result<()> {
    crate::bundle_admission::verify_release_artifact_closure_async(
        folder,
        trust,
        budget,
        store,
        release,
        fetch,
        Some(data_dir),
    )
    .await
    .map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
    Ok(())
}

#[cfg(unix)]
fn publish_checked_dir(
    data_dir: &Path,
    folder: &Path,
    dest: &Path,
    budget: elastos_bundle_identity::Budget,
) -> anyhow::Result<()> {
    let pins = match installed_release_pins(data_dir) {
        Ok(pins) => pins,
        Err(error) if error.is::<crate::capsule_record::UpdateRequired>() => {
            return refuse_pre_records_publication(data_dir, folder, budget);
        }
        Err(error) => return Err(error),
    };
    let trust = match pins.as_deref() {
        Some(pins) => pins.trust()?,
        None => release_trust(data_dir)?,
    };
    futures_lite::future::block_on(publish_release_dir(
        data_dir,
        data_dir,
        folder,
        dest,
        budget,
        (pins.as_deref(), trust),
        None,
    ))
}

/// Closure budgeting still runs for a pre-records Home. A walk that would
/// install is refused as an update, and nothing is copied.
#[cfg(unix)]
fn refuse_pre_records_publication(
    data_dir: &Path,
    folder: &Path,
    budget: elastos_bundle_identity::Budget,
) -> anyhow::Result<()> {
    let trust = release_trust(data_dir)?;
    let checked = futures_lite::future::block_on(verify_release_folder(
        data_dir,
        data_dir,
        folder,
        budget,
        &trust,
        crate::bundle_admission::RequirementRelease::RecordsAbsent,
        None,
    ));
    match checked {
        // Closure budgeting stays a budget refusal. Every other outcome of
        // publishing a pre-records Home is the update refusal, and nothing is copied.
        Err(error) if format!("{error:#}").contains("bundle_walk_over_budget") => Err(error),
        Err(_) | Ok(()) => Err(crate::capsule_record::UpdateRequired.into()),
    }
}

#[cfg(unix)]
async fn publish_release_dir(
    data_dir: &Path,
    store: &Path,
    folder: &Path,
    dest: &Path,
    budget: elastos_bundle_identity::Budget,
    authority: (
        Option<&crate::capsule_record::ReleasePins>,
        elastos_runtime::signature::SignatureVerifier,
    ),
    fetch: Option<&crate::update::FetchFn>,
) -> anyhow::Result<()> {
    let (pins, trust) = authority;
    let records_absent = unsigned_source_home_records_absent(store, pins)?;
    let pins = pins.filter(|pins| pins.member(data_dir, dest));
    match fs::symlink_metadata(folder.join("capsule.json")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::ensure!(pins.is_none(), "capsule.json is missing");
            atomic_copy_dir(folder, dest)?;
            if let Ok(record) = install_cid_record(dest) {
                let _ = fs::remove_file(record);
            }
            Ok(())
        }
        Err(error) => anyhow::bail!("capsule.json is unreadable: {error}"),
        Ok(_) => {
            let release =
                crate::bundle_admission::RequirementRelease::from_pins(pins, records_absent);
            verify_release_folder(data_dir, store, folder, budget, &trust, release, fetch).await?;
            atomic_copy_dir(folder, dest)
        }
    }
}

/// Extract one admitted archive and publish only after its closure passes.
#[cfg(unix)]
fn extract_from_tarball(
    data_dir: &Path,
    data: &[u8],
    dest: &Path,
    row: &crate::capsule_record::AdmittedRow,
) -> anyhow::Result<()> {
    futures_lite::future::block_on(extract_release_tarball(
        data_dir, data_dir, data, dest, row, None,
    ))
}

#[cfg(unix)]
async fn extract_release_tarball(
    data_dir: &Path,
    store: &Path,
    data: &[u8],
    dest: &Path,
    row: &crate::capsule_record::AdmittedRow,
    fetch: Option<&crate::update::FetchFn>,
) -> anyhow::Result<()> {
    // Source Homes fetch admitted artifacts by release path; a CID selects
    // transport identity, not the byte budget for a size-and-digest checked
    // archive. Keep the same hard cap as the Carrier whole-content fetch.
    anyhow::ensure!(
        data.len() <= elastos_common::MAX_WHOLE_CONTENT_BYTES
            && row
                .info()
                .size
                .is_none_or(|size| size <= elastos_common::MAX_WHOLE_CONTENT_BYTES as u64),
        "bundle_walk_over_budget: release artifact passes the archive bytes limit"
    );
    verify_release_bytes(row.name(), data, row.info())?;
    let host = row
        .pins
        .as_deref()
        .filter(|pins| !pins.member(data_dir, dest));
    if let Some(pins) = host {
        judge_host_destination(data_dir, dest, row, pins)?;
    }
    let (_temp, extracted) = crate::release_closure::unpack(data, row)?;
    // Inputs without a declared size and checksum keep the file-byte walk.
    let legacy =
        row.info().size.is_none() || row.info().checksum.as_deref().is_none_or(str::is_empty);
    if extracted.is_dir() {
        if host.is_some() {
            // The signed host row owns this archive and destination. Its
            // capsule.json is upstream payload, rather than a capsule closure.
            // The engine stays beside the installed one until its receipt is
            // written, so a cut still leaves a usable engine.
            if row.name() == "llama-server" && row.info().binary_path.is_some() {
                return stage_local_model_engine(&extracted, dest);
            }
            return atomic_copy_dir(&extracted, dest);
        }
        // Receipts land in the staged tree before the swap, so the installed
        // folder and the signed bundle CID appear together. The archive cache
        // is written after the swap: a crash there is a missing archive, which
        // repair replaces.
        if let Some(pins) = row
            .pins
            .as_deref()
            .filter(|pins| pins.member(data_dir, dest))
        {
            write_recorded_receipts(row, &extracted, Some(pins))?;
            // The staged folder is refused before any swap into `dest` and
            // before the caller records an install CID.
            crate::bundle_admission::staged_folder_matches_record(pins, &extracted, row)
                .map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
        }
        if legacy && extracted.join("capsule.json").try_exists()? {
            let (legacy_pins, records_absent) = if row.pins.is_none() && fetch.is_none() {
                match installed_release_pins(data_dir) {
                    Ok(pins) => {
                        let records_absent =
                            unsigned_source_home_records_absent(store, pins.as_deref())?;
                        (pins, records_absent)
                    }
                    Err(error) if error.is::<crate::capsule_record::UpdateRequired>() => {
                        // Same refusal as publish_checked_dir: budget stays a
                        // budget error, and nothing is copied.
                        return refuse_pre_records_publication(
                            data_dir,
                            &extracted,
                            crate::bundle_admission::BUNDLE_WALK_BUDGET,
                        );
                    }
                    Err(error) => return Err(error),
                }
            } else {
                let pins = row.pins.clone();
                let records_absent = unsigned_source_home_records_absent(store, pins.as_deref())?;
                (pins, records_absent)
            };
            let pins = legacy_pins
                .as_deref()
                .filter(|pins| pins.member(data_dir, dest));
            let trust = match pins {
                Some(pins) => pins.trust()?,
                None => match row.release_trust()? {
                    Some(trust) => trust,
                    None => release_trust(store)?,
                },
            };
            // The root walk's report reduces the same budget used by every
            // dependency. Publication follows only the complete closure check.
            crate::bundle_admission::verify_bundle_closure_async(
                &extracted,
                &trust,
                crate::bundle_admission::BUNDLE_WALK_BUDGET,
                Some(store),
                crate::bundle_admission::RequirementRelease::from_pins(pins, records_absent),
                fetch,
                Some(data_dir),
            )
            .await
            .map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
            if row.name() == "llama-server" && row.info().binary_path.is_some() {
                stage_local_model_engine(&extracted, dest)?;
            } else {
                atomic_copy_dir(&extracted, dest)?;
            }
        } else if row.name() == "llama-server" && row.info().binary_path.is_some() {
            stage_local_model_engine(&extracted, dest)?;
        } else if row.pins.is_none() && fetch.is_none() {
            publish_checked_dir(
                data_dir,
                &extracted,
                dest,
                crate::bundle_admission::BUNDLE_WALK_BUDGET,
            )?;
        } else {
            let trust = match row.release_trust()? {
                Some(trust) => trust,
                None => release_trust(store)?,
            };
            publish_release_dir(
                data_dir,
                store,
                &extracted,
                dest,
                crate::bundle_admission::BUNDLE_WALK_BUDGET,
                (row.pins.as_deref(), trust),
                fetch,
            )
            .await?;
        }
        // A crash before archive custody completes leaves launch closed;
        // repair re-admits the archive and the whole closure.
        if row
            .pins
            .as_ref()
            .is_some_and(|pins| pins.member(data_dir, dest))
        {
            atomic_write_file(&crate::release_closure::archive_path(data_dir, row)?, data)?;
        }
        return Ok(());
    }
    anyhow::ensure!(extracted.is_file(), "extract_path not found in tarball");
    atomic_copy_file(&extracted, dest)
}

fn ensure_bundle_executable_link(
    data_dir: &Path,
    name: &str,
    platform_info: &PlatformInfo,
) -> anyhow::Result<()> {
    let Some(binary_path) = platform_info.binary_path.as_deref() else {
        return Ok(());
    };
    let install_path = platform_info.install_path.as_deref().ok_or_else(|| {
        anyhow::anyhow!("component '{name}' bundle executable requires install_path")
    })?;
    let install_path = Path::new(install_path);
    let binary_path = Path::new(binary_path);
    for (label, path) in [("install_path", install_path), ("binary_path", binary_path)] {
        if path.is_absolute()
            || path.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            anyhow::bail!("component '{name}' bundle {label} must be a relative safe path");
        }
    }

    let target = data_dir.join(install_path).join(binary_path);
    let mut checked = target.clone();
    if fs::symlink_metadata(&checked).is_err() {
        #[cfg(unix)]
        if name == "llama-server" {
            let dest = data_dir.join(install_path);
            if let (Some(parent), Some(leaf)) = (dest.parent(), dest.file_name()) {
                let staged = replacement_scratch(parent, leaf).join(binary_path);
                if staged.is_file() {
                    checked = staged;
                }
            }
        }
    }
    let metadata = fs::symlink_metadata(&checked).map_err(|err| {
        anyhow::anyhow!(
            "component '{name}' bundle executable is unavailable at {}: {err}",
            target.display()
        )
    })?;
    if !metadata.file_type().is_file() {
        anyhow::bail!("component '{name}' bundle executable must be a regular file");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let bin_dir = data_dir.join("bin");
        fs::create_dir_all(&bin_dir)?;
        let link = bin_dir.join(name);
        if let Ok(existing) = fs::symlink_metadata(&link) {
            if !existing.file_type().is_symlink() {
                anyhow::bail!(
                    "component '{name}' cannot replace the existing non-link executable at {}",
                    link.display()
                );
            }
        }
        let temporary = bin_dir.join(format!(".{name}.link-{}", std::process::id()));
        let _ = fs::remove_file(&temporary);
        symlink(&target, &temporary)?;
        if let Err(err) = fs::rename(&temporary, &link) {
            let _ = fs::remove_file(&temporary);
            return Err(err.into());
        }
        Ok(())
    }

    #[cfg(not(unix))]
    anyhow::bail!("component '{name}' bundle executable links are unsupported on this platform")
}

/// A scratch name beside `dest`, so the final rename stays on one filesystem.
#[cfg(unix)]
fn sibling_scratch(dest: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
    let parent = dest.parent().ok_or_else(|| {
        anyhow::anyhow!(
            say!("cli.destination_has_no_parent_dest"),
            dest = dest.display()
        )
    })?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("elastos"),
        std::process::id()
    ));
    Ok((parent.to_path_buf(), tmp))
}

#[cfg(unix)]
pub(crate) fn sync_path(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()?;
    #[cfg(test)]
    SYNCED.with_borrow_mut(|synced| synced.push(path.to_path_buf()));
    Ok(())
}

#[cfg(all(test, unix))]
thread_local! {
    static SYNCED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The paths that this test thread brought to the disk since it last asked. No test
/// can cut the power, but a file under its first name was there before the rename.
#[cfg(all(test, unix))]
pub(crate) fn synced() -> Vec<PathBuf> {
    SYNCED.take()
}

/// Flushes a staged tree, files before their directories, before it is published.
#[cfg(unix)]
pub(crate) fn sync_tree(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            sync_tree(&entry?.path())?;
        }
        sync_path(path)
    } else if metadata.is_file() {
        sync_path(path)
    } else {
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn atomic_write_file(dest: &Path, data: &[u8]) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    // One scratch name per call, removed on every failure, so a failed save
    // never leaves a file that makes the next create_new fail with EEXIST.
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (parent, base) = sibling_scratch(dest)?;
    let mut name = base.into_os_string();
    name.push(format!("-{}", SEQ.fetch_add(1, Ordering::Relaxed)));
    let tmp = PathBuf::from(name);
    let written = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dest)?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    sync_path(&parent)?;
    Ok(())
}

#[cfg(all(test, unix))]
mod atomic_write_file_tests {
    use super::atomic_write_file;
    use std::fs;

    #[test]
    fn a_failed_write_leaves_no_scratch_and_the_retry_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("manifest.json");
        // A non-empty directory at the destination makes the rename fail.
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep"), b"x").unwrap();
        assert!(atomic_write_file(&dest, b"first").is_err());
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "scratch left behind: {leftovers:?}");
        fs::remove_dir_all(&dest).unwrap();
        atomic_write_file(&dest, b"second").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"second");
    }
}

#[cfg(windows)]
fn atomic_write_file(_dest: &Path, _data: &[u8]) -> anyhow::Result<()> {
    Err(windows_unsupported(
        "setup file publication without owner-only staging",
    ))
}

#[cfg(unix)]
fn atomic_copy_file(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let (parent, tmp) = sibling_scratch(dest)?;
    fs::copy(src, &tmp)?;
    sync_path(&tmp)?;
    fs::rename(&tmp, dest)?;
    sync_path(&parent)?;
    Ok(())
}

#[cfg(windows)]
fn atomic_copy_file(_src: &Path, _dest: &Path) -> anyhow::Result<()> {
    Err(windows_unsupported(
        "setup file copy without owner-only staging",
    ))
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::{save_trusted_sources, TrustedSource, TrustedSourcesConfig};
    use elastos_common::{CapsuleManifest, CapsuleRole};
    use elastos_compute::providers::ComponentProvider;
    use elastos_storage::providers::LocalFSProvider;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn atomic_metadata_publication_is_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("components.json");
        atomic_write_file(&path, b"{}").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    fn replacement_manifest(targets: &[(&str, &str)]) -> ComponentsManifest {
        let external: serde_json::Map<_, _> = targets
            .iter()
            .map(|(name, path)| {
                (
                    name.to_string(),
                    serde_json::json!({"install_path":path, "platforms":{"*":{}}}),
                )
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "external":external, "capsules":{}, "profiles":{}
        }))
        .unwrap()
    }

    #[test]
    fn replacement_leftovers_remove_only_owned_real_directories() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("owner-files");
        fs::create_dir_all(data.join("tools")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), b"owner data").unwrap();
        let manifest = replacement_manifest(&[
            ("staged", "tools/staged"),
            ("linked", "tools/linked"),
            ("file", "tools/file"),
        ]);
        let staged = data.join("tools/.staged.elastos-replace");
        let linked = data.join("tools/.linked.elastos-replace");
        let file = data.join("tools/.file.elastos-replace");
        fs::create_dir_all(staged.join("partial")).unwrap();
        std::os::unix::fs::symlink(&outside, &linked).unwrap();
        fs::write(&file, b"not a staged tree").unwrap();

        remove_replacement_leftovers(&data, &manifest, &detect_platform()).unwrap();

        assert!(!staged.exists());
        assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"owner data");
        assert_eq!(fs::read(&file).unwrap(), b"not a staged tree");

        // A tree another account owns stays where it is.
        fs::create_dir_all(staged.join("partial")).unwrap();
        let foreign = unsafe { libc::geteuid() }.wrapping_add(1);
        assert!(!remove_replacement_leftover(&staged, foreign).unwrap());
        assert!(staged.join("partial").is_dir());
        // Staging refuses a replacement name it cannot reclaim.
        let source = root.path().join("source");
        fs::create_dir_all(&source).unwrap();
        assert!(atomic_copy_dir(&source, &data.join("tools/linked")).is_err());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"owner data");
    }

    /// Home seals the local AI engine: no folder of it has write permission.
    #[test]
    fn a_sealed_engine_is_replaced_and_what_is_left_of_one_is_removed() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("owner-files");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), b"owner data").unwrap();
        let sealed = |folder: &Path| {
            fs::create_dir_all(folder.join("lib")).unwrap();
            fs::write(folder.join("lib/ggml"), b"old").unwrap();
            std::os::unix::fs::symlink(&outside, folder.join("lib/link")).unwrap();
            for path in [folder.join("lib/ggml"), folder.join("lib"), folder.into()] {
                fs::set_permissions(path, fs::Permissions::from_mode(0o500)).unwrap();
            }
        };
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o500)).unwrap();
        let engine = data.join("libexec/llama.cpp/b1/host");
        sealed(&engine);
        let next = root.path().join("next");
        fs::create_dir_all(&next).unwrap();
        fs::write(next.join("llama-server"), b"new").unwrap();

        atomic_copy_dir(&next, &engine).unwrap();
        assert_eq!(fs::read(engine.join("llama-server")).unwrap(), b"new");
        assert!(!engine.join("lib").exists());

        // An earlier release can leave the replaced engine behind. A start removes it.
        let left = engine.with_file_name(".host.elastos-replace");
        assert!(!left.exists());
        sealed(&left);
        let manifest = replacement_manifest(&[("llama-server", "libexec/llama.cpp/b1/host")]);
        remove_replacement_leftovers(&data, &manifest, &detect_platform()).unwrap();
        assert!(!left.exists());

        let stage = SupportStage::new(&data).unwrap();
        let staged = stage.path().to_path_buf();
        sealed(&staged.join("libexec/llama.cpp/b1/host"));
        drop(stage);
        assert!(!staged.exists());

        // Links in these folders were removed, and never followed.
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"owner data");
        let mode = fs::metadata(&outside).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o500);
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// An update of 2.0.2 that stopped at the engine left its folder, with the sealed
    /// engine in it. A folder that somebody else put there stays.
    #[test]
    fn what_a_stopped_update_left_goes_and_nothing_else() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let folder = |name: &str, holds: &[&str]| {
            let folder = data.join(name);
            fs::create_dir_all(&folder).unwrap();
            for part in holds {
                fs::create_dir_all(folder.join(part)).unwrap();
                fs::write(folder.join(part).join("file"), b"part").unwrap();
            }
            folder
        };
        let engine = "libexec/llama.cpp/b1/host";
        let old = folder(".tmpXN3Yla", &["bin", "capsules", engine]);
        for sealed in [old.join(engine).join("file"), old.join(engine)] {
            fs::set_permissions(sealed, fs::Permissions::from_mode(0o500)).unwrap();
        }
        let own = folder(".tmp-update-abc", &[engine]);
        let stay = [
            folder(".tmpAb12Cd", &["bin", "Documents"]),
            folder(".tmpempty1", &[]),
            folder(".tmp-notes", &["bin"]),
            folder(".tmpAb12Cde", &["bin"]),
            folder(".tmpbackup", &["scripts"]),
            folder("capsules", &["home"]),
        ];
        fs::write(data.join(".tmpbackup/scripts/mine"), b"personal").unwrap();
        let outside = root.path().join("outside/bin");
        fs::create_dir_all(&outside).unwrap();
        let link = data.join(".tmpLinked");
        std::os::unix::fs::symlink(outside.parent().unwrap(), &link).unwrap();

        remove_cut_update(&data, &root.path().join("programs/elastos"));

        assert!(!old.exists() && !own.exists());
        for folder in stay.iter().chain([&outside, &link]) {
            assert!(folder.exists(), "{}", folder.display());
        }
    }

    #[test]
    fn replacement_suffix_is_reserved_for_scratch() {
        for collides in [
            "tools/.bundle.elastos-replace",
            "tools/.bundle.elastos-replace/bar",
            "tools/.elastos.removing.bundle",
            "tools/.elastos.removing.bundle/bar",
        ] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            let manifest =
                replacement_manifest(&[("bundle", "tools/bundle"), ("collides", collides)]);
            let installed = data.join(collides).join("installed");
            fs::create_dir_all(&installed).unwrap();

            let error =
                remove_replacement_leftovers(data, &manifest, &detect_platform()).unwrap_err();
            assert!(
                error.to_string().contains("reserved"),
                "{collides}: {error:#}"
            );
            assert!(installed.is_dir(), "{collides}");
            assert!(
                admit_release_components(&manifest, &detect_platform())
                    .unwrap_err()
                    .to_string()
                    .contains("reserved"),
                "{collides}"
            );
        }
    }

    // tokio Mutex so the async prerequisite test can hold the guard across
    // its await without blocking the runtime; sync tests use blocking_lock.
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn pending_count_leaves_out_the_components_the_loop_skips() {
        let temp = tempfile::tempdir().unwrap();
        let present = temp.path().join("vmlinux");
        fs::write(&present, b"kernel").unwrap();
        let component = |install_path: Option<&str>, info: serde_json::Value| {
            let mut value = serde_json::json!({ "platforms": { "p": info } });
            if let Some(path) = install_path {
                value["install_path"] = serde_json::json!(path);
            }
            serde_json::from_value::<Component>(value).unwrap()
        };
        let skipped = |component: &Component, binary: InstallState| {
            skipped_before_install(component, resolve_platform_info(component, "p"), &binary)
        };
        let download = component(Some("bin/a"), serde_json::json!({ "release_path": "a" }));
        assert!(!skipped(&download, InstallState::Missing));
        assert!(skipped(
            &component(None, serde_json::json!({ "release_path": "a" })),
            InstallState::Missing
        ));
        // A download without a release path is not skipped: the loop reaches
        // `download_component`, which stops setup with a clear error.
        assert!(!skipped(
            &component(Some("bin/a"), serde_json::json!({})),
            InstallState::Missing
        ));
        assert!(skipped(
            &component(
                Some("bin/a"),
                serde_json::json!({ "release_path": "a", "strategy": "source-build" })
            ),
            InstallState::Missing
        ));
        let local = |source: &Path| {
            component(
                Some("vmlinux"),
                serde_json::json!({ "strategy": "local-copy", "source": source.display().to_string() }),
            )
        };
        assert!(!skipped(&local(&present), InstallState::Missing));
        assert!(skipped(
            &local(&temp.path().join("missing")),
            InstallState::Missing
        ));
        assert!(skipped_before_install(
            &download,
            None,
            &InstallState::Missing
        ));
        // An installed binary still reaches the capsule metadata step.
        assert!(!skipped(
            &component(Some("bin/a"), serde_json::json!({})),
            InstallState::Installed
        ));
    }

    #[test]
    fn components_summary_names_every_download_including_browser() {
        let mb = 1_000_000;
        assert_eq!(
            components_summary(30, 30, 110 * mb, 1040 * mb),
            "Components: 30 selected, 30 to install (1.15 GB to download: 110.0 MB for Home, 1.04 GB for Browser)"
        );
        assert_eq!(
            components_summary(30, 30, 110 * mb, 0),
            "Components: 30 selected, 30 to install (110.0 MB)"
        );
        assert_eq!(
            components_summary(30, 0, 0, 900 * mb),
            "Components: 30 selected, 0 to install (900.0 MB for Browser)"
        );
        assert_eq!(
            components_summary(30, 0, 0, 0),
            "Components: 30 selected, 0 to install"
        );
    }

    #[test]
    fn unsupported_model_host_skips_engine_without_aborting_setup() {
        let selected = || vec!["kubo".to_string(), "llama-server".to_string()];
        let mut components = selected();
        skip_unsupported_local_engine(&mut components, || {
            require_arm64_model_cpu_features(ARM64_MODEL_HWCAP & !(1 << 20))
        })
        .unwrap();
        assert_eq!(components, vec!["kubo".to_string()]);

        let mut components = selected();
        skip_unsupported_local_engine(&mut components, || Ok(())).unwrap();
        assert_eq!(components, selected());

        // Other host failures still stop setup.
        let mut components = selected();
        assert!(skip_unsupported_local_engine(&mut components, || {
            Err(anyhow::anyhow!("hwcap unreadable"))
        })
        .is_err());
    }

    #[test]
    fn arm64_model_profile_requires_dot_product_and_both_fp16_features() {
        assert!(arm64_model_cpu_features_available(ARM64_MODEL_HWCAP));
        assert!(require_arm64_model_cpu_features(ARM64_MODEL_HWCAP).is_ok());
        assert!(arm64_model_cpu_features_available(
            ARM64_MODEL_HWCAP | (1 << 0)
        ));
        for bit in [1 << 9, 1 << 10, 1 << 20] {
            assert!(!arm64_model_cpu_features_available(
                ARM64_MODEL_HWCAP & !bit
            ));
            let error = require_arm64_model_cpu_features(ARM64_MODEL_HWCAP & !bit).unwrap_err();
            assert_eq!(
                error.downcast_ref::<LocalModelExecutionUnavailable>(),
                Some(&LocalModelExecutionUnavailable::UnsupportedHost)
            );
        }
    }

    #[test]
    fn arm64_model_bundle_rejects_wrong_elf_machine_and_format() {
        let mut header = [0_u8; 20];
        header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        header[16..18].copy_from_slice(&2_u16.to_le_bytes());
        header[18..20].copy_from_slice(&183_u16.to_le_bytes());
        assert!(arm64_model_elf_compatible(&header));
        header[18..20].copy_from_slice(&62_u16.to_le_bytes());
        assert!(!arm64_model_elf_compatible(&header));
        header[18..20].copy_from_slice(&183_u16.to_le_bytes());
        header[4] = 1;
        assert!(!arm64_model_elf_compatible(&header));
    }

    #[cfg(unix)]
    #[test]
    fn home_cli_renderer_archive_extraction_preserves_native_bytes_and_executability() {
        use std::os::unix::fs::PermissionsExt;

        // Native bytes from this test executable, bounded: the whole debug test
        // binary grows with the suite, and on Linux (line tables inside the ELF)
        // its archive passed the 200 MiB whole-content cap that every release
        // archive must meet. The first 8 MiB keep the native header and layout.
        let mut native = fs::read(std::env::current_exe().unwrap()).unwrap();
        native.truncate(8 * 1024 * 1024);
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(native.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, "home-cli/bin/home-cli", native.as_slice())
            .unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "release_path": format!("home-cli-{}.tar.gz", detect_platform()),
            "install_path": "capsules/home-cli",
            "extract_path": "home-cli",
            "checksum": format!("sha256:{}", hex::encode(sha2::Sha256::digest(&bytes)))
        }))
        .unwrap();
        verify_checksum("home-cli", &bytes, &info).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("capsules/home-cli");
        extract_from_tarball(
            temp.path(),
            &bytes,
            &installed,
            &crate::capsule_record::AdmittedRow::for_test("fixture", &info),
        )
        .unwrap();
        let renderer = installed.join("bin/home-cli");
        assert_eq!(fs::read(&renderer).unwrap(), native);
        assert_ne!(
            fs::metadata(&renderer).unwrap().permissions().mode() & 0o100,
            0
        );
        assert!(!temp.path().join("bin/home-cli").exists());
        let mut corrupt = bytes;
        corrupt[0] ^= 1;
        assert!(verify_checksum("home-cli", &corrupt, &info).is_err());
    }

    #[test]
    fn component_writes_keep_the_shared_free_space_reserve_at_the_boundary() {
        let reserve = u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES);
        let fits = |bytes: &[u8], temp, dest_available| {
            component_space_fits(bytes, temp, (1, dest_available)).is_ok()
        };
        // A plain component writes its own bytes to the destination volume.
        let plain = vec![7u8; 1000];
        assert!(fits(&plain, None, 1000 + reserve));
        assert!(!fits(&plain, None, 1000 + reserve - 1));

        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        for (path, size) in [("tool/bin/tool", 3000_usize), ("tool/share/data", 5000)] {
            let mut header = tar::Header::new_gnu();
            header.set_size(size as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(&mut header, path, vec![1u8; size].as_slice())
                .unwrap();
        }
        let tarball = archive.into_inner().unwrap().finish().unwrap();
        let unpacked = 8000;
        let staged = tarball.len() as u128 + unpacked;
        // Separate volumes: the archive and its unpacked tree on temp, the tree on dest.
        let temp_fits = Some((2, staged + reserve));
        assert!(fits(&tarball, temp_fits, unpacked + reserve));
        assert!(!fits(&tarball, temp_fits, unpacked + reserve - 1));
        assert!(!fits(
            &tarball,
            Some((2, staged + reserve - 1)),
            unpacked + reserve
        ));
        // One volume holds the staged archive, its unpacked tree and the copy.
        let shared = staged + unpacked + reserve;
        assert!(fits(&tarball, Some((1, 0)), shared));
        assert!(!fits(&tarball, Some((1, 0)), shared - 1));
    }

    #[cfg(unix)]
    #[test]
    fn extract_from_tarball_preserves_relative_symlinks() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("llama-b10516");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.0.dylib"), b"dylib\n").unwrap();
        symlink("lib.0.dylib", src.join("lib.dylib")).unwrap();
        let archive = temp.path().join("bundle.tar.gz");
        let status = Command::new("tar")
            .args([
                "czf",
                archive.to_str().unwrap(),
                "-C",
                temp.path().to_str().unwrap(),
                "llama-b10516",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = fs::read(&archive).unwrap();
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "release_path": "llama-b10516.tar.gz",
            "install_path": "libexec/llama.cpp/b10516/darwin-arm64",
            "extract_path": "llama-b10516",
            "checksum": format!("sha256:{}", hex::encode(sha2::Sha256::digest(&bytes)))
        }))
        .unwrap();
        let dest = temp.path().join("libexec/llama.cpp/b10516/darwin-arm64");
        extract_from_tarball(
            temp.path(),
            &bytes,
            &dest,
            &crate::capsule_record::AdmittedRow::for_test("fixture", &info),
        )
        .unwrap();
        let link = dest.join("lib.dylib");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "installer must keep the signed dylib symlink"
        );
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("lib.0.dylib"));
        assert_eq!(fs::read(dest.join("lib.0.dylib")).unwrap(), b"dylib\n");
    }

    #[test]
    fn test_detect_platform() {
        let p = detect_platform();
        assert!(
            p.contains("linux") || p.contains("darwin") || p.contains("unknown"),
            "Platform should contain os: {}",
            p
        );
        assert!(
            p.contains("amd64") || p.contains("arm64") || p.contains("unknown"),
            "Platform should contain arch: {}",
            p
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_non_media_selection_has_no_media_prerequisite_effect() {
        let temp = tempfile::tempdir().unwrap();
        let manifest: ComponentsManifest =
            serde_json::from_value(serde_json::json!({"external": {}, "profiles": {}})).unwrap();
        prepare_selected_component_prerequisites(
            temp.path(),
            &manifest,
            &detect_platform(),
            &["shell".to_string()],
            None,
            &crate::capsule_record::Admission::unsigned_home(temp.path(), &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap();
        assert!(!temp
            .path()
            .join("protected-content/media-provider/config.json")
            .exists());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn test_missing_managed_media_tools_fail_before_first_component_install_effect() {
        const CHILD: &str = "ELASTOS_TEST_MISSING_MEDIA_TOOLS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // This fixture needs an empty PATH. Keep that environment in its
            // own process so parallel tests can still launch their tools.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "setup::tests::test_missing_managed_media_tools_fail_before_first_component_install_effect",
                    "--format=pretty",
                ])
                .env(CHILD, "1")
                .env("PATH", "")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "isolated media-tools fixture failed: {}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert!(
                stdout.contains("running 1 test\n")
                    && stdout.contains("test setup::tests::test_missing_managed_media_tools_fail_before_first_component_install_effect ... ok")
                    && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;"),
                "isolated media-tools fixture must run exactly the expected test:\n{stdout}"
            );
            return;
        }
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let xdg_data_home = temp.path().join("xdg-data");
        let manifest_path = temp.path().join("components.json");
        let source = temp.path().join("effect-source");
        fs::write(&source, b"install-effect").unwrap();
        let platform = detect_platform();
        fs::write(
            &manifest_path,
            serde_json::to_vec(&serde_json::json!({
                "external": {
                    "effect": {
                        "install_path": "bin/effect",
                        "platforms": {
                            platform.clone(): {
                                "strategy": "local-copy",
                                "source": source,
                                "install_path": "bin/effect"
                            }
                        }
                    },
                    "media-provider": {
                        "install_path": "bin/media-provider",
                        "platforms": {}
                    }
                },
                "profiles": {
                    "media-preflight": {
                        "components": ["effect", "media-provider"]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        // The explicit data directory keeps installation writes in this fixture.
        let data_dir = xdg_data_home.join("elastos");
        let original_manifest = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);

        let result = run_with_data_dir(
            data_dir.clone(),
            Some("media-preflight".to_string()),
            vec![],
            vec![],
            false,
            false,
            None,
        )
        .await;

        match original_manifest {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }

        // The manifest omits media-tools, so prerequisite admission fails before
        // tool discovery.
        assert_eq!(
            result.unwrap_err().to_string(),
            "Home media-tools component is missing; run the installer again"
        );
        assert!(!data_dir.join("bin/effect").exists());
    }

    /// A release list names a selected component's install path outside the
    /// support folders. Setup refuses it by name before its first write: the
    /// component listed before it is not installed and nothing lands outside.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn setup_refuses_an_install_path_outside_the_support_folders_before_it_writes() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let absolute = root.join("absolute-escape");
        let data_dir = root.join("data");
        let manifest_path = root.join("components.json");
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        for install_path in ["../escape", absolute.to_str().unwrap()] {
            let row = |path: &str| {
                serde_json::json!({"install_path": path, "platforms": {platform.clone(): {
                    "strategy": "local-copy", "source": source, "install_path": path
                }}})
            };
            fs::write(
                &manifest_path,
                serde_json::to_vec(&serde_json::json!({
                    "external": {"first": row("bin/first"), "tool": row(install_path)},
                    "profiles": {"escape": {"components": ["first", "tool"]}}
                }))
                .unwrap(),
            )
            .unwrap();
            let result = run_with_data_dir(
                data_dir.clone(),
                Some("escape".to_string()),
                vec![],
                vec![],
                false,
                false,
                None,
            )
            .await;
            let error = result.expect_err("setup wrote outside the support folders");
            let text = format!("{error:#}");
            assert!(
                text.contains(&format!("tool install path {install_path} is refused"))
                    && text.contains("unsafe release support path"),
                "{text}"
            );
            assert!(
                !data_dir.join("bin").exists(),
                "setup wrote before refusing"
            );
            assert!(!root.join("escape").exists(), "{install_path}");
            assert!(!absolute.exists(), "{install_path}");
        }
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
    }

    /// A release list names a whole support folder or the model catalogue as a
    /// component's install path. Setup refuses it by name before its first
    /// write: the catalogue, the capsules folder and the binaries are kept, and
    /// the component listed before it is not installed.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn setup_refuses_a_support_folder_or_the_catalogue_as_an_install_path() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("capsules")).unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("model-catalog.json"), b"catalog").unwrap();
        fs::write(data_dir.join("capsules/install-cids.json"), b"{}").unwrap();
        fs::write(data_dir.join("bin/kept"), b"kept").unwrap();
        // Setup's writer lock is the one file it takes before its checks.
        let kept = || {
            tree_snapshot(&data_dir)
                .into_iter()
                .filter(|entry| !entry.starts_with(".elastos.install.lock"))
                .collect::<Vec<_>>()
        };
        let manifest_path = root.join("components.json");
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        for install_path in ["model-catalog.json", "capsules", "bin"] {
            let row = |path: &str| {
                serde_json::json!({"install_path": path, "platforms": {platform.clone(): {
                    "strategy": "local-copy", "source": source, "install_path": path
                }}})
            };
            fs::write(
                &manifest_path,
                serde_json::to_vec(&serde_json::json!({
                    "external": {"first": row("bin/first"), "tool": row(install_path)},
                    "profiles": {"folder": {"components": ["first", "tool"]}}
                }))
                .unwrap(),
            )
            .unwrap();
            let before = kept();
            let result = run_with_data_dir(
                data_dir.clone(),
                Some("folder".to_string()),
                vec![],
                vec![],
                false,
                false,
                None,
            )
            .await;
            let error = result.expect_err("setup replaced a whole support folder or the catalogue");
            let text = format!("{error:#}");
            assert!(
                text.contains(&format!("tool install path {install_path} is refused"))
                    && text.contains("unsafe release support path"),
                "{text}"
            );
            assert_eq!(kept(), before, "{install_path}");
        }
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
    }

    /// The Runtime binary lives at `bin/elastos` on a source or live Home. A
    /// release names a component `elastos`, or installs one at `bin/elastos`
    /// in any case. Setup refuses it by name before its first write: the
    /// running Runtime binary is not replaced.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn setup_never_replaces_the_runtime_binary() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("bin/elastos"), b"runtime").unwrap();
        let kept = || {
            tree_snapshot(&data_dir)
                .into_iter()
                .filter(|entry| !entry.starts_with(".elastos.install.lock"))
                .collect::<Vec<_>>()
        };
        let manifest_path = root.join("components.json");
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        for (name, install_path, refused) in [
            (
                "elastos",
                "bin/tool",
                r#"release name "elastos" is refused"#,
            ),
            (
                "tool",
                "bin/elastos",
                "tool install path bin/elastos is refused",
            ),
            (
                "tool",
                "bin/ELASTOS",
                "tool install path bin/ELASTOS is refused",
            ),
        ] {
            let row = serde_json::json!({"install_path": install_path, "platforms": {
                platform.clone(): {"strategy": "local-copy", "source": source,
                    "install_path": install_path, "binary_path": "tool"}}});
            let release = serde_json::json!({"external": {name: row},
                "profiles": {"folder": {"components": [name]}}});
            fs::write(&manifest_path, serde_json::to_vec(&release).unwrap()).unwrap();
            let before = kept();
            let error = run_with_data_dir(
                data_dir.clone(),
                Some("folder".to_string()),
                vec![],
                vec![],
                false,
                false,
                None,
            )
            .await
            .expect_err("setup replaced the Runtime binary");
            assert!(format!("{error:#}").contains(refused), "{error:#}");
            assert_eq!(kept(), before, "{name} {install_path}");
            assert_eq!(fs::read(data_dir.join("bin/elastos")).unwrap(), b"runtime");
        }
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
    }

    /// A profile names a component the release does not list under
    /// `external`: an absent name, a capsule-only key, or a name the Runtime
    /// owns. Setup refuses the profile by that name, with no panic, and
    /// writes nothing.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_profile_naming_an_unlisted_component_is_refused_by_name() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        let kept = || {
            tree_snapshot(&root)
                .into_iter()
                .filter(|entry| !entry.contains(".elastos.install.lock"))
                .collect::<Vec<_>>()
        };
        let manifest_path = root.join("components.json");
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        for name in [
            "missing",
            "registry-only",
            ".elastos.install.lock",
            "by-cid",
        ] {
            let row = serde_json::json!({"install_path": "bin/x", "platforms": {platform.clone(): {
                "strategy": "local-copy", "source": source, "install_path": "bin/x",
                "binary_path": "x"
            }}});
            let release = serde_json::json!({"external": {"x": row},
                "capsules": {"registry-only": {"cid": "c", "sha256": "a"}},
                "profiles": {"folder": {"components": ["x", name]}}});
            fs::write(&manifest_path, serde_json::to_vec(&release).unwrap()).unwrap();
            let before = kept();
            let error = run_with_data_dir(
                data_dir.clone(),
                Some("folder".to_string()),
                vec![],
                vec![],
                false,
                false,
                None,
            )
            .await
            .expect_err("setup admitted a profile naming an unlisted component");
            let refused = format!("profile folder names component {name:?}");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(kept(), before, "{name}");
        }
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
    }

    /// A release name is one plain path part. A component or capsule key
    /// such as `../../x` or `a/b` is refused by name wherever a release list
    /// is parsed: setup (which links `bin/<name>`) and a Home launch (which
    /// reads the capsule registry the supervisor joins under `capsules/`)
    /// write nothing.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_release_name_that_is_not_one_path_part_is_refused_by_name() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::create_dir_all(data_dir.join("capsules/kept")).unwrap();
        fs::write(data_dir.join("capsules/kept/capsule.json"), b"{}").unwrap();
        let kept = || {
            tree_snapshot(&root)
                .into_iter()
                .filter(|entry| !entry.contains(".elastos.install.lock"))
                .collect::<Vec<_>>()
        };
        let manifest_path = root.join("components.json");
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        for name in ["../../x", "a/b"] {
            let refused = format!("release name {name:?} is refused");
            let row = serde_json::json!({"install_path": "bin/x", "platforms": {platform.clone(): {
                "strategy": "local-copy", "source": source, "install_path": "bin/x",
                "binary_path": "x"
            }}});
            let release = serde_json::json!({"external": {name: row},
                "profiles": {"folder": {"components": [name]}}});
            fs::write(&manifest_path, serde_json::to_vec(&release).unwrap()).unwrap();
            let before = kept();
            let result = run_with_data_dir(
                data_dir.clone(),
                Some("folder".to_string()),
                vec![],
                vec![],
                false,
                false,
                None,
            )
            .await;
            let error = result.expect_err("setup admitted a name that is not one path part");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(kept(), before, "{name}");
            let registry = serde_json::json!({"external": {}, "profiles": {},
                "capsules": {name: {"cid": "c", "sha256": "a"}}});
            fs::write(
                data_dir.join("components.json"),
                serde_json::to_vec(&registry).unwrap(),
            )
            .unwrap();
            let before = kept();
            let error = ensure_capsule_component_for_home_launch(&data_dir, "x")
                .await
                .expect_err("a launch admitted a name that is not one path part");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(kept(), before, "{name}");
            fs::remove_file(data_dir.join("components.json")).unwrap();
        }
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
        for name in ["", ".", "..", "../../x", "a/b", "a\\b"] {
            let release =
                serde_json::json!({"external": {name: {"platforms": {}}}, "profiles": {}});
            let Err(error) = serde_json::from_value::<ComponentsManifest>(release) else {
                panic!("external name {name:?} was admitted");
            };
            assert!(error.to_string().contains("is refused"), "{error}");
            let release = serde_json::json!({"external": {}, "profiles": {},
                "capsules": {name: {"cid": "c", "sha256": "a"}}});
            let Err(error) = serde_json::from_value::<ComponentsManifest>(release) else {
                panic!("capsule key {name:?} was admitted");
            };
            assert!(error.to_string().contains("is refused"), "{error}");
        }
    }

    /// A component named `capsules` whose capsule metadata installs at
    /// `capsules`. Setup refuses the metadata target by name, and the whole
    /// capsules folder is kept.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn setup_refuses_capsule_metadata_that_is_the_whole_capsules_folder() {
        let _guard = ENV_LOCK.lock().await;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        fs::write(&source, b"tool").unwrap();
        let platform = detect_platform();
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("capsules/kept")).unwrap();
        fs::write(data_dir.join("capsules/kept/capsule.json"), b"{}").unwrap();
        fs::write(data_dir.join("capsules/install-cids.json"), b"{}").unwrap();
        let manifest_path = root.join("components.json");
        fs::write(
            &manifest_path,
            serde_json::to_vec(&serde_json::json!({
                "external": {"capsules": {
                    "install_path": "bin/capsules",
                    "platforms": {platform.clone(): {
                        "strategy": "local-copy", "source": source, "install_path": "bin/capsules"
                    }},
                    "capsule_metadata": {"platforms": {"*": {
                        "release_path": "capsules-capsule.tar.gz", "install_path": "capsules",
                        "extract_path": "pkg", "checksum": format!("sha256:{}", "a".repeat(64))
                    }}}
                }},
                "profiles": {"folder": {"components": ["capsules"]}}
            }))
            .unwrap(),
        )
        .unwrap();
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        let before = tree_snapshot(&data_dir);
        let result = run_with_data_dir(
            data_dir.clone(),
            Some("folder".to_string()),
            vec![],
            vec![],
            false,
            false,
            None,
        )
        .await;
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
        let error = result.expect_err("setup took the whole capsules folder");
        assert!(
            format!("{error:#}").contains("capsules install path capsules is refused"),
            "{error:#}"
        );
        let mut after = tree_snapshot(&data_dir);
        // The installation writer creates its lock before the destination
        // check. That lock is the only new path a refusal may leave.
        after.retain(|entry| !entry.starts_with(".elastos.install.lock:"));
        assert_eq!(
            after, before,
            "setup wrote before refusing the capsule metadata path"
        );
        assert!(!data_dir.join("bin/capsules").exists());
    }

    #[tokio::test]
    async fn test_explicit_media_tools_require_prerequisite_only_before_effects() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let error = run_with_data_dir(
            data.clone(),
            None,
            vec![],
            vec![],
            false,
            false,
            Some(temp.path().join("tools")),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("--prerequisites-only"));
        assert!(!data.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_managed_media_tools_create_private_data_before_fetch() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let platform = detect_platform();
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {"media-tools": {
                "install_path": "tools/media-tools", "platforms": {platform.clone(): {
                    "release_path": format!("media-tools-{platform}.tar.gz"),
                    "extract_path": "media-tools", "checksum": format!("sha256:{}", "a".repeat(64))
                }}
            }}, "profiles": {}
        }))
        .unwrap();
        let selected = vec!["media-provider".to_owned()];
        let data = temp.path().join("fresh-data");
        let error = prepare_selected_component_prerequisites(
            &data,
            &manifest,
            &platform,
            &selected,
            None,
            &crate::capsule_record::Admission::unsigned_home(&data, &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("The release source did not hand over media-tools"),
            "{error}"
        );
        assert_eq!(
            fs::metadata(&data).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(!data.join("protected-content").exists());

        let existing = temp.path().join("existing-data");
        fs::create_dir(&existing).unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(existing.join("retained"), "existing installation").unwrap();
        let error = prepare_selected_component_prerequisites(
            &existing,
            &manifest,
            &platform,
            &selected,
            None,
            &crate::capsule_record::Admission::unsigned_home(&existing, &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Runtime data root"), "{error}");
        assert_eq!(
            fs::metadata(&existing).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::read(existing.join("retained")).unwrap(),
            b"existing installation"
        );
        assert!(!existing.join("tools").exists());
        let linked = temp.path().join("linked-data");
        symlink(&existing, &linked).unwrap();
        assert!(prepare_selected_component_prerequisites(
            &linked,
            &manifest,
            &platform,
            &selected,
            None,
            &crate::capsule_record::Admission::unsigned_home(&existing, &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .is_err());
        assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert!(!existing.join("tools").exists());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn test_managed_media_tools_are_imported_before_other_components() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = ENV_LOCK.lock().await;
        let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/media-setup-test-fixtures");
        fs::create_dir_all(&parent).unwrap();
        // The source parent is deliberately safe even when this test runs under umask 0002.
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(parent)
            .unwrap();
        let data = temp.path().join("data");
        let package = temp.path().join("package/media-tools/bin");
        fs::create_dir_all(&package).unwrap();
        for name in ["ffmpeg", "ffprobe"] {
            fs::write(
                package.join(name),
                crate::protected_content_runtime::runnable_media_tool_for_test(name.as_bytes()),
            )
            .unwrap();
            fs::set_permissions(package.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let archive = temp.path().join("media-tools.tar.gz");
        assert!(std::process::Command::new("tar")
            .args(["czf", archive.to_str().unwrap(), "-C"])
            .arg(temp.path().join("package"))
            .arg("media-tools")
            .status()
            .unwrap()
            .success());
        let archive_bytes = fs::read(&archive).unwrap();
        let checksum = format!("sha256:{:x}", sha2::Sha256::digest(&archive_bytes));
        let effect = temp.path().join("effect");
        fs::write(&effect, "other component").unwrap();
        let platform = detect_platform();
        let manifest_path = temp.path().join("components.json");
        fs::write(&manifest_path, serde_json::to_vec(&serde_json::json!({
            "external": {
                "media-tools": {"install_path": "tools/media-tools", "platforms": {platform.clone(): {
                    "release_path": format!("media-tools-{platform}.tar.gz"), "extract_path": "media-tools", "checksum": checksum}}},
                "media-provider": {"platforms": {}},
                "effect": {"install_path": "bin/effect", "platforms": {platform.clone(): {"strategy": "local-copy", "source": effect}}}
            }, "profiles": {"home": {"components": ["effect", "media-provider", "media-tools"]}}
        })).unwrap()).unwrap();
        let manifest = load_manifest_from_path(&manifest_path).unwrap();
        let selected = vec!["media-provider".to_owned()];
        let error = prepare_selected_component_prerequisites(
            &data,
            &manifest,
            &platform,
            &selected,
            None,
            &crate::capsule_record::Admission::unsigned_home(&data, &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("The release source did not hand over media-tools"),
            "{error}"
        );
        for path in [&data, &data.join("tools")] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        // Resume at the verified archive boundary. Carrier transport has separate fixtures;
        // extraction, installed cache selection and private import are the production code.
        let info = resolve_platform_info(&manifest.external["media-tools"], &platform).unwrap();
        verify_checksum("media-tools", &archive_bytes, info).unwrap();
        let dest = data.join("tools/media-tools");
        extract_from_tarball(
            &data,
            &archive_bytes,
            &dest,
            &crate::capsule_record::AdmittedRow::for_test("fixture", info),
        )
        .unwrap();
        write_cache_metadata(&manifest, Some(info), &platform, "media-tools", &dest).unwrap();
        for path in [&dest, &dest.join("bin")] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o022, 0);
        }
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);
        let result =
            run_with_data_dir(data.clone(), None, vec![], vec![], false, false, None).await;
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
        result.unwrap();
        let installed = load_manifest_from_path(&data.join("components.json")).unwrap();
        assert_eq!(
            serde_json::to_value(&installed.external["media-tools"]).unwrap(),
            serde_json::to_value(&manifest.external["media-tools"]).unwrap()
        );
        let state = |manifest: &ComponentsManifest| {
            component_install_state_for_name(
                manifest,
                &data,
                "media-tools",
                &manifest.external["media-tools"],
                Some(info),
            )
        };
        assert_eq!(state(&manifest), InstallState::Installed);
        fs::write(dest.join(CACHED_ARTIFACT_SHA_FILE), "sha256:stale").unwrap();
        assert_eq!(
            state(&manifest),
            InstallState::Stale("extracted bundle checksum metadata missing or stale".into())
        );
        write_cache_metadata(&manifest, Some(info), &platform, "media-tools", &dest).unwrap();
        assert_eq!(state(&manifest), InstallState::Installed);
        let mut registered_capsule = manifest.clone();
        registered_capsule.capsules.insert(
            "media-tools".into(),
            serde_json::from_value(serde_json::json!({"cid": "test", "sha256": "test"})).unwrap(),
        );
        assert_eq!(
            state(&registered_capsule),
            InstallState::Stale("capsule metadata missing from installed bundle".into())
        );
        assert!(data
            .join("protected-content/media-provider/config.json")
            .is_file());
        for name in ["ffmpeg", "ffprobe"] {
            let private = data
                .join("protected-content/media-provider/tools")
                .join(name);
            assert_eq!(
                fs::read(&private).unwrap(),
                crate::protected_content_runtime::runnable_media_tool_for_test(name.as_bytes())
            );
            assert_eq!(
                fs::metadata(private).unwrap().permissions().mode() & 0o777,
                0o500
            );
        }
        assert_eq!(
            fs::read(data.join("bin/effect")).unwrap(),
            b"other component"
        );

        // The verified archive yields the digests a signed upgrade must match.
        let digests = signed_media_tool_digests(&archive_bytes, "media-tools").unwrap();
        assert_eq!(
            digests.ffmpeg,
            <[u8; 32]>::from(sha2::Sha256::digest(
                crate::protected_content_runtime::runnable_media_tool_for_test(b"ffmpeg")
            ))
        );
        assert_eq!(
            digests.ffprobe,
            <[u8; 32]>::from(sha2::Sha256::digest(
                crate::protected_content_runtime::runnable_media_tool_for_test(b"ffprobe")
            ))
        );

        // Without an installed signed release, differing managed tools stay strict.
        fs::set_permissions(dest.join("bin/ffprobe"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            dest.join("bin/ffprobe"),
            crate::protected_content_runtime::runnable_media_tool_for_test(b"altered ffprobe"),
        )
        .unwrap();
        let error = prepare_selected_component_prerequisites(
            &data,
            &manifest,
            &platform,
            &selected,
            None,
            &crate::capsule_record::Admission::unsigned_home(&data, &manifest).unwrap(),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differ from the private imported pair"),
            "{error}"
        );
        assert_eq!(
            fs::read(data.join("protected-content/media-provider/tools/ffprobe")).unwrap(),
            crate::protected_content_runtime::runnable_media_tool_for_test(b"ffprobe")
        );
    }

    #[test]
    fn artifact_sha256_receipt_is_bare_and_matches_only_the_same_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let digest = "a".repeat(64);
        let reason = |expected: String| {
            let info: PlatformInfo = serde_json::from_value(serde_json::json!({
                "extract_path": "bundle", "checksum": expected
            }))
            .unwrap();
            extracted_bundle_cache_stale_reason(tmp.path(), &info)
        };
        let stale = Some("extracted bundle checksum metadata missing or stale".to_string());

        assert_eq!(reason(format!("sha256:{digest}")), stale, "receipt missing");
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "extract_path": "bundle", "checksum": format!("sha256:{digest}")
        }))
        .unwrap();
        write_platform_cache_metadata(&info, tmp.path()).unwrap();
        // Bundle and capsule installs write one form: the bare digest that registry
        // capsule entries carry and earlier Runtimes compare byte for byte.
        assert_eq!(
            fs::read_to_string(tmp.path().join(CACHED_ARTIFACT_SHA_FILE)).unwrap(),
            format!("{digest}\n")
        );
        assert_eq!(reason(format!("sha256:{digest}")), None);
        assert_eq!(reason(format!("sha256:{}", "b".repeat(64))), stale);
        assert_eq!(reason(format!("sha512:{digest}")), stale);
        fs::write(
            tmp.path().join(CACHED_ARTIFACT_SHA_FILE),
            format!("sha256:{digest}\n"),
        )
        .unwrap();
        assert_eq!(
            reason(format!("sha256:{digest}")),
            None,
            "older prefixed receipt"
        );
        assert_eq!(reason(format!("sha512:{digest}")), stale);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn model_confinement_predeclares_only_current_pinned_engine_bundle() {
        let manifest_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let mut manifest = load_manifest_from_path(&manifest_path).unwrap();
        let platform = detect_platform();
        // Source inputs are stamped by release packaging; this fixture models
        // the signed platform manifest consumed by an installed Runtime.
        manifest
            .external
            .get_mut("llama-server")
            .unwrap()
            .platforms
            .get_mut(&platform)
            .unwrap()
            .checksum = Some(format!("sha256:{}", "a".repeat(64)));
        let root = tempfile::tempdir().unwrap();
        let bundle = local_model_engine_confinement_bundle(root.path(), &manifest)
            .unwrap()
            .unwrap();
        assert!(!bundle.exists(), "predeclaration must precede installation");
        let version = manifest.external["llama-server"].version.as_ref().unwrap();
        assert_eq!(
            bundle,
            root.path()
                .canonicalize()
                .unwrap()
                .join(format!("libexec/llama.cpp/{version}/{platform}"))
        );
        let info = manifest
            .external
            .get_mut("llama-server")
            .unwrap()
            .platforms
            .get_mut(&platform)
            .unwrap();
        info.install_path = Some("providers/model-provider".into());
        assert!(local_model_engine_confinement_bundle(root.path(), &manifest).is_err());
        manifest.external.remove("llama-server");
        assert!(
            local_model_engine_confinement_bundle(root.path(), &manifest)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn test_current_checkout_manifest_content_matches_expected_profiles() {
        let manifest_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let manifest = load_manifest_from_path(&manifest_path).unwrap();

        assert!(manifest.external.contains_key("kubo"));
        assert!(manifest.external.contains_key("archive-manager"));
        // Every prebuilt local model engine installs as a receipted bundle. The
        // release executables load their libraries from their own directory, so
        // a single copied executable would neither verify nor run.
        let engine = &manifest.external["llama-server"];
        let version = engine.version.as_deref().unwrap();
        let mut prebuilt = 0;
        for (platform, info) in &engine.platforms {
            if info.release_path.is_none() {
                continue;
            }
            prebuilt += 1;
            assert!(info.url.is_none(), "{platform} must use the signed release");
            assert_eq!(
                info.binary_path.as_deref(),
                Some("llama-server"),
                "{platform}"
            );
            assert_eq!(
                info.extract_path.as_deref(),
                Some(format!("llama-{version}").as_str()),
                "{platform}"
            );
            assert_eq!(
                info.install_path.as_deref(),
                Some(format!("libexec/llama.cpp/{version}/{platform}").as_str()),
                "{platform}"
            );
        }
        assert!(
            prebuilt >= 2,
            "darwin-arm64 and linux-amd64 engines are prebuilt"
        );
        for provider in [
            "net-provider",
            "exit-provider",
            "browser-engine-adapter",
            "object-provider",
            "webspace-provider",
            "content-block-graph-provider",
            "ipfs-provider",
            "wallet-provider",
        ] {
            assert!(
                manifest.external[provider]
                    .platforms
                    .contains_key("darwin-arm64"),
                "{provider} should be source-buildable on Apple Silicon"
            );
        }
        assert!(manifest.profiles.contains_key("home"));
        assert!(manifest.profiles["home"]
            .components
            .iter()
            .any(|component| component == "archive-manager"));
        let selected = resolve_components(&manifest, Some("home"), &[], &[]).unwrap();
        assert!(selected.iter().any(|name| name == "model-provider"));
        // Home lists only installed capsules; Home installs its apps.
        assert!(!selected.iter().any(|name| name == "services"));
        for app in ["chat-room", "people", "inbox", "system", "file-viewer"] {
            assert!(
                selected.iter().any(|name| name == app),
                "home must install {app}"
            );
        }
        assert!(
            !selected.iter().any(|name| name == "llama-server"
                || manifest
                    .external
                    .get(name)
                    .is_some_and(|component| component
                        .install_path
                        .as_deref()
                        .is_some_and(|path| path.ends_with(".gguf")))),
            "Home installs the engine and models only on demand"
        );
        let on_demand =
            resolve_components(&manifest, None, &["llama-server".to_string()], &[]).unwrap();
        assert_eq!(on_demand, ["llama-server"]);
        {
            let profile_name = "home";
            let profile = &manifest.profiles[profile_name];
            let has_wallet_or_browser_surface = profile.components.iter().any(|component| {
                matches!(
                    component.as_str(),
                    "wallet" | "wallet-walletconnect" | "browser" | "inbox"
                )
            });
            if has_wallet_or_browser_surface {
                for provider in ["chain-provider", "wallet-provider"] {
                    assert!(
                        profile.components.iter().any(|component| component == provider),
                        "{profile_name} profile installs Wallet/Browser surfaces without {provider}"
                    );
                }
            }
        }
        assert!(!selected.iter().any(|name| name == "gba-ucity"));
        let shipped = [
            "media-viewer",
            "gba-emulator",
            "gba-nonogram",
            "elacity-player",
            "elacity-reader",
            "protected-content-protect-provider",
            "protected-content-decrypt-provider",
            "media-provider",
            "creator",
        ];
        for name in shipped {
            assert!(
                manifest.profiles["home"]
                    .components
                    .iter()
                    .any(|component| component == name),
                "home profile must list {name}"
            );
            assert!(
                selected.iter().any(|component| component == name),
                "home must install {name}"
            );
        }
        let still_opt_in = [
            "content-block-graph-provider",
            "custody",
            "custody-provider",
            "media-tools",
        ];
        for name in still_opt_in {
            assert!(
                !selected.iter().any(|component| component == name),
                "home must not install {name} by default"
            );
        }
        let with = still_opt_in.map(str::to_string);
        let on_request = resolve_components(&manifest, None, &with, &[]).unwrap();
        assert_eq!(on_request, still_opt_in);
        // Protected content replaced the provisional DRM providers; none of
        // them may be installed or remain resolvable.
        let retired_providers = [
            "drm-provider",
            "rights-provider",
            "key-provider",
            "decrypt-provider",
        ];
        for (profile_name, profile) in &manifest.profiles {
            for retired in retired_providers {
                assert!(
                    !profile
                        .components
                        .iter()
                        .any(|component| component.as_str() == retired),
                    "{profile_name} profile must not install the retired provisional {retired}"
                );
            }
        }
        for retired in retired_providers {
            assert!(
                !manifest.capsules.contains_key(retired),
                "retired provisional {retired} must not remain in the capsule inventory"
            );
            assert!(
                !manifest.external.contains_key(retired),
                "retired provisional {retired} must not remain in external components"
            );
        }
    }

    #[test]
    fn test_load_manifest_uses_explicit_manifest_override() {
        let _guard = ENV_LOCK.blocking_lock();
        let temp = tempfile::tempdir().unwrap();
        let source_manifest =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let override_manifest = temp.path().join("components.json");
        let mut manifest_json: serde_json::Value =
            serde_json::from_slice(&fs::read(&source_manifest).unwrap()).unwrap();
        manifest_json["external"]
            .as_object_mut()
            .unwrap()
            .remove("kubo");
        fs::write(
            &override_manifest,
            serde_json::to_vec_pretty(&manifest_json).unwrap(),
        )
        .unwrap();

        std::env::set_var(COMPONENTS_MANIFEST_ENV, &override_manifest);
        let manifest = load_manifest().unwrap();
        std::env::remove_var(COMPONENTS_MANIFEST_ENV);

        assert!(!manifest.external.contains_key("kubo"));
        assert!(manifest.external.contains_key("archive-manager"));
    }

    fn first_party_provider_manifest_path(root: &Path, name: &str) -> Option<PathBuf> {
        [
            root.join("capsules").join(name).join("capsule.json"),
            root.join("elastos")
                .join("capsules")
                .join(name)
                .join("capsule.json"),
        ]
        .into_iter()
        .find(|path| path.is_file())
    }

    #[test]
    fn provider_runtime_contract_covers_exact_active_provider_set() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let components: ComponentsManifest =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        let expected = BTreeMap::from([
            (
                "browser-engine-adapter".to_string(),
                "localhost://browser-engine/*".to_string(),
            ),
            (
                "chain-provider".to_string(),
                "elastos://chain/*".to_string(),
            ),
            (
                "content-block-graph-provider".to_string(),
                "localhost://block-graph/*".to_string(),
            ),
            ("custody-provider".to_string(), "custody".to_string()),
            ("did-provider".to_string(), "localhost://did/*".to_string()),
            ("exit-provider".to_string(), "localhost://exit/*".to_owned()),
            ("ipfs-provider".to_string(), "localhost://ipfs/*".to_owned()),
            (
                "localhost-provider".to_string(),
                "localhost://*".to_string(),
            ),
            (
                "model-provider".to_string(),
                "localhost://model/*".to_string(),
            ),
            ("media-provider".to_string(), "media".to_string()),
            ("net-provider".to_string(), "localhost://net/*".to_string()),
            (
                "object-provider".to_string(),
                "localhost://object/*".to_string(),
            ),
            (
                "protected-content-decrypt-provider".to_string(),
                "protected-content-decrypt".to_string(),
            ),
            (
                "protected-content-protect-provider".to_string(),
                "protect".to_string(),
            ),
            (
                "wallet-provider".to_string(),
                "localhost://wallet/meta/status".to_string(),
            ),
            (
                "webspace-provider".to_string(),
                "localhost://WebSpaces/*".to_string(),
            ),
        ]);
        let actual = components
            .external
            .iter()
            .filter_map(|(name, component)| {
                component
                    .provider_runtime
                    .as_ref()
                    .map(|runtime| (name.clone(), runtime.provides.clone()))
            })
            .collect::<BTreeMap<_, _>>();

        assert_eq!(actual, expected);

        let component = components.external.get("browser-local-exit").unwrap();
        assert!(component.provider_runtime.is_none(), "browser-local-exit");

        for (name, provides) in expected {
            let component = components.external.get(&name).unwrap();
            let runtime = validate_provider_runtime(&name, component).unwrap();
            let expected_install_path = format!("bin/{name}");
            assert_eq!(
                component.install_path.as_deref(),
                Some(expected_install_path.as_str())
            );
            assert_eq!(runtime.provides, provides);
            assert_eq!(
                runtime.runtime_only,
                matches!(
                    name.as_str(),
                    "custody-provider"
                        | "media-provider"
                        | "protected-content-decrypt-provider"
                        | "protected-content-protect-provider"
                )
            );
            if runtime.runtime_only {
                assert!(first_party_provider_manifest_path(&root, &name).is_none());
                continue;
            }
            let path = first_party_provider_manifest_path(&root, &name).unwrap();
            let manifest: CapsuleManifest =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(manifest.role, CapsuleRole::Provider);
            assert_eq!(
                manifest.provides.as_deref(),
                Some(runtime.provides.as_str())
            );
        }

        assert!(
            components.profiles["home"]
                .components
                .iter()
                .any(|value| value == "model-provider"),
            "home must install model-provider"
        );
    }

    #[test]
    fn assistant_capsule_is_packaged_with_a_capsule_owned_icon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(root.join("capsules/assistant/sealed/capsule.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["schema"], "elastos.capsule/v1");
        assert_eq!(manifest["name"], "assistant");
        assert_eq!(manifest["icon"], "icons");
        assert_eq!(manifest["execution"], "component");
        assert_eq!(manifest["entrypoint"], "assistant.component.wasm");

        for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
            assert!(
                root.join("capsules/assistant/sealed/icons")
                    .join(file)
                    .is_file(),
                "missing Assistant icon asset {file}"
            );
        }

        let components: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        assert_eq!(
            components["external"]["assistant"]["install_path"],
            "capsules/assistant"
        );
        assert!(
            components["profiles"]["home"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "assistant"),
            "home must include the Assistant capsule"
        );
    }

    #[test]
    fn service_provider_capsules_are_packaged_with_capsule_owned_icons() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        for name in [
            "browser-engine-adapter",
            "chain-provider",
            "content-block-graph-provider",
            "did-provider",
            "exit-provider",
            "ipfs-provider",
            "model-provider",
            "net-provider",
            "object-provider",
            "wallet-provider",
            "webspace-provider",
        ] {
            let capsule_dir = root.join("capsules").join(name);
            let manifest: elastos_common::CapsuleManifest =
                serde_json::from_slice(&fs::read(capsule_dir.join("capsule.json")).unwrap())
                    .unwrap();
            manifest
                .validate()
                .unwrap_or_else(|err| panic!("{name} manifest must validate: {err}"));
            assert_eq!(manifest.role, elastos_common::CapsuleRole::Provider);
            assert_eq!(
                manifest.icon.as_deref(),
                Some("icons"),
                "{name} must own its icon"
            );
            for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
                assert!(
                    capsule_dir.join("icons").join(file).is_file(),
                    "missing {name} icon asset {file}"
                );
            }
        }
    }

    #[test]
    fn elacity_player_capsule_is_packaged_with_a_capsule_owned_icon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(root.join("capsules/elacity-player/capsule.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["schema"], "elastos.capsule/v1");
        assert_eq!(manifest["name"], "elacity-player");
        assert_eq!(manifest["icon"], "browser/icons");
        assert_eq!(manifest["entrypoint"], "browser/index.html");

        for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
            assert!(
                root.join("capsules/elacity-player/browser/icons")
                    .join(file)
                    .is_file(),
                "missing Elacity Player icon asset {file}"
            );
        }

        let components: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        assert_eq!(
            components["external"]["elacity-player"]["install_path"],
            "capsules/elacity-player"
        );
        assert!(
            components["profiles"]["home"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "elacity-player"),
            "home must install the Elacity Player capsule in 2.1.0"
        );
    }

    #[test]
    fn elacity_reader_capsule_is_packaged_with_a_capsule_owned_icon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(root.join("capsules/elacity-reader/capsule.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["schema"], "elastos.capsule/v1");
        assert_eq!(manifest["name"], "elacity-reader");
        assert_eq!(manifest["icon"], "browser/icons");
        assert_eq!(manifest["entrypoint"], "browser/index.html");

        for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
            assert!(
                root.join("capsules/elacity-reader/browser/icons")
                    .join(file)
                    .is_file(),
                "missing Elacity Reader icon asset {file}"
            );
        }

        // The two libraries the reader draws with are carried in its own tree,
        // pinned file by file in their notes, so an installed reader never
        // reaches for either of them at open time.
        for file in [
            "vendor/pdfjs/pdf.min.mjs",
            "vendor/pdfjs/pdf.worker.min.mjs",
            "vendor/pdfjs/LICENSE",
            "vendor/pdfjs/README.md",
            "vendor/three/three.module.js",
            "vendor/three/controls/OrbitControls.js",
            "vendor/three/loaders/GLTFLoader.js",
            "vendor/three/loaders/OBJLoader.js",
            "vendor/three/loaders/STLLoader.js",
            "vendor/three/utils/BufferGeometryUtils.js",
            "vendor/three/LICENSE",
            "vendor/three/README.md",
        ] {
            assert!(
                root.join("capsules/elacity-reader/browser")
                    .join(file)
                    .is_file(),
                "missing Elacity Reader carried library file {file}"
            );
        }

        let components: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        assert_eq!(
            components["external"]["elacity-reader"]["install_path"],
            "capsules/elacity-reader"
        );
        assert!(
            components["profiles"]["home"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "elacity-reader"),
            "home must install the Elacity Reader capsule in 2.1.0"
        );
    }

    #[test]
    fn creator_capsule_is_packaged_with_a_capsule_owned_icon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("capsules/creator/capsule.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["schema"], "elastos.capsule/v1");
        assert_eq!(manifest["name"], "creator");
        assert_eq!(manifest["icon"], "browser/icons");
        assert_eq!(manifest["entrypoint"], "browser/index.html");

        for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
            assert!(
                root.join("capsules/creator/browser/icons")
                    .join(file)
                    .is_file(),
                "missing Creator icon asset {file}"
            );
        }

        let components: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        assert_eq!(
            components["external"]["creator"]["install_path"],
            "capsules/creator"
        );
        assert!(
            components["profiles"]["home"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "creator"),
            "home must install the Creator capsule in 2.1.0"
        );
    }

    #[test]
    fn custody_capsule_is_packaged_with_a_capsule_owned_icon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../");
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("capsules/custody/capsule.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["schema"], "elastos.capsule/v1");
        assert_eq!(manifest["name"], "custody");
        assert_eq!(manifest["icon"], "browser/icons");
        assert_eq!(manifest["entrypoint"], "browser/index.html");

        for file in ["icon-32.png", "icon-64.png", "icon-128.png", "icon-256.png"] {
            assert!(
                root.join("capsules/custody/browser/icons")
                    .join(file)
                    .is_file(),
                "missing Custody icon asset {file}"
            );
        }

        let components: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("components.json")).unwrap()).unwrap();
        assert_eq!(
            components["external"]["custody"]["install_path"],
            "capsules/custody"
        );
        assert!(
            !components["profiles"]["home"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == "custody"),
            "home must not install the Custody capsule by default; Custody uses --with"
        );
    }

    #[test]
    fn test_source_checkout_manifest_path_from_release_binary_layout() {
        let path = PathBuf::from("/tmp/elastos-runtime/elastos/target/release/elastos");
        let manifest = source_checkout_manifest_path(&path).unwrap();
        assert_eq!(
            manifest,
            PathBuf::from("/tmp/elastos-runtime/components.json")
        );
    }

    #[test]
    fn test_source_checkout_manifest_path_from_test_binary_layout() {
        let path = PathBuf::from("/tmp/elastos-runtime/elastos/target/debug/deps/elastos-server");
        let manifest = source_checkout_manifest_path(&path).unwrap();
        assert_eq!(
            manifest,
            PathBuf::from("/tmp/elastos-runtime/components.json")
        );
    }

    #[test]
    fn test_missing_manifest_message_mentions_source_checkout() {
        let message = missing_manifest_message();
        assert!(message.contains("ELASTOS_COMPONENTS_MANIFEST"));
        assert!(message.contains("<source-checkout>/components.json"));
        assert!(message.contains("Source-built binaries are not self-contained installs."));
    }

    #[test]
    fn test_missing_trusted_source_error_mentions_source_add() {
        let err = missing_trusted_source_error();
        let message = err.to_string();
        assert!(message.contains("elastos setup"));
        assert!(message.contains("dev_mode = true"));
        assert!(message.contains("elastos source add"));
    }

    #[test]
    fn test_resolve_platform_info_accepts_release_platform_alias() {
        let comp: Component = serde_json::from_value(serde_json::json!({
            "install_path": "bin/example",
            "platforms": {
                "linux-arm64": {
                    "cid": "QmAlias",
                    "checksum": "sha256:deadbeef"
                },
                "darwin-arm64": {
                    "cid": "QmDarwinAlias",
                    "checksum": "sha256:feedface"
                }
            }
        }))
        .unwrap();

        let info = resolve_platform_info(&comp, "aarch64-linux").unwrap();
        assert_eq!(info.cid.as_deref(), Some("QmAlias"));

        let info = resolve_platform_info(&comp, "aarch64-darwin").unwrap();
        assert_eq!(info.cid.as_deref(), Some("QmDarwinAlias"));
    }

    #[test]
    fn test_resolve_components_with_profile() {
        let json = r#"{
            "schema": "elastos.components/v1",
            "external": {
                "a": { "install_path": "bin/a", "platforms": {} },
                "b": { "install_path": "bin/b", "platforms": {} },
                "c": { "install_path": "bin/c", "platforms": {} }
            },
            "profiles": {
                "small": { "components": ["a"] },
                "big": { "components": ["a", "b", "c"] }
            }
        }"#;
        let manifest: ComponentsManifest = serde_json::from_str(json).unwrap();

        let result = resolve_components(&manifest, Some("small"), &[], &[]).unwrap();
        assert_eq!(result, vec!["a"]);

        let result = resolve_components(&manifest, Some("big"), &[], &["c".to_string()]).unwrap();
        assert_eq!(result, vec!["a", "b"]);

        let result = resolve_components(&manifest, Some("small"), &["b".to_string()], &[]).unwrap();
        assert_eq!(result, vec!["a", "b"]);
    }

    #[test]
    fn test_resolve_unknown_profile() {
        let json = r#"{
            "schema": "elastos.components/v1",
            "external": {},
            "profiles": { "x": { "components": [] } }
        }"#;
        let manifest: ComponentsManifest = serde_json::from_str(json).unwrap();
        let err = resolve_components(&manifest, Some("nope"), &[], &[]).unwrap_err();
        assert!(err.to_string().contains("Unknown profile"));
    }

    #[test]
    fn test_resolve_unknown_component() {
        let json = r#"{
            "schema": "elastos.components/v1",
            "external": {},
            "profiles": {}
        }"#;
        let manifest: ComponentsManifest = serde_json::from_str(json).unwrap();
        let err = resolve_components(&manifest, None, &["nope".to_string()], &[]).unwrap_err();
        assert!(err.to_string().contains("Unknown component"));
    }

    #[test]
    fn test_resolve_unknown_without() {
        let json = r#"{
            "schema": "elastos.components/v1",
            "external": { "a": { "install_path": "bin/a", "platforms": {} } },
            "profiles": { "p": { "components": ["a"] } }
        }"#;
        let manifest: ComponentsManifest = serde_json::from_str(json).unwrap();
        let err = resolve_components(&manifest, Some("p"), &[], &["typo".to_string()]).unwrap_err();
        assert!(err.to_string().contains("Unknown component in --without"));
    }

    #[test]
    fn test_component_install_state() {
        let tmp = tempfile::tempdir().unwrap();
        let comp = Component {
            extra: Default::default(),
            version: None,
            install_path: Some("bin/test".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms: HashMap::new(),
        };

        assert_eq!(
            component_install_state(tmp.path(), &comp, None),
            InstallState::Missing
        );

        let dest = tmp.path().join("bin/test");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"binary").unwrap();

        assert_eq!(
            component_install_state(tmp.path(), &comp, None),
            InstallState::Installed
        );
    }

    #[test]
    fn test_component_install_state_detects_stale_checksum() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("bin/site-provider");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"old-binary").unwrap();

        let mut platforms = HashMap::new();
        platforms.insert(
            "x86_64-linux".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: Some("QmSiteProvider".to_string()),
                release_path: Some("site-provider-linux-amd64".to_string()),
                checksum: Some(
                    "sha256:3314eb4927d668bd72f3b62d2802054cf67713b8e952b97969055f0a7d957697"
                        .to_string(),
                ),
                extract_path: None,
                install_path: Some("bin/site-provider".to_string()),
                binary_path: None,
                strategy: None,
                source: None,
                note: None,
                size: Some(10),
            },
        );
        let comp = Component {
            extra: Default::default(),
            version: Some("0.20.0-rc30".to_string()),
            install_path: Some("bin/site-provider".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms,
        };

        assert_eq!(
            component_install_state(
                tmp.path(),
                &comp,
                resolve_platform_info(&comp, "x86_64-linux")
            ),
            InstallState::Stale("checksum mismatch".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_bundle_exposes_declared_binary_at_stable_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("libexec/llama.cpp/b10516/darwin-arm64");
        fs::create_dir_all(&bundle).unwrap();
        let binary = bundle.join("llama-server");
        fs::write(&binary, b"llama-server").unwrap();
        let platform_info = PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: None,
            release_path: None,
            checksum: None,
            extract_path: Some("llama-b10516".to_string()),
            install_path: Some("libexec/llama.cpp/b10516/darwin-arm64".to_string()),
            binary_path: Some("llama-server".to_string()),
            strategy: None,
            source: None,
            note: None,
            size: None,
        };

        ensure_bundle_executable_link(tmp.path(), "llama-server", &platform_info).unwrap();
        let link = tmp.path().join("bin/llama-server");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(&binary).unwrap()
        );

        ensure_bundle_executable_link(tmp.path(), "llama-server", &platform_info).unwrap();
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(&binary).unwrap()
        );

        let unsafe_info = PlatformInfo {
            binary_path: Some("../llama-server".to_string()),
            ..platform_info
        };
        assert!(
            ensure_bundle_executable_link(tmp.path(), "llama-server", &unsafe_info)
                .unwrap_err()
                .to_string()
                .contains("relative safe path")
        );
    }

    #[cfg(unix)]
    fn restore_engine_tree_for_cleanup(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                restore_engine_tree_for_cleanup(&entry.path());
            }
        }
    }

    #[cfg(unix)]
    fn unix_engine_identity_fixture(root: &Path) -> (ComponentsManifest, PathBuf, PathBuf) {
        unix_engine_identity_fixture_with_binary(root, "llama-server")
    }

    #[cfg(unix)]
    fn unix_engine_identity_fixture_with_binary(
        root: &Path,
        binary_path: &str,
    ) -> (ComponentsManifest, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let data = root.join("data");
        let platform = detect_platform();
        let relative = format!("libexec/llama.cpp/fixture-v1/{platform}");
        let bundle = data.join(&relative);
        let executable = bundle.join(binary_path);
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, b"fixture llama-server\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let archive = format!("sha256:{}", "a".repeat(64));
        let manifest = serde_json::from_value(serde_json::json!({
            "external": {
                "llama-server": {
                    "version": "fixture-v1",
                    "platforms": { platform: {
                        "url": "https://fixture.invalid/llama.tar.gz",
                        "checksum": archive,
                        "extract_path": "llama-fixture-v1",
                        "install_path": relative,
                        "binary_path": binary_path
                    }}
                }
            },
            "profiles": {}
        }))
        .unwrap();
        (manifest, data, bundle)
    }

    #[cfg(unix)]
    fn mark_engine_parents_group_writable(data: &Path, bundle: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut path = bundle.parent().unwrap().to_path_buf();
        while path.starts_with(data) && path != data {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o775)).unwrap();
            path = path.parent().unwrap().to_path_buf();
        }
        fs::set_permissions(data.join("libexec"), fs::Permissions::from_mode(0o775)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn local_model_engine_identity_rejects_group_writable_install_parents() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = unix_engine_identity_fixture(tmp.path());
        let component = &manifest.external["llama-server"];
        let platform = detect_platform();
        write_cache_metadata(
            &manifest,
            resolve_platform_info(component, &platform),
            &platform,
            "llama-server",
            &bundle,
        )
        .unwrap();
        restore_engine_tree_for_cleanup(&data);
        mark_engine_parents_group_writable(&data, &bundle);
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(
            bundle.join("llama-server"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(
            bundle.join(".elastos-engine.json"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        let error = local_model_engine_receipt_identity(&data, &manifest)
            .err()
            .expect("identity must fail")
            .to_string();
        restore_engine_tree_for_cleanup(&data);
        assert!(
            error.contains("model engine parent is not protected"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_cache_metadata_clears_group_writable_parents() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = unix_engine_identity_fixture(tmp.path());
        mark_engine_parents_group_writable(&data, &bundle);
        let component = &manifest.external["llama-server"];
        let platform = detect_platform();
        write_cache_metadata(
            &manifest,
            resolve_platform_info(component, &platform),
            &platform,
            "llama-server",
            &bundle,
        )
        .unwrap();
        for path in [
            data.join("libexec"),
            data.join("libexec/llama.cpp"),
            data.join("libexec/llama.cpp/fixture-v1"),
        ] {
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o022,
                0,
                "{}",
                path.display()
            );
        }
        restore_engine_tree_for_cleanup(&data);
    }

    #[cfg(unix)]
    #[test]
    fn verified_local_model_engine_rejects_group_writable_parents_without_chmod() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = unix_engine_identity_fixture(tmp.path());
        let component = &manifest.external["llama-server"];
        let platform = detect_platform();
        write_cache_metadata(
            &manifest,
            resolve_platform_info(component, &platform),
            &platform,
            "llama-server",
            &bundle,
        )
        .unwrap();
        restore_engine_tree_for_cleanup(&data);
        mark_engine_parents_group_writable(&data, &bundle);
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(
            bundle.join("llama-server"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(
            bundle.join(".elastos-engine.json"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        let libexec = data.join("libexec");
        let before = fs::metadata(&libexec).unwrap().permissions().mode() & 0o777;
        let error = verified_local_model_engine(&data, &manifest)
            .err()
            .expect("verification must stay read-only")
            .to_string();
        let after = fs::metadata(&libexec).unwrap().permissions().mode() & 0o777;
        restore_engine_tree_for_cleanup(&data);
        assert!(
            error.contains("model engine parent is not protected"),
            "{error}"
        );
        assert_eq!(before, 0o775);
        assert_eq!(after, 0o775);
    }

    #[cfg(unix)]
    #[test]
    fn verified_local_model_engine_accepts_a_nested_binary_path() {
        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) =
            unix_engine_identity_fixture_with_binary(tmp.path(), "bin/llama-server");
        let component = &manifest.external["llama-server"];
        let platform = detect_platform();
        write_cache_metadata(
            &manifest,
            resolve_platform_info(component, &platform),
            &platform,
            "llama-server",
            &bundle,
        )
        .unwrap();
        let identity = verified_local_model_engine(&data, &manifest)
            .expect("configured install_path remains the receipt bundle root");
        let expected = bundle.canonicalize().unwrap().join("bin/llama-server");
        restore_engine_tree_for_cleanup(&data);
        assert_eq!(identity.path, expected);
    }

    #[cfg(unix)]
    #[test]
    fn protect_engine_parents_rejects_symlink_escape_without_mutating_outside() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let victim = tmp.path().join("victim");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&victim).unwrap();
        let sentinel = victim.join("sentinel");
        fs::write(&sentinel, b"outside-bytes").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o775)).unwrap();
        symlink(&victim, data.join("libexec")).unwrap();
        let platform = detect_platform();
        let install_path = format!("libexec/llama.cpp/fixture-v1/{platform}");
        let dest = data.join(&install_path);
        let error = protect_local_model_engine_install_parents(&dest, &install_path)
            .expect_err("protect must reject an aliased install parent")
            .to_string();
        let victim_mode = fs::metadata(&victim).unwrap().permissions().mode() & 0o777;
        let sentinel_bytes = fs::read(&sentinel).unwrap();
        assert!(
            error.contains("model engine parent is not protected"),
            "{error}"
        );
        assert_eq!(victim_mode, 0o775);
        assert_eq!(sentinel_bytes, b"outside-bytes");
    }

    #[cfg(target_os = "macos")]
    fn llama_bundle_fixture(root: &Path) -> (ComponentsManifest, PathBuf, PathBuf) {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let data = root.join("data");
        let bundle = data.join("libexec/llama.cpp/fixture-v1/darwin-arm64");
        fs::create_dir_all(&bundle).unwrap();
        fs::write(bundle.join("libfixture.dylib"), b"fixture dylib\n").unwrap();
        fs::write(bundle.join("llama-server"), b"fixture llama-server\n").unwrap();
        fs::set_permissions(
            bundle.join("llama-server"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink("libfixture.dylib", bundle.join("libllama.dylib")).unwrap();
        let model = data.join("models/stable.gguf");
        fs::create_dir_all(model.parent().unwrap()).unwrap();
        fs::write(&model, b"stable model\n").unwrap();
        let manifest = serde_json::from_value(serde_json::json!({
            "external": {
                "llama-server": {
                    "version": "fixture-v1",
                    "platforms": {"darwin-arm64": {
                        "url": "https://fixture.invalid/llama.tar.gz",
                        "checksum": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "extract_path": "llama-fixture-v1",
                        "install_path": "libexec/llama.cpp/fixture-v1/darwin-arm64",
                        "binary_path": "llama-server",
                        "strategy": "prebuilt"
                    }}
                },
                "model-qwen3.5-9b": {
                    "description": "stable fixture",
                    "platforms": {"*": {
                        "url": "https://fixture.invalid/stable.gguf",
                        "checksum": compute_sha256_checksum(&model).unwrap(),
                        "install_path": "models/stable.gguf"
                    }}
                }
            },
            "profiles": {}
        }))
        .unwrap();
        (manifest, data, bundle)
    }

    #[cfg(target_os = "macos")]
    fn write_fetch_fixture_receipt(bundle: &Path) {
        use std::os::unix::fs::PermissionsExt;

        fs::write(
            bundle.join(".elastos-engine.json"),
            serde_json::to_vec(&serde_json::json!({
                "archive_sha256": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "entries": [
                    {"path": "libfixture.dylib", "sha256": compute_sha256_checksum(&bundle.join("libfixture.dylib")).unwrap(), "type": "file"},
                    {"path": "libllama.dylib", "target": "libfixture.dylib", "type": "symlink"},
                    {"path": "llama-server", "sha256": compute_sha256_checksum(&bundle.join("llama-server")).unwrap(), "type": "file"}
                ],
                "platform": "darwin-arm64",
                "schema": "elastos.local-model-engine/v2",
                "version": "fixture-v1"
            }))
            .unwrap(),
        )
        .unwrap();
        for (path, mode) in [
            (bundle.join("libfixture.dylib"), 0o400),
            (bundle.join("llama-server"), 0o500),
            (bundle.join(".elastos-engine.json"), 0o400),
            (bundle.to_path_buf(), 0o500),
        ] {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fetch_llama_bundle_has_exact_inventory_for_runtime_setup() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = llama_bundle_fixture(tmp.path());
        write_fetch_fixture_receipt(&bundle);
        let component = &manifest.external["llama-server"];
        let state = component_install_state_for_name(
            &manifest,
            &data,
            "llama-server",
            component,
            resolve_platform_info(component, "darwin-arm64"),
        );
        assert_eq!(state, InstallState::Installed);
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(bundle.join("unexpected.dylib"), b"unexpected\n").unwrap();
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(matches!(
            component_install_state_for_name(
                &manifest,
                &data,
                "llama-server",
                component,
                resolve_platform_info(component, "darwin-arm64"),
            ),
            InstallState::Stale(_)
        ));
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(bundle.join("unexpected.dylib")).unwrap();
        let library = bundle.join("libfixture.dylib");
        fs::set_permissions(&library, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&library, b"changed library\n").unwrap();
        fs::set_permissions(&library, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(matches!(
            component_install_state_for_name(
                &manifest,
                &data,
                "llama-server",
                component,
                resolve_platform_info(component, "darwin-arm64"),
            ),
            InstallState::Stale(_)
        ));
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Setup publishes the new engine folder, then writes the receipt. A cut
    /// between those two steps must leave a usable engine.
    #[cfg(unix)]
    #[test]
    fn a_cut_engine_renewal_leaves_a_usable_engine() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = unix_engine_identity_fixture(tmp.path());
        let platform = detect_platform();
        let component = &manifest.external["llama-server"];
        let info = resolve_platform_info(component, &platform).unwrap();
        write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle).unwrap();
        local_model_engine_receipt::verify(
            &bundle,
            "fixture-v1",
            &platform,
            info.checksum.as_deref().unwrap(),
            "llama-server",
        )
        .unwrap();

        let replacement = tmp.path().join("replacement");
        fs::create_dir_all(&replacement).unwrap();
        fs::write(
            replacement.join("llama-server"),
            b"replacement llama-server\n",
        )
        .unwrap();
        fs::set_permissions(
            replacement.join("llama-server"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        // Setup copies the new engine beside the installed one. The receipt is
        // written only afterwards; a stop here is the cut.
        stage_local_model_engine(&replacement, &bundle).unwrap();
        let usable = local_model_engine_receipt::verify(
            &bundle,
            "fixture-v1",
            &platform,
            info.checksum.as_deref().unwrap(),
            "llama-server",
        )
        .is_ok();
        write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle).unwrap();
        let renewed = fs::read(bundle.join("llama-server")).unwrap();
        restore_engine_tree_for_cleanup(&data);
        restore_engine_tree_for_cleanup(&replacement);
        assert!(
            usable,
            "a cut after the engine folder was exchanged left no usable engine"
        );
        assert_eq!(renewed, b"replacement llama-server\n");
    }

    #[cfg(unix)]
    #[test]
    fn sealed_engine_tree_replaces_and_uninstalls_without_leftovers() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let (manifest, data, bundle) = unix_engine_identity_fixture(tmp.path());
        let platform = detect_platform();
        let component = &manifest.external["llama-server"];
        let info = resolve_platform_info(component, &platform).unwrap();
        local_model_engine_receipt::write(
            &bundle,
            "fixture-v1",
            &platform,
            info.checksum.as_deref().unwrap(),
            "llama-server",
        )
        .unwrap();
        let replacement = tmp.path().join("replacement");
        fs::create_dir_all(&replacement).unwrap();
        fs::write(
            replacement.join("llama-server"),
            b"replacement llama-server\n",
        )
        .unwrap();
        fs::set_permissions(
            replacement.join("llama-server"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(
            bundle.join("llama-server"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(
            bundle.join(".elastos-engine.json"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        let stale_replace =
            replacement_scratch(bundle.parent().unwrap(), bundle.file_name().unwrap());
        fs::create_dir_all(&stale_replace).unwrap();
        fs::write(stale_replace.join("llama-server"), b"stale replace\n").unwrap();
        fs::set_permissions(
            stale_replace.join("llama-server"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(&stale_replace, fs::Permissions::from_mode(0o500)).unwrap();
        let stale_tombstone =
            local_model_engine_receipt::removal_tombstone(&stale_replace).unwrap();
        fs::create_dir_all(&stale_tombstone).unwrap();
        fs::write(stale_tombstone.join("llama-server"), b"stale tombstone\n").unwrap();
        fs::set_permissions(
            stale_tombstone.join("llama-server"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        fs::set_permissions(&stale_tombstone, fs::Permissions::from_mode(0o500)).unwrap();
        atomic_copy_dir(&replacement, &bundle).expect("sealed bundle must replace");
        assert!(!stale_replace.exists());
        assert!(!stale_tombstone.exists());
        write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle)
            .expect("replacement bundle must re-seal cleanly");
        local_model_engine_receipt::verify(
            &bundle,
            "fixture-v1",
            &platform,
            info.checksum.as_deref().unwrap(),
            "llama-server",
        )
        .expect("receipt must stay valid after replacement");
        assert_eq!(
            fs::read(bundle.join("llama-server")).unwrap(),
            b"replacement llama-server\n"
        );
        let parent = bundle.parent().unwrap();
        assert!(
            !parent
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .any(|name| name
                    .to_string_lossy()
                    .starts_with(local_model_engine_receipt::REMOVAL_PREFIX)),
            "replacement must not leave tombstones"
        );
        local_model_engine_receipt::remove_protected_tree(&bundle)
            .expect("sealed bundle must uninstall");
        assert!(!bundle.exists());
        assert!(
            !parent
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .any(|name| name
                    .to_string_lossy()
                    .starts_with(local_model_engine_receipt::REMOVAL_PREFIX)),
            "uninstall must not leave tombstones"
        );
        restore_engine_tree_for_cleanup(&data);
    }

    #[test]
    fn test_component_install_state_detects_stale_extracted_bundle_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let install_root = tmp.path().join("capsules/home-cli");
        fs::create_dir_all(&install_root).unwrap();
        fs::write(
            install_root.join("capsule.json"),
            b"{\"name\":\"home-cli\"}",
        )
        .unwrap();

        let mut platforms = HashMap::new();
        platforms.insert(
            "linux-amd64".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: Some("QmNewHomeCli".to_string()),
                release_path: Some("home-cli.tar.gz".to_string()),
                checksum: Some("sha256:new-home-cli-archive".to_string()),
                extract_path: Some("home-cli".to_string()),
                install_path: Some("capsules/home-cli".to_string()),
                binary_path: None,
                strategy: None,
                source: None,
                note: None,
                size: Some(1234),
            },
        );
        let component = Component {
            extra: Default::default(),
            version: Some("0.1.0".to_string()),
            install_path: Some("capsules/home-cli".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms,
        };
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {
                "home-cli": {
                    "version": "0.1.0",
                    "install_path": "capsules/home-cli",
                    "platforms": {
                        "linux-amd64": {
                            "cid": "QmNewHomeCli",
                            "release_path": "home-cli.tar.gz",
                            "checksum": "sha256:new-home-cli-archive",
                            "extract_path": "home-cli",
                            "install_path": "capsules/home-cli"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap();

        assert_eq!(
            component_install_state_for_name(
                &manifest,
                tmp.path(),
                "home-cli",
                &component,
                resolve_platform_info(&component, "linux-amd64")
            ),
            InstallState::Stale("extracted bundle CID metadata missing or stale".to_string())
        );
    }

    fn provider_component_with_capsule_metadata() -> Component {
        let mut platforms = HashMap::new();
        platforms.insert(
            "linux-amd64".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: None,
                release_path: Some("object-provider-linux-amd64".to_string()),
                checksum: None,
                extract_path: None,
                install_path: Some("bin/object-provider".to_string()),
                binary_path: None,
                strategy: None,
                source: None,
                note: None,
                size: None,
            },
        );
        let mut capsule_platforms = HashMap::new();
        capsule_platforms.insert(
            "*".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: Some(
                    "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi".to_string(),
                ),
                release_path: Some("object-provider-capsule-metadata.tar.gz".to_string()),
                checksum: Some(
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                        .to_string(),
                ),
                extract_path: Some("object-provider".to_string()),
                install_path: Some("capsules/object-provider".to_string()),
                binary_path: None,
                strategy: None,
                source: None,
                note: None,
                size: Some(123),
            },
        );
        Component {
            extra: Default::default(),
            version: None,
            install_path: Some("bin/object-provider".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: Some(ProviderRuntime {
                role: ProviderRuntimeRole::Provider,
                substrate: ProviderRuntimeSubstrate::Native,
                runtime_abi: ProviderRuntimeAbi::ProviderStdioV1,
                execution: ProviderRuntimeExecution::NativeProvider,
                provides: "elastos://object/*".to_string(),
                runtime_only: false,
            }),
            capsule_metadata: Some(ComponentCapsuleMetadata {
                extra: Default::default(),
                install_path: Some("capsules/object-provider".to_string()),
                platforms: capsule_platforms,
            }),
            platforms,
        }
    }

    #[test]
    fn passive_capsule_metadata_admits_content_without_provider_authority() {
        let tmp = tempfile::tempdir().unwrap();
        let mut component = provider_component_with_capsule_metadata();
        component.provider_runtime = None;
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.40.1",
            "role": "content", "type": "data", "projections": ["content"],
            "entrypoint": "ipfs"
        });
        fs::write(tmp.path().join("ipfs"), b"packaged kubo").unwrap();
        fs::write(
            tmp.path().join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert_eq!(
            installed_component_capsule_metadata_stale_reason("kubo", &component, tmp.path()),
            None
        );

        for (field, value) in [
            ("name", serde_json::json!("another-component")),
            ("role", serde_json::json!("provider")),
            ("type", serde_json::json!("wasm")),
            (
                "runtime_abi",
                serde_json::json!("elastos.provider-stdio/v1"),
            ),
            ("execution", serde_json::json!("native-provider")),
            ("capabilities", serde_json::json!(["elastos://object/*"])),
            ("permissions", serde_json::json!({"storage": ["shared"]})),
            ("entrypoint", serde_json::json!("../outside")),
            ("entrypoint", serde_json::json!("missing")),
        ] {
            let mut refused = manifest.clone();
            refused[field] = value;
            fs::write(
                tmp.path().join("capsule.json"),
                serde_json::to_vec(&refused).unwrap(),
            )
            .unwrap();
            assert!(
                installed_component_capsule_metadata_stale_reason("kubo", &component, tmp.path())
                    .is_some(),
                "{field}"
            );
        }
        fs::write(
            tmp.path().join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::remove_file(tmp.path().join("ipfs")).unwrap();
        std::os::unix::fs::symlink("capsule.json", tmp.path().join("ipfs")).unwrap();
        assert!(
            installed_component_capsule_metadata_stale_reason("kubo", &component, tmp.path())
                .is_some()
        );
    }

    /// Installed content states no asks: the same metadata that is admitted
    /// without one is refused as not passive with one, and for that reason,
    /// not because the ask itself is malformed.
    #[test]
    fn installed_content_metadata_with_an_ask_is_not_passive() {
        let tmp = tempfile::tempdir().unwrap();
        let mut component = provider_component_with_capsule_metadata();
        component.provider_runtime = None;
        let mut manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.40.1",
            "role": "content", "type": "data", "projections": ["content"],
            "entrypoint": "ipfs"
        });
        fs::write(tmp.path().join("ipfs"), b"packaged kubo").unwrap();
        let reason = |manifest: &serde_json::Value| {
            fs::write(
                tmp.path().join("capsule.json"),
                serde_json::to_vec(manifest).unwrap(),
            )
            .unwrap();
            installed_component_capsule_metadata_stale_reason("kubo", &component, tmp.path())
        };
        assert_eq!(reason(&manifest), None);
        manifest["asks"] =
            serde_json::json!([{"resource": "elastos://did/*", "actions": ["read"]}]);
        assert_eq!(
            reason(&manifest).as_deref(),
            Some("capsule metadata must be passive content/data")
        );
    }

    #[test]
    fn provider_capsule_metadata_keeps_role_and_icon_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let component = provider_component_with_capsule_metadata();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../capsules/object-provider/capsule.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
        fs::write(
            tmp.path().join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(installed_component_capsule_metadata_stale_reason(
            "object-provider",
            &component,
            tmp.path()
        )
        .is_some());
        fs::create_dir(tmp.path().join("icons")).unwrap();
        for size in PROVIDER_ICON_SIZES {
            fs::write(tmp.path().join(format!("icons/icon-{size}.png")), b"icon").unwrap();
        }
        assert_eq!(
            installed_component_capsule_metadata_stale_reason(
                "object-provider",
                &component,
                tmp.path()
            ),
            None
        );
        manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "object-provider", "version": "0.2.0",
            "role": "content", "type": "data", "entrypoint": "payload"
        });
        fs::write(tmp.path().join("payload"), b"passive downgrade").unwrap();
        fs::write(
            tmp.path().join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(installed_component_capsule_metadata_stale_reason(
            "object-provider",
            &component,
            tmp.path()
        )
        .is_some());
    }

    #[test]
    fn installed_provider_binary_still_refreshes_missing_capsule_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let component = provider_component_with_capsule_metadata();
        let binary_path = tmp.path().join("bin/object-provider");
        fs::create_dir_all(binary_path.parent().unwrap()).unwrap();
        fs::write(&binary_path, b"object-provider").unwrap();
        let manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::new(),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };

        assert_eq!(
            component_install_state_for_name(
                &manifest,
                tmp.path(),
                "object-provider",
                &component,
                resolve_platform_info(&component, "linux-amd64")
            ),
            InstallState::Installed
        );
        assert_eq!(
            effective_component_install_state_for_name(
                &manifest,
                tmp.path(),
                "object-provider",
                &component,
                resolve_platform_info(&component, "linux-amd64"),
                "linux-amd64"
            ),
            InstallState::Stale(
                "provider capsule metadata missing from installed bundle".to_string()
            )
        );
    }

    #[test]
    fn provider_capsule_metadata_requires_capsule_manifest_even_with_cache_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let component = provider_component_with_capsule_metadata();
        let install_root = tmp.path().join("capsules/object-provider");
        fs::create_dir_all(&install_root).unwrap();
        fs::write(
            install_root.join(CACHED_CID_FILE),
            "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi\n",
        )
        .unwrap();
        fs::write(
            install_root.join(CACHED_ARTIFACT_SHA_FILE),
            "sha256:1111111111111111111111111111111111111111111111111111111111111111\n",
        )
        .unwrap();

        match capsule_metadata_install_state_for_name(
            tmp.path(),
            "object-provider",
            &component,
            "linux-amd64",
        ) {
            Some(InstallState::Stale(reason)) => {
                assert!(reason.starts_with("capsule metadata is unreadable:"));
            }
            other => panic!("unexpected provider capsule metadata state: {other:?}"),
        }
    }

    #[tokio::test]
    async fn metadata_only_component_update_does_not_refresh_provider_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let binary_path = tmp.path().join("bin/object-provider");
        fs::create_dir_all(binary_path.parent().unwrap()).unwrap();
        fs::write(&binary_path, b"unchanged-provider-binary").unwrap();

        let old_component = provider_component_with_capsule_metadata();
        let mut new_component = old_component.clone();
        let metadata = new_component.capsule_metadata.as_mut().unwrap();
        let metadata_platform = metadata.platforms.get_mut("*").unwrap();
        metadata_platform.cid = None;
        metadata_platform.release_path = None;
        metadata_platform.checksum = Some(
            "sha256:2222222222222222222222222222222222222222222222222222222222222222".to_string(),
        );

        assert_eq!(
            component_signature(Some(&old_component), "linux-amd64"),
            component_signature(Some(&new_component), "linux-amd64")
        );
        assert!(component_capsule_metadata_changed(
            Some(&old_component),
            &new_component,
            "linux-amd64"
        ));

        let old_manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::from([("object-provider".to_string(), old_component)]),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };
        let new_manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::from([("object-provider".to_string(), new_component)]),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };
        let err = refresh_installed_components_for_update(
            tmp.path(),
            Some(&serde_json::to_vec(&old_manifest).unwrap()),
            &serde_json::to_vec(&new_manifest).unwrap(),
            "linux-amd64",
            &crate::capsule_record::UpdateRecords::default(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("release_path is required"));
        assert_eq!(fs::read(binary_path).unwrap(), b"unchanged-provider-binary");
    }

    #[tokio::test]
    async fn metadata_only_component_update_skips_absent_provider_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let mut new_component = provider_component_with_capsule_metadata();
        let platform = new_component.platforms.get_mut("linux-amd64").unwrap();
        platform.cid = Some(catalog_head_cid(b"fixture-provider").unwrap());
        platform.size = Some(16);
        platform.checksum = Some(format!(
            "sha256:{:x}",
            sha2::Sha256::digest(b"fixture-provider")
        ));
        new_component
            .capsule_metadata
            .as_mut()
            .unwrap()
            .platforms
            .get_mut("*")
            .unwrap()
            .size = Some(1);
        let mut old_component = new_component.clone();
        old_component.capsule_metadata = None;
        let old_manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::from([("object-provider".to_string(), old_component)]),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };
        let new_manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::from([("object-provider".to_string(), new_component)]),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };

        let refreshed = refresh_installed_components_for_update(
            tmp.path(),
            Some(&serde_json::to_vec(&old_manifest).unwrap()),
            &serde_json::to_vec(&new_manifest).unwrap(),
            "linux-amd64",
            &pinned_update(&serde_json::to_vec(&new_manifest).unwrap()),
        )
        .await
        .unwrap();

        assert!(refreshed.is_empty());
        assert!(!tmp.path().join("capsules/object-provider").exists());
    }

    #[tokio::test]
    async fn ensure_capsule_component_rejects_missing_package_cid_when_materialization_required() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "marketplace": {
                        "install_path": "capsules/marketplace",
                        "platforms": {
                            "*": {
                                "release_path": "marketplace.tar.gz",
                                "extract_path": "marketplace",
                                "install_path": "capsules/marketplace",
                                "checksum": "sha256:archive"
                            }
                        }
                    }
                },
                "capsules": {
                    "marketplace": {
                        "cid": "",
                        "sha256": "sha256:archive"
                    }
                },
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let err = ensure_capsule_component_for_home_launch(tmp.path(), "marketplace")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("missing package CID"));
    }

    #[tokio::test]
    async fn ensure_capsule_component_rejects_registry_checksum_mismatch_before_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "marketplace": {
                        "install_path": "capsules/marketplace",
                        "platforms": {
                            "*": {
                                "release_path": "marketplace.tar.gz",
                                "extract_path": "marketplace",
                                "install_path": "capsules/marketplace",
                                "checksum": "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                            }
                        }
                    }
                },
                "capsules": {
                    "marketplace": {
                        "cid": "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                        "sha256": "2222222222222222222222222222222222222222222222222222222222222222"
                    }
                },
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let err = ensure_capsule_component_for_home_launch(tmp.path(), "marketplace")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("does not match"));
    }

    #[tokio::test]
    async fn ensure_capsule_component_rejects_platform_cid_mismatch_before_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "marketplace": {
                        "install_path": "capsules/marketplace",
                        "platforms": {
                            "*": {
                                "cid": "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                                "release_path": "marketplace.tar.gz",
                                "extract_path": "marketplace",
                                "install_path": "capsules/marketplace",
                                "checksum": "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                            }
                        }
                    }
                },
                "capsules": {
                    "marketplace": {
                        "cid": "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                        "sha256": "1111111111111111111111111111111111111111111111111111111111111111"
                    }
                },
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let err = ensure_capsule_component_for_home_launch(tmp.path(), "marketplace")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("platform package CID"));
    }

    /// A release names an external capsule `capsules` at install path
    /// `capsules`. Launching it refuses by name before anything is admitted or
    /// fetched: the whole capsules folder is never one capsule's destination.
    #[tokio::test]
    async fn home_launch_refuses_a_capsule_that_is_the_whole_capsules_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        fs::create_dir_all(data.join("capsules/kept")).unwrap();
        fs::write(data.join("capsules/kept/capsule.json"), b"{}").unwrap();
        fs::write(data.join("capsules/install-cids.json"), b"{}").unwrap();
        let cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        let sha256 = "1".repeat(64);
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external": {"capsules": {"install_path": "capsules", "platforms": {"*": {
                    "cid": cid, "release_path": "capsules.tar.gz", "extract_path": "capsules",
                    "install_path": "capsules", "checksum": format!("sha256:{sha256}")
                }}}},
                "capsules": {"capsules": {"cid": cid, "sha256": sha256}},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let before = tree_snapshot(data);
        let error = ensure_capsule_component_for_home_launch(data, "capsules")
            .await
            .expect_err("a launch took the whole capsules folder");
        assert!(
            format!("{error:#}").contains("capsules install path capsules is refused"),
            "{error:#}"
        );
        assert_eq!(tree_snapshot(data), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_capsule_component_keeps_installed_source_capsule_without_registry_identity() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("config.toml"), "dev_mode = true").unwrap();
        let install_root = tmp.path().join("capsules/marketplace");
        fs::create_dir_all(&install_root).unwrap();
        fs::write(
            install_root.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "marketplace",
                "version": "0.1.0",
                "description": "Marketplace",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "entrypoint": "marketplace.wasm"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(install_root.join("marketplace.wasm"), b"\0asm").unwrap();
        fs::write(
            tmp.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "marketplace": {
                        "install_path": "capsules/marketplace",
                        "platforms": {
                            "*": {
                                "release_path": "marketplace.tar.gz",
                                "extract_path": "marketplace",
                                "install_path": "capsules/marketplace"
                            }
                        }
                    }
                },
                "capsules": {
                    "marketplace": {
                        "cid": "",
                        "sha256": ""
                    }
                },
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        record_install_cid(tmp.path(), &install_root, &install_root);
        let ensure = ensure_capsule_component_for_home_launch(tmp.path(), "marketplace")
            .await
            .unwrap();
        assert_eq!(ensure.status, "installed");
        // An installed capsule folder keeps the Home's record of its walk CID.
        let walked = crate::stage_cmd::bundle_cid(&install_root).unwrap();
        assert_eq!(
            recorded_install_cid(tmp.path(), &install_root).as_deref(),
            Some(walked.as_str())
        );
        assert_eq!(
            fs::read(install_root.join("marketplace.wasm")).unwrap(),
            b"\0asm"
        );
    }

    /// A folder named as the current directory still has the record path of
    /// the folder it names, so a start in that directory can be recorded.
    #[test]
    fn install_cid_record_names_a_folder_named_as_the_current_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("capsules/marketplace");
        fs::create_dir_all(&folder).unwrap();
        let record = install_cid_record(&folder.join(".")).unwrap();
        assert_eq!(
            record,
            tmp.path().join("capsules/.marketplace.elastos-install-cid")
        );
        assert_eq!(
            install_cid_record(Path::new(".")).unwrap(),
            install_cid_record(&std::env::current_dir().unwrap()).unwrap()
        );
    }

    #[test]
    fn concurrent_install_cid_writes_keep_every_row() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("capsules")).unwrap();
        let barrier = std::sync::Barrier::new(32);
        let data = tmp.path();
        std::thread::scope(|scope| {
            for i in 0..32 {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    let dir = data.join(format!("capsules/{i}"));
                    write_install_cid_ledger(data, &dir, Some("cid")).unwrap();
                });
            }
        });
        assert_eq!(read_install_cid_ledger(tmp.path()).len(), 32);
    }

    /// A component with one empty `run`, as bytes.
    #[cfg(unix)]
    fn quiet_component() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("component text")
    }

    #[cfg(unix)]
    fn component_manifest_json(name: &str) -> String {
        format!(
            r#"{{
                "schema": "elastos.capsule/v1",
                "version": "0.1.0",
                "name": "{name}",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": "{}",
                "wit_world_sha256": "{}",
                "execution": "component",
                "projections": ["cli"],
                "entrypoint": "app.component.wasm"
            }}"#,
            elastos_common::ELASTOS_BUS_V1_CONTRACT,
            elastos_common::elastos_bus_v1_wit_sha256()
        )
    }

    /// Write one signed component folder at `dir`: the manifest, the
    /// entrypoint named by it, and the signature over both.
    #[cfg(unix)]
    fn signed_component_folder(
        dir: &Path,
        name: &str,
        key: &elastos_runtime::signature::SigningKey,
    ) -> Vec<u8> {
        fs::create_dir_all(dir).unwrap();
        let component = quiet_component();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json(name)).unwrap();
        elastos_runtime::signature::sign_capsule(
            key,
            &mut manifest,
            &elastos_runtime::signature::hash_content(&component),
        )
        .unwrap();
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("app.component.wasm"), &component).unwrap();
        component
    }

    /// A component the setup install loop writes starts on a Home outside dev
    /// mode because that install leaves the Home's record of its walk CID.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fresh_setup_install_starts_on_a_non_dev_home() {
        let _guard = ENV_LOCK.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let platform = detect_platform();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[81; 32]);
        let name = "setup-fresh";
        let package = tmp.path().join("package");
        let folder = package.join(name);
        signed_component_folder(&folder, name, &key);
        let archive = tmp.path().join("setup-fresh.tar.gz");
        assert!(Command::new("tar")
            .args(["czf", archive.to_str().unwrap(), "-C"])
            .arg(&package)
            .arg(name)
            .status()
            .unwrap()
            .success());
        let bytes = fs::read(&archive).unwrap();
        let (server, serving, info) =
            carrier_component_download_fixture(&data, "setup-fresh.tar.gz", bytes).await;
        let mut row = info.clone();
        row.extract_path = Some(name.to_string());
        row.install_path = Some(format!("capsules/{name}"));
        let mut platform_rows = serde_json::Map::new();
        platform_rows.insert(platform.clone(), serde_json::to_value(&row).unwrap());
        let mut external = serde_json::Map::new();
        external.insert(
            name.to_string(),
            serde_json::json!({
                "install_path": format!("capsules/{name}"),
                "platforms": platform_rows
            }),
        );
        let mut capsules = serde_json::Map::new();
        capsules.insert(
            name.to_string(),
            serde_json::json!({
                "cid": info.cid.clone().unwrap_or_default(),
                "sha256": info
                    .checksum
                    .as_deref()
                    .unwrap_or_default()
                    .trim_start_matches("sha256:")
            }),
        );
        let manifest_path = tmp.path().join("components-source.json");
        fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": external, "capsules": capsules, "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, &manifest_path);

        let result = run_with_data_dir(
            data.clone(),
            None,
            vec![name.to_string()],
            vec![],
            false,
            false,
            None,
        )
        .await;
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
        result.expect("the setup install writes the component folder");
        server.close().await;
        serving.await.unwrap();

        let installed = data.join(format!("capsules/{name}"));
        let walked = crate::stage_cmd::bundle_cid(&installed).unwrap();
        assert_eq!(
            recorded_install_cid(&data, &installed).as_deref(),
            Some(walked.as_str()),
            "the setup install leaves the Home's record"
        );

        let storage = Arc::new(LocalFSProvider::new(data.clone()).await.unwrap());
        let runtime = crate::runtime::Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        runtime
            .configure_capsule_admission(
                &data,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let (handle, _signer) = runtime
            .run_local_with_signer(&installed, Vec::new(), None)
            .await
            .expect("a component the setup install wrote starts outside dev mode");
        assert_eq!(handle.manifest.name, name);
    }

    /// A component already at its install path and without a record gets one
    /// from the installed path and from a setup run, so it starts on a Home
    /// outside dev mode.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_already_installed_component_keeps_its_prior_record_state() {
        let _guard = ENV_LOCK.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let platform = detect_platform();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[82; 32]);
        let name = "setup-installed";
        let folder = data.join(format!("capsules/{name}"));
        signed_component_folder(&folder, name, &key);
        fs::write(data.join("config.toml"), "dev_mode = true").unwrap();
        let cid = "setup-installed-cid";
        let sha = "testsha";
        fs::write(folder.join(CACHED_CID_FILE), format!("{cid}\n")).unwrap();
        fs::write(folder.join(CACHED_ARTIFACT_SHA_FILE), format!("{sha}\n")).unwrap();
        let mut platform_rows = serde_json::Map::new();
        platform_rows.insert(
            platform.clone(),
            serde_json::json!({
                "install_path": format!("capsules/{name}"),
                "extract_path": name,
                "cid": cid,
                "checksum": format!("sha256:{sha}")
            }),
        );
        let mut external = serde_json::Map::new();
        external.insert(
            name.to_string(),
            serde_json::json!({
                "install_path": format!("capsules/{name}"),
                "platforms": platform_rows
            }),
        );
        let mut capsules = serde_json::Map::new();
        capsules.insert(
            name.to_string(),
            serde_json::json!({"cid": cid, "sha256": sha}),
        );
        fs::write(
            data.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": external, "capsules": capsules, "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            recorded_install_cid(&data, &folder).is_none(),
            "the folder starts without a record"
        );

        let ensured = ensure_capsule_component_for_home_launch(&data, name)
            .await
            .unwrap();
        assert_eq!(ensured.status, "installed");
        let walked = crate::stage_cmd::bundle_cid(&folder).unwrap();
        assert!(recorded_install_cid(&data, &folder).is_none());
        record_install_cid(&data, &folder, &folder);
        assert_eq!(
            recorded_install_cid(&data, &folder).as_deref(),
            Some(walked.as_str()),
            "the installed path keeps the Home's record"
        );

        // A setup run over a folder it already has keeps the prior record state.
        write_install_cid_ledger(&data, &folder, None).unwrap();
        assert!(recorded_install_cid(&data, &folder).is_none());
        let original = std::env::var_os(COMPONENTS_MANIFEST_ENV);
        std::env::set_var(COMPONENTS_MANIFEST_ENV, data.join("components.json"));
        let setup = run_with_data_dir(
            data.clone(),
            None,
            vec![name.to_string()],
            vec![],
            false,
            false,
            None,
        )
        .await;
        match original {
            Some(value) => std::env::set_var(COMPONENTS_MANIFEST_ENV, value),
            None => std::env::remove_var(COMPONENTS_MANIFEST_ENV),
        }
        setup.expect("setup skips an already installed component");
        assert!(recorded_install_cid(&data, &folder).is_none());
        record_install_cid(&data, &folder, &folder);
        assert_eq!(
            recorded_install_cid(&data, &folder).as_deref(),
            Some(walked.as_str()),
            "a setup run over an installed component keeps the Home's record"
        );

        let storage = Arc::new(LocalFSProvider::new(data.clone()).await.unwrap());
        let runtime = crate::runtime::Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        runtime
            .configure_capsule_admission(
                &data,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let (handle, _signer) = runtime
            .run_local_with_signer(&folder, Vec::new(), None)
            .await
            .expect("an already installed component starts outside dev mode");
        assert_eq!(handle.manifest.name, name);
    }

    #[test]
    fn component_install_state_detects_installed_capsule_missing_runtime_entrypoint() {
        let tmp = tempfile::tempdir().unwrap();
        let install_root = tmp.path().join("capsules/marketplace");
        fs::create_dir_all(&install_root).unwrap();
        fs::write(
            install_root.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "marketplace",
                "version": "0.1.0",
                "description": "Marketplace",
                "author": "elastos",
                "role": "app",
                "type": "wasm",
                "entrypoint": "marketplace.wasm"
            }))
            .unwrap(),
        )
        .unwrap();
        let mut platforms = HashMap::new();
        platforms.insert(
            "*".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: None,
                release_path: Some("marketplace.tar.gz".to_string()),
                checksum: None,
                extract_path: Some("marketplace".to_string()),
                install_path: Some("capsules/marketplace".to_string()),
                binary_path: None,
                strategy: None,
                source: None,
                note: None,
                size: None,
            },
        );
        let component = Component {
            extra: Default::default(),
            version: None,
            install_path: Some("capsules/marketplace".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms,
        };
        let manifest = ComponentsManifest {
            extra: Default::default(),
            model_catalog: None,
            collaboration_network: None,
            external: HashMap::new(),
            capsules: HashMap::new(),
            profiles: HashMap::new(),
        };

        assert_eq!(
            component_install_state_for_name(
                &manifest,
                tmp.path(),
                "marketplace",
                &component,
                component.platforms.get("*"),
            ),
            InstallState::Stale(
                "capsule entrypoint missing from installed bundle: marketplace.wasm".to_string()
            )
        );
    }

    #[test]
    fn capsule_component_release_identity_accepts_direct_asset_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "marketplace": {
                        "install_path": "capsules/marketplace",
                        "platforms": {
                            "*": {
                                "cid": "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
                                "release_path": "marketplace.tar.gz",
                                "extract_path": "marketplace",
                                "install_path": "capsules/marketplace",
                                "checksum": "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                            }
                        }
                    }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(capsule_component_has_release_identity(
            tmp.path(),
            "marketplace"
        ));
    }

    #[test]
    fn validate_capsule_package_identity_accepts_direct_asset_metadata() {
        let platform_info = PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: Some("bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi".to_string()),
            release_path: Some("marketplace.tar.gz".to_string()),
            checksum: Some(
                "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                    .to_string(),
            ),
            extract_path: Some("marketplace".to_string()),
            install_path: Some("capsules/marketplace".to_string()),
            binary_path: None,
            strategy: None,
            source: None,
            note: None,
            size: None,
        };

        validate_capsule_package_identity("marketplace", None, &platform_info).unwrap();
    }

    #[test]
    fn test_verify_installed_component_binary_rejects_dev_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("dev-shell");
        fs::write(&path, b"dev-shell").unwrap();

        let err = verify_installed_component_binary(tmp.path(), "shell", &path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must resolve from an installed runtime path"));
    }

    #[test]
    fn test_verify_installed_component_binary_requires_checksum() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let platform = detect_platform();
        let bin_dir = data_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let install_path = bin_dir.join("shell");
        fs::write(&install_path, b"shell-binary").unwrap();
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "shell": {
                        "install_path": "bin/shell",
                        "platforms": {
                            platform: {
                                "checksum": "",
                                "url": "https://example.invalid/shell"
                            }
                        }
                    }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let err = verify_installed_component_binary(data_dir, "shell", &install_path)
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing checksum"));
    }

    /// A list on the disk that names the digest of a kernel is not the release.
    #[test]
    fn a_guest_kernel_outside_the_signed_release_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let kernel = home.path().join("bin/vmlinux");
        fs::create_dir(home.path().join("bin")).unwrap();
        fs::write(&kernel, b"ext4 virtio_blk virtio_pci").unwrap();
        let digest = hex::encode(sha2::Sha256::digest(fs::read(&kernel).unwrap()));
        let platform = detect_platform();
        let list = serde_json::json!({
            "external": {"vmlinux": {"install_path": "bin/vmlinux", "platforms": {platform: {
                "checksum": format!("sha256:{digest}"),
                "url": "https://example.invalid/vmlinux",
            }}}},
            "capsules": {}, "profiles": {},
        });
        fs::write(home.path().join("components.json"), list.to_string()).unwrap();
        verify_installed_component_binary(home.path(), "vmlinux", &kernel)
            .expect("the list on the disk names this file");
        let refusal = verify_guest_kernel_in(home.path(), &kernel).unwrap_err();
        assert!(
            refusal.to_string().contains("signed release"),
            "{refusal:#}"
        );
    }

    #[test]
    fn test_verify_installed_component_binary_verifies_checksum() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let platform = detect_platform();
        let bin_dir = data_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let install_path = bin_dir.join("shell");
        let bytes = b"shell-binary";
        fs::write(&install_path, bytes).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "external": {
                    "shell": {
                        "install_path": "bin/shell",
                        "platforms": {
                            platform.clone(): {
                                "checksum": checksum.clone(),
                                "url": "https://example.invalid/shell"
                            }
                        }
                    }
                },
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let result = verify_installed_component_binary(data_dir, "shell", &install_path).unwrap();
        assert_eq!(result, checksum);
    }

    /// A Home whose kubo was installed from one signed archive (binary and capsule
    /// metadata) before setup bound the executable record.
    #[cfg(unix)]
    fn archive_component_home_without_executable_record(
    ) -> (tempfile::TempDir, PathBuf, Vec<u8>, ComponentsManifest) {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("home");
        let platform = detect_platform();
        let src = tmp.path().join("kubo");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("ipfs"), b"extracted ipfs").unwrap();
        fs::write(
            src.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1", "name": "kubo", "version": "0.40.1",
                "role": "content", "type": "data", "projections": ["content"],
                "entrypoint": "ipfs"
            }))
            .unwrap(),
        )
        .unwrap();
        let archive = tmp.path().join("kubo.tar.gz");
        let packed = Command::new("tar")
            .args(["czf", archive.to_str().unwrap(), "-C"])
            .args([tmp.path().to_str().unwrap(), "kubo"])
            .status()
            .unwrap();
        assert!(packed.success());
        let bytes = fs::read(&archive).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(&bytes)));
        let archive_cid = catalog_head_cid(&bytes).unwrap();
        let manifest = serde_json::json!({
            "schema": "elastos.components/v1",
            "external": {"kubo": {
                "platforms": {platform.clone(): {
                    "release_path": "kubo.tar.gz", "extract_path": "kubo/ipfs",
                    "install_path": "bin/kubo", "checksum": checksum.clone(),
                    "size": bytes.len(), "cid": archive_cid.clone()
                }},
                "capsule_metadata": {"install_path": "capsules/kubo", "platforms": {platform.clone(): {
                    "release_path": "kubo.tar.gz", "extract_path": "kubo",
                    "install_path": "capsules/kubo", "checksum": checksum,
                    "size": bytes.len(), "cid": archive_cid
                }}}
            }},
            "capsules": {},
            "profiles": {}
        });
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let manifest: ComponentsManifest = serde_json::from_value(manifest).unwrap();
        let component = &manifest.external["kubo"];
        let info = resolve_platform_info(component, &platform).unwrap();
        let metadata = component.capsule_metadata.as_ref().unwrap();
        let metadata_info =
            resolve_component_capsule_metadata_platform_info(metadata, &platform).unwrap();
        let binary = data_dir.join("bin/kubo");
        let capsule = data_dir.join("capsules/kubo");
        extract_from_tarball(
            &data_dir,
            &bytes,
            &binary,
            &crate::capsule_record::AdmittedRow::for_test("fixture", info),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        extract_from_tarball(
            &data_dir,
            &bytes,
            &capsule,
            &crate::capsule_record::AdmittedRow::for_test("fixture", metadata_info),
        )
        .unwrap();
        write_platform_cache_metadata(metadata_info, &capsule).unwrap();
        (tmp, data_dir, bytes, manifest)
    }

    #[cfg(unix)]
    #[test]
    fn installed_archive_component_is_verified_by_its_bound_receipts() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        // These tests run `tar` from PATH, which another setup test clears under ENV_LOCK.
        let _guard = ENV_LOCK.blocking_lock();
        let (_tmp, data_dir, bytes, manifest) = archive_component_home_without_executable_record();
        let platform = detect_platform();
        let component = &manifest.external["kubo"];
        let metadata_info = resolve_component_capsule_metadata_platform_info(
            component.capsule_metadata.as_ref().unwrap(),
            &platform,
        )
        .unwrap();
        let checksum = metadata_info.checksum.clone().unwrap();
        let binary = data_dir.join("bin/kubo");
        let capsule = data_dir.join("capsules/kubo");
        let status = || verify_installed_component(&data_dir, "kubo", &binary);

        // Without the executable record setup refreshes the metadata.
        assert!(status().is_err());
        assert!(matches!(
            capsule_metadata_install_state_for_name(&data_dir, "kubo", component, &platform),
            Some(InstallState::Stale(_))
        ));
        // A fresh install binds the record from the same verified archive.
        extract_from_tarball(
            &data_dir,
            &bytes,
            &capsule,
            &crate::capsule_record::AdmittedRow::for_test("fixture", metadata_info),
        )
        .unwrap();
        write_platform_cache_metadata(metadata_info, &capsule).unwrap();
        write_archive_executable_receipt(component, &platform, metadata_info, &capsule).unwrap();
        assert!(matches!(
            capsule_metadata_install_state_for_name(&data_dir, "kubo", component, &platform),
            Some(InstallState::Installed)
        ));
        status().unwrap();
        // Launch and admission callers keep refusing an archive-extracted binary.
        assert!(verify_installed_component_binary(&data_dir, "kubo", &binary).is_err());

        fs::write(&binary, b"extracted ipfX").unwrap();
        assert!(status().is_err(), "changed binary bytes");
        fs::write(&binary, b"extracted ipfs").unwrap();
        status().unwrap();

        write_artifact_sha256_receipt(&capsule, &"0".repeat(64)).unwrap();
        assert!(status().is_err(), "changed archive receipt");
        write_artifact_sha256_receipt(&capsule, &checksum).unwrap();

        fs::set_permissions(&binary, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(status().is_err(), "non-executable binary");
        fs::remove_file(&binary).unwrap();
        symlink(capsule.join("ipfs"), &binary).unwrap();
        assert!(status().is_err(), "symlinked binary");
        fs::remove_file(&binary).unwrap();
        assert!(status().is_err(), "missing binary");
    }

    /// Release 2.0.2 does not install the New Desktop. A Home that updates from it
    /// gets the app, and one that has an older one gets that replaced. What a person
    /// shares comes with System: the Sharing app of an earlier version gets no update.
    #[test]
    fn a_home_from_2_0_2_gets_an_app_that_is_new_and_sharing_in_system() {
        let app = "home-desk";
        let release = |archive: &str, listed: bool| -> ComponentsManifest {
            let mut list: serde_json::Value =
                serde_json::from_str(include_str!("../../../../components.json")).unwrap();
            let row = &mut list["external"][app]["platforms"]["*"];
            row["checksum"] = serde_json::json!(format!("sha256:{}", archive.repeat(64)));
            let home = list["profiles"]["home"]["components"].as_array_mut();
            let home = home.unwrap();
            assert!(home.contains(&serde_json::json!(app)), "every Home has it");
            home.retain(|name| listed || name != app);
            serde_json::from_value(list).unwrap()
        };
        let (old, new) = (release("a", false), release("b", true));
        let gets = |data_dir: &Path, new: &ComponentsManifest, app: &str| {
            let records = crate::capsule_record::UpdateRecords::default();
            let platform = detect_platform();
            let plan = plan_update_support(data_dir, &old, new, &platform, true, &records);
            let plan = plan.expect("support plan");
            plan.iter().any(|item| item.name == app && item.artifact)
        };
        let gets_it = |data_dir: &Path, new: &ComponentsManifest| gets(data_dir, new, app);
        let home = tempfile::tempdir().unwrap();
        assert!(gets_it(home.path(), &new));
        assert!(!gets_it(home.path(), &release("b", false)));
        let page = home.path().join("capsules").join(app);
        fs::create_dir_all(page.join("browser")).unwrap();
        fs::write(page.join("capsule.json"), "{}").unwrap();
        fs::write(page.join("browser/index.html"), "the old page").unwrap();
        assert!(gets_it(home.path(), &new));
        let sharing = crate::api::gateway::SHARING_APP;
        let before = home.path().join("capsules").join(sharing);
        fs::create_dir_all(&before).unwrap();
        fs::write(before.join("capsule.json"), "{}").unwrap();
        assert!(!gets(home.path(), &new, sharing));
        assert!(new.profiles["home"]
            .components
            .iter()
            .any(|name| name == "system"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unchanged_update_binds_a_missing_archive_executable_record_once() {
        use std::future::Future;
        use std::pin::Pin;

        struct Owner;
        impl crate::update::RestartOwner for Owner {
            fn started_home_runs(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
                Ok(())
            }
            fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn plan(
                &self,
                _: String,
                _: &str,
                _: &str,
            ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
                unreachable!("staging does not plan a restart")
            }
            fn start<'a>(
                &'a mut self,
                _: &'a crate::install_transaction::InstallTransaction,
                _: crate::install_transaction::RestartRecord,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                unreachable!("staging does not start a host")
            }
            fn stop<'a>(
                &'a mut self,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                unreachable!("staging does not stop a host")
            }
        }

        let _guard = ENV_LOCK.lock().await;
        // The signed archive CID wins over the release name for both CID codecs.
        for raw_archive_cid in [false, true] {
            let (_tmp, data_dir, bytes, manifest) =
                archive_component_home_without_executable_record();
            let platform = detect_platform();
            let binary = data_dir.join("bin/kubo");
            let plan = |data_dir: &Path| {
                plan_update_support(
                    data_dir,
                    &manifest,
                    &manifest,
                    &platform,
                    true,
                    &crate::capsule_record::UpdateRecords::default(),
                )
                .expect("support plan")
                .into_iter()
                .map(|item| (item.name.to_string(), item.artifact, item.metadata))
                .collect::<Vec<_>>()
            };
            assert!(verify_installed_component(&data_dir, "kubo", &binary).is_err());
            assert_eq!(plan(&data_dir), [("kubo".to_string(), false, true)]);

            // The System update stages the metadata from the verified archive; the
            // release transaction then publishes the staged tree.
            let mut components: serde_json::Value =
                serde_json::from_slice(&fs::read(data_dir.join("components.json")).unwrap())
                    .unwrap();
            let expected_key = if raw_archive_cid {
                let digest = sha2::Sha256::digest(&bytes);
                let hash = cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap();
                cid::Cid::new_v1(0x55, hash).to_string()
            } else {
                catalog_head_cid(&bytes).unwrap()
            };
            components["external"]["kubo"]["platforms"][&platform]["cid"] =
                serde_json::json!(expected_key);
            components["external"]["kubo"]["capsule_metadata"]["platforms"][&platform]["cid"] =
                serde_json::json!(expected_key);
            let prepared = tempfile::tempdir().unwrap();
            copy_dir_recursive(&data_dir.join("capsules/kubo"), prepared.path()).unwrap();
            fs::write(
                prepared.path().join(CACHED_EXECUTABLE_SHA_FILE),
                format!("{:x}\n", sha2::Sha256::digest(b"extracted ipfs")),
            )
            .unwrap();
            let bundle_cid = crate::stage_cmd::bundle_cid(prepared.path()).unwrap();
            let record_key = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
            let record_did = crate::crypto::encode_signing_key_did(&record_key);
            let record = crate::capsule_record::signed_record_v2(
                &record_key,
                serde_json::json!({
                    "schema": "elastos.capsule.record/v2", "name": "kubo",
                    "platform": platform, "capsule_version": null,
                    "sha256": hex::encode(sha2::Sha256::digest(&bytes)), "size": bytes.len(),
                    "cid": expected_key, "bundle_cid": bundle_cid, "release_path": "kubo.tar.gz",
                    "signer_did": record_did,
                }),
            );
            let listed = crate::capsule_record::record_release_fields(&record_key, vec![record]);
            let records = crate::capsule_record::CapsuleRecords::from_release(
                &listed,
                std::slice::from_ref(&record_did),
            )
            .unwrap();
            let update = crate::capsule_record::UpdateRecords {
                installed: None,
                next: crate::capsule_record::test_admit_components(
                    records,
                    &serde_json::from_value(components.clone()).unwrap(),
                    &record_did,
                )
                .unwrap(),
            };
            let components = serde_json::to_vec(&components).unwrap();
            let fetch: crate::update::FetchFn = Box::new(move |key| {
                assert_eq!(key, expected_key);
                let bytes = bytes.clone();
                Box::pin(async move { Ok(bytes) })
            });
            let (_stage, paths) = stage_update_support(
                &data_dir,
                &components,
                &components,
                &platform,
                &update,
                &fetch,
                &mut Owner,
            )
            .await
            .unwrap();
            assert_eq!(
                paths
                    .iter()
                    .map(|(path, _)| path.as_path())
                    .collect::<Vec<_>>(),
                [Path::new("capsules/.archives"), Path::new("capsules/kubo")]
            );
            fs::remove_dir_all(data_dir.join("capsules/kubo")).unwrap();
            for (relative, staged) in paths {
                fs::rename(staged, data_dir.join(relative)).unwrap();
            }

            verify_installed_component(&data_dir, "kubo", &binary).unwrap();
            assert!(plan(&data_dir).is_empty());
        }
    }

    #[test]
    fn test_write_installed_manifest_preserves_source_home_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let binary = tmp.path().join("bin/vmlinux");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, b"local-kernel").unwrap();
        let source: serde_json::Value =
            serde_json::from_str(include_str!("../../../../components.json")).unwrap();
        let kubo = source["external"]["kubo"].clone();
        for platform in ["darwin-arm64", "linux-arm64"] {
            assert!(
                kubo["platforms"].get(platform).is_some(),
                "missing Kubo platform {platform}"
            );
            let mut kubo = kubo.clone();
            kubo["platforms"][platform]["checksum"] =
                serde_json::json!(format!("sha256:{}", "a".repeat(64)));
            kubo["platforms"][platform]["size"] = serde_json::json!(12345);
            kubo["capsule_metadata"] = serde_json::json!({
                "role": "content",
                "type": "data",
                "install_path": "capsules/kubo",
                "platforms": {platform: {
                    "checksum": format!("sha256:{}", "b".repeat(64)),
                    "extract_path": "kubo",
                    "install_path": "capsules/kubo",
                    "release_path": format!("kubo-{platform}.tar.gz"),
                    "size": 37212060
                }}
            });
            let input = serde_json::json!({
                "schema": source["schema"],
                "external": {
                    "kubo": kubo,
                    "vmlinux": {"platforms": {platform: {
                        "strategy": "local-copy",
                        "source": "source/Image",
                        "install_path": "bin/vmlinux",
                        "checksum": "sha256:stale",
                        "size": 1
                    }}}
                },
                // Match stamp-source-home-capsule-metadata.py's Kubo source entry.
                "capsules": {"kubo": {
                    "cid": "",
                    "sha256": "",
                    "size": 0,
                    "platforms": [platform],
                    "install_path": "capsules/kubo",
                    "entrypoint": "ipfs",
                    "entrypoint_sha256": format!("sha256:{}", "a".repeat(64)),
                    "entrypoint_size": 12345,
                    "runtime_abi": null,
                    "execution": null,
                    "bus_contract": null,
                    "wit_world_sha256": null,
                    "projections": ["content"],
                    "role": "content",
                    "type": "data",
                    "viewer": null,
                    "browser_assets": []
                }},
                "profiles": {"source-home": {
                    "components": ["kubo", "vmlinux"]
                }}
            });
            let manifest: ComponentsManifest = serde_json::from_value(input.clone()).unwrap();
            let stamped = write_installed_manifest(tmp.path(), &manifest, platform).unwrap();
            assert_eq!(stamped, vec!["vmlinux"]);
            let installed: serde_json::Value =
                serde_json::from_slice(&fs::read(tmp.path().join("components.json")).unwrap())
                    .unwrap();
            let mut expected = input;
            expected["external"]["vmlinux"]["platforms"][platform]["checksum"] =
                serde_json::json!(compute_sha256_checksum(&binary).unwrap());
            expected["external"]["vmlinux"]["platforms"][platform]["size"] =
                serde_json::json!(b"local-kernel".len());
            assert_eq!(installed, expected, "platform {platform}");
        }
    }

    #[test]
    fn test_write_installed_manifest_preserves_kubo_receipt_platform_fields() {
        let receipt = serde_json::json!({
            "checksum": format!("sha256:{}", "a".repeat(64)),
            "extract_path": "kubo",
            "install_path": "capsules/kubo",
            "release_path": "kubo-linux-arm64.tar.gz",
            "size": 37212060
        });
        let native = serde_json::json!({
            "checksum": format!("sha256:{}", "b".repeat(64)),
            "install_path": "bin/kubo",
            "release_path": "kubo-linux-arm64",
            "size": 12345
        });
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {"kubo": {
                "install_path": "bin/kubo",
                "platforms": {"linux-arm64": native},
                "capsule_metadata": {
                    "install_path": "capsules/kubo",
                    "platforms": {"linux-arm64": receipt}
                }
            }},
            "profiles": {}
        }))
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        write_installed_manifest(tmp.path(), &manifest, "linux-arm64").unwrap();
        let installed: serde_json::Value =
            serde_json::from_slice(&fs::read(tmp.path().join("components.json")).unwrap()).unwrap();
        let kubo = &installed["external"]["kubo"];
        let metadata = &kubo["capsule_metadata"]["platforms"]["linux-arm64"];
        assert_eq!(
            metadata.as_object().unwrap().keys().collect::<Vec<_>>(),
            receipt.as_object().unwrap().keys().collect::<Vec<_>>()
        );
        assert_eq!(metadata, &receipt);
        assert_eq!(kubo["platforms"]["linux-arm64"], native);
    }

    #[test]
    fn test_write_installed_manifest_stamps_local_copy_checksum() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let platform = detect_platform();
        let bin_dir = data_dir.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();

        let source_path = data_dir.join("Image");
        let install_path = bin_dir.join("vmlinux");
        fs::write(&source_path, b"arm64-kernel").unwrap();
        fs::write(&install_path, b"arm64-kernel").unwrap();

        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {
                "vmlinux": {
                    "install_path": "bin/vmlinux",
                    "platforms": {
                        platform.clone(): {
                            "strategy": "local-copy",
                            "source": source_path.to_string_lossy(),
                            "install_path": "bin/vmlinux"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        }))
        .unwrap();

        let stamped = write_installed_manifest(data_dir, &manifest, &platform).unwrap();
        assert_eq!(stamped, vec!["vmlinux".to_string()]);

        let result = verify_installed_component_binary(data_dir, "vmlinux", &install_path).unwrap();
        assert!(result.starts_with("sha256:"));
    }

    #[cfg(unix)]
    #[test]
    fn test_local_copy_permissions_preserve_executability() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source-bin");
        let dest = tmp.path().join("dest-bin");
        fs::write(&source, b"binary").unwrap();
        fs::write(&dest, b"binary").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();

        set_local_copy_permissions(&source, &dest).unwrap();

        let mode = fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn test_component_install_state_detects_local_copy_checksum_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let source_path = data_dir.join("Image");
        let install_path = data_dir.join("bin/vmlinux");
        fs::create_dir_all(install_path.parent().unwrap()).unwrap();
        fs::write(&source_path, b"same-size-data").unwrap();
        fs::write(&install_path, b"same-size-date").unwrap();

        let mut platforms = HashMap::new();
        platforms.insert(
            "linux-amd64".to_string(),
            PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: None,
                release_path: None,
                checksum: Some(format!(
                    "sha256:{}",
                    hex::encode(sha2::Sha256::digest(b"same-size-data"))
                )),
                extract_path: None,
                install_path: Some("bin/vmlinux".to_string()),
                binary_path: None,
                strategy: Some("local-copy".to_string()),
                source: Some(source_path.to_string_lossy().to_string()),
                note: None,
                size: Some(b"same-size-data".len() as u64),
            },
        );
        let comp = Component {
            extra: Default::default(),
            version: None,
            install_path: Some("bin/vmlinux".to_string()),
            repository: None,
            size_mb: None,
            description: None,
            provider_runtime: None,
            capsule_metadata: None,
            platforms,
        };

        assert_eq!(
            component_install_state(data_dir, &comp, resolve_platform_info(&comp, "linux-amd64")),
            InstallState::Stale("checksum mismatch".to_string())
        );
    }

    #[tokio::test]
    async fn component_without_signed_release_path_is_refused_before_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let checksum = format!("sha256:{}", "a".repeat(64));
        for release_path in [None, Some(""), Some("  ")] {
            let mut info = serde_json::json!({"cid":"QmFixture", "checksum":checksum});
            if let Some(path) = release_path {
                info["release_path"] = path.into();
            }
            let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
                "external":{"fixture":{"platforms":{"linux-arm64":info}}}, "profiles":{}
            }))
            .unwrap();
            let refusal =
                "component 'fixture' must come from the signed release: release_path is required";
            assert_eq!(
                admit_release_components(&manifest, "linux-arm64")
                    .unwrap_err()
                    .to_string(),
                refusal
            );
            let info = &manifest.external["fixture"].platforms["linux-arm64"];
            let error = download_component(
                tmp.path(),
                &crate::capsule_record::AdmittedRow::for_test("fixture", info),
                &tmp.path().join("bin/fixture"),
                FirstPartyCarrierContext::Setup,
            )
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), refusal);
        }
    }

    #[test]
    fn release_component_admission_resolves_aliases_and_checks_complete_hash_syntax() {
        for (mut info, accepted) in [
            (
                serde_json::json!({"checksum":format!("sha256:{}", "A".repeat(64))}),
                true,
            ),
            (
                serde_json::json!({"checksum":format!("sha512:{}", "b".repeat(128)), "strategy":"prebuilt"}),
                true,
            ),
            (serde_json::json!({"checksum":"sha256:bad"}), false),
            (
                serde_json::json!({"checksum":format!("sha256:{}", "g".repeat(64))}),
                false,
            ),
            (
                serde_json::json!({"checksum":format!("sha256:{}\n", "a".repeat(64))}),
                false,
            ),
            (serde_json::json!({}), false),
        ] {
            info["release_path"] = "fixture".into();
            for (key, platform) in [
                ("aarch64-linux", "linux-arm64"),
                ("aarch64-darwin", "darwin-arm64"),
                ("x86_64-darwin", "darwin-amd64"),
            ] {
                let manifest = serde_json::from_value(serde_json::json!({
                    "external":{"fixture":{"platforms":{key:info.clone()}}}, "profiles":{}
                }))
                .unwrap();
                assert_eq!(
                    admit_release_components(&manifest, platform).is_ok(),
                    accepted,
                    "{platform}"
                );
                assert!(admit_release_components(&manifest, "linux-amd64").is_ok());
            }
        }
    }

    /// A newer kind is named for the install command only after every check this
    /// Runtime understands passed on the known components beside it.
    #[test]
    fn release_admission_names_newer_kinds_after_checking_known_components() {
        let checksum = format!("sha256:{}", "a".repeat(64));
        let manifest = |known: serde_json::Value| -> ComponentsManifest {
            serde_json::from_value(serde_json::json!({"profiles":{}, "external":{
                "zeta":{"install_path":"tools/zeta","platforms":{"darwin-arm64":{"strategy":"future-kind"}}},
                "alpha":{"install_path":"bin/alpha","platforms":{"darwin-arm64":{
                    "release_path":"alpha","checksum":checksum}},
                    "capsule_metadata":{"platforms":{"darwin-arm64":{"strategy":"future-metadata"}}}},
                "known":known}}))
            .unwrap()
        };
        let good = serde_json::json!({"install_path":"bin/known","platforms":{"darwin-arm64":{
            "release_path":"known","checksum":checksum}}});
        for platform in ["darwin-arm64", "aarch64-darwin"] {
            assert_eq!(
                admit_release_components(&manifest(good.clone()), platform).unwrap(),
                ["alpha", "zeta"]
            );
        }
        for (known, refusal) in [
            (
                serde_json::json!({"install_path":"bin/known","platforms":{"darwin-arm64":{"release_path":"known"}}}),
                "missing checksum",
            ),
            (
                serde_json::json!({"install_path":"tools/x.elastos-replace","platforms":{"darwin-arm64":{
                    "release_path":"known","checksum":checksum}}}),
                "reserved replacement suffix",
            ),
            (
                serde_json::json!({"install_path":"bin/known","platforms":{"darwin-arm64":{
                    "strategy":"local-copy","release_path":"known","checksum":checksum}}}),
                "development or unsupported release strategy",
            ),
        ] {
            let error = admit_release_components(&manifest(known), "darwin-arm64")
                .unwrap_err()
                .to_string();
            assert!(error.contains(refusal), "{error}");
        }
    }

    #[tokio::test]
    async fn runtime_support_update_defers_installed_browser_image_to_engine_selection() {
        struct UnusedOwner;
        impl crate::update::RestartOwner for UnusedOwner {
            fn started_home_runs(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
                Ok(())
            }
            fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
                panic!("image acquisition belongs to Engine selection")
            }
            fn plan(
                &self,
                _: String,
                _: &str,
                _: &str,
            ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
                unreachable!()
            }
            fn start<'a>(
                &'a mut self,
                _: &'a crate::install_transaction::InstallTransaction,
                _: crate::install_transaction::RestartRecord,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
            {
                unreachable!()
            }
            fn stop<'a>(
                &'a mut self,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
            {
                unreachable!()
            }
        }
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(browser_vm_image::INSTALL_PATH)).unwrap();
        let retained = temp
            .path()
            .join(browser_vm_image::INSTALL_PATH)
            .join("rootfs.ext4");
        fs::write(&retained, b"previous image").unwrap();
        let manifest = |checksum| {
            serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.components/v1", "profiles": {}, "external": {
                "browser-vm-image": {"install_path": browser_vm_image::INSTALL_PATH,
                    "platforms": {"darwin-arm64": {"install_path": browser_vm_image::INSTALL_PATH,
                        "strategy": "browser-vm-image", "release_path": "image.tar.gz",
                        "extract_path": "browser-vm-image", "size": 1, "checksum": checksum,
                        "cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu"}}}}}))
            .unwrap()
        };
        let old = manifest(format!("sha256:{}", "a".repeat(64)));
        let new = manifest(format!("sha256:{}", "b".repeat(64)));
        let fetch: crate::update::FetchFn = Box::new(|_| {
            Box::pin(async { panic!("Runtime support update must defer the image transfer") })
        });
        let (_, paths) = stage_update_support(
            temp.path(),
            &old,
            &new,
            "darwin-arm64",
            &pinned_update(&new),
            &fetch,
            &mut UnusedOwner,
        )
        .await
        .unwrap();
        assert!(paths.is_empty());
        assert!(refresh_installed_components_for_update(
            temp.path(),
            Some(&old),
            &new,
            "darwin-arm64",
            &pinned_update(&new)
        )
        .await
        .unwrap()
        .is_empty());
        assert_eq!(fs::read(retained).unwrap(), b"previous image");
    }

    #[tokio::test]
    async fn update_fetches_only_rows_whose_signed_record_changed_and_admits_them_first() {
        use crate::capsule_record::{signed_record_v2, CapsuleRecords, UpdateRecords};
        use sha2::Digest as _;
        use std::future::Future;
        use std::pin::Pin;
        struct Owner;
        impl crate::update::RestartOwner for Owner {
            fn started_home_runs(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
                Ok(())
            }
            fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn plan(
                &self,
                _: String,
                _: &str,
                _: &str,
            ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
                unreachable!("staging does not plan a restart")
            }
            fn start<'a>(
                &'a mut self,
                _: &'a crate::install_transaction::InstallTransaction,
                _: crate::install_transaction::RestartRecord,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                unreachable!("staging does not start a host")
            }
            fn stop<'a>(
                &'a mut self,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                unreachable!("staging does not stop a host")
            }
        }
        fn row(bytes: &[u8]) -> serde_json::Value {
            let digest = sha2::Sha256::digest(bytes);
            let multihash = cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap();
            serde_json::json!({"install_path": "bin/fixture-provider",
                "release_path": "fixture-provider-darwin-arm64",
                "checksum": format!("sha256:{}", hex::encode(digest)), "size": bytes.len(),
                "cid": cid::Cid::new_v1(0x55, multihash).to_string()})
        }
        fn manifest(row: &serde_json::Value) -> Vec<u8> {
            serde_json::to_vec(&serde_json::json!({"schema": "elastos.components/v1",
                "profiles": {}, "external": {"fixture-provider": {
                    "install_path": "bin/fixture-provider", "platforms": {"darwin-arm64": row}}}}))
            .unwrap()
        }
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let records = |row: &serde_json::Value, version: Option<&str>| {
            let payload = serde_json::json!({"schema": "elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
                "name": "fixture-provider", "platform": "darwin-arm64", "capsule_version": version,
                "sha256": &row["checksum"].as_str().unwrap()["sha256:".len()..],
                "size": row["size"], "cid": row["cid"], "release_path": row["release_path"],
                "signer_did": did});
            CapsuleRecords::from_release(
                &crate::capsule_record::record_release_fields(
                    &key,
                    vec![signed_record_v2(&key, payload)],
                ),
                std::slice::from_ref(&did),
            )
            .unwrap()
        };
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("bin/fixture-provider");
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        fs::write(&installed, b"installed provider").unwrap();
        let current = row(b"installed provider");
        let current_manifest: ComponentsManifest =
            serde_json::from_slice(&manifest(&current)).unwrap();
        let plan = |records: &UpdateRecords| {
            plan_update_support(
                temp.path(),
                &current_manifest,
                &current_manifest,
                "darwin-arm64",
                false,
                records,
            )
            .expect("support plan")
            .into_iter()
            .map(|item| item.name.to_string())
            .collect::<Vec<_>>()
        };
        // An unchanged record and description: nothing is fetched or written.
        let unchanged = UpdateRecords {
            installed: records(&current, None),
            next: crate::capsule_record::test_release_admission(&manifest(&current), 71),
        };
        assert!(plan(&unchanged).is_empty());
        // The same description under a newly signed record replaces the capsule.
        let resigned = UpdateRecords {
            installed: records(&current, None),
            next: crate::capsule_record::Admission::listing(records(&current, Some("2"))),
        };
        assert_eq!(plan(&resigned), ["fixture-provider"]);

        let next = row(b"next provider bytes");
        let fetched = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetch: crate::update::FetchFn = {
            let fetched = fetched.clone();
            Box::new(move |_| {
                fetched.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Ok(b"next provider bytes".to_vec()) })
            })
        };
        let mut wrong_size = next.clone();
        wrong_size["size"] = serde_json::json!(4);
        let refusals = [
            (
                records(&wrong_size, None),
                "differs from the release components",
            ),
            (None, "The release lists no capsule records"),
        ];
        for (next_records, refusal) in refusals {
            let update = UpdateRecords {
                installed: records(&current, None),
                next: crate::capsule_record::Admission::listing(next_records),
            };
            let error = stage_update_support(
                temp.path(),
                &manifest(&current),
                &manifest(&next),
                "darwin-arm64",
                &update,
                &fetch,
                &mut Owner,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(refusal), "{error:#}");
            let error = refresh_installed_components_for_update(
                temp.path(),
                Some(&manifest(&current)),
                &manifest(&next),
                "darwin-arm64",
                &update,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(refusal), "{error:#}");
        }
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(fs::read(&installed).unwrap(), b"installed provider");

        // A changed legacy URL hint alone, under an unchanged record, is not a change.
        let mut hinted = current.clone();
        hinted["url"] = serde_json::json!("https://example.invalid/fixture-provider");
        let (_stage, paths) = stage_update_support(
            temp.path(),
            &manifest(&current),
            &manifest(&hinted),
            "darwin-arm64",
            &unchanged,
            &fetch,
            &mut Owner,
        )
        .await
        .unwrap();
        assert!(paths.is_empty());
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(fs::read(&installed).unwrap(), b"installed provider");

        let update = UpdateRecords {
            installed: records(&current, None),
            next: crate::capsule_record::test_release_admission(&manifest(&next), 71),
        };
        let (_stage, paths) = stage_update_support(
            temp.path(),
            &manifest(&current),
            &manifest(&next),
            "darwin-arm64",
            &update,
            &fetch,
            &mut Owner,
        )
        .await
        .unwrap();
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].0, Path::new("bin/fixture-provider"));
        assert_eq!(fs::read(&paths[0].1).unwrap(), b"next provider bytes");

        // A release listing records carries no capsule registry downloads: a
        // changed cached registry capsule is refused before it is fetched.
        let registry = |cid: &str| {
            serde_json::to_vec(&serde_json::json!({"schema": "elastos.components/v1",
                "profiles": {}, "external": {}, "capsules": {"fixture-app": {
                    "cid": cid, "sha256": "1".repeat(64), "size": 1}}}))
            .unwrap()
        };
        fs::create_dir_all(temp.path().join("capsules/fixture-app")).unwrap();
        let listing = records(&next, None);
        let update = UpdateRecords {
            installed: None,
            next: crate::capsule_record::Admission::listing(listing),
        };
        let error = stage_update_support(
            temp.path(),
            &registry("bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu"),
            &registry(next["cid"].as_str().unwrap()),
            "darwin-arm64",
            &update,
            &fetch,
            &mut Owner,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("capsule registry must be empty"));
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);

        // A whole support folder or the model catalogue is never one row's
        // destination: the stage and the CLI refresh refuse it by name before
        // a fetch, and nothing in the data directory changes.
        for install_path in ["model-catalog.json", "capsules", "bin"] {
            let mut moved = next.clone();
            moved["install_path"] = serde_json::json!(install_path);
            let update = UpdateRecords {
                installed: records(&current, None),
                next: crate::capsule_record::Admission::listing(records(&moved, None)),
            };
            let before = tree_snapshot(temp.path());
            let error = stage_update_support(
                temp.path(),
                &manifest(&current),
                &manifest(&moved),
                "darwin-arm64",
                &update,
                &fetch,
                &mut Owner,
            )
            .await
            .expect_err("the stage took a whole support folder or the catalogue");
            let refused = format!("fixture-provider install path {install_path} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = refresh_installed_components_for_update(
                temp.path(),
                Some(&manifest(&current)),
                &manifest(&moved),
                "darwin-arm64",
                &update,
            )
            .await
            .expect_err("the refresh took a whole support folder or the catalogue");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(tree_snapshot(temp.path()), before, "{install_path}");
        }
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Two planned rows, the second naming a whole support folder: every
        // destination is checked before the stage exists, so the first row is
        // never fetched or staged. The plan follows the release map's hash
        // order, so each case runs a few times to place the first row first.
        let named = |name: &str, path: &str| {
            let mut row = next.clone();
            row["install_path"] = serde_json::json!(path);
            row["release_path"] = serde_json::json!(format!("{name}-darwin-arm64"));
            let payload = serde_json::json!({"schema": "elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
                "name": name, "platform": "darwin-arm64", "capsule_version": null,
                "sha256": &row["checksum"].as_str().unwrap()["sha256:".len()..],
                "size": row["size"], "cid": row["cid"], "release_path": row["release_path"],
                "signer_did": did});
            (row, signed_record_v2(&key, payload))
        };
        for _ in 0..4 {
            for install_path in ["model-catalog.json", "capsules", "bin"] {
                let (first, first_record) = named("first", "bin/first");
                let (tool, tool_record) = named("tool", install_path);
                let two = serde_json::to_vec(&serde_json::json!({
                    "schema": "elastos.components/v1",
                    "profiles": {"home": {"components": ["first", "tool"]}},
                    "external": {
                        "first": {"install_path": "bin/first",
                            "platforms": {"darwin-arm64": first}},
                        "tool": {"install_path": install_path,
                            "platforms": {"darwin-arm64": tool}}}}))
                .unwrap();
                let listed = CapsuleRecords::from_release(
                    &crate::capsule_record::record_release_fields(
                        &key,
                        vec![first_record, tool_record],
                    ),
                    std::slice::from_ref(&did),
                )
                .unwrap();
                let update = UpdateRecords {
                    installed: records(&current, None),
                    next: crate::capsule_record::Admission::listing(listed),
                };
                let before = tree_snapshot(temp.path());
                let error = stage_update_support(
                    temp.path(),
                    &manifest(&current),
                    &two,
                    "darwin-arm64",
                    &update,
                    &fetch,
                    &mut Owner,
                )
                .await
                .expect_err("the stage took a whole support folder or the catalogue");
                let refused = format!("tool install path {install_path} is refused");
                assert!(format!("{error:#}").contains(&refused), "{error:#}");
                assert_eq!(tree_snapshot(temp.path()), before, "{install_path}");
                assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);
            }
        }

        // The installed release names the catalogue as a component's path. A
        // move away from it, or dropping that component, would remove the
        // catalogue: the old path is refused by name before the stage exists.
        fs::write(temp.path().join("model-catalog.json"), b"catalog").unwrap();
        let release = |external: serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({"schema": "elastos.components/v1",
                "profiles": {}, "external": external}))
            .unwrap()
        };
        let mut on_catalogue = current.clone();
        on_catalogue["install_path"] = serde_json::json!("model-catalog.json");
        let moved = release(serde_json::json!({"fixture-provider": {
            "install_path": "model-catalog.json",
            "platforms": {"darwin-arm64": on_catalogue.clone()}}}));
        let dropped = release(serde_json::json!({
            "fixture-provider": {"install_path": "bin/fixture-provider",
                "platforms": {"darwin-arm64": current.clone()}},
            "catalogue-tool": {"install_path": "model-catalog.json",
                "platforms": {"darwin-arm64": on_catalogue}}}));
        let update_next = UpdateRecords {
            installed: records(&current, None),
            next: crate::capsule_record::test_release_admission(&manifest(&next), 71),
        };
        for (old_release, new_release, name, update) in [
            (moved, manifest(&next), "fixture-provider", &update_next),
            (dropped, manifest(&current), "catalogue-tool", &unchanged),
        ] {
            let before = tree_snapshot(temp.path());
            let error = stage_update_support(
                temp.path(),
                &old_release,
                &new_release,
                "darwin-arm64",
                update,
                &fetch,
                &mut Owner,
            )
            .await
            .expect_err("the stage removed the catalogue");
            let refused = format!("{name} install path model-catalog.json is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(tree_snapshot(temp.path()), before, "{name}");
            assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);
        }

        // The old or the new release names a capsule after a store the
        // Runtime owns under capsules/. The update refuses the name before
        // the stage exists: the changed provider is not fetched, and the
        // stores are neither scheduled for removal nor replaced.
        for (path, bytes) in [
            ("capsules/by-cid/bundle.sig.json", "signed"),
            ("capsules/install-cids.json", "{}"),
            ("capsules/.archives/release", "archive"),
        ] {
            fs::create_dir_all(temp.path().join(path).parent().unwrap()).unwrap();
            fs::write(temp.path().join(path), bytes).unwrap();
        }
        let with_capsule = |bytes: Vec<u8>, name: &str| {
            let mut release: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            release["capsules"] = serde_json::json!({name: {"cid": "c", "sha256": "a"}});
            serde_json::to_vec(&release).unwrap()
        };
        for name in [
            ".elastos.install.lock",
            ".archives",
            "by-cid",
            "install-cids.json",
            "BY-CID",
            "Install-Cids.json",
        ] {
            for (old_release, new_release) in [
                (manifest(&current), with_capsule(manifest(&next), name)),
                (with_capsule(manifest(&current), name), manifest(&next)),
            ] {
                let before = tree_snapshot(temp.path());
                let error = stage_update_support(
                    temp.path(),
                    &old_release,
                    &new_release,
                    "darwin-arm64",
                    &update_next,
                    &fetch,
                    &mut Owner,
                )
                .await
                .expect_err("the stage admitted a name the Runtime owns");
                let refused = format!("release name {name:?} is refused");
                assert!(format!("{error:#}").contains(&refused), "{error:#}");
                assert_eq!(tree_snapshot(temp.path()), before, "{name}");
                assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);
            }
        }
    }

    /// A release list never names a component or capsule after a name the
    /// Runtime owns under `capsules/` or `bin/`: the install lock, the update
    /// journal, the archive cache, the bundle store, the install-CID ledger
    /// and its lock, any other dot name, or a name with NUL. Each is refused
    /// by name when the list is parsed. An install path whose part under
    /// `capsules/` or `bin/` is such a name is refused by the component's
    /// name, so a capsule component named `by-cid` at `capsules/by-cid` is
    /// refused even when its records are signed.
    #[test]
    fn a_name_the_runtime_owns_is_refused_by_name() {
        for name in [
            ".elastos.install.lock",
            ".elastos.update-journal.json",
            ".archives",
            ".install-cids.lock",
            "by-cid",
            "install-cids.json",
            ".hidden",
            "a\0b",
        ] {
            let refused = format!("release name {name:?} is refused");
            let release =
                serde_json::json!({"external": {name: {"platforms": {}}}, "profiles": {}});
            let Err(error) = serde_json::from_value::<ComponentsManifest>(release) else {
                panic!("external name {name:?} was admitted");
            };
            assert!(error.to_string().contains(&refused), "{error}");
            let release = serde_json::json!({"external": {}, "profiles": {},
                "capsules": {name: {"cid": "c", "sha256": "a"}}});
            let Err(error) = serde_json::from_value::<ComponentsManifest>(release) else {
                panic!("capsule key {name:?} was admitted");
            };
            assert!(error.to_string().contains(&refused), "{error}");
        }
        for install_path in [
            "capsules/by-cid",
            "capsules/by-cid/bundle",
            "capsules/install-cids.json",
            "capsules/.archives",
            "capsules/.install-cids.lock",
            "bin/by-cid",
            "bin/.archives",
        ] {
            let error = refuse_unsafe_install_path("store", install_path).unwrap_err();
            let refused = format!("store install path {install_path} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
        }
        let error = validate_capsule_component_install_path("by-cid", "capsules/by-cid")
            .expect_err("a capsule component took the bundle store");
        assert!(
            format!("{error:#}").contains("by-cid install path capsules/by-cid is refused"),
            "{error:#}"
        );
        for install_path in ["capsules/kept", "bin/tool", "libexec/by-cid/1"] {
            refuse_unsafe_install_path("tool", install_path).unwrap();
        }
    }

    /// A Mac or Windows Home ignores case, and a Mac Home also folds look-alike
    /// letters, so `BY-CID` or `in\u{17f}tall-cids.json` is the live store or
    /// ledger. A release name is plain lowercase ASCII, so any capital or
    /// non-ASCII name is refused by name at parse. An install path is plain
    /// ASCII, and its part under `capsules/` or `bin/` is compared with the
    /// Runtime-owned names in any case, at any depth.
    #[test]
    fn a_runtime_owned_name_in_another_case_or_letter_is_refused() {
        for name in [
            "BY-CID",
            "Install-Cids.json",
            "in\u{17f}tall-cids.json",
            "Tool",
        ] {
            let refused = format!("release name {name:?} is refused");
            for release in [
                serde_json::json!({"external": {name: {"platforms": {}}}, "profiles": {}}),
                serde_json::json!({"external": {}, "profiles": {},
                    "capsules": {name: {"cid": "c", "sha256": "a"}}}),
            ] {
                let Err(error) = serde_json::from_value::<ComponentsManifest>(release) else {
                    panic!("release name {name:?} was admitted");
                };
                assert!(error.to_string().contains(&refused), "{error}");
            }
        }
        let release = serde_json::json!({"external": {"elastos-tool_1.2": {"platforms": {}}},
            "capsules": {"0chat": {"cid": "c", "sha256": "a"}}, "profiles": {}});
        serde_json::from_value::<ComponentsManifest>(release).unwrap();
        for install_path in [
            "capsules/BY-CID",
            "capsules/Install-Cids.json",
            "bin/By-Cid/bundle",
            "capsules/in\u{17f}tall-cids.json",
            "libexec/caf\u{e9}/tool",
        ] {
            let error = refuse_unsafe_install_path("store", install_path).unwrap_err();
            let refused = format!("store install path {install_path} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
        }
    }

    /// Every part of an install path is a plain name, so no part folds onto
    /// another on a case-insensitive Home and none is a dot name such as a
    /// Runtime receipt beside an install under `tools/`, `libexec/` or
    /// `scripts/`. A release path is relative with plain parts, never
    /// absolute or with `..`.
    #[test]
    fn every_install_path_part_is_plain_and_a_release_path_is_relative() {
        for install_path in [
            "capsules/Foo",
            "bin/Tool/x",
            "libexec/tool/Bin",
            "libexec/.cache/1",
            "tools/.x.elastos-install-cid",
            "scripts/.x.tmp-1",
        ] {
            let error = refuse_unsafe_install_path("tool", install_path).unwrap_err();
            let refused = format!("tool install path {install_path} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
        }
        refuse_unsafe_install_path("tool", "libexec/llama.cpp/b1-2/darwin_arm64").unwrap();
        let info = |path: &str| -> PlatformInfo {
            serde_json::from_value(serde_json::json!({"release_path": path})).unwrap()
        };
        for path in ["/etc/passwd", "../x", "a/../b", "./a"] {
            let error = required_release_path("tool", &info(path)).unwrap_err();
            let refused = format!("component 'tool' release_path {path:?} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
        }
        for path in ["helper-linux-amd64", "dir/file.tar.gz"] {
            assert_eq!(required_release_path("tool", &info(path)).unwrap(), path);
        }
    }

    /// A release path is one or more `/`-separated plain names, checked by
    /// the one release path check that every fetch runs: an update's fetch of
    /// an admitted row refuses another before its fetcher is asked. Every
    /// release path the checkout ships passes it.
    #[tokio::test]
    async fn every_release_path_part_is_plain_and_every_fetch_checks_it() {
        struct Owner;
        impl crate::update::RestartOwner for Owner {
            fn started_home_runs(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
                Ok(())
            }
            fn plan(
                &self,
                _: String,
                _: &str,
                _: &str,
            ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
                unreachable!()
            }
            fn start<'a>(
                &'a mut self,
                _: &'a crate::install_transaction::InstallTransaction,
                _: crate::install_transaction::RestartRecord,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
            {
                unreachable!()
            }
            fn stop<'a>(
                &'a mut self,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
            {
                unreachable!()
            }
        }
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = fetches.clone();
        let fetch: crate::update::FetchFn = Box::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { anyhow::bail!("fetched") })
        });
        for path in ["a/./b", "a/", "A/b", "a\\b"] {
            let info: PlatformInfo = serde_json::from_value(serde_json::json!({
                "release_path": path, "checksum": format!("sha256:{}", "a".repeat(64))
            }))
            .unwrap();
            let refused = format!("component 'tool' release_path {path:?} is refused");
            let error = required_release_path("tool", &info).unwrap_err();
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let row = crate::capsule_record::AdmittedRow::for_test("tool", &info);
            let error = fetch_admitted_row(&fetch, &row, &mut Owner)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
        }
        assert_eq!(fetches.load(std::sync::atomic::Ordering::SeqCst), 0);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let manifest = load_manifest_from_path(&path).unwrap();
        let mut checked = 0;
        for (name, component) in &manifest.external {
            for info in component.platforms.values().chain(
                component
                    .capsule_metadata
                    .iter()
                    .flat_map(|metadata| metadata.platforms.values()),
            ) {
                if info.release_path.is_some() {
                    required_release_path(name, info).unwrap();
                    checked += 1;
                }
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn browser_release_image_is_on_demand_for_every_supported_host() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let manifest = load_manifest_from_path(&path).unwrap();
        for profile in manifest.profiles.values() {
            assert!(!profile
                .components
                .iter()
                .any(|name| name == browser_vm_image::NAME));
        }
        let platforms = &manifest.external[browser_vm_image::NAME].platforms;
        // Both ARM64 hosts install the one shared guest (#90). A capsule record names
        // one platform, so each row has its own release_path for the same bytes.
        assert!(!platforms.contains_key("linux-amd64"));
        for (platform, release_path) in [
            ("darwin-arm64", "browser-vm-image-arm64.tar.gz"),
            ("linux-arm64", "browser-vm-image-linux-arm64.tar.gz"),
        ] {
            let info = &platforms[platform];
            assert_eq!(info.strategy.as_deref(), Some(browser_vm_image::NAME));
            assert_eq!(
                info.install_path.as_deref(),
                Some(browser_vm_image::INSTALL_PATH)
            );
            assert_eq!(info.release_path.as_deref(), Some(release_path));
            assert_eq!(
                browser_vm_image::component_info(&manifest, platform)
                    .err()
                    .expect("an unstamped image row is refused")
                    .to_string(),
                "Browser image release package requires a stamped lowercase SHA-256 checksum",
                "{platform} resolves its own unstamped image row"
            );
        }
        assert!(admit_release_components(&manifest, "darwin-arm64").is_err());
        assert!(admit_release_components(&manifest, "linux-arm64").is_err());
    }

    #[test]
    fn checkout_manifest_prepared_for_release_admits_every_platform() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../components.json");
        let mut manifest = load_manifest_from_path(&path).unwrap();
        // Release preparation stamps built assets and replaces source-build recipes.
        // Keep other strategies and existing checksums to check the real inventory.
        for component in manifest.external.values_mut() {
            for info in component.platforms.values_mut().chain(
                component
                    .capsule_metadata
                    .iter_mut()
                    .flat_map(|metadata| metadata.platforms.values_mut()),
            ) {
                if info.strategy.as_deref() == Some("source-build") {
                    info.strategy = None;
                }
                if info.checksum.as_deref().is_none_or(str::is_empty) {
                    info.checksum = Some(format!("sha256:{}", "a".repeat(64)));
                }
                if info.strategy.as_deref() == Some(browser_vm_image::NAME) {
                    info.size = Some(1); // Simulate the prepared archive descriptor.
                }
            }
        }
        for platform in [
            "darwin-arm64",
            "linux-amd64",
            "linux-arm64",
            "aarch64-darwin",
            "x86_64-linux",
            "aarch64-linux",
        ] {
            assert_eq!(
                admit_release_components(&manifest, platform)
                    .unwrap_or_else(|error| panic!("{platform}: {error:#}")),
                Vec::<String>::new(),
                "{platform}"
            );
        }
        // Home obtains Browser VM helpers when it prepares the local Engine.
        // ARM Linux receives crosvm; the guest archive owns its kernel.
        let home = resolve_components(&manifest, Some("home"), &[], &[]).unwrap();
        for name in ["crosvm", "vmlinux"] {
            assert!(!home.iter().any(|selected| selected == name));
            for platform in ["darwin-arm64", "linux-amd64", "linux-arm64"] {
                assert_eq!(
                    resolve_platform_info(&manifest.external[name], platform).is_some(),
                    name == "crosvm" && platform == "linux-arm64"
                );
            }
        }
    }

    #[test]
    fn verify_checksum_requires_release_artifact_checksum() {
        let info = PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: None,
            release_path: Some("shell-linux-amd64".to_string()),
            checksum: None,
            extract_path: None,
            install_path: Some("bin/shell".to_string()),
            binary_path: None,
            strategy: None,
            source: None,
            note: None,
            size: None,
        };

        let err = verify_checksum("shell", b"shell-bytes", &info).unwrap_err();
        assert!(err.to_string().contains("missing checksum"));
    }

    #[test]
    fn verify_checksum_accepts_stamped_release_artifact_checksum() {
        let bytes = b"shell-bytes";
        let info = PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: None,
            release_path: Some("shell-linux-amd64".to_string()),
            checksum: Some(format!(
                "sha256:{}",
                hex::encode(sha2::Sha256::digest(bytes))
            )),
            extract_path: None,
            install_path: Some("bin/shell".to_string()),
            binary_path: None,
            strategy: None,
            source: None,
            note: None,
            size: None,
        };

        verify_checksum("shell", bytes, &info).unwrap();
    }

    #[test]
    fn release_bytes_must_also_match_the_signed_size() {
        let bytes = b"shell-bytes";
        let info = |size| PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: None,
            release_path: Some("shell-linux-amd64".to_string()),
            checksum: Some(format!(
                "sha256:{}",
                hex::encode(sha2::Sha256::digest(bytes))
            )),
            extract_path: None,
            install_path: Some("bin/shell".to_string()),
            binary_path: None,
            strategy: None,
            source: None,
            note: None,
            size,
        };
        verify_release_bytes("shell", bytes, &info(Some(bytes.len() as u64))).unwrap();
        let error =
            verify_release_bytes("shell", bytes, &info(Some(bytes.len() as u64 + 1))).unwrap_err();
        assert!(error.to_string().contains("Size mismatch for shell"));
    }

    #[test]
    fn release_artifact_checksum_requirement_keeps_dev_escape_hatches() {
        for strategy in ["source-build", "local-copy"] {
            let info = PlatformInfo {
                extra: Default::default(),
                url: None,
                cid: None,
                release_path: Some("shell-linux-amd64".to_string()),
                checksum: None,
                extract_path: None,
                install_path: Some("bin/shell".to_string()),
                binary_path: None,
                strategy: Some(strategy.to_string()),
                source: None,
                note: None,
                size: None,
            };
            assert!(required_release_artifact_checksum("shell", &info)
                .unwrap()
                .is_none());
        }
    }

    #[tokio::test]
    async fn download_component_rejects_unstamped_release_artifact_before_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let info = PlatformInfo {
            extra: Default::default(),
            url: None,
            cid: None,
            release_path: Some("shell-linux-amd64".to_string()),
            checksum: None,
            extract_path: None,
            install_path: Some("bin/shell".to_string()),
            binary_path: None,
            strategy: None,
            source: None,
            note: None,
            size: None,
        };

        let err = download_component(
            tmp.path(),
            &crate::capsule_record::AdmittedRow::for_test("shell", &info),
            &tmp.path().join("bin/shell"),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("missing checksum"));
    }

    #[tokio::test]
    async fn download_component_rejects_url_only_before_fetch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        for identity in [None, Some(""), Some(" ")] {
            let tmp = tempfile::tempdir().unwrap();
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name": "fixture",
                "publisher_dids": [elastos_identity::derive_did(&[217; 32]).1]
            }))
            .unwrap();
            let mut sources = TrustedSourcesConfig::empty();
            sources.upsert_source(source);
            save_trusted_sources(tmp.path(), &sources).unwrap();

            let requests = Arc::new(AtomicUsize::new(0));
            let observed = requests.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/artifact", listener.local_addr().unwrap());
            let app = axum::Router::new().route(
                "/artifact",
                axum::routing::get(move || {
                    observed.fetch_add(1, Ordering::SeqCst);
                    async { "upstream fixture" }
                }),
            );
            let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let info: PlatformInfo = serde_json::from_value(serde_json::json!({
                "url": url,
                "release_path": identity,
                "cid": identity,
                "checksum": format!("sha256:{:x}", sha2::Sha256::digest(b"upstream fixture"))
            }))
            .unwrap();
            let dest = tmp.path().join("bin/kubo");
            let result = download_component(
                tmp.path(),
                &crate::capsule_record::AdmittedRow::for_test("kubo", &info),
                &dest,
                FirstPartyCarrierContext::Setup,
            )
            .await;
            serving.abort();
            let _ = serving.await;

            let error = result.unwrap_err().to_string();
            assert!(error.contains("kubo"), "{error}");
            assert!(
                error.contains("must come from the signed release"),
                "{error}"
            );
            assert_eq!(requests.load(Ordering::SeqCst), 0);
            assert!(!dest.parent().unwrap().exists());
        }
    }

    fn signed_setup_fixture_envelope(
        payload: serde_json::Value,
        domain: &str,
        signer: u8,
    ) -> Vec<u8> {
        let key = ed25519_dalek::SigningKey::from_bytes(&[signer; 32]);
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload": payload, "signature": signature, "signer_did": signer_did,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn installed_setup_bootstraps_carrier_metadata_before_writes() {
        signed_setup_carrier_fixture("fresh", false).await;
    }

    #[tokio::test]
    async fn installed_setup_refuses_tampered_components_without_writes() {
        for existing in [false, true] {
            signed_setup_carrier_fixture("component hash", existing).await;
        }
    }

    #[tokio::test]
    async fn installed_setup_refuses_tampered_catalog_without_writes() {
        for existing in [false, true] {
            signed_setup_carrier_fixture("catalog hash", existing).await;
        }
    }

    #[tokio::test]
    async fn installed_setup_refuses_oversized_catalog_before_body_without_writes() {
        for existing in [false, true] {
            signed_setup_carrier_fixture("catalog size", existing).await;
        }
    }

    #[tokio::test]
    async fn installed_setup_refuses_wrong_signers_without_writes() {
        for case in ["catalog signer", "head signer", "release signer"] {
            for existing in [false, true] {
                signed_setup_carrier_fixture(case, existing).await;
            }
        }
    }

    #[tokio::test]
    async fn installed_setup_fetches_the_pinned_network_by_cid_and_joins_it() {
        signed_setup_carrier_fixture("network fresh", false).await;
    }

    #[tokio::test]
    async fn installed_setup_of_an_isolated_home_fetches_no_network() {
        signed_setup_carrier_fixture("network isolated", false).await;
    }

    #[tokio::test]
    async fn installed_setup_refuses_a_mismatched_network_without_writes() {
        for existing in [false, true] {
            signed_setup_carrier_fixture("network hash", existing).await;
        }
    }

    #[tokio::test]
    async fn installed_setup_refuses_oversized_network_before_body_without_writes() {
        for existing in [false, true] {
            signed_setup_carrier_fixture("network size", existing).await;
        }
    }

    #[tokio::test]
    async fn installed_setup_refuses_pending_or_busy_writer_before_fetch() {
        for case in ["pending journal", "writer busy"] {
            signed_setup_carrier_fixture(case, false).await;
        }
    }

    pub(crate) async fn signed_engine_fixture(
        data: &Path,
        fault: &str,
    ) -> (iroh::Endpoint, tokio::task::JoinHandle<usize>, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::AsyncBufReadExt;

        let data = data.canonicalize().unwrap();
        let media = fault == "home-media";
        let engine = fs::read("/usr/bin/true").unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        let (archive_root, names, release_path) = if media {
            (
                "media-tools/bin",
                ["ffmpeg", "ffprobe"],
                "media-tools.tar.gz",
            )
        } else {
            (
                "llama-fixture",
                ["llama-server", "libfixture.so"],
                "llama-fixture.tar.gz",
            )
        };
        for name in names {
            let mut header = tar::Header::new_gnu();
            header.set_size(engine.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(
                    &mut header,
                    format!("{archive_root}/{name}"),
                    engine.as_slice(),
                )
                .unwrap();
        }
        let mut bytes = archive.into_inner().unwrap().finish().unwrap();
        let archive_cid = catalog_head_cid(&bytes).unwrap();
        let platform = detect_platform();
        // A `version:<v>` fault pins the engine at version `<v>`.
        let version = fault.strip_prefix("version:").unwrap_or("fixture");
        let relative = format!("libexec/llama.cpp/{version}/{platform}");
        let bundle = data.join(&relative);
        let mut components: serde_json::Value =
            serde_json::from_slice(&fs::read(data.join("components.json")).unwrap()).unwrap();
        components["external"]["llama-server"] = serde_json::json!({
            "version":version, "platforms":{platform.clone():{
                "release_path": if fault == "url-only" { None } else { Some("llama-fixture.tar.gz") },
                "url":"http://127.0.0.1:1/refused-upstream",
                "checksum":format!("sha256:{:x}", sha2::Sha256::digest(&bytes)),
                "executable_checksum":format!("sha256:{:x}", sha2::Sha256::digest(&engine)),
                "size":bytes.len(), "extract_path":"llama-fixture", "binary_path":"llama-server",
                "install_path":relative
            }}
        });
        if media {
            components["profiles"]["home"] = serde_json::json!({"components":["media-provider"]});
            components["external"]["media-tools"] = serde_json::json!({
                "version":"fixture", "platforms":{platform.clone():{
                    "release_path":release_path,
                    "checksum":format!("sha256:{:x}", sha2::Sha256::digest(&bytes)),
                    "cid":archive_cid.clone(),
                    "size":bytes.len(), "extract_path":"media-tools", "install_path":"tools/media-tools"
                }}
            });
        }
        if matches!(fault, "source-build" | "local-copy") {
            components["external"]["llama-server"]["platforms"][&platform]["strategy"] =
                serde_json::json!(fault);
        }
        // A release listing records binds the row's CID, as every signed release does.
        components["external"]["llama-server"]["platforms"][&platform]["cid"] =
            serde_json::json!(archive_cid.clone());
        let publisher = ed25519_dalek::SigningKey::from_bytes(&[217; 32]);
        let record = |key: &ed25519_dalek::SigningKey, size: usize| {
            crate::capsule_record::signed_record_v2(
                key,
                serde_json::json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu", "name":"llama-server",
                    "platform":platform, "capsule_version":version,
                    "sha256":format!("{:x}", sha2::Sha256::digest(&bytes)), "size":size,
                    "cid":archive_cid.clone(), "release_path":"llama-fixture.tar.gz",
                    "signer_did":crate::crypto::encode_signing_key_did(key)}),
            )
        };
        let mut capsule_records = match fault {
            "record-size" => serde_json::json!([record(&publisher, bytes.len() + 1)]),
            "record-missing" => serde_json::json!([]),
            "record-signer" => serde_json::json!([record(
                &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
                bytes.len()
            )]),
            "record-forged" => {
                let mut forged = record(&publisher, bytes.len());
                forged["payload"]["size"] = serde_json::json!(bytes.len() + 1);
                serde_json::json!([forged])
            }
            _ => serde_json::json!([record(&publisher, bytes.len())]),
        };
        // Other fixture support rows also carry their own publisher records.
        for (name, component) in components["external"].as_object_mut().unwrap() {
            if name == "llama-server" {
                continue;
            }
            let capsule_version = component
                .get("version")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            for (label, info) in component["platforms"].as_object_mut().unwrap() {
                if info.get("release_path").is_none() {
                    continue;
                }
                if info.get("cid").is_none() {
                    info["cid"] = serde_json::json!(catalog_head_cid(b"fixture support").unwrap());
                }
                let payload = serde_json::json!({"schema":"elastos.capsule.record/v2",
                    "name":name, "platform":label, "capsule_version":capsule_version,
                    "sha256":info["checksum"].as_str().unwrap().strip_prefix("sha256:").unwrap(),
                    "size":info["size"], "cid":info["cid"], "bundle_cid":info["cid"],
                    "release_path":info["release_path"], "signer_did":crate::crypto::encode_signing_key_did(&publisher)});
                capsule_records
                    .as_array_mut()
                    .unwrap()
                    .push(crate::capsule_record::signed_record_v2(&publisher, payload));
            }
        }
        let mut components = serde_json::to_vec(&components).unwrap();
        let binary = data.join("elastos");
        fs::write(&binary, b"signed fixture runtime").unwrap();
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid":catalog_head_cid(bytes).unwrap(),
                "sha256":hex::encode(sha2::Sha256::digest(bytes)), "size":bytes.len()
            })
        };
        let mut release_payload = serde_json::json!({
            "schema":"elastos.release/v1", "version":"0.7.1", "channel":"stable",
            "platforms":{(crate::update::detect_release_platform()):{
                "binary":descriptor(b"signed fixture runtime"),
                "components":descriptor(&components)
            }}
        });
        release_payload = crate::capsule_record::with_record_fields(
            release_payload,
            crate::capsule_record::record_release_fields(
                &publisher,
                capsule_records.as_array().unwrap().clone(),
            ),
        );
        let release = signed_setup_fixture_envelope(release_payload, "elastos.release.v1", 217);
        let head = signed_setup_fixture_envelope(
            serde_json::json!({
                "schema":"elastos.release.head/v1", "version":"0.7.1", "channel":"stable",
                "latest_release_cid":catalog_head_cid(&release).unwrap(),
                "release_sha256":hex::encode(sha2::Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
            217,
        );
        fs::create_dir(data.join("installation")).unwrap();
        fs::set_permissions(data.join("installation"), fs::Permissions::from_mode(0o700)).unwrap();
        for (name, bytes) in [("release-head.json", &head), ("release.json", &release)] {
            let path = data.join("installation").join(name);
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&server).await;
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name":"fixture",
            "publisher_dids":[crate::crypto::encode_signing_key_did(
                &ed25519_dalek::SigningKey::from_bytes(&[217; 32]),
            )],
            "install_path":binary, "installed_version":"0.7.1",
            "head_cid":catalog_head_cid(&head).unwrap(), "publisher_node_id":server.id().to_string(),
            "connect_ticket":crate::carrier::tests::encode_ticket_for(address)
        }))
        .unwrap();
        let mut sources = TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        save_trusted_sources(&data, &sources).unwrap();
        fs::write(
            data.join("config.toml"),
            "carrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        if fault == "manifest" {
            components.push(b'\n');
        }
        fs::write(data.join("components.json"), components).unwrap();
        if fault == "tampered" {
            bytes.push(0);
        }
        if fault == "pending" {
            fs::write(
                data.join(".elastos.update-journal.json"),
                b"retained recovery",
            )
            .unwrap();
        }
        let endpoint = server.clone();
        let serving = tokio::spawn(async move {
            let mut requests = 0;
            while let Some(incoming) = endpoint.accept().await {
                let Ok(connection) = incoming.await else {
                    break;
                };
                while let Ok((mut send, recv)) = connection.accept_bi().await {
                    let mut request = String::new();
                    tokio::io::BufReader::new(recv)
                        .read_line(&mut request)
                        .await
                        .unwrap();
                    let request: serde_json::Value = serde_json::from_str(&request).unwrap();
                    assert_eq!(request["op"], "content_fetch");
                    assert_eq!(request["cid"].as_str(), Some(archive_cid.as_str()));
                    assert!(request.get("path").is_none());
                    assert!(crate::install_transaction::InstallationGuard::acquire(&data).is_err());
                    requests += 1;
                    send.write_all(&(bytes.len() as u64).to_be_bytes())
                        .await
                        .unwrap();
                    send.write_all(&bytes).await.unwrap();
                    send.finish().unwrap();
                }
            }
            requests
        });
        (server, serving, bundle)
    }

    #[tokio::test]
    async fn model_capsules_refuse_legacy_archive_download_before_fetch() {
        let root = tempfile::tempdir().unwrap();
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "release_path":"model-bonsai-8b-q1", "checksum":format!("sha256:{}", "a".repeat(64)),
            "extract_path":"model-bonsai-8b-q1"
        }))
        .unwrap();
        for (name, path) in [
            ("model-bonsai-8b-q1", "capsules/model-bonsai-8b-q1"),
            ("weights", "models/weights.gguf"),
        ] {
            let dest = root.path().join(path);
            let result = download_component(
                root.path(),
                &crate::capsule_record::AdmittedRow::for_test(name, &info),
                &dest,
                FirstPartyCarrierContext::Runtime,
            )
            .await;
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("signed directory preparation"));
            assert!(!dest.exists());
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installed_source_engine_is_reused_during_model_repair_without_a_release_path() {
        let root = tempfile::tempdir().unwrap();
        let (mut manifest, data, bundle) = unix_engine_identity_fixture(root.path());
        let platform = detect_platform();
        let info = manifest
            .external
            .get_mut("llama-server")
            .unwrap()
            .platforms
            .get_mut(&platform)
            .unwrap();
        info.strategy = Some("source-build".into());
        info.url = None;
        assert!(info.release_path.is_none());
        let info = &manifest.external["llama-server"].platforms[&platform];
        write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle).unwrap();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let expected = bundle.canonicalize().unwrap().join("llama-server");
        let start = std::time::Instant::now();
        let reuse = || futures_lite::future::poll_once(ensure_local_model_engine(&data, &bytes));
        let first = reuse()
            .await
            .expect("installed engine lookup waited")
            .unwrap();
        let next = reuse()
            .await
            .expect("model switch waited for acquisition")
            .unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        restore_engine_tree_for_cleanup(&data);
        assert_eq!(first.path, expected);
        assert!(
            first == next,
            "switching models must reuse the verified engine"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_source_engine_refuses_immediately_without_a_release_path() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let platform = detect_platform();
        let relative = format!("libexec/llama.cpp/fixture/{platform}");
        // The installed journey keeps the source recipe but has no engine archive.
        let manifest = serde_json::to_vec(&serde_json::json!({
            "profiles": {}, "external": {"llama-server": {
                "version": "fixture", "platforms": {(platform): {
                    "strategy": "source-build", "install_path": relative,
                    "binary_path": "llama-server", "checksum": format!("sha256:{}", "a".repeat(64))
                }}
            }}
        }))
        .unwrap();
        let start = std::time::Instant::now();
        let refusal =
            futures_lite::future::poll_once(ensure_local_model_engine(root.path(), &manifest))
                .await
                .expect("a missing source engine must not wait for acquisition")
                .err()
                .expect("the engine is absent");
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(
            refusal.downcast_ref::<LocalModelExecutionUnavailable>(),
            Some(&LocalModelExecutionUnavailable::SourceEngineRequired),
            "{refusal:#}"
        );
        let bundle = root.path().join(relative);
        fs::create_dir_all(&bundle).unwrap();
        fs::write(bundle.join("llama-server"), b"unadmitted").unwrap();
        // The writable bundle fails protection before the receipt is opened.
        for directory in bundle.ancestors().take_while(|path| *path != root.path()) {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let start = std::time::Instant::now();
        let error =
            futures_lite::future::poll_once(ensure_local_model_engine(root.path(), &manifest))
                .await
                .expect("an unadmitted engine must not wait for acquisition")
                .err()
                .expect("an engine without a receipt must be refused");
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(!error.is::<LocalModelExecutionUnavailable>());
        assert_eq!(error.to_string(), "engine parent protection is invalid");
    }

    #[tokio::test]
    async fn restarted_home_waits_for_release_acceptance_before_importing_signed_media() {
        let root = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data = fs::canonicalize(root.path()).unwrap();
        fs::set_permissions(&data, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        fs::write(
            data.join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        let (server, serving, _) = signed_engine_fixture(&data, "home-media").await;
        let guard = crate::install_transaction::InstallationGuard::acquire(&data).unwrap();
        let journal = data.join(".elastos.update-journal.json");
        fs::write(&journal, b"prior controller owns restart").unwrap();
        fs::write(
            data.join("config.toml"),
            "protected_content = true\ncarrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        let prepare = prepare_installed_home_media(&data);
        tokio::pin!(prepare);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut prepare)
                .await
                .is_err()
        );
        assert!(!data.join("protected-content").exists());
        assert!(!data.join("tools").exists());
        fs::remove_file(journal).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(550), &mut prepare)
                .await
                .is_err()
        );
        assert!(!data.join("protected-content").exists());
        drop(guard);
        tokio::time::timeout(std::time::Duration::from_secs(30), &mut prepare)
            .await
            .unwrap()
            .unwrap();
        assert!(
            crate::protected_content_runtime::load_runtime_media_provider_bridge_config(&data)
                .unwrap()
                .is_some()
        );
        let bridge = data.join("protected-content/media-provider");
        let config_path = bridge.join("config.json");
        let mut config: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config["timeout_ms"] = serde_json::json!(5000);
        let tuned = serde_json::to_vec_pretty(&config).unwrap();
        fs::write(&config_path, &tuned).unwrap();
        let private_tool = bridge.join("tools/ffmpeg");
        let mode = fs::metadata(&private_tool).unwrap().permissions();
        fs::set_permissions(
            &private_tool,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        fs::write(&private_tool, b"previous version").unwrap();
        fs::set_permissions(&private_tool, mode).unwrap();
        prepare_installed_home_media(&data).await.unwrap();
        assert_eq!(
            fs::read(private_tool).unwrap(),
            fs::read(data.join("tools/media-tools/bin/ffmpeg")).unwrap()
        );
        assert_eq!(fs::read(config_path).unwrap(), tuned);
        prepare_installed_home_media(&data).await.unwrap();
        server.close().await;
        assert_eq!(serving.await.unwrap(), 2);
    }

    /// A busy computer lets the tools answer late. Home does not call them broken and
    /// leave its video and audio out until the next start: it asks them again.
    #[tokio::test]
    async fn a_home_asks_media_tools_again_that_did_not_answer_in_time() {
        let root = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data = fs::canonicalize(root.path()).unwrap();
        fs::set_permissions(&data, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let components = br#"{"external":{},"profiles":{}}"#;
        fs::write(data.join("components.json"), components).unwrap();
        let (server, serving, _) = signed_engine_fixture(&data, "home-media").await;
        fs::write(
            data.join("config.toml"),
            "protected_content = true\ncarrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        // ffmpeg answers late once. Then it answers, and ffprobe is late.
        crate::protected_content_runtime::LATE_MEDIA_TOOLS.set(vec![true, false, true]);
        prepare_installed_home_media(&data).await.unwrap();
        assert!(crate::protected_content_runtime::LATE_MEDIA_TOOLS
            .take()
            .is_empty());
        let config =
            crate::protected_content_runtime::load_runtime_media_provider_bridge_config(&data);
        assert!(config.unwrap().is_some());
        server.close().await;
        serving.await.unwrap();
    }

    #[tokio::test]
    async fn on_demand_engine_refuses_unsigned_tampered_or_unbound_inputs_without_activation() {
        for (fault, expected, fetches) in [
            ("url-only", "URL-only engines are refused", 0),
            (
                "manifest",
                "Installed artifact differs from its signed checksum",
                0,
            ),
            ("pending", "A signed update requires recovery", 0),
            ("tampered", "Checksum mismatch for llama-server", 1),
            ("record-size", "differs from the release components", 0),
            ("record-missing", "no signed capsule record", 0),
            ("record-signer", "not signed by an accepted publisher", 0),
            ("record-forged", "Capsule record signature refused", 0),
            (
                "source-build",
                "This source-checkout Home has no local AI engine",
                0,
            ),
            (
                "local-copy",
                "This source-checkout Home has no local AI engine",
                0,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::write(
                root.path().join("components.json"),
                br#"{"external":{},"profiles":{}}"#,
            )
            .unwrap();
            let (server, serving, bundle) = signed_engine_fixture(root.path(), fault).await;
            let manifest = fs::read(root.path().join("components.json")).unwrap();
            let Err(error) = ensure_local_model_engine(root.path(), &manifest).await else {
                panic!("{fault}: engine acquisition must be refused");
            };
            assert!(
                format!("{error:#}").contains(expected),
                "{fault}: {error:#}"
            );
            if matches!(fault, "source-build" | "local-copy") {
                assert_eq!(
                    error.downcast_ref::<LocalModelExecutionUnavailable>(),
                    Some(&LocalModelExecutionUnavailable::SourceEngineRequired)
                );
                let message = error.to_string();
                assert!(message.contains("qualified Ubuntu 22.04 bundle"));
                assert!(message.contains("ELASTOS_LLAMA_AMD64_BUNDLE"));
                assert!(message.contains("ELASTOS_LLAMA_ARM64_BUNDLE"));
                assert!(message.contains("SETUP_SOURCE_HOME_INSTALL_LLAMA_SERVER=1 to install it"));
            }
            assert!(
                !bundle.exists(),
                "{fault}: engine bundle must not be activated"
            );
            server.close().await;
            assert_eq!(serving.await.unwrap(), fetches, "{fault}");
        }
    }

    #[tokio::test]
    async fn browser_image_downloads_only_the_admitted_release_row() {
        let platform = detect_platform();
        if platform != "darwin-arm64" && platform != "linux-arm64" {
            return; // Other hosts select a remote Engine and have no image row.
        }
        let image = |digest: char| {
            serde_json::json!({"install_path": browser_vm_image::INSTALL_PATH,
                "extract_path": browser_vm_image::NAME, "strategy": browser_vm_image::NAME,
                "release_path": "browser-image.tar.gz",
                "checksum": format!("sha256:{}", digest.to_string().repeat(64)), "size": 1})
        };
        let components = |digest: char| {
            serde_json::to_vec(&serde_json::json!({"external": {browser_vm_image::NAME: {
                "install_path": browser_vm_image::INSTALL_PATH,
                "platforms": {platform.clone(): image(digest)}}}, "profiles": {}}))
            .unwrap()
        };
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("components.json"), components('a')).unwrap();
        let (server, serving, _bundle) = signed_engine_fixture(root.path(), "none").await;
        let data = root.path().canonicalize().unwrap();
        // A manifest that differs from the signed release names another image.
        let mut stale: serde_json::Value =
            serde_json::from_slice(&fs::read(data.join("components.json")).unwrap()).unwrap();
        stale["external"][browser_vm_image::NAME]["platforms"][&platform] = image('b');
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();
        let error = ensure_browser_vm_image_in_context(&data, FirstPartyCarrierContext::Runtime)
            .await
            .unwrap_err();
        // The stale manifest is refused at the signed components descriptor,
        // under the operator repair guidance.
        let error = format!("{error:#}");
        assert!(
            error.contains("Installed release inputs require repair")
                && error.contains("Installed component manifest verification failed")
                && error.contains("Installed artifact differs from its signed checksum"),
            "{error}"
        );
        assert!(!data.join(browser_vm_image::INSTALL_PATH).exists());
        server.close().await;
        assert_eq!(serving.await.unwrap(), 0);
    }

    #[tokio::test]
    async fn browser_helpers_download_only_rows_of_the_admitted_release() {
        let root = tempfile::tempdir().unwrap();
        // The installed signed release has no Browser host helpers.
        fs::write(
            root.path().join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        let (server, serving, _bundle) = signed_engine_fixture(root.path(), "none").await;
        let data = root.path().canonicalize().unwrap();
        // A manifest read before an update finished still names an old helper.
        let stale: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"browser-host":{"components":["helper"]}},
            "external":{"helper":{"install_path":"bin/helper","platforms":{"darwin-arm64":{
                "release_path":"llama-fixture.tar.gz", "install_path":"bin/helper",
                "checksum":format!("sha256:{}", "a".repeat(64)), "size":1}}}}
        }))
        .unwrap();
        let error = browser_config::ensure_host_components(
            &data,
            &stale,
            "darwin-arm64",
            FirstPartyCarrierContext::Runtime,
            &Default::default(),
        )
        .await
        .unwrap_err();
        // Nothing of the stale row is fetched or written; only the first-selection
        // notice remains, as for a release without helpers to install.
        assert!(
            error.to_string().contains("Close Home, run elastos setup"),
            "{error:#}"
        );
        assert!(!data.join("bin/helper").exists());
        server.close().await;
        assert_eq!(serving.await.unwrap(), 0);
    }

    /// The on-demand engine is in no profile, so its pinned version is a path
    /// part checked where it is used: admission, the model provider's Seatbelt
    /// read and the fetch each refuse `B10516` or `.cache` by name, with nothing
    /// fetched or written and no read granted.
    #[tokio::test]
    async fn on_demand_engine_refuses_a_version_that_is_not_a_plain_name() {
        for version in ["B10516", ".cache"] {
            let root = tempfile::tempdir().unwrap();
            fs::write(
                root.path().join("components.json"),
                br#"{"external":{},"profiles":{}}"#,
            )
            .unwrap();
            let fault = format!("version:{version}");
            let (server, serving, bundle) = signed_engine_fixture(root.path(), &fault).await;
            let bytes = fs::read(root.path().join("components.json")).unwrap();
            let manifest: ComponentsManifest = serde_json::from_slice(&bytes).unwrap();
            let refused = format!(
                "llama-server install path libexec/llama.cpp/{version}/{} is refused",
                detect_platform()
            );
            let error = admit_release_components(&manifest, &detect_platform()).unwrap_err();
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = local_model_engine_confinement_bundle(root.path(), &manifest).unwrap_err();
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let before = tree_snapshot(root.path());
            let Err(error) = ensure_local_model_engine(root.path(), &bytes).await else {
                panic!("{version}: engine acquisition must be refused");
            };
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(tree_snapshot(root.path()), before, "{version}");
            assert!(!bundle.exists(), "{version}");
            server.close().await;
            assert_eq!(serving.await.unwrap(), 0, "{version}");
        }
    }

    #[tokio::test]
    async fn on_demand_engine_fetches_signed_bundle_over_carrier_then_reuses_it() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        let (server, serving, bundle) = signed_engine_fixture(root.path(), "none").await;
        let manifest = fs::read(root.path().join("components.json")).unwrap();
        let first = ensure_local_model_engine(root.path(), &manifest).await;
        assert!(first.is_ok(), "{:#}", first.err().unwrap());
        assert!(
            bundle.join("llama-server").is_file(),
            "engine binary extracted"
        );
        assert!(
            bundle.join("libfixture.so").is_file(),
            "engine library extracted"
        );
        // An installed engine is verified and reused; Carrier is not asked again.
        let second = ensure_local_model_engine(root.path(), &manifest).await;
        assert!(second.is_ok(), "{:#}", second.err().unwrap());
        server.close().await;
        assert_eq!(serving.await.unwrap(), 1);
    }

    /// Setup downloads the engine, then writes its receipt. The download looks
    /// for the binary before that receipt, while the new tree is still beside
    /// the install path.
    #[tokio::test]
    async fn a_first_engine_download_finds_the_staged_binary() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        let (server, serving, bundle) = signed_engine_fixture(root.path(), "none").await;
        let data = root.path().canonicalize().unwrap();
        let _writer = crate::install_transaction::InstallationGuard::acquire(&data).unwrap();
        let manifest: ComponentsManifest =
            serde_json::from_slice(&fs::read(data.join("components.json")).unwrap()).unwrap();
        let platform = detect_platform();
        let info = resolve_platform_info(&manifest.external["llama-server"], &platform).unwrap();
        let admitted = admit_installed_components(&data, FirstPartyCarrierContext::Setup)
            .unwrap()
            .unwrap();
        let row = admitted.admission.row("llama-server", info).unwrap();
        let downloaded =
            download_component(&data, &row, &bundle, FirstPartyCarrierContext::Setup).await;
        server.close().await;
        let _ = serving.await;
        downloaded.unwrap();
        write_cache_metadata(&manifest, Some(info), &platform, "llama-server", &bundle).unwrap();
        assert!(
            bundle.join("llama-server").is_file(),
            "the receipt step publishes the staged engine"
        );
    }

    fn signed_setup_snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
        use std::os::unix::fs::PermissionsExt;

        let mut snapshot = BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let bytes = if metadata.is_dir() {
                snapshot.extend(signed_setup_snapshot(&path));
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            snapshot.insert(path, (metadata.permissions().mode(), bytes));
        }
        snapshot
    }

    async fn signed_setup_carrier_fixture(case: &str, existing_metadata: bool) {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::io::AsyncBufReadExt;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let binary = data.join("elastos");
        fs::write(&binary, b"signed fixture runtime").unwrap();
        let publisher = crate::crypto::encode_signing_key_did(
            &ed25519_dalek::SigningKey::from_bytes(&[217; 32]),
        );
        let catalog = signed_setup_fixture_envelope(
            crate::api::capsule_inventory::tests::model_catalog_fixture(),
            "elastos.model.catalog.v1",
            if case == "catalog signer" { 218 } else { 217 },
        );
        let network = case
            .starts_with("network")
            .then(|| crate::collaboration_release_network::tests::signed_profile_chain_config(1).1)
            .map(|mut chain| chain.remove(0));
        let mut components = format!(
            "{{\n \"publisher_extension\":true, \"external\":{{\"effect\":{{
            \"install_path\":\"bin/effect\",\"platforms\":{{\"*\":{{
                \"release_path\":\"effect\", \"cid\":\"{}\", \"checksum\":\"sha256:{:x}\", \"size\":{}
            }}}}
        }}}},\"profiles\":{{\"home\":{{\"components\":[\"effect\"]}}}},
        \"model_catalog\":{{\"head_cid\":\"{}\",\"publisher_dids\":[\"{}\"]}}\n}}\n",
            catalog_head_cid(b"Carrier component").unwrap(),
            sha2::Sha256::digest(b"Carrier component"),
            b"Carrier component".len(),
            catalog_head_cid(&catalog).unwrap(),
            publisher
        )
        .into_bytes();
        if let Some(network) = &network {
            let config: serde_json::Value = serde_json::from_slice(network).unwrap();
            let mut manifest: serde_json::Value = serde_json::from_slice(&components).unwrap();
            manifest["collaboration_network"] = serde_json::json!({
                "head_cid": catalog_head_cid(network).unwrap(),
                "expected_network_id": config["expected_network_id"],
                "trusted_profile_signer_dids": config["trusted_profile_signer_dids"],
            });
            components = serde_json::to_vec(&manifest).unwrap();
        }
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid": catalog_head_cid(bytes).unwrap(),
                "sha256": hex::encode(sha2::Sha256::digest(bytes)), "size": bytes.len()
            })
        };
        let record_key = ed25519_dalek::SigningKey::from_bytes(&[217; 32]);
        let effect_record = crate::capsule_record::signed_record_v2(
            &record_key,
            serde_json::json!({
                "schema": "elastos.capsule.record/v2",
                "name": "effect",
                "platform": "*",
                "capsule_version": null,
                "sha256": format!("{:x}", sha2::Sha256::digest(b"Carrier component")),
                "size": b"Carrier component".len(),
                "cid": catalog_head_cid(b"Carrier component").unwrap(),
                "bundle_cid": catalog_head_cid(b"Carrier component").unwrap(),
                "release_path": "effect",
                "signer_did": crate::crypto::encode_signing_key_did(&record_key),
            }),
        );
        let mut release_payload = serde_json::json!({
            "schema":"elastos.release/v1", "version":"0.7.1", "channel":"stable",
            "platforms":{(crate::update::detect_release_platform()):{
                "binary":descriptor(b"signed fixture runtime"), "components":descriptor(&components)
            }}
        });
        release_payload = crate::capsule_record::with_record_fields(
            release_payload,
            crate::capsule_record::record_release_fields(&record_key, vec![effect_record]),
        );
        let release = signed_setup_fixture_envelope(
            release_payload,
            "elastos.release.v1",
            if case == "release signer" { 218 } else { 217 },
        );
        let head = signed_setup_fixture_envelope(
            serde_json::json!({
                "schema":"elastos.release.head/v1", "version":"0.7.1", "channel":"stable",
                "latest_release_cid":catalog_head_cid(&release).unwrap(),
                "release_sha256":hex::encode(sha2::Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
            if case == "head signer" { 218 } else { 217 },
        );
        fs::create_dir(data.join("installation")).unwrap();
        fs::set_permissions(data.join("installation"), fs::Permissions::from_mode(0o700)).unwrap();
        for (name, bytes) in [("release-head.json", &head), ("release.json", &release)] {
            fs::write(data.join("installation").join(name), bytes).unwrap();
            fs::set_permissions(
                data.join("installation").join(name),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&server).await;
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name":"fixture", "publisher_dids":[publisher], "install_path":binary,
            "installed_version":"0.7.1", "head_cid":catalog_head_cid(&head).unwrap(),
            "publisher_node_id":server.id().to_string(),
            "connect_ticket":crate::carrier::tests::encode_ticket_for(address)
        }))
        .unwrap();
        let mut sources = TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        save_trusted_sources(&data, &sources).unwrap();
        fs::write(
            data.join("config.toml"),
            "carrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        if existing_metadata {
            fs::write(data.join("components.json"), b"previous components").unwrap();
            fs::write(data.join(MODEL_CATALOG_FILE), b"previous catalog").unwrap();
        }
        if case == "network isolated" {
            crate::collaboration_release_network::choose_isolated(&data).unwrap();
        }
        if case == "pending journal" {
            fs::write(
                data.join(".elastos.update-journal.json"),
                b"retained recovery",
            )
            .unwrap();
        }
        // Establish the guard file before snapshotting; refusal must not change
        // anything else, including when neither metadata file exists yet.
        let mut held = Some(crate::install_transaction::InstallationGuard::acquire(&data).unwrap());
        if case != "writer busy" {
            drop(held.take());
        }
        let before = signed_setup_snapshot(&data);
        let mut served_components = components.clone();
        if case == "component hash" {
            served_components[1] = b' ';
        }
        let mut served_catalog = catalog.clone();
        if case == "catalog hash" {
            served_catalog.push(b'\n');
        }
        let mut files = HashMap::from([
            (
                format!(
                    "components-{}.json",
                    crate::update::detect_release_platform()
                ),
                served_components,
            ),
            (MODEL_CATALOG_FILE.to_owned(), served_catalog),
            ("effect".to_owned(), b"Carrier component".to_vec()),
        ]);
        if let Some(network) = &network {
            let mut served_network = network.clone();
            if case == "network hash" {
                served_network.push(b'\n');
            }
            files.insert(
                crate::collaboration_release_network::RELEASE_COLLABORATION_NETWORK_FILE.to_owned(),
                served_network,
            );
        }
        let files = Arc::new(files);
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        let endpoint = server.clone();
        let writer_parent = data.clone();
        let oversized_catalog = case == "catalog size";
        let oversized_network = case == "network size";
        // Every signed input is fetched by its CID; the source's newest names never apply.
        let mut names = HashMap::from([
            (
                catalog_head_cid(b"Carrier component").unwrap(),
                "effect".to_owned(),
            ),
            (
                catalog_head_cid(&components).unwrap(),
                format!(
                    "components-{}.json",
                    crate::update::detect_release_platform()
                ),
            ),
            (
                catalog_head_cid(&catalog).unwrap(),
                MODEL_CATALOG_FILE.to_owned(),
            ),
        ]);
        if let Some(network) = &network {
            names.insert(
                catalog_head_cid(network).unwrap(),
                crate::collaboration_release_network::RELEASE_COLLABORATION_NETWORK_FILE.to_owned(),
            );
        }
        let serving = tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                let Ok(connection) = incoming.await else {
                    break;
                };
                while let Ok((mut send, recv)) = connection.accept_bi().await {
                    let mut request = String::new();
                    tokio::io::BufReader::new(recv)
                        .read_line(&mut request)
                        .await
                        .unwrap();
                    let mut request: serde_json::Value = serde_json::from_str(&request).unwrap();
                    assert_eq!(
                        request["op"], "content_fetch",
                        "signed input fetched by name"
                    );
                    assert!(
                        request.get("path").is_none(),
                        "signed input fetched by name"
                    );
                    request["path"] = names[request["cid"].as_str().unwrap()].clone().into();
                    assert!(
                        crate::install_transaction::InstallationGuard::acquire(&writer_parent)
                            .is_err(),
                        "setup must retain the writer across Carrier reads"
                    );
                    if request["path"] != "effect" {
                        assert_eq!(signed_setup_snapshot(&writer_parent), before);
                    }
                    observed.fetch_add(1, Ordering::SeqCst);
                    if oversized_catalog && request["path"] == MODEL_CATALOG_FILE {
                        // Keep the body open and unsent: refusal must use the header alone.
                        send.write_all(&((MAX_MODEL_CATALOG_BYTES as u64) + 1).to_be_bytes())
                            .await
                            .unwrap();
                        let _ = send.stopped().await;
                        continue;
                    }
                    if oversized_network
                        && request["path"]
                            == crate::collaboration_release_network::RELEASE_COLLABORATION_NETWORK_FILE
                    {
                        // Refuse the header without waiting for an oversized body.
                        send.write_all(
                            &((crate::collaboration_startup::MAX_STARTUP_CONFIG_BYTES as u64) + 1)
                                .to_be_bytes(),
                        )
                        .await
                        .unwrap();
                        let _ = send.stopped().await;
                        continue;
                    }
                    let bytes = &files[request["path"].as_str().unwrap()];
                    send.write_all(&(bytes.len() as u64).to_be_bytes())
                        .await
                        .unwrap();
                    send.write_all(bytes).await.unwrap();
                    send.finish().unwrap();
                }
            }
            before
        });
        let result =
            run_with_data_dir(data.clone(), None, vec![], vec![], false, false, None).await;
        server.close().await;
        let before = serving.await.unwrap();
        drop(held);
        if matches!(case, "fresh" | "network fresh" | "network isolated") {
            result.unwrap();
            assert_eq!(fs::read(data.join("components.json")).unwrap(), components);
            assert_eq!(fs::read(data.join(MODEL_CATALOG_FILE)).unwrap(), catalog);
            assert_eq!(
                fs::read(data.join("bin/effect")).unwrap(),
                b"Carrier component"
            );
            let config = data.join(crate::collaboration_startup::COLLABORATION_STARTUP_CONFIG_FILE);
            if case == "network fresh" {
                assert_eq!(fs::read(&config).unwrap(), network.unwrap());
                assert_eq!(
                    fs::metadata(&config).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert_eq!(requests.load(Ordering::SeqCst), 4);
            } else {
                assert!(fs::symlink_metadata(&config).is_err(), "{case}");
                assert_eq!(requests.load(Ordering::SeqCst), 3);
            }
        } else {
            assert!(result.is_err(), "{case}");
            assert_eq!(signed_setup_snapshot(&data), before, "{case}");
            if matches!(case, "catalog size" | "network size") {
                let bound = if case == "catalog size" {
                    MAX_MODEL_CATALOG_BYTES
                } else {
                    crate::collaboration_startup::MAX_STARTUP_CONFIG_BYTES
                };
                let error = format!("{:#}", result.unwrap_err());
                assert!(
                    error.contains(&format!("exceeds its {bound}-byte bound")),
                    "{error}"
                );
            }
            let expected_requests = match case {
                "component hash" => 1,
                "catalog hash" | "catalog signer" | "catalog size" => 2,
                "network hash" | "network size" => 3,
                "head signer" | "release signer" | "pending journal" | "writer busy" => 0,
                _ => panic!("unknown refusal case"),
            };
            assert_eq!(requests.load(Ordering::SeqCst), expected_requests, "{case}");
        }
    }

    /// `source` reachable over Carrier, serving exactly `items` by CID, never by
    /// name. Returns the saved source and the CIDs requested once the server closes.
    pub(crate) async fn carrier_cid_source(
        data_dir: &Path,
        source: &TrustedSource,
        items: HashMap<String, Vec<u8>>,
    ) -> (
        TrustedSource,
        iroh::Endpoint,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        use tokio::io::AsyncBufReadExt;

        let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&server).await;
        let mut reachable = source.clone();
        reachable.connect_ticket = crate::carrier::tests::encode_ticket_for(address);
        reachable.publisher_node_id = server.id().to_string();
        let mut sources = TrustedSourcesConfig::empty();
        sources.upsert_source(reachable.clone());
        save_trusted_sources(data_dir, &sources).unwrap();
        fs::write(
            data_dir.join("config.toml"),
            "carrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        let endpoint = server.clone();
        let serving = tokio::spawn(async move {
            let mut requested = Vec::new();
            while let Some(incoming) = endpoint.accept().await {
                let Ok(connection) = incoming.await else {
                    break;
                };
                while let Ok((mut send, recv)) = connection.accept_bi().await {
                    let mut request = String::new();
                    tokio::io::BufReader::new(recv)
                        .read_line(&mut request)
                        .await
                        .unwrap();
                    let request: serde_json::Value = serde_json::from_str(&request).unwrap();
                    assert_eq!(
                        request["op"], "content_fetch",
                        "signed input fetched by name"
                    );
                    let cid = request["cid"].as_str().unwrap().to_owned();
                    requested.push(cid.clone());
                    let Some(bytes) = items.get(&cid) else {
                        continue;
                    };
                    send.write_all(&(bytes.len() as u64).to_be_bytes())
                        .await
                        .unwrap();
                    send.write_all(bytes).await.unwrap();
                    send.finish().unwrap();
                }
            }
            requested
        });
        (reachable, server, serving)
    }

    pub(crate) async fn carrier_component_download_fixture(
        data_dir: &Path,
        release_path: &'static str,
        bytes: Vec<u8>,
    ) -> (iroh::Endpoint, tokio::task::JoinHandle<()>, PlatformInfo) {
        use tokio::io::AsyncBufReadExt;

        let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&server).await;
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "publisher_dids": [elastos_identity::derive_did(&[217; 32]).1],
            "connect_ticket": crate::carrier::tests::encode_ticket_for(address),
            "publisher_node_id": server.id().to_string()
        }))
        .unwrap();
        let mut sources = TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        save_trusted_sources(data_dir, &sources).unwrap();
        fs::write(
            data_dir.join("config.toml"),
            "carrier_bind_addr = \"127.0.0.1:0\"\n",
        )
        .unwrap();

        let digest = sha2::Sha256::digest(&bytes);
        let cid = cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap(),
        );
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "url": "http://127.0.0.1:9/unused",
            "release_path": release_path,
            "cid": cid.to_string(),
            "checksum": format!("sha256:{digest:x}")
        }))
        .unwrap();
        let served_cid = cid.to_string();
        let endpoint = server.clone();
        let serving = tokio::spawn(async move {
            let connection = endpoint.accept().await.unwrap().await.unwrap();
            let (mut send, recv) = connection.accept_bi().await.unwrap();
            let mut request = String::new();
            tokio::io::BufReader::new(recv)
                .read_line(&mut request)
                .await
                .unwrap();
            let request = serde_json::from_str::<serde_json::Value>(&request).unwrap();
            // The descriptor is signed with a CID, so a fetch by release name is refused.
            assert_eq!(
                request["op"], "content_fetch",
                "fetched {release_path} by name"
            );
            assert_eq!(request["cid"], served_cid);
            send.write_all(&(bytes.len() as u64).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&bytes).await.unwrap();
            send.finish().unwrap();
            connection.closed().await;
        });
        (server, serving, info)
    }

    #[tokio::test]
    async fn download_component_accepts_release_path_and_cid_over_carrier() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, serving, info) =
            carrier_component_download_fixture(tmp.path(), "artifact", b"carrier fixture".to_vec())
                .await;
        let dest = tmp.path().join("bin/kubo");
        let result = download_component(
            tmp.path(),
            &crate::capsule_record::AdmittedRow::for_test("kubo", &info),
            &dest,
            FirstPartyCarrierContext::Setup,
        )
        .await;
        server.close().await;
        serving.await.unwrap();

        result.unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"carrier fixture");
    }

    #[tokio::test]
    async fn download_component_rejects_cid_checksum_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, serving, mut info) =
            carrier_component_download_fixture(tmp.path(), "artifact", b"carrier fixture".to_vec())
                .await;
        info.checksum = Some(format!(
            "sha256:{:x}",
            sha2::Sha256::digest(b"different component")
        ));
        let dest = tmp.path().join("bin/kubo");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"installed fixture").unwrap();
        let result = download_component(
            tmp.path(),
            &crate::capsule_record::AdmittedRow::for_test("kubo", &info),
            &dest,
            FirstPartyCarrierContext::Setup,
        )
        .await;
        server.close().await;
        serving.await.unwrap();

        let error = result.unwrap_err().to_string();
        assert!(error.contains("Checksum mismatch for kubo"), "{error}");
        assert_eq!(fs::read(dest).unwrap(), b"installed fixture");
    }

    fn pinned_update(components: &[u8]) -> crate::capsule_record::UpdateRecords {
        crate::capsule_record::UpdateRecords {
            installed: None,
            next: crate::capsule_record::test_release_admission(components, 71),
        }
    }

    #[tokio::test]
    async fn refresh_without_release_records_is_refused_before_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let components = br#"{"external":{},"capsules":{},"profiles":{}}"#;
        fs::write(tmp.path().join("components.json"), components).unwrap();
        let before = tree_snapshot(tmp.path());
        let error = refresh_installed_components_for_update(
            tmp.path(),
            Some(components),
            components,
            "x86_64-linux",
            &crate::capsule_record::UpdateRecords::default(),
        )
        .await
        .unwrap_err();
        assert!(error.is::<crate::capsule_record::UpdateRequired>());
        assert_eq!(tree_snapshot(tmp.path()), before);
    }

    #[tokio::test]
    async fn update_refresh_preserves_manifest_bytes_without_asset_changes() {
        let new_bytes = b"{ \n \"profiles\": {}, \"external\":{}, \"capsules\": {}, \"publisher_extension\":true }\n";
        let old_bytes = br#"{"external":{},"capsules":{},"profiles":{}}"#;
        for old in [None, Some(old_bytes.as_slice()), Some(new_bytes.as_slice())] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("components.json");
            fs::write(&path, new_bytes).unwrap();
            let expected_hash = sha2::Sha256::digest(new_bytes);
            let refreshed = refresh_installed_components_for_update(
                tmp.path(),
                old,
                new_bytes,
                "x86_64-linux",
                &pinned_update(new_bytes),
            )
            .await
            .unwrap();
            assert!(refreshed.is_empty());
            let installed = fs::read(&path).unwrap();
            assert_eq!(sha2::Sha256::digest(&installed), expected_hash);
            assert_eq!(installed, new_bytes);
        }
    }

    #[tokio::test]
    async fn test_refresh_installed_components_for_update_refreshes_changed_local_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let old_source = data_dir.join("old-localhost-provider");
        let new_source = data_dir.join("new-localhost-provider");
        fs::write(&old_source, b"old-binary").unwrap();
        fs::write(&new_source, b"new-binary").unwrap();

        let install_path = data_dir.join("bin/localhost-provider");
        fs::create_dir_all(install_path.parent().unwrap()).unwrap();
        fs::write(&install_path, b"old-binary").unwrap();

        let old_manifest = serde_json::json!({
            "external": {
                "localhost-provider": {
                    "version": "0.1.0",
                    "install_path": "bin/localhost-provider",
                    "platforms": {
                        "x86_64-linux": {
                            "strategy": "local-copy",
                            "source": old_source.to_string_lossy(),
                            "install_path": "bin/localhost-provider"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        let new_manifest = serde_json::json!({
            "external": {
                "localhost-provider": {
                    "version": "0.2.0",
                    "install_path": "bin/localhost-provider",
                    "platforms": {
                        "x86_64-linux": {
                            "strategy": "local-copy",
                            "source": new_source.to_string_lossy(),
                            "install_path": "bin/localhost-provider"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });

        // The updater installs the publisher's bytes before refreshing assets.
        let mut new_bytes = b" \n".to_vec();
        new_bytes.extend(serde_json::to_vec(&new_manifest).unwrap());
        new_bytes.extend(b"\n ");
        let manifest_path = data_dir.join("components.json");
        fs::write(&manifest_path, &new_bytes).unwrap();
        let expected_hash = sha2::Sha256::digest(&new_bytes);
        let refreshed = refresh_installed_components_for_update(
            data_dir,
            Some(&serde_json::to_vec(&old_manifest).unwrap()),
            &new_bytes,
            "x86_64-linux",
            &pinned_update(&new_bytes),
        )
        .await
        .unwrap();

        assert_eq!(refreshed, vec!["localhost-provider".to_string()]);
        assert_eq!(fs::read(&install_path).unwrap(), b"new-binary");
        let installed = fs::read(&manifest_path).unwrap();
        assert_eq!(sha2::Sha256::digest(&installed), expected_hash);
        assert_eq!(installed, new_bytes);
    }

    /// A component the refresh replaces, before 0.8.0 (no capsule records).
    fn unpinned_component(source: &Path, install_path: &str, version: &str) -> serde_json::Value {
        serde_json::json!({
            "version": version,
            "install_path": install_path,
            "platforms": {"x86_64-linux": {
                "strategy": "local-copy",
                "source": source.to_string_lossy(),
                "install_path": install_path
            }}
        })
    }

    /// A refresh of `new` over `old`, with no capsule records, refused before it
    /// writes. Its error text, with the data directory unchanged.
    async fn refused_unpinned_refresh(
        data_dir: &Path,
        old: serde_json::Value,
        new: serde_json::Value,
    ) -> String {
        let before = tree_snapshot(data_dir);
        let error = refresh_installed_components_for_update(
            data_dir,
            Some(&serde_json::to_vec(&old).unwrap()),
            &serde_json::to_vec(&new).unwrap(),
            "x86_64-linux",
            &crate::capsule_record::UpdateRecords::default(),
        )
        .await
        .expect_err("a release without records was written past a refusal");
        assert_eq!(
            tree_snapshot(data_dir),
            before,
            "the refused refresh changed the data directory"
        );
        format!("{error:#}")
    }

    /// A release without capsule records skips the closure stage, so the plan
    /// check is what refuses an artifact path outside the support folders.
    /// Components the refresh would replace come with it: the whole plan is
    /// checked before the first write, so none of them is written either. The
    /// plan follows the release map's hash order, so each case runs a few
    /// times to place a kept component before the refused one.
    #[tokio::test]
    async fn a_release_without_records_refuses_an_unsafe_install_path_before_it_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let data_dir = root.join("data");
        let source = root.join("new-binary");
        fs::write(&source, b"new-binary").unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        let kept = ["first", "second", "third"];
        for name in kept.iter().chain(&["tool"]) {
            fs::write(data_dir.join("bin").join(name), b"old-binary").unwrap();
        }
        let absolute = root.join("absolute-escape");
        for _ in 0..3 {
            for install_path in ["../escape", absolute.to_str().unwrap()] {
                let release = |version: &str, tool: &str| {
                    let mut external = serde_json::Map::new();
                    for name in kept {
                        let path = format!("bin/{name}");
                        external.insert(name.into(), unpinned_component(&source, &path, version));
                    }
                    external.insert("tool".into(), unpinned_component(&source, tool, version));
                    serde_json::json!({"external": external, "capsules": {}, "profiles": {}})
                };
                let old = release("0.1.0", "bin/tool");
                let new = release("0.2.0", install_path);
                let text = refused_unpinned_refresh(&data_dir, old, new).await;
                assert!(
                    text.contains(&format!("tool install path {install_path} is refused"))
                        && text.contains("unsafe release support path"),
                    "{text}"
                );
                assert!(!root.join("escape").exists(), "{install_path}");
                assert!(!absolute.exists(), "{install_path}");
            }
        }
    }

    /// A release without capsule records names a whole support folder or the
    /// model catalogue as an artifact's install path. The plan check refuses it
    /// by name before the first write: the catalogue, the capsules folder and
    /// the binaries are kept.
    #[tokio::test]
    async fn a_release_without_records_refuses_a_support_folder_or_the_catalogue() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let data_dir = root.join("data");
        let source = root.join("new-binary");
        fs::write(&source, b"new-binary").unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::create_dir_all(data_dir.join("capsules")).unwrap();
        fs::write(data_dir.join("bin/tool"), b"old-binary").unwrap();
        fs::write(data_dir.join("model-catalog.json"), b"catalog").unwrap();
        fs::write(data_dir.join("capsules/install-cids.json"), b"{}").unwrap();
        for install_path in ["model-catalog.json", "capsules", "bin"] {
            let old = serde_json::json!({"external": {
                "tool": unpinned_component(&source, "bin/tool", "0.1.0")
            }, "capsules": {}, "profiles": {}});
            let new = serde_json::json!({"external": {
                "tool": unpinned_component(&source, install_path, "0.2.0")
            }, "capsules": {}, "profiles": {}});
            let text = refused_unpinned_refresh(&data_dir, old, new).await;
            assert!(
                text.contains(&format!("tool install path {install_path} is refused"))
                    && text.contains("unsafe release support path"),
                "{text}"
            );
        }
    }

    /// Before 0.8.0 the artifact was written in place and its metadata target
    /// refused after it. The plan check refuses both before the first write.
    #[tokio::test]
    async fn a_release_without_records_refuses_a_metadata_target_before_its_artifact() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let data_dir = root.join("data");
        let source = root.join("new-binary");
        fs::write(&source, b"new-binary").unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("bin/tool"), b"old-binary").unwrap();
        let old = serde_json::json!({"external": {
            "tool": unpinned_component(&source, "bin/tool", "0.1.0")
        }, "capsules": {}, "profiles": {}});
        let mut tool = unpinned_component(&source, "bin/tool", "0.2.0");
        tool["capsule_metadata"] = serde_json::json!({"platforms": {"*": {
            "release_path": "tool-capsule.tar.gz", "install_path": "../tool",
            "extract_path": "pkg", "checksum": format!("sha256:{}", "a".repeat(64))
        }}});
        let new = serde_json::json!({"external": {"tool": tool}, "capsules": {}, "profiles": {}});
        let text = refused_unpinned_refresh(&data_dir, old, new).await;
        assert!(
            text.contains("capsule component 'tool' install_path must not escape data_dir"),
            "{text}"
        );
        assert_eq!(fs::read(data_dir.join("bin/tool")).unwrap(), b"old-binary");
        assert!(!root.join("tool").exists());
    }

    /// A component named `capsules` whose capsule metadata installs at
    /// `capsules`. The refresh refuses it by name before its first write, so
    /// the whole capsules folder is never replaced.
    #[tokio::test]
    async fn a_refresh_refuses_capsule_metadata_that_is_the_whole_capsules_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let data_dir = root.join("data");
        let source = root.join("new-binary");
        fs::write(&source, b"new-binary").unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::create_dir_all(data_dir.join("capsules/kept")).unwrap();
        fs::write(data_dir.join("bin/capsules"), b"old-binary").unwrap();
        fs::write(data_dir.join("capsules/kept/capsule.json"), b"{}").unwrap();
        fs::write(data_dir.join("capsules/install-cids.json"), b"{}").unwrap();
        let old = serde_json::json!({"external": {
            "capsules": unpinned_component(&source, "bin/capsules", "0.1.0")
        }, "capsules": {}, "profiles": {}});
        let mut tool = unpinned_component(&source, "bin/capsules", "0.2.0");
        tool["capsule_metadata"] = serde_json::json!({"platforms": {"*": {
            "release_path": "capsules-capsule.tar.gz", "install_path": "capsules",
            "extract_path": "pkg", "checksum": format!("sha256:{}", "a".repeat(64))
        }}});
        let new =
            serde_json::json!({"external": {"capsules": tool}, "capsules": {}, "profiles": {}});
        let text = refused_unpinned_refresh(&data_dir, old, new).await;
        assert!(
            text.contains("capsules install path capsules is refused")
                && text.contains("unsafe release support path"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn test_refresh_installed_components_for_update_refreshes_stale_alias_platform() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let old_source = data_dir.join("old-localhost-provider");
        let new_source = data_dir.join("new-localhost-provider");
        let install_path = data_dir.join("bin/localhost-provider");
        fs::write(&old_source, b"old-binary").unwrap();
        fs::write(&new_source, b"new-binary-with-more-bytes").unwrap();
        fs::create_dir_all(install_path.parent().unwrap()).unwrap();
        fs::write(&install_path, b"old-binary").unwrap();

        let old_manifest = serde_json::json!({
            "external": {
                "localhost-provider": {
                    "version": "0.1.0",
                    "install_path": "bin/localhost-provider",
                    "platforms": {
                        "linux-arm64": {
                            "strategy": "local-copy",
                            "source": old_source.to_string_lossy(),
                            "install_path": "bin/localhost-provider"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        let new_manifest = serde_json::json!({
            "external": {
                "localhost-provider": {
                    "version": "0.2.0",
                    "install_path": "bin/localhost-provider",
                    "platforms": {
                        "linux-arm64": {
                            "strategy": "local-copy",
                            "source": new_source.to_string_lossy(),
                            "install_path": "bin/localhost-provider"
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        let refreshed = refresh_installed_components_for_update(
            data_dir,
            Some(&serde_json::to_vec(&old_manifest).unwrap()),
            &serde_json::to_vec(&new_manifest).unwrap(),
            "aarch64-linux",
            &pinned_update(&serde_json::to_vec(&new_manifest).unwrap()),
        )
        .await
        .unwrap();

        assert_eq!(refreshed, vec!["localhost-provider".to_string()]);
        assert_eq!(
            fs::read(&install_path).unwrap(),
            b"new-binary-with-more-bytes"
        );
    }

    /// A records-bearing release installs Home-profile support before any Home
    /// document exists.
    #[cfg(unix)]
    #[tokio::test]
    async fn records_bearing_update_installs_home_profile_support_before_the_home_document() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let component = |name: &str, platform: &str| {
            let source = data_dir.join(format!("source-{name}"));
            fs::write(&source, format!("{name}-binary")).unwrap();
            serde_json::json!({"platforms": {platform: {
                "strategy": "local-copy",
                "source": source.to_string_lossy(),
                "install_path": format!("bin/{name}")
            }}})
        };
        let shell = component("shell", "linux-amd64");
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("bin/shell"), b"shell-binary").unwrap();
        let old_manifest = serde_json::json!({
            "external": {"shell": shell},
            "capsules": {},
            "profiles": {"home": {"components": ["shell"]}}
        });
        let new_manifest = serde_json::json!({
            "external": {
                "home": {"install_path": "capsules/home", "platforms": {}},
                "shell": shell,
                "chat-room": component("chat-room", "linux-amd64"),
                "optional-tool": component("optional-tool", "linux-amd64"),
                "other-platform": component("other-platform", "linux-arm64")
            },
            "capsules": {},
            "profiles": {"home": {"components": ["shell", "chat-room", "other-platform"]}}
        });
        let (old_bytes, new_bytes) = (
            serde_json::to_vec(&old_manifest).unwrap(),
            serde_json::to_vec(&new_manifest).unwrap(),
        );
        fs::write(data_dir.join("components.json"), &new_bytes).unwrap();
        assert!(crate::api::browser_capsules::installed_home_document(data_dir).is_none());
        assert_eq!(
            refresh_installed_components_for_update(
                data_dir,
                Some(&old_bytes),
                &new_bytes,
                "linux-amd64",
                &pinned_update(&new_bytes),
            )
            .await
            .unwrap(),
            vec!["chat-room".to_string()]
        );
        assert_eq!(
            fs::read(data_dir.join("bin/chat-room")).unwrap(),
            b"chat-room-binary"
        );
        assert!(!data_dir.join("bin/optional-tool").exists());
        assert!(!data_dir.join("bin/other-platform").exists());
        assert!(crate::api::browser_capsules::installed_home_document(data_dir).is_none());
    }

    /// A Home that was set up to store files only has `ipfs-provider` and no
    /// Home pages. An update brings the signed kubo there, and nowhere else.
    #[tokio::test]
    async fn an_update_brings_kubo_wherever_ipfs_provider_is_installed() {
        for installed in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let data_dir = tmp.path();
            let component = |name: &str| {
                let source = data_dir.join(format!("source-{name}"));
                fs::write(&source, format!("{name}-binary")).unwrap();
                serde_json::json!({"platforms": {"linux-amd64": {
                    "strategy": "local-copy",
                    "source": source.to_string_lossy(),
                    "install_path": format!("bin/{name}")
                }}})
            };
            let manifest = serde_json::json!({
                "external": {
                    "ipfs-provider": component("ipfs-provider"), "kubo": component("kubo")
                },
                "capsules": {},
                "profiles": {}
            });
            let bytes = serde_json::to_vec(&manifest).unwrap();
            fs::write(data_dir.join("components.json"), &bytes).unwrap();
            fs::create_dir_all(data_dir.join("bin")).unwrap();
            if installed {
                fs::write(data_dir.join("bin/ipfs-provider"), b"ipfs-provider-binary").unwrap();
            }
            let brought = refresh_installed_components_for_update(
                data_dir,
                Some(&bytes),
                &bytes,
                "linux-amd64",
                &pinned_update(&bytes),
            )
            .await
            .unwrap();
            let expected: &[&str] = if installed { &["kubo"] } else { &[] };
            assert_eq!(brought, expected);
            assert_eq!(data_dir.join("bin/kubo").exists(), installed);
        }
    }

    /// Without a source nothing can be fetched. The rest of this Home goes on.
    #[tokio::test]
    async fn a_storage_home_goes_on_when_kubo_does_not_arrive() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let source = data_dir.join("source-ipfs-provider");
        fs::write(&source, b"ipfs-provider-binary").unwrap();
        let kubo = b"kubo-binary";
        let manifest = serde_json::json!({
            "external": {
                "ipfs-provider": {"platforms": {"linux-amd64": {
                    "strategy": "local-copy",
                    "source": source.to_string_lossy(),
                    "install_path": "bin/ipfs-provider"
                }}},
                "kubo": {"platforms": {"linux-amd64": {
                    "release_path": "kubo", "install_path": "bin/kubo",
                    "checksum": format!("sha256:{}", hex::encode(sha2::Sha256::digest(kubo))),
                    "cid": crate::installed_release::tests::raw_cid(kubo),
                    "size": kubo.len()
                }}}
            },
            "capsules": {},
            "profiles": {}
        });
        let bytes = serde_json::to_vec(&manifest).unwrap();
        fs::write(data_dir.join("components.json"), &bytes).unwrap();
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("bin/ipfs-provider"), b"ipfs-provider-binary").unwrap();
        let brought = refresh_support(
            data_dir,
            &serde_json::from_slice(&bytes).unwrap(),
            &serde_json::from_slice(&bytes).unwrap(),
            "linux-amd64",
            false,
            &pinned_update(&bytes),
            FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap();
        assert!(brought.is_empty(), "{brought:?}");
        assert!(!data_dir.join("bin/kubo").exists());
    }

    #[test]
    fn a_person_is_told_what_to_do_when_kubo_does_not_arrive() {
        let told = storage_engine_advice("kubo", anyhow::anyhow!("no source")).to_string();
        assert!(told.contains("Your files are still there"), "{told}");
        assert!(told.contains("run `elastos update` again"), "{told}");
        let other = storage_engine_advice("shell", anyhow::anyhow!("no source"));
        assert_eq!(other.to_string(), "no source");
    }

    #[tokio::test]
    async fn terminal_update_installs_signed_home_profile_support_before_the_first_home_document() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let component = |name: &str, platform: &str| {
            let source = data_dir.join(format!("source-{name}"));
            fs::write(&source, format!("{name}-binary")).unwrap();
            serde_json::json!({"platforms": {platform: {
                "strategy": "local-copy",
                "source": source.to_string_lossy(),
                "install_path": format!("bin/{name}")
            }}})
        };
        let shell = component("shell", "linux-amd64");
        fs::create_dir_all(data_dir.join("bin")).unwrap();
        fs::write(data_dir.join("bin/shell"), b"shell-binary").unwrap();
        let old_manifest = serde_json::json!({
            "external": {"shell": shell},
            "capsules": {},
            "profiles": {"home": {"components": ["shell"]}}
        });
        let new_manifest = serde_json::json!({
            "external": {
                "home": {"install_path": "capsules/home", "platforms": {}},
                "shell": shell,
                "chat-room": component("chat-room", "linux-amd64"),
                "optional-tool": component("optional-tool", "linux-amd64"),
                "other-platform": component("other-platform", "linux-arm64")
            },
            "capsules": {},
            "profiles": {"home": {"components": ["shell", "chat-room", "other-platform"]}}
        });

        let (old_bytes, new_bytes) = (
            serde_json::to_vec(&old_manifest).unwrap(),
            serde_json::to_vec(&new_manifest).unwrap(),
        );
        // The updater installs the new manifest bytes before support.
        fs::write(data_dir.join("components.json"), &new_bytes).unwrap();
        let records = pinned_update(&new_bytes);
        let update = || {
            refresh_installed_components_for_update(
                data_dir,
                Some(&old_bytes),
                &new_bytes,
                "linux-amd64",
                &records,
            )
        };

        // A refresh without release admission is refused before it writes.
        let refused = refresh_installed_components_for_update(
            data_dir,
            Some(&old_bytes),
            &new_bytes,
            "linux-amd64",
            &crate::capsule_record::UpdateRecords::default(),
        )
        .await
        .unwrap_err();
        assert!(
            refused.is::<crate::capsule_record::UpdateRequired>(),
            "{refused:#}"
        );
        assert!(!data_dir.join("bin/chat-room").exists());
        assert!(!data_dir.join("bin/optional-tool").exists());
        assert!(!data_dir.join("bin/other-platform").exists());

        // Even a signed historical Undo target needs v2 records to write support.
        let release = signed_release_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1",
                "platforms": {"x86_64-linux": {"components": {
                    "cid": catalog_head_cid(&new_bytes).unwrap(),
                    "sha256": hex::encode(sha2::Sha256::digest(&new_bytes)),
                    "size": new_bytes.len(),
                }}}
            }),
            "elastos.release.v1",
        );
        let publisher = crate::crypto::encode_signing_key_did(&release_publisher());
        let (_, next) = crate::capsule_record::admit_pre_records_rollback(
            &release,
            &[publisher],
            &new_bytes,
            "x86_64-linux",
        )
        .unwrap();
        let rollback = crate::capsule_record::UpdateRecords {
            installed: pinned_update(&old_bytes).next.records().cloned(),
            next,
        };
        let refused = refresh_installed_components_for_update(
            data_dir,
            Some(&old_bytes),
            &new_bytes,
            "linux-amd64",
            &rollback,
        )
        .await
        .unwrap_err();
        assert!(
            refused.is::<crate::capsule_record::UpdateRequired>(),
            "{refused:#}"
        );
        assert!(!data_dir.join("bin/chat-room").exists());

        // A records-bearing release selects its Home profile before the Home
        // document exists. Components outside the profile stay absent.
        assert_eq!(update().await.unwrap(), vec!["chat-room".to_string()]);
        let check_profile = || {
            assert_eq!(
                fs::read(data_dir.join("bin/chat-room")).unwrap(),
                b"chat-room-binary"
            );
            assert!(!data_dir.join("bin/optional-tool").exists());
            assert!(!data_dir.join("bin/other-platform").exists());
        };
        check_profile();

        let home = data_dir.join("capsules/home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1", "name": "home", "version": "0.1.0",
                "description": "Home fixture", "author": "fixture",
                "role": "app", "type": "data", "entrypoint": "index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(home.join("index.html"), b"Home").unwrap();
        assert!(refresh_installed_components_for_update(
            data_dir,
            Some(&new_bytes),
            &new_bytes,
            "linux-amd64",
            &records,
        )
        .await
        .unwrap()
        .is_empty());
        check_profile();

        // A Home also repairs a missing profile component.
        fs::remove_file(data_dir.join("bin/chat-room")).unwrap();
        assert_eq!(update().await.unwrap(), vec!["chat-room".to_string()]);
        check_profile();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_refresh_prepares_media_tools_when_home_requires_media_provider() {
        use std::os::unix::fs::PermissionsExt;

        let temp = crate::protected_content_config::tests::safe_ancestor_tempdir();
        let data_dir = temp.path().join("data");
        let package = temp.path().join("package/media-tools/bin");
        fs::create_dir_all(&package).unwrap();
        for name in ["ffmpeg", "ffprobe"] {
            fs::write(
                package.join(name),
                crate::protected_content_runtime::runnable_media_tool_for_test(name.as_bytes()),
            )
            .unwrap();
            fs::set_permissions(package.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let platform = detect_platform();
        let archive = temp.path().join("media-tools.tar.gz");
        assert!(std::process::Command::new("tar")
            .args([
                "-czf",
                archive.to_str().unwrap(),
                "-C",
                temp.path().join("package").to_str().unwrap(),
                "media-tools",
            ])
            .status()
            .unwrap()
            .success());
        let archive_bytes = fs::read(&archive).unwrap();
        let checksum = format!("sha256:{:x}", sha2::Sha256::digest(&archive_bytes));
        let provider = temp.path().join("media-provider");
        fs::write(&provider, b"media-provider").unwrap();
        let shell_source = temp.path().join("shell");
        fs::write(&shell_source, b"shell").unwrap();
        let component = |name: &str, platform: &str, source: &Path| {
            serde_json::json!({"platforms": {platform: {
                "strategy": "local-copy",
                "source": source,
                "install_path": format!("bin/{name}")
            }}})
        };
        let old_manifest = serde_json::json!({
            "external": {
                "shell": component("shell", &platform, &shell_source),
                "media-tools": {
                    "install_path": "tools/media-tools",
                    "platforms": {platform.clone(): {
                        "release_path": format!("media-tools-{platform}.tar.gz"),
                        "extract_path": "media-tools",
                        "size": archive_bytes.len(),
                        "cid": catalog_head_cid(&archive_bytes).unwrap(),
                        "checksum": checksum
                    }}
                }
            },
            "capsules": {},
            "profiles": {"home": {"components": ["shell"]}}
        });
        let new_manifest = serde_json::json!({
            "external": {
                "home": {"install_path": "capsules/home", "platforms": {}},
                "shell": component("shell", &platform, &shell_source),
                "media-provider": {
                    "install_path": "bin/media-provider",
                    "platforms": {platform.clone(): {
                        "strategy": "local-copy",
                        "source": provider,
                        "install_path": "bin/media-provider"
                    }}
                },
                "media-tools": {
                    "install_path": "tools/media-tools",
                    "platforms": {platform.clone(): {
                        "release_path": format!("media-tools-{platform}.tar.gz"),
                        "extract_path": "media-tools",
                        "size": archive_bytes.len(),
                        "cid": catalog_head_cid(&archive_bytes).unwrap(),
                        "checksum": checksum
                    }}
                }
            },
            "capsules": {},
            "profiles": {"home": {"components": ["shell", "media-provider"]}}
        });
        let (old_bytes, new_bytes) = (
            serde_json::to_vec(&old_manifest).unwrap(),
            serde_json::to_vec(&new_manifest).unwrap(),
        );
        fs::create_dir_all(data_dir.join("tools")).unwrap();
        #[cfg(unix)]
        {
            fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
            fs::set_permissions(data_dir.join("tools"), fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(data_dir.join("components.json"), &new_bytes).unwrap();
        let home = data_dir.join("capsules/home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1", "name": "home", "version": "0.1.0",
                "description": "Home fixture", "author": "fixture",
                "role": "app", "type": "data", "entrypoint": "index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(home.join("index.html"), b"Home").unwrap();
        let manifest: ComponentsManifest = serde_json::from_slice(&new_bytes).unwrap();
        let info = resolve_platform_info(&manifest.external["media-tools"], &platform).unwrap();
        let admission =
            crate::capsule_record::Admission::unsigned_home(&data_dir, &manifest).unwrap();
        let dest = data_dir.join("tools/media-tools");
        extract_from_tarball(
            &data_dir,
            &archive_bytes,
            &dest,
            &admission.row("media-tools", info).unwrap(),
        )
        .unwrap();
        write_cache_metadata(&manifest, Some(info), &platform, "media-tools", &dest).unwrap();
        let records = pinned_update(&new_bytes);
        refresh_installed_components_for_update(
            &data_dir,
            Some(&old_bytes),
            &new_bytes,
            &platform,
            &records,
        )
        .await
        .unwrap();
        assert!(data_dir.join("bin/media-provider").is_file());
        for name in ["ffmpeg", "ffprobe"] {
            let path = data_dir
                .join("protected-content/media-provider/tools")
                .join(name);
            assert_eq!(
                fs::read(path).unwrap(),
                crate::protected_content_runtime::runnable_media_tool_for_test(name.as_bytes()),
                "{name}"
            );
        }
    }

    #[test]
    fn install_signed_model_catalog_copies_sibling_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let source_dir = tmp.path().join("source");
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        let catalog = br#"{"payload":{"schema":"elastos.model.catalog/v1"},"signature":"ab","signer_did":"did:key:z"}"#;
        fs::write(source_dir.join(MODEL_CATALOG_FILE), catalog).unwrap();
        let head = catalog_head_cid(catalog).unwrap();
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {},
            "profiles": {},
            "model_catalog": {
                "head_cid": head,
                "publisher_dids": ["did:key:z6Mkabcdefghijklmnopqrstuvwxyz0123456789ABCDE"]
            }
        }))
        .unwrap();
        fs::write(
            source_dir.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        install_signed_model_catalog(&data_dir, &manifest, &source_dir.join("components.json"))
            .unwrap();
        assert_eq!(
            fs::read(data_dir.join(MODEL_CATALOG_FILE)).unwrap(),
            catalog
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(data_dir.join(MODEL_CATALOG_FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn install_signed_model_catalog_skips_when_unpinned() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {},
            "profiles": {}
        }))
        .unwrap();
        install_signed_model_catalog(data_dir, &manifest, &data_dir.join("components.json"))
            .unwrap();
        assert!(!data_dir.join(MODEL_CATALOG_FILE).exists());
    }

    #[test]
    fn install_signed_model_catalog_rejects_head_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let source_dir = tmp.path().join("source");
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(source_dir.join(MODEL_CATALOG_FILE), b"catalog-a").unwrap();
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {},
            "profiles": {},
            "model_catalog": {
                "head_cid": catalog_head_cid(b"catalog-b").unwrap(),
                "publisher_dids": ["did:key:z6Mkabcdefghijklmnopqrstuvwxyz0123456789ABCDE"]
            }
        }))
        .unwrap();
        let err =
            install_signed_model_catalog(&data_dir, &manifest, &source_dir.join("components.json"))
                .unwrap_err();
        assert!(err.to_string().contains("does not match the pinned"));
    }

    use std::str::FromStr;

    pub(super) fn tree_snapshot(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if path.is_dir() {
                    found.push(format!("{rel}/"));
                    walk(root, &path, found);
                } else {
                    let bytes = fs::read(&path).unwrap();
                    let hash = hex::encode(sha2::Sha256::digest(&bytes));
                    found.push(format!("{rel}:{hash}"));
                }
            }
        }
        if root.exists() {
            walk(root, root, &mut found);
        }
        found
    }

    fn home_manifest() -> serde_json::Value {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home/capsule.json");
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap()
    }

    fn write_home_tree(dir: &Path, manifest: &serde_json::Value) {
        fs::create_dir_all(dir.join("browser")).unwrap();
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(manifest).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("browser/index.html"), b"<p>home</p>").unwrap();
    }

    pub(crate) fn pack_tree(dir: &Path, prefix: &str) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        fn add(
            archive: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>,
            dir: &Path,
            prefix: &str,
        ) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
                if path.is_dir() {
                    add(archive, &path, &name);
                } else {
                    let bytes = fs::read(&path).unwrap();
                    let mut header = tar::Header::new_gnu();
                    header.set_size(bytes.len() as u64);
                    header.set_mode(0o644);
                    header.set_cksum();
                    archive
                        .append_data(&mut header, &name, bytes.as_slice())
                        .unwrap();
                }
            }
        }
        add(&mut archive, dir, prefix);
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn extract_row(bytes: &[u8]) -> crate::capsule_record::AdmittedRow {
        let info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "release_path": "bundle.tar.gz",
            "install_path": "capsules/home",
            "extract_path": "pkg",
            "checksum": format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
        }))
        .unwrap();
        crate::capsule_record::AdmittedRow::for_test("home", &info)
    }

    fn install_tree(
        data: &Path,
        manifest: &serde_json::Value,
    ) -> (Vec<u8>, PathBuf, crate::capsule_record::AdmittedRow) {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("pkg");
        write_home_tree(&folder, manifest);
        let bytes = pack_tree(&folder, "pkg");
        let row = extract_row(&bytes);
        let dest = data.join("capsules/home");
        (bytes, dest, row)
    }

    /// Stages a content bundle under `data` and returns its CID. The signature
    /// is the release key when `key_byte` is 71.
    fn stage_dependency(data: &Path, payload: &[u8], key_byte: u8) -> String {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("pinned-dep");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("payload.bin"), payload).unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "pinned-dep",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin"
            }))
            .unwrap(),
        )
        .unwrap();
        let trust = elastos_runtime::signature::SignatureVerifier::new();
        let walked = crate::bundle_admission::verify_bundle_closure(
            &folder,
            &trust,
            crate::bundle_admission::BUNDLE_WALK_BUDGET,
            None,
            crate::bundle_admission::RequirementRelease::UnpinnedRefused,
        )
        .unwrap();
        let cid = walked.bundle.cid().to_string();
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        copy_dir_recursive(
            &folder,
            &crate::bundle_admission::bundle_slot(data, &parsed),
        )
        .unwrap();
        let key = crate::bundle_admission::tests::key(key_byte);
        fs::write(
            crate::bundle_admission::bundle_signature_path(data, &parsed),
            crate::bundle_admission::tests::signed(&cid, &key),
        )
        .unwrap();
        cid
    }

    fn stranger_config() -> String {
        let key = crate::bundle_admission::tests::key(9);
        format!(
            "trusted_keys = [\"{}\"]\n",
            hex::encode(key.verifying_key().to_bytes())
        )
    }

    fn release_publisher() -> elastos_runtime::signature::SigningKey {
        elastos_runtime::signature::SigningKey::from_bytes(&[71; 32])
    }

    fn signed_release_envelope(payload: serde_json::Value, domain: &str) -> Vec<u8> {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let (signature, signer_did) =
            crate::crypto::domain_separated_sign(&release_publisher(), domain, &bytes);
        serde_json::to_vec(&serde_json::json!({
            "payload": payload,
            "signature": signature,
            "signer_did": signer_did
        }))
        .unwrap()
    }

    /// Publish one v2 record for `folder` on this Home. `bundle_cid` is that
    /// folder's walk, and the archive fields are a pack of the same folder.
    /// The record's install path is `capsules/{name}`. Closure pins apply only
    /// when the extract destination is that path, so a dependency test can
    /// record `pinned-dep` and still prove a store pin on another root.
    fn publish_recorded_member(
        home: &mut crate::installed_release::tests::Fixture,
        name: &str,
        folder: &Path,
        bundle_cid: &str,
    ) {
        let archive = pack_tree(folder, "pkg");
        let platform = detect_platform();
        let sha = hex::encode(sha2::Sha256::digest(&archive));
        let content_cid = catalog_head_cid(&archive).unwrap();
        let components = serde_json::json!({
            "schema": "elastos.components/v1",
            "external": {
                name: {
                    "platforms": {
                        platform.clone(): {
                            "release_path": format!("{name}.tar.gz"),
                            "install_path": format!("capsules/{name}"),
                            "extract_path": "pkg",
                            "checksum": format!("sha256:{sha}"),
                            "size": archive.len(),
                            "cid": content_cid,
                        }
                    }
                }
            },
            "capsules": {},
            "profiles": {}
        });
        let component_bytes = serde_json::to_vec(&components).unwrap();
        fs::write(home.data.join("components.json"), &component_bytes).unwrap();
        let manifest_path = elastos_common::localhost::publisher_release_manifest_path(&home.data);
        let mut release: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let release_platform = crate::update::detect_release_platform();
        release["payload"]["platforms"][release_platform]["components"] = serde_json::json!({
            "cid": catalog_head_cid(&component_bytes).unwrap(),
            "sha256": hex::encode(sha2::Sha256::digest(&component_bytes)),
            "size": component_bytes.len(),
        });
        let did = crate::crypto::encode_signing_key_did(&release_publisher());
        let record = crate::capsule_record::signed_record_v2(
            &release_publisher(),
            serde_json::json!({
                "schema": crate::capsule_record::SCHEMA_V2,
                "name": name,
                "platform": platform,
                "capsule_version": null,
                "sha256": sha,
                "size": archive.len(),
                "cid": content_cid,
                "bundle_cid": bundle_cid,
                "release_path": format!("{name}.tar.gz"),
                "signer_did": did,
            }),
        );
        release["payload"] = crate::capsule_record::with_record_fields(
            release["payload"].clone(),
            crate::capsule_record::record_release_fields(&release_publisher(), vec![record]),
        );
        let release_bytes =
            signed_release_envelope(release["payload"].take(), "elastos.release.v1");
        let head_bytes = signed_release_envelope(
            serde_json::json!({
                "schema": "elastos.release.head/v1",
                "version": "0.7.0",
                "channel": "stable",
                "latest_release_cid": catalog_head_cid(&release_bytes).unwrap(),
                "release_sha256": hex::encode(sha2::Sha256::digest(&release_bytes)),
            }),
            "elastos.release.head.v1",
        );
        home.publish_exact("0.7.0", head_bytes, release_bytes);
        let pins = installed_release_pins(&home.data)
            .expect("recorded release admits")
            .expect("release lists a capsule record");
        let row = pins.resolve(name, false).unwrap();
        assert_eq!(pins.record(&row).unwrap().bundle_cid, bundle_cid);
    }

    /// Archive replacement keeps the old release bytes and caller permissions.
    #[test]
    fn support_archive_rollback_restores_bytes_and_private_modes() {
        use std::os::unix::fs::PermissionsExt;

        const CHILD_MASK: &str = "ELASTOS_TEST_SUPPORT_ARCHIVE_MASK";
        if let Ok(mask) = std::env::var(CHILD_MASK) {
            let mask = u32::from_str_radix(&mask, 8).unwrap();
            let mut home = crate::installed_release::tests::Fixture::new();
            // Only this isolated child changes its mask; the parent test suite
            // and its parallel tests retain their own creation permissions.
            unsafe { libc::umask(mask as libc::mode_t) };
            let old = home_manifest();
            let mut new = old.clone();
            new["version"] = serde_json::json!("99.0.0");
            let recorded = tempfile::tempdir().unwrap();
            let folder = recorded.path().join("home");
            write_home_tree(&folder, &old);
            let bundle_cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
            publish_recorded_member(&mut home, "home", &folder, &bundle_cid);
            let (old_bytes, dest, old_row) = install_tree(&home.data, &old);
            let (new_bytes, _, new_row) = install_tree(&home.data, &new);
            for (bytes, row, manifest) in [
                (&old_bytes, &old_row, &old),
                (&new_bytes, &new_row, &new),
                (&old_bytes, &old_row, &old),
            ] {
                extract_from_tarball(&home.data, bytes, &dest, row).unwrap();
                assert_eq!(
                    fs::read(dest.join("capsule.json")).unwrap(),
                    serde_json::to_vec(manifest).unwrap()
                );
                assert_eq!(
                    fs::read(dest.join("browser/index.html")).unwrap(),
                    b"<p>home</p>"
                );
                for file in ["capsule.json", "browser/index.html"] {
                    assert_eq!(
                        fs::metadata(dest.join(file)).unwrap().permissions().mode() & 0o777,
                        0o644 & !mask,
                        "{file} under mask {mask:o}"
                    );
                }
            }
            return;
        }
        for mask in ["077", "022", "002"] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "setup::tests::support_archive_rollback_restores_bytes_and_private_modes",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD_MASK, mask)
                .output()
                .unwrap();
            // In the output of the whole run its lines would fall between other results.
            assert!(
                child.status.success(),
                "support archive child failed for mask {mask}:\n{}{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
        }
    }

    /// A real Home manifest, which a start refuses, installs with a pin.
    #[test]
    fn a_real_release_tarball_with_a_pinned_dependency_installs() {
        let mut home = crate::installed_release::tests::Fixture::new();
        let cid = stage_dependency(&home.data, b"pinned", 71);
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
        publish_recorded_member(&mut home, "pinned-dep", &slot, &cid);
        let mut manifest = home_manifest();
        manifest["requires"] = serde_json::json!([{
            "name": "pinned-dep",
            "kind": "capsule",
            "cid": cid
        }]);
        let config = stranger_config();
        fs::write(home.data.join("config.toml"), &config).unwrap();
        let (bytes, dest, row) = install_tree(&home.data, &manifest);
        extract_from_tarball(&home.data, &bytes, &dest, &row).unwrap();
        let installed = fs::read_to_string(dest.join("capsule.json")).unwrap();
        assert!(installed.contains("web-projection"), "{installed}");
        assert!(installed.contains(&cid), "{installed}");
        assert_eq!(
            fs::read(home.data.join("config.toml")).unwrap(),
            config.as_bytes()
        );
        assert!(dest.join("browser/index.html").is_file());
    }

    /// The pin names `pinned-dep`. Changing that bundle after the pin is a
    /// refusal by that name, and the Home is left as it was.
    #[test]
    fn a_dependency_changed_after_its_pin_is_refused_by_name_and_writes_nothing() {
        let mut home = crate::installed_release::tests::Fixture::new();
        let cid = stage_dependency(&home.data, b"original", 71);
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
        publish_recorded_member(&mut home, "pinned-dep", &slot, &cid);
        fs::write(slot.join("payload.bin"), b"changed").unwrap();
        let mut manifest = home_manifest();
        manifest["requires"] = serde_json::json!([{
            "name": "pinned-dep",
            "kind": "capsule",
            "cid": cid
        }]);
        let before = tree_snapshot(&home.data);
        let (bytes, dest, row) = install_tree(&home.data, &manifest);
        let error = extract_from_tarball(&home.data, &bytes, &dest, &row).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("pinned-dep"), "{text}");
        assert!(text.contains("bundle_cid_mismatch"), "{text}");
        assert!(!dest.exists(), "{}", dest.display());
        assert!(!home.data.join("config.toml").exists());
        assert_eq!(tree_snapshot(&home.data), before);
    }

    #[test]
    fn an_unpinned_requirement_is_refused() {
        let archive = pack_manifest(
            &serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "root",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin",
                "requires": []
            }),
            &[("payload.bin", b"root")],
        );
        let (home, admission, _) = super::release_closure_tests::signed_closure_fixture(
            &[("root".into(), archive)],
            &[],
            &[],
        );
        assert!(admission.records().is_some());
        let mut manifest = home_manifest();
        manifest["requires"] = serde_json::json!([{"name": "loose", "kind": "capsule"}]);
        let before = tree_snapshot(&home.data);
        let (bytes, dest, row) = install_tree(&home.data, &manifest);
        let error = extract_from_tarball(&home.data, &bytes, &dest, &row).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("bundle_requirement_unpinned"), "{text}");
        assert!(text.contains("loose"), "{text}");
        assert!(!dest.exists());
        assert_eq!(tree_snapshot(&home.data), before);
    }

    #[test]
    fn a_bundle_with_no_requires_installs() {
        let data = tempfile::tempdir().unwrap();
        let manifest = home_manifest();
        assert_eq!(manifest["requires"].as_array().unwrap().len(), 0);
        let (bytes, dest, row) = install_tree(data.path(), &manifest);
        extract_from_tarball(data.path(), &bytes, &dest, &row).unwrap();
        assert_eq!(
            fs::read(dest.join("browser/index.html")).unwrap(),
            b"<p>home</p>"
        );
        assert!(!data.path().join("config.toml").exists());
    }

    #[test]
    fn a_closure_over_the_budget_is_refused() {
        let home = crate::installed_release::tests::Fixture::new();
        let cid = stage_dependency(&home.data, &vec![b'x'; 8_000], 71);
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("root");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("payload.bin"), b"root").unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "root",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin",
                "requires": [{"name": "pinned-dep", "kind": "capsule", "cid": cid}]
            }))
            .unwrap(),
        )
        .unwrap();
        let trust = release_trust(&home.data).unwrap();
        let measured = crate::bundle_admission::verify_bundle_closure(
            &folder,
            &trust,
            crate::bundle_admission::BUNDLE_WALK_BUDGET,
            None,
            crate::bundle_admission::RequirementRelease::UnpinnedRefused,
        )
        .unwrap();
        let budget = elastos_bundle_identity::Budget {
            max_entries: crate::bundle_admission::BUNDLE_WALK_BUDGET.max_entries,
            max_total_bytes: measured.report.bytes + 64,
            max_depth: crate::bundle_admission::BUNDLE_WALK_BUDGET.max_depth,
            max_path_bytes: crate::bundle_admission::BUNDLE_WALK_BUDGET.max_path_bytes,
        };
        let refused = crate::bundle_admission::verify_bundle_closure(
            &folder,
            &trust,
            budget,
            Some(&home.data),
            crate::bundle_admission::RequirementRelease::UnpinnedRefused,
        )
        .unwrap_err();
        let text = refused.to_string();
        assert!(text.contains("bundle_walk_over_budget"), "{text}");
        assert!(text.contains("pinned-dep"), "{text}");
        let dest = home.data.join("out");
        let before = tree_snapshot(&home.data);
        let error = publish_checked_dir(&home.data, &folder, &dest, budget).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("bundle_walk_over_budget"), "{text}");
        assert!(text.contains("pinned-dep"), "{text}");
        assert!(!dest.exists());
        assert_eq!(tree_snapshot(&home.data), before);
    }

    #[test]
    fn a_legacy_root_and_dependency_share_one_walk_budget() {
        let mut home = crate::installed_release::tests::Fixture::new();
        let cid = stage_dependency(&home.data, &vec![b'd'; 10 * 1024 * 1024], 71);
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
        publish_recorded_member(&mut home, "pinned-dep", &slot, &cid);
        let manifest = serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"root", "version":"0.1.0",
            "role":"content", "type":"data", "projections":["content"],
            "entrypoint":"payload.bin",
            "requires":[{"name":"pinned-dep", "kind":"capsule", "cid":cid}]
        });
        let payload = vec![b'r'; 30 * 1024 * 1024];
        let bytes = pack_manifest(
            &manifest,
            &[("payload.bin", &payload), ("second.bin", &payload)],
        );
        let row = extract_row(&bytes);
        let dest = home.data.join("capsules/root");
        let error = extract_from_tarball(&home.data, &bytes, &dest, &row).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("bundle_walk_over_budget"), "{text}");
        assert!(text.contains("pinned-dep"), "{text}");
        assert!(!dest.exists());
    }

    /// A legacy archive without a declared size keeps the bundle byte limit.
    #[test]
    fn an_artifact_without_a_declared_size_keeps_the_walk_budget() {
        let data = tempfile::tempdir().unwrap();
        let payload =
            vec![0u8; crate::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes as usize + 1];
        let bytes = pack_manifest(&home_manifest(), &[("payload.bin", &payload)]);
        let row = extract_row(&bytes);
        let dest = data.path().join("capsules/home");
        let error = extract_from_tarball(data.path(), &bytes, &dest, &row).unwrap_err();
        assert!(format!("{error:#}").contains("bundle_walk_over_budget"));
        assert!(!dest.exists());
    }

    /// A dependency past the walk budget is refused by name through the
    /// publish path: the record-admitted root leaves the whole budget to its
    /// closure, and the closure still refuses the oversized member.
    #[test]
    fn a_dependency_past_the_walk_budget_is_refused_by_name_through_the_publish_path() {
        let data = tempfile::tempdir().unwrap();
        let dep = tempfile::tempdir().unwrap();
        let folder = dep.path().join("pinned-dep");
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "pinned-dep",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin"
            }))
            .unwrap(),
        )
        .unwrap();
        // Two files, each under the lab's one-file-root leaf limit, whose
        // total is one byte past the admission budget. The lab names bytes
        // with no admission budget, so the test names the dependency the way
        // the lab does, through the server's own budgeted walk raised past
        // the byte total; the admission walk below is the check that refuses
        // the slot under the server's budget.
        let half = crate::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes as usize / 2;
        fs::write(folder.join("payload.bin"), vec![0u8; half]).unwrap();
        fs::write(folder.join("payload2.bin"), vec![0u8; half + 1]).unwrap();
        let budget = elastos_bundle_identity::Budget {
            max_total_bytes: u64::MAX,
            ..crate::bundle_admission::BUNDLE_WALK_BUDGET
        };
        let cid = crate::bundle_admission::walk_folder(&folder, budget)
            .unwrap()
            .bundle
            .cid()
            .to_string();
        let parsed = elastos_bundle_identity::LabCid::from_str(&cid).unwrap();
        copy_dir_recursive(
            &folder,
            &crate::bundle_admission::bundle_slot(data.path(), &parsed),
        )
        .unwrap();
        fs::write(
            crate::bundle_admission::bundle_signature_path(data.path(), &parsed),
            crate::bundle_admission::tests::signed(&cid, &crate::bundle_admission::tests::key(71)),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("pkg");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("payload.bin"), b"root").unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "root",
                "version": "0.1.0",
                "role": "content",
                "type": "data",
                "projections": ["content"],
                "entrypoint": "payload.bin",
                "requires": [{"name": "pinned-dep", "kind": "capsule", "cid": cid}]
            }))
            .unwrap(),
        )
        .unwrap();
        let bytes = pack_tree(&folder, "pkg");
        let row = extract_row(&bytes);
        let dest = data.path().join("capsules/home");
        let error = extract_from_tarball(data.path(), &bytes, &dest, &row).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("bundle_walk_over_budget"), "{text}");
        assert!(text.contains("pinned-dep"), "{text}");
        assert!(!dest.exists());
    }

    #[test]
    fn an_unreadable_manifest_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("bundle");
        fs::create_dir(&folder).unwrap();
        let manifest = folder.join("capsule.json");
        fs::write(
            &manifest,
            br#"{"schema":"elastos.capsule/v1","name":"plain","version":"0.1.0","role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin"}"#,
        )
        .unwrap();
        fs::write(folder.join("payload.bin"), b"bytes").unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o000)).unwrap();
        let trust = elastos_runtime::signature::SignatureVerifier::new();
        let refused = crate::bundle_admission::verify_bundle_closure(
            &folder,
            &trust,
            crate::bundle_admission::BUNDLE_WALK_BUDGET,
            Some(data.path()),
            crate::bundle_admission::RequirementRelease::UnpinnedRefused,
        )
        .unwrap_err();
        let text = refused.to_string();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(text.contains("bundle_walk_unreadable"), "{text}");
        let dest = data.path().join("out");
        let before = tree_snapshot(data.path());
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o000)).unwrap();
        let error = publish_checked_dir(
            data.path(),
            &folder,
            &dest,
            crate::bundle_admission::BUNDLE_WALK_BUDGET,
        )
        .unwrap_err();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!dest.exists(), "{error:#}");
        assert_eq!(tree_snapshot(data.path()), before);
        assert!(!data.path().join("config.toml").exists());
    }

    pub(crate) fn pack_manifest(manifest: &serde_json::Value, files: &[(&str, &[u8])]) -> Vec<u8> {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("pkg");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(manifest).unwrap(),
        )
        .unwrap();
        for (path, bytes) in files {
            let path = folder.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, bytes).unwrap();
        }
        pack_tree(&folder, "pkg")
    }
}

#[cfg(all(test, unix))]
mod checked_bytes_swap_tests {
    use super::*;

    thread_local! {
        /// The time that the last probe of this test was given.
        pub(super) static PROBE_LIMIT: std::cell::Cell<Option<std::time::Duration>> =
            const { std::cell::Cell::new(None) };
    }

    fn arm64_metadata_digest_check(executable_checksum: Option<&str>, expected: Option<&str>) {
        let (_temp, dest, result) = arm64_metadata(false, executable_checksum);
        if let Some(expected) = expected {
            let error = result.unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
            assert!(!dest.join(".elastos-engine.json").exists());
        } else {
            result.unwrap();
            assert!(dest.join(".elastos-engine.json").is_file());
        }
    }

    /// Admits an engine that stands at its place, or one just unpacked beside it.
    fn arm64_metadata(
        staged: bool,
        executable_checksum: Option<&str>,
    ) -> (tempfile::TempDir, PathBuf, anyhow::Result<()>) {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("libexec/llama.cpp/fixture/linux-arm64");
        let tree = match staged {
            true => replacement_scratch(dest.parent().unwrap(), dest.file_name().unwrap()),
            false => dest.clone(),
        };
        fs::create_dir_all(&tree).unwrap();
        let executable = tree.join("llama-server");
        crate::test_support::write_from_child(&executable, b"#!/bin/sh\nexit 0\n", 0o700);
        let mut info = serde_json::json!({
            "release_path": "llama-fixture.tar.gz",
            "checksum": format!("sha256:{}", "a".repeat(64)),
            "binary_path": "llama-server",
            "install_path": "libexec/llama.cpp/fixture/linux-arm64"
        });
        if let Some(checksum) = executable_checksum {
            info["executable_checksum"] = checksum.into();
        }
        let manifest: ComponentsManifest = serde_json::from_value(serde_json::json!({
            "external": {"llama-server": {
                "version": "fixture", "platforms": {"linux-arm64": info}
            }},
            "profiles": {}
        }))
        .unwrap();
        let info = &manifest.external["llama-server"].platforms["linux-arm64"];
        let result =
            write_cache_metadata(&manifest, Some(info), "linux-arm64", "llama-server", &dest);
        // Restore the sealed fixture directories so TempDir can remove them.
        use std::os::unix::fs::PermissionsExt;
        for path in tree.join("provider-copies").ancestors() {
            if path.starts_with(temp.path()) && path.is_dir() {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        (temp, dest, result)
    }

    #[test]
    fn arm64_cache_metadata_refuses_missing_executable_checksum() {
        arm64_metadata_digest_check(None, Some("signed executable digest is missing"));
    }

    #[test]
    fn arm64_cache_metadata_refuses_mismatched_executable_checksum() {
        arm64_metadata_digest_check(
            Some(&format!("sha256:{}", "b".repeat(64))),
            Some("differs from verified release checksum"),
        );
    }

    // Other hosts verify the digest without executing the ARM64 engine probe.
    // On macOS this also exercises the required private executable copy.
    #[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
    #[test]
    fn arm64_cache_metadata_accepts_matching_executable_checksum() {
        use sha2::Digest;
        let checksum = format!("sha256:{:x}", sha2::Sha256::digest(b"#!/bin/sh\nexit 0\n"));
        arm64_metadata_digest_check(Some(&checksum), None);
    }

    #[test]
    fn an_engine_just_unpacked_gets_a_minute_and_one_in_place_ten_seconds() {
        use sha2::Digest;
        let checksum = format!("sha256:{:x}", sha2::Sha256::digest(b"#!/bin/sh\nexit 0\n"));
        for (staged, seconds) in [(true, 60), (false, 10)] {
            PROBE_LIMIT.set(None);
            // On ARM Linux the probe itself then refuses this script.
            let _ = arm64_metadata(staged, Some(&checksum));
            let limit = PROBE_LIMIT.get().map(|limit| limit.as_secs());
            assert_eq!(limit, Some(seconds), "just unpacked: {staged}");
        }
    }

    #[test]
    fn swapped_program_refuses_before_spawn() {
        crate::test_support::assert_prepared_spawn(
            include_str!("setup.rs"),
            "probe_arm64_model_engine",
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
        let error =
            probe_arm64_model_engine(&checked, std::time::Duration::from_secs(60)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differs from verified release checksum"),
            "{error:#}"
        );
        assert!(!marker.exists(), "replaced executable started");
    }

    #[test]
    fn choose_isolated_collaboration_for_data_dir_writes_into_selected_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let custom = tmp.path().join("custom-node");
        choose_isolated_collaboration_for_data_dir(&custom).unwrap();
        assert!(crate::collaboration_release_network::is_isolated(&custom));
    }
}
