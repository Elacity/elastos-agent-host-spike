//! Normal Home setup uses the same Engine/Exit configuration as source Homes.
use std::fs;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[cfg(unix)]
pub use super::browser_tools::ToolsRead;
#[cfg(not(unix))]
#[derive(Clone, Default)]
pub struct ToolsRead;

#[cfg(not(unix))]
impl ToolsRead {
    pub(crate) fn clear(&self) {}
}

/// What Home read when it last opened Browser's window. The first page in it is
/// the same opening for the person, and [`ToolsRead::of_opening`] takes it.
static READ_FOR_WINDOW: std::sync::Mutex<std::collections::BTreeMap<PathBuf, ToolsRead>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

impl ToolsRead {
    pub(crate) fn of_opening(data: &Path) -> Self {
        let mut window = (READ_FOR_WINDOW.lock()).unwrap_or_else(|held| held.into_inner());
        window.remove(data).unwrap_or_default()
    }
}

#[cfg(unix)]
const GENERATOR: &str = include_str!("../../../../../scripts/browser-source-home-config.mjs");
/// Browser and WalletConnect share the short IPC names used by the source-home generator.
pub fn runtime_socket_path(data: &Path, platform: &str, role: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    // Match path.resolve in the generator: normalize lexical components, preserving symlinks.
    let mut absolute = PathBuf::new();
    for component in data.components() {
        match component {
            std::path::Component::ParentDir => {
                absolute.pop();
            }
            std::path::Component::CurDir => {}
            component => absolute.push(component.as_os_str()),
        }
    }
    let scope = hex::encode(Sha256::digest(absolute.to_string_lossy().as_bytes()));
    let stem = format!("/tmp/elastos-browser-{platform}-{}-{role}", &scope[..16]);
    if matches!(role, "exit-relay" | "wc-relay") {
        PathBuf::from(stem).join("relay.sock")
    } else if role == "vm-control" {
        // The Browser engine's box grants this socket's directory, so the
        // directory is private and holds only this Home's control socket.
        PathBuf::from(format!(
            "/tmp/elastos-ipc-{}/elastos-browser-{platform}-{role}.sock",
            &scope[..16]
        ))
    } else {
        PathBuf::from(format!("{stem}.sock"))
    }
}

/// A Home set up earlier names the control socket directly in `/tmp`, which no
/// box can grant. Move only that generated name, in memory.
pub fn upgrade_vm_control_paths(data: &Path, config: &mut serde_json::Value) {
    let path = runtime_socket_path(data, &super::detect_platform(), "vm-control");
    let relay = runtime_socket_path(data, &super::detect_platform(), "exit-relay");
    let old = relay
        .parent()
        .and_then(Path::to_str)
        .and_then(|stem| stem.strip_suffix("exit-relay"))
        .map(|stem| format!("{stem}vm-control.sock"));
    let Some(adapters) = config.get_mut("adapters").and_then(|v| v.as_array_mut()) else {
        return;
    };
    for adapter in adapters {
        for pointer in [
            "/supervisor/control_socket_path",
            "/supervisor/env/ELASTOS_BROWSER_VM_CONTROL_SOCKET",
        ] {
            if let Some(value) = adapter.pointer_mut(pointer) {
                if value.as_str().is_some() && value.as_str() == old.as_deref() {
                    *value = serde_json::json!(path);
                }
            }
        }
    }
}

/// Upgrade only the generated flat sockets in memory. Owner routes stay intact.
pub fn upgrade_local_exit_paths(data: &Path, config: &mut serde_json::Value) {
    upgrade_local_exit_paths_for_platform(data, &super::detect_platform(), config);
}

pub(crate) fn upgrade_local_exit_paths_for_platform(
    data: &Path,
    platform: &str,
    config: &mut serde_json::Value,
) {
    let upgrade = |value: &mut serde_json::Value, role| {
        let path = runtime_socket_path(data, platform, role);
        let old = path.parent().unwrap().with_extension("sock");
        if value.as_str() == old.to_str() {
            *value = serde_json::json!(path);
        }
    };
    if let Some(path) = config.get_mut("relay_ipc_path") {
        upgrade(path, "exit-relay");
    }
    if let Some(backends) = config.get_mut("backends").and_then(|v| v.as_array_mut()) {
        for backend in backends {
            let role = match backend["id"].as_str() {
                Some("source-home-browser-exit") => "exit-relay",
                Some("walletconnect-local-exit") => "wc-relay",
                _ => continue,
            };
            if let Some(path) = backend.pointer_mut("/relay_ipc/path") {
                upgrade(path, role);
            }
        }
    }
}

#[cfg(unix)]
const CONFIG_FILES: [&str; 4] = [
    "exit-provider.json",
    "browser-local-exit.json",
    "browser-vz-vsock-transport.json",
    "browser-engine-adapter.json",
];
const RETIRED_SELECTION: &[u8] = b"{\"adapters\": []}\n";

/// A loaded viewer can Open again after a helper was removed or updated.
/// An existing local selection grants repair; a fresh Home keeps its opt-in gate.
pub(crate) async fn repair_browser_host_components_for_open(
    data: &Path,
    platform: &str,
    read: &ToolsRead,
) -> anyhow::Result<()> {
    if !local_vm_configured(data, platform)? {
        return Ok(());
    }
    let bytes = match fs::read(data.join("components.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let manifest = serde_json::from_slice(&bytes)?;
    ensure_host_components(
        data,
        &manifest,
        platform,
        super::FirstPartyCarrierContext::Runtime,
        read,
    )
    .await
}

/// Home opens Browser's window.
pub(super) async fn ensure_host_components_for_window(
    data: &Path,
    manifest: &super::ComponentsManifest,
    platform: &str,
) -> anyhow::Result<()> {
    let (read, runtime) = (
        ToolsRead::default(),
        super::FirstPartyCarrierContext::Runtime,
    );
    ensure_host_components(data, manifest, platform, runtime, &read).await?;
    let mut window = (READ_FOR_WINDOW.lock()).unwrap_or_else(|held| held.into_inner());
    window.insert(data.to_owned(), read);
    Ok(())
}

/// Opening Browser admits its host support files from the installed signed release.
/// The base Home profile stays small; each helper keeps the normal checksum gate.
pub(super) async fn ensure_host_components(
    data: &Path,
    manifest: &super::ComponentsManifest,
    platform: &str,
    context: super::FirstPartyCarrierContext,
    read: &ToolsRead,
) -> anyhow::Result<()> {
    refuse_unsafe_host_paths(manifest)?;
    ensure_viewer_ingress(data)?;
    if matches!(context, super::FirstPartyCarrierContext::Runtime)
        && platform == "linux-arm64"
        && !local_vm_configured(data, platform)?
    {
        return Ok(()); // The Browser viewer explains the explicit owner action.
    }
    if !local_vm_selected(data, platform)? {
        return configure(data, platform, false);
    }
    let Some(rows) = host_rows(manifest, platform)? else {
        return Ok(()); // Source Homes and older releases own their existing helpers.
    };
    let to_fetch = rows_to_fetch(data, manifest, platform, read).await?;
    if !to_fetch.is_empty() {
        // Downloads take their rows from the release admitted against its capsule
        // records; a Runtime caller holds the writer until they are written.
        let admitted = super::admit_installed_components(data, context)?;
        let (admitted_rows, to_fetch) = match &admitted {
            Some(admitted) => (
                host_rows(&admitted.manifest, platform)?.unwrap_or_default(),
                rows_to_fetch(data, &admitted.manifest, platform, read).await?,
            ),
            None => (rows, to_fetch),
        };
        for row in &admitted_rows {
            if let Some(finding) = to_fetch.get(row.name).copied() {
                let admitted_row =
                    super::admitted_row(data, admitted.as_ref(), manifest, row.name, row.info)?;
                let dest = data.join(row.relative);
                super::download_component(data, &admitted_row, &dest, context)
                    .await
                    .map_err(|error| {
                        error.context(BrowserToolRefused::not_fetched(row.name, finding))
                    })?;
                // The receipts let the next open use these bytes without the writer.
                super::write_platform_cache_metadata(admitted_row.info(), &dest)?;
            }
            super::ensure_bundle_executable_link(data, row.name, row.info)?;
        }
    } else {
        for row in &rows {
            super::ensure_bundle_executable_link(data, row.name, row.info)?;
        }
    }
    // Engine and Exit bridges load the owner's selection when Home starts.
    // Setup publishes a first selection before that startup. A running Home
    // can repair helper bytes, but needs setup/restart for its first selection.
    if matches!(context, super::FirstPartyCarrierContext::Runtime) {
        anyhow::ensure!(
            read_engine_selection(
                data,
                std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG")
                    .ok()
                    .as_deref(),
            )?
            .is_some(),
            say!("cli.browser_helpers_are_ready_close_home_run")
        );
        return Ok(());
    }
    configure(
        data,
        platform,
        manifest
            .external
            .contains_key(super::browser_vm_image::NAME),
    )
}

/// The helpers to fetch, and why. Finding out reads each of their files, so it
/// does not hold up a thread that answers requests.
async fn rows_to_fetch(
    data: &Path,
    manifest: &super::ComponentsManifest,
    platform: &str,
    read: &ToolsRead,
) -> anyhow::Result<std::collections::BTreeMap<String, Finding>> {
    let read = read.clone();
    let (data, manifest, platform) = (data.to_owned(), manifest.clone(), platform.to_owned());
    tokio::task::spawn_blocking(move || {
        let rows = host_rows(&manifest, &platform)?.unwrap_or_default();
        Ok((rows.iter())
            .filter_map(|row| Some((row.name.to_owned(), row.fault(&data, &read)?)))
            .collect())
    })
    .await?
}

/// What Home found where one of Browser's tools should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Finding {
    Changed,
    Missing,
    /// A look that failed says nothing about the file.
    Unread,
    /// The note beside it names another package, as after an update that did not
    /// finish. No file was read, so nothing says that one was changed.
    NotReady,
    /// The signed release does not say what belongs there.
    Unsigned,
}

/// A tool that Browser's Engine starts on this computer, and that is not the one
/// of the signed release. `Display` is for the log and [`Self::for_person`] for
/// Browser's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserToolRefused {
    tool: String,
    finding: Finding,
    why: String,
    next: Next,
}

/// What helps the person when a tool of Browser was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The next opening of Browser fetches it.
    OpenAgain,
    /// Home has just tried to fetch it again.
    Online,
    /// Home fetches tools only for an Engine that it starts on this computer, and
    /// the chosen one is another.
    #[cfg(unix)]
    OwnEngine,
}

impl BrowserToolRefused {
    fn new(tool: &str, finding: Finding, why: impl Into<String>) -> Self {
        Self {
            tool: tool.to_owned(),
            finding,
            why: why.into(),
            next: Next::OpenAgain,
        }
    }

    pub(super) fn differs(tool: &str, finding: Finding, why: impl std::fmt::Display) -> Self {
        let why = format!("is missing or differs from its signed release digest: {why}");
        Self::new(tool, finding, why)
    }

    fn not_fetched(tool: &str, finding: Finding) -> Self {
        Self {
            next: Next::Online,
            ..Self::differs(tool, finding, "it could not be fetched again")
        }
    }

    #[cfg(test)]
    pub(crate) fn changed_for_test(tool: &str, file: &str) -> Self {
        Self::differs(tool, Finding::Changed, format!("{file} was changed"))
    }

    pub(crate) fn tool(&self) -> &str {
        &self.tool
    }

    /// A remote Engine supplies a component name. The calling Home chooses the label.
    pub(crate) fn display_name(name: &str) -> Option<&str> {
        Some(match name {
            "browser-vm-linux-network" => say!("server.browser_linux_connection_helper"),
            "node"
            | "browser-vm-engine-supervisor"
            | "browser-vm-engine-supervisor-module"
            | "browser-vm-control-service"
            | "browser-vm-control-service-module"
            | "browser-vm-artifact-preflight"
            | "browser-python"
            | "browser-selkies-control-service"
            | "browser-vz-engine-supervisor"
            | "turnserver"
            | "python3"
            | "debugfs"
            | "crosvm"
            | "vhost-device-vsock" => name,
            _ => return None,
        })
    }

    pub(crate) fn for_person(&self) -> String {
        let next = match self.next {
            _ if self.finding == Finding::Unsigned => {
                say!("server.update_home_then_open_browser_again")
            }
            Next::Online => say!("server.home_could_not_fetch_it_again_open_browser"),
            Next::OpenAgain => say!("server.open_browser_again_and_home_fetches_this_part"),
            #[cfg(unix)]
            Next::OwnEngine if cfg!(target_os = "linux") => {
                say!("server.home_does_not_fetch_it_for_this_engine_browser")
            }
            #[cfg(unix)]
            Next::OwnEngine => say!("server.home_does_not_fetch_it_for_this_engine"),
        };
        let tool = Self::display_name(&self.tool).unwrap_or(&self.tool);
        // As with a part of Home: the page says both in the person's language.
        match self.finding {
            Finding::Changed => format!(
                say!("server.a_part_of_browser_was_changed"),
                tool = tool,
                next = next
            ),
            Finding::Missing => format!(
                say!("server.a_part_of_browser_is_missing"),
                tool = tool,
                next = next
            ),
            Finding::Unread => format!(
                say!("server.home_could_not_check_a_part_of_browser"),
                tool = tool,
                next = next
            ),
            Finding::NotReady => format!(
                say!("server.a_part_of_browser_is_not_ready"),
                tool = tool,
                next = next
            ),
            Finding::Unsigned => format!(
                say!("server.this_version_cannot_check_a_part_of_browser"),
                tool = tool,
                next = next
            ),
        }
    }
}

impl std::fmt::Display for BrowserToolRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.tool, self.why)
    }
}

impl std::error::Error for BrowserToolRefused {}

/// Why Browser's Engine does not answer although every part of it is whole: it
/// was refused, or did not start, when Home started, and it starts only then.
pub(crate) const START_HOME_AGAIN: &str = say!("server.browser_did_not_start_together_with_home");

/// Whether an opening that asks for `adapter_id` gets an Engine that this Home
/// starts: it names none, the one of the release, or one of the Home's own list.
pub(crate) fn names_own_engine(data: &Path, adapter_id: Option<&str>) -> bool {
    let Some(id) = adapter_id.filter(|id| *id != "browser-vm-product") else {
        return true;
    };
    let inline = std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG").ok();
    let selection = read_engine_selection(data, inline.as_deref());
    selection.ok().flatten().is_some_and(|selection| {
        let adapters = selection["adapters"].as_array();
        adapters.is_some_and(|adapters| adapters.iter().any(|adapter| adapter["id"] == id))
    })
}

/// Whether this Home starts an Engine of its own.
pub(crate) fn own_engine_selected(data: &Path, platform: &str) -> bool {
    browser_available(platform) && local_vm_configured(data, platform).unwrap_or(false)
}

/// One Browser host helper row of a release.
#[derive(Clone, Copy)]
struct HostRow<'a> {
    name: &'a str,
    component: &'a super::Component,
    info: &'a super::PlatformInfo,
    relative: &'a str,
}

impl HostRow<'_> {
    fn missing(&self, data: &Path) -> bool {
        self.fault(data, &ToolsRead::default()).is_some()
    }

    /// What is wrong with this helper, when fetching it again would put it right.
    fn fault(&self, data: &Path, read: &ToolsRead) -> Option<Finding> {
        let path = data.join(self.relative);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Some(Finding::Missing);
            }
            Err(_) => return Some(Finding::Unread),
        };
        let expected_kind = |meta: &fs::Metadata| {
            if self.info.extract_path.is_some() {
                meta.is_dir()
            } else {
                meta.is_file()
            }
        };
        if !expected_kind(&meta) {
            return Some(Finding::Changed);
        }
        // Asked first: what cannot be read is not called changed.
        match open_tool_path(&path, self.info.extract_path.is_some()) {
            Ok(Some(opened)) if !expected_kind(&opened) => return Some(Finding::Changed),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Some(Finding::Missing);
            }
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Some(Finding::Changed);
            }
            Err(_) => return Some(Finding::Unread),
        }
        let state = super::component_install_state(data, self.component, Some(self.info));
        if self.info.extract_path.is_some() && matches!(state, super::InstallState::Stale(_)) {
            return Some(Finding::NotReady);
        }
        let program = match (&self.info.extract_path, &self.info.binary_path) {
            (None, _) => Some(path),
            (Some(_), Some(binary)) => Some(path.join(binary)),
            (Some(_), None) => None,
        };
        if !matches!(state, super::InstallState::Installed)
            || program.is_some_and(|program| !executable(&program))
        {
            return Some(Finding::Changed);
        }
        self.unpacked_fault(data, read)
    }

    /// Without a signed list of the files the same package would be refused again.
    #[cfg(unix)]
    fn unpacked_fault(&self, data: &Path, read: &ToolsRead) -> Option<Finding> {
        self.info.binary_path.as_deref()?;
        let refused = self
            .files_to_read(data)
            .and_then(|files| super::browser_tools::compare(files, read))
            .err()?;
        (refused.finding != Finding::Unsigned).then_some(refused.finding)
    }

    #[cfg(not(unix))]
    fn unpacked_fault(&self, _data: &Path, _read: &ToolsRead) -> Option<Finding> {
        None
    }

    /// The files of an unpacked tool, after a look at their names.
    #[cfg(unix)]
    fn files_to_read(
        &self,
        data: &Path,
    ) -> Result<Vec<super::browser_tools::ToRead>, BrowserToolRefused> {
        let unsigned = |why: &str| BrowserToolRefused::new(self.name, Finding::Unsigned, why);
        let (Some(binary), Some(checksum)) = (
            self.info.binary_path.as_deref(),
            super::signed_executable_checksum(self.info),
        ) else {
            return Err(unsigned("has no signed executable digest"));
        };
        let list = super::signed_files_checksum(self.info)
            .ok_or_else(|| unsigned("has no signed list of its files"))?;
        let root = data.join(self.relative);
        super::browser_tools::files_of(self.name, &root, list, (binary, checksum))
    }
}

/// Open a tool path without following links or blocking on special files.
#[cfg(unix)]
fn open_tool_path(path: &Path, _is_dir: bool) -> std::io::Result<Option<fs::Metadata>> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    Ok(Some(file.metadata()?))
}

#[cfg(not(unix))]
fn open_tool_path(path: &Path, is_dir: bool) -> std::io::Result<Option<fs::Metadata>> {
    if is_dir {
        fs::read_dir(path)?;
        Ok(None)
    } else {
        let file = fs::File::open(path)?;
        Ok(Some(file.metadata()?))
    }
}

/// The release's Browser host helpers for `platform`, each a prepared signed
/// release artifact. `None` when the release has no `browser-host` profile.
fn host_rows<'a>(
    manifest: &'a super::ComponentsManifest,
    platform: &str,
) -> anyhow::Result<Option<Vec<HostRow<'a>>>> {
    let Some(profile) = manifest.profiles.get("browser-host") else {
        return Ok(None);
    };
    let mut rows = Vec::new();
    for name in &profile.components {
        let component = manifest.external.get(name).ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.browser_host_component_name_is_absent"),
                name = name
            )
        })?;
        let Some(info) = super::resolve_platform_info(component, platform) else {
            continue;
        };
        super::valid_release_artifact_checksum(name, info.checksum.as_deref())?;
        anyhow::ensure!(
            matches!(info.strategy.as_deref(), None | Some("prebuilt")),
            say!("cli.browser_host_component_name_requires_a"),
            name = name
        );
        let relative = super::resolve_install_path(component, Some(info)).ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.browser_host_component_name_has_no_install"),
                name = name
            )
        })?;
        super::refuse_unsafe_install_path(name, relative)?;
        super::required_release_path(name, info)?;
        rows.push(HostRow {
            name,
            component,
            info,
            relative,
        });
    }
    Ok(Some(rows))
}

/// Check the installed Browser host programs against this Home's signed release:
/// before the adapter starts, whose Init starts the control service, before
/// each question about an Engine, which makes that service run some of them,
/// and before each Engine launch. The supervisor starts them straight from
/// these files. Every selected Engine is held to them. A Home that selects no
/// Engine starts none of them. Returns the selection it checked, which is what
/// the adapter is started with.
#[cfg(unix)]
pub(super) fn admit_host_programs(
    data: &Path,
    platform: &str,
    read: &ToolsRead,
) -> anyhow::Result<Option<serde_json::Value>> {
    let inline = std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG").ok();
    let Some(selection) = read_engine_selection(data, inline.as_deref())? else {
        return Ok(None);
    };
    if selection["adapters"].as_array().is_none_or(Vec::is_empty) {
        return Ok(Some(selection)); // The adapter refuses a list that is no list.
    }
    let Some(source) = super::installed_release_source(data)? else {
        return Ok(Some(selection)); // Without a release the adapter itself is refused at its start.
    };
    let runtime = fs::canonicalize(&source.install_path)?;
    let (_, components) =
        crate::installed_release::read_signed_release(data, &runtime, &source, false, true)?;
    let manifest = serde_json::from_slice(&components)?;
    let checked = check_host_programs(data, &manifest, platform, read).map_err(|error| {
        match error.downcast::<BrowserToolRefused>() {
            // The same question as before a repair, see `ensure_host_components`.
            Ok(mut refused) => {
                if matches!(local_vm_selected(data, platform), Ok(false)) {
                    refused.next = Next::OwnEngine;
                }
                refused.into()
            }
            Err(error) => error,
        }
    })?;
    require_checked_selection(data, platform, &selection, &checked)?;
    // The adapter and all it starts inherit Home's own environment.
    for (name, value) in std::env::vars_os() {
        let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
        if ENGINE_SETTING_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            require_checked_setting(data, platform, &name, &value, &checked)?;
        }
    }
    Ok(Some(selection))
}

/// The names the Browser host programs read.
#[cfg(unix)]
const ENGINE_SETTING_PREFIXES: &[&str] = &[
    "ELASTOS_BROWSER_VM_",
    "ELASTOS_BROWSER_VZ_",
    "ELASTOS_BROWSER_REMOTE_",
    "ELASTOS_BROWSER_SELKIES_",
    "ELASTOS_BROWSER_WEBRTC_",
    "ELASTOS_DEBUGFS_BIN",
];

/// Engine settings that name a program, and the release component each names.
#[cfg(unix)]
const ENGINE_PROGRAM_SETTINGS: &[(&str, &str)] = &[
    (
        "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER",
        "browser-vz-engine-supervisor",
    ),
    ("ELASTOS_BROWSER_VM_TURN_PROGRAM", "turnserver"),
    ("ELASTOS_BROWSER_VM_TURNSERVER_BIN", "turnserver"),
    ("ELASTOS_BROWSER_VM_PYTHON", "python3"),
    ("ELASTOS_DEBUGFS_BIN", "debugfs"),
];

/// The other Engine settings `browser-source-home-config.mjs` writes for a
/// local Engine. None names a program: they are limits, addresses, sockets,
/// work folders, and the image files, which have their own check. A new one
/// belongs here only if the programs run nothing it names.
#[cfg(unix)]
const ENGINE_VALUE_SETTINGS: &[&str] = &[
    "ELASTOS_BROWSER_VM_CONTROL_LAUNCH_TIMEOUT_MS",
    "ELASTOS_BROWSER_VM_CONTROL_MAX_ACTIVE_PAGES",
    "ELASTOS_BROWSER_VM_CONTROL_PROXY_REQUEST_TIMEOUT_MS",
    "ELASTOS_BROWSER_VM_CONTROL_READY_TIMEOUT_MS",
    "ELASTOS_BROWSER_VM_CONTROL_SOCKET",
    "ELASTOS_BROWSER_VM_CONTROL_STATUS_PROBE_TIMEOUT_MS",
    "ELASTOS_BROWSER_VM_DEBUG_HOLD_ON_OPEN_ERROR_MS",
    "ELASTOS_BROWSER_VM_ENGINE_TIMEOUT_MS",
    "ELASTOS_BROWSER_VM_HIBERNATION",
    "ELASTOS_BROWSER_VM_HIBERNATION_DIR",
    "ELASTOS_BROWSER_VM_HIBERNATION_MAX_AGE_SECS",
    "ELASTOS_BROWSER_VM_HIBERNATION_MAX_ENTRIES",
    "ELASTOS_BROWSER_VM_ICE_CREDENTIAL",
    "ELASTOS_BROWSER_VM_ICE_SERVER",
    "ELASTOS_BROWSER_VM_ICE_SERVERS_JSON",
    "ELASTOS_BROWSER_VM_ICE_TRANSPORT_POLICY",
    "ELASTOS_BROWSER_VM_ICE_USERNAME",
    "ELASTOS_BROWSER_VM_IDLE_KEEPALIVE_MS",
    "ELASTOS_BROWSER_VM_INITRAMFS",
    "ELASTOS_BROWSER_VM_INITRD",
    "ELASTOS_BROWSER_VM_KERNEL",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_GUEST_IPV4",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_HOST_IPV4",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_PREFIX",
    "ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE",
    "ELASTOS_BROWSER_VM_REUSE_IDLE_VMS",
    "ELASTOS_BROWSER_VM_ROOT",
    "ELASTOS_BROWSER_VM_ROOTFS",
    "ELASTOS_BROWSER_VM_ROOTFS_MANIFEST",
    "ELASTOS_BROWSER_VM_TRACE",
];

/// The settings a selection must have. Without one of them the programs would
/// look for a folder or a program of their own choice, down to the PATH.
#[cfg(unix)]
const ENGINE_REQUIRED_SETTINGS: &[&str] = &[
    "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER",
    "ELASTOS_BROWSER_VM_DATA_DIR",
    "ELASTOS_BROWSER_VM_PLATFORM",
    "ELASTOS_BROWSER_VM_PYTHON",
    "ELASTOS_BROWSER_VM_TURN_PROGRAM",
    "ELASTOS_DEBUGFS_BIN",
];

/// Is `named` written as this place in the Home's folder? A link under another
/// name is refused although it leads there: a program finds its neighbours
/// beside the name it was started by.
#[cfg(unix)]
fn is_place(data: &Path, named: &str, relative: &Path) -> bool {
    let named = Path::new(named);
    named == data.join(relative)
        || fs::canonicalize(data).is_ok_and(|data| named == data.join(relative))
}

/// Does nothing on the way to this place in the Home's folder lead elsewhere?
#[cfg(unix)]
fn is_own_file(data: &Path, relative: &Path) -> bool {
    fs::canonicalize(data).is_ok_and(|data| {
        fs::canonicalize(data.join(relative)).is_ok_and(|real| real == data.join(relative))
    })
}

/// One setting the Browser host programs read. It names a program checked just
/// now, this Home itself, or a value they run nothing from. Any other refuses.
#[cfg(unix)]
fn require_checked_setting(
    data: &Path,
    platform: &str,
    name: &str,
    value: &str,
    checked: &[(&str, PathBuf)],
) -> anyhow::Result<()> {
    if let Some((_, component)) = ENGINE_PROGRAM_SETTINGS.iter().find(|row| row.0 == name) {
        anyhow::ensure!(
            checked.iter().any(|row| row.0 == *component)
                && is_place(data, value, &Path::new("bin").join(component)),
            say!("cli.browser_engine_setting_name_names_value_which"),
            name = name,
            value = value,
            component = component
        );
        return Ok(());
    }
    let allowed = match name {
        // The programs find each other below this folder.
        "ELASTOS_BROWSER_VM_DATA_DIR" => is_place(data, value, Path::new("")),
        "ELASTOS_BROWSER_VM_PLATFORM" => value == platform,
        _ => ENGINE_VALUE_SETTINGS.contains(&name),
    };
    anyhow::ensure!(
        allowed,
        say!("cli.browser_engine_setting_name_is_not_one_this"),
        name = name
    );
    Ok(())
}

/// An Engine selection starts the release's own supervisor, without arguments,
/// with settings from the lists above and with every one it needs.
#[cfg(unix)]
fn require_checked_selection(
    data: &Path,
    platform: &str,
    selection: &serde_json::Value,
    checked: &[(&str, PathBuf)],
) -> anyhow::Result<()> {
    let name = "browser-vm-engine-supervisor";
    for adapter in selection["adapters"].as_array().into_iter().flatten() {
        let supervisor = &adapter["supervisor"];
        let program = supervisor["program"].as_str().unwrap_or_default();
        anyhow::ensure!(
            checked.iter().any(|row| row.0 == name)
                && is_place(data, program, &Path::new("bin").join(name)),
            say!("cli.browser_engine_program_program_is_not_this"),
            program = program
        );
        anyhow::ensure!(
            supervisor["args"].is_null() || supervisor["args"] == serde_json::json!([]),
            say!("cli.browser_engine_program_takes_no_arguments_in")
        );
        for (name, value) in supervisor["env"].as_object().into_iter().flatten() {
            let value = value.as_str().ok_or_else(|| {
                anyhow::anyhow!(
                    say!("cli.browser_engine_setting_name_must_be_text"),
                    name = name
                )
            })?;
            require_checked_setting(data, platform, name, value, checked)?;
        }
        for name in ENGINE_REQUIRED_SETTINGS {
            anyhow::ensure!(
                supervisor["env"][name].is_string(),
                say!("cli.browser_engine_setting_name_is_missing"),
                name = name
            );
        }
    }
    Ok(())
}

/// Every program a signed release lists for this Browser host is installed at
/// its signed path with its signed bytes, so is every file that came with it,
/// and the link in `bin` through which the others start it leads there. Returns
/// each program with its component name.
#[cfg(unix)]
fn check_host_programs<'a>(
    data: &Path,
    manifest: &'a super::ComponentsManifest,
    platform: &str,
    read: &ToolsRead,
) -> anyhow::Result<Vec<(&'a str, PathBuf)>> {
    let rows = host_rows(manifest, platform)?
        .ok_or_else(|| anyhow::anyhow!("the signed release lists no Browser host programs"))?;
    let mut programs = Vec::with_capacity(rows.len());
    let mut unpacked = Vec::new();
    for row in rows {
        let installed = Path::new(row.relative);
        let refused = |finding, why: &str| BrowserToolRefused::new(row.name, finding, why);
        let relative = if row.info.extract_path.is_some() {
            unpacked.extend(row.files_to_read(data)?);
            installed.join(row.info.binary_path.as_deref().unwrap_or_default())
        } else {
            let checksum = (row.info.checksum.as_deref())
                .ok_or_else(|| refused(Finding::Unsigned, "has no signed executable digest"))?;
            let differs = |finding, why| BrowserToolRefused::differs(row.name, finding, why);
            let path = data.join(installed);
            if fs::symlink_metadata(&path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(differs(Finding::Missing, "it is missing".into()).into());
            }
            if !super::file_matches_checksum(&path, checksum).map_err(|error| {
                differs(Finding::Unread, format!("it could not be read ({error:#})"))
            })? {
                return Err(differs(Finding::Changed, "it was changed".into()).into());
            }
            installed.to_path_buf()
        };
        let path = data.join(&relative);
        if !is_own_file(data, &relative) {
            let why = "is reached through a link, which this Home's release does not have";
            return Err(refused(Finding::Changed, why).into());
        }
        // A helper the Engine starts must still be able to run. Matching bytes
        // are not enough once the file has lost its right to run.
        let names_program = row.info.binary_path.is_some()
            || relative
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "sh")
            || (row.info.extract_path.is_none()
                && relative.starts_with("bin")
                && relative.extension().and_then(|ext| ext.to_str()) != Some("mjs"));
        if names_program && !executable(&path) {
            return Err(refused(Finding::Changed, "cannot run").into());
        }
        let link = data.join("bin").join(row.name);
        anyhow::ensure!(
            row.info.binary_path.is_none()
                || fs::canonicalize(link).ok() == fs::canonicalize(&path).ok(),
            "bin/{} does not lead to the program of this Home's release",
            row.name
        );
        programs.push((row.name, path));
    }
    super::browser_tools::compare(unpacked, read)?;
    Ok(programs)
}

/// Every install path of every platform of the release's Browser host
/// helpers, refused before setup, open or retirement writes a config file.
fn refuse_unsafe_host_paths(manifest: &super::ComponentsManifest) -> anyhow::Result<()> {
    let Some(profile) = manifest.profiles.get("browser-host") else {
        return Ok(());
    };
    for name in &profile.components {
        let Some(component) = manifest.external.get(name) else {
            continue; // host_rows names an absent helper.
        };
        for info in component.platforms.values() {
            if let Some(relative) = super::resolve_install_path(component, Some(info)) {
                super::refuse_unsafe_install_path(name, relative)?;
            }
        }
    }
    Ok(())
}

pub(super) fn local_vm_selected(data: &Path, platform: &str) -> anyhow::Result<bool> {
    local_vm_selected_with_override(
        data,
        platform,
        std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG")
            .ok()
            .as_deref(),
    )
}

/// Startup only warms an Engine the Home has already configured. Setup may
/// select a default for a fresh Home through `local_vm_selected`.
pub(super) fn local_vm_configured(data: &Path, platform: &str) -> anyhow::Result<bool> {
    let inline = std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG").ok();
    Ok(read_engine_selection(data, inline.as_deref())?.is_some()
        && local_vm_selected_with_override(data, platform, inline.as_deref())?)
}

fn read_engine_selection(
    data: &Path,
    inline: Option<&str>,
) -> anyhow::Result<Option<serde_json::Value>> {
    if let Some(raw) = inline {
        return Ok(Some(serde_json::from_str(raw)?));
    }
    let path = data.join("config/browser-engine-adapter.json");
    match fs::read(&path) {
        Ok(bytes) if bytes == RETIRED_SELECTION => Ok(None),
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && path.symlink_metadata().is_err() =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Platforms with a Browser Engine implementation. Each Linux Home also
/// requires its selected native Engine and host capability proof.
pub fn browser_available(platform: &str) -> bool {
    matches!(platform, "darwin-arm64" | "linux-arm64")
}

fn native_host_probe_timeout(catalogue: bool) -> std::time::Duration {
    if catalogue {
        std::time::Duration::from_secs(2)
    } else {
        crate::update::INSTALLED_BINARY_VERSION_TIMEOUT
    }
}

fn native_host_available(data: &Path, catalogue: bool) -> anyhow::Result<()> {
    let program = data.join("bin/browser-vz-engine-supervisor");
    let prepared = if catalogue {
        super::verify_installed_component_catalogue(data, "browser-vz-engine-supervisor", &program)?
    } else {
        super::verify_installed_component_start(data, "browser-vz-engine-supervisor", &program)?
    };
    // Setup may have just unpacked this supervisor. The app list asks about
    // an installed host on every refresh and keeps its short response limit.
    probe_native_host(&prepared, data, native_host_probe_timeout(catalogue))
}

/// What a person must do before Browser can open here, said where they find
/// Browser and again when they open it.
pub(crate) fn host_setup_message(data: &Path, platform: &str) -> Option<&'static str> {
    linux_host_setup_message(data, platform).or_else(|| {
        kept_selection(data, platform)
            .is_err()
            .then_some(SELECTION_MESSAGE)
    })
}

const SELECTION_MESSAGE: &str = say!("cli.browser_is_set_to_start_a_program_that_is_not");

/// Does a signed Home accept the selection it keeps? This compares names only,
/// so Home can ask it for every list of apps. `admit_host_programs` compares
/// the programs too.
#[cfg(unix)]
fn kept_selection(data: &Path, platform: &str) -> anyhow::Result<()> {
    if !browser_available(platform) || super::installed_release_source(data)?.is_none() {
        return Ok(());
    }
    let inline = std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG").ok();
    let Some(selection) = read_engine_selection(data, inline.as_deref())? else {
        return Ok(());
    };
    let installed: Vec<_> = std::iter::once("browser-vm-engine-supervisor")
        .chain(ENGINE_PROGRAM_SETTINGS.iter().map(|row| row.1))
        .map(|name| (name, data.join("bin").join(name)))
        .collect();
    require_checked_selection(data, platform, &selection, &installed)
}

#[cfg(windows)]
fn kept_selection(_data: &Path, _platform: &str) -> anyhow::Result<()> {
    Ok(())
}

pub(crate) fn linux_host_setup_message(data: &Path, platform: &str) -> Option<&'static str> {
    linux_host_setup_message_with_kvm(
        data,
        platform,
        super::browser_linux::kvm_present(Path::new("/dev/kvm")),
    )
}

pub(crate) fn linux_host_setup_message_with_kvm(
    data: &Path,
    platform: &str,
    kvm_present: bool,
) -> Option<&'static str> {
    if platform != "linux-arm64" || !local_vm_selected(data, platform).unwrap_or(false) {
        return None;
    }
    if !kvm_present {
        return Some(super::browser_linux::KVM_MESSAGE);
    }
    require_linux_host_for_catalogue(data)
        .is_err()
        .then_some(super::browser_linux::SETUP_MESSAGE)
}

#[cfg(unix)]
pub(super) fn require_linux_host(data: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    require_kvm(Path::new("/dev/kvm"))?;
    native_host_available(data, false)
}

fn require_linux_host_for_catalogue(data: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    require_kvm(Path::new("/dev/kvm"))?;
    native_host_available(data, true)
}

/// The probe answers whether this computer can run the Browser's machine. It
/// may look at the devices and setup receipts that decide it, and on macOS ask
/// the system's own tool about its signature. It gets no Home folder.
#[cfg(unix)]
fn host_probe_command(
    prepared: &super::verified_executable::VerifiedExecutable,
    data: &Path,
) -> anyhow::Result<std::process::Command> {
    let mut grants = elastos_runtime::provider::HelperGrants::default();
    if cfg!(target_os = "macos") {
        grants.executables.push("/usr/bin/codesign".into());
    } else {
        grants.devices = vec!["/dev/kvm".into(), "/dev/vhost-vsock".into()];
        grants.reads = vec![
            "/run/elastos-browser".into(),
            "/var/lib/elastos-browser".into(),
            "/proc/sys/kernel/random/boot_id".into(),
        ];
    }
    let plan = elastos_runtime::provider::FencePlan::helper(Some(data), grants)
        .map_err(anyhow::Error::msg)?;
    prepared.confined_command(plan)
}

#[cfg(windows)]
fn host_probe_command(
    _prepared: &super::verified_executable::VerifiedExecutable,
    _data: &Path,
) -> anyhow::Result<std::process::Command> {
    Err(super::windows_unsupported(say!("cli.browser_host_check")))
}

fn probe_native_host(
    prepared: &super::verified_executable::VerifiedExecutable,
    data: &Path,
    timeout: std::time::Duration,
) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};

    #[cfg(test)]
    tests::PROBE_LIMIT.set(Some(timeout));
    let mut command = host_probe_command(prepared, data)?;
    command
        .arg("--host-capabilities")
        .env("ELASTOS_BROWSER_VM_DATA_DIR", data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!(say!("cli.browser_native_host_capability_check_did_not"));
            }
        }
    }
    let output = child.wait_with_output()?;
    anyhow::ensure!(
        output.status.success(),
        say!("cli.browser_native_host_capability_check_failed")
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    anyhow::ensure!(
        result["schema"] == "elastos.browser.vm-host-capabilities/v1"
            && result["available"] == true,
        say!("cli.browser_requires_its_admitted_native_engine")
    );
    Ok(())
}

fn local_vm_selected_with_override(
    data: &Path,
    platform: &str,
    inline: Option<&str>,
) -> anyhow::Result<bool> {
    if !browser_available(platform) {
        return Ok(false);
    }
    let Some(config) = read_engine_selection(data, inline)? else {
        return Ok(true);
    };
    Ok(config["adapters"].as_array().is_some_and(|adapters| {
        adapters.iter().any(|adapter| {
            let supervisor = &adapter["supervisor"];
            let launcher = supervisor["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"]
                .as_str()
                .or_else(|| supervisor["program"].as_str())
                .unwrap_or_default();
            adapter["kind"] == "chromium_microvm"
                && !Path::new(launcher)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("browser-vm-remote-vz-launcher"))
        })
    }))
}

#[cfg(unix)]
fn ensure_viewer_ingress(data: &Path) -> anyhow::Result<()> {
    let path = data.join("config/browser-viewer-ingress.json");
    if path.symlink_metadata().is_ok() {
        return Ok(()); // The Home owner keeps any approved off-device viewer route.
    }
    let config = serde_json::json!({
        "schema": "elastos.browser.viewer-ingress-config/v1",
        "listen_host": "127.0.0.1",
        "advertised_host": "127.0.0.1",
        "port_start": 48100,
        "port_end": 48131,
    });
    fs::create_dir_all(data.join("config"))?;
    super::atomic_write_file(&path, &serde_json::to_vec_pretty(&config)?)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(windows)]
fn ensure_viewer_ingress(_data: &Path) -> anyhow::Result<()> {
    Err(super::windows_unsupported("Browser viewer ingress setup"))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn executable(_path: &Path) -> bool {
    false
}

fn host_program(data: &Path, name: &str) -> Option<PathBuf> {
    let path = data.join("bin").join(name);
    executable(&path).then_some(path)
}

#[cfg(target_os = "linux")]
fn require_kvm(path: &Path) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileTypeExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| {
            anyhow::anyhow!(
                say!("cli.browser_virtualization_needs_host_access"),
                error = error
            )
        })?;
    anyhow::ensure!(
        file.metadata()?.file_type().is_char_device(),
        say!("cli.browser_virtualization_requires_a_kvm")
    );
    // KVM_GET_API_VERSION requires a zero argument and returns the stable API version.
    let version = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            0xAE00,
            std::ptr::null_mut::<libc::c_void>(),
        )
    };
    anyhow::ensure!(
        version == 12,
        say!("cli.browser_virtualization_requires_an_accessible")
    );
    Ok(())
}

mod preparation;
pub(super) use preparation::*;

pub(super) fn configure(data: &Path, platform: &str, release_image: bool) -> anyhow::Result<()> {
    if !data.join("capsules/browser").is_dir() {
        return Ok(());
    }
    let config = data.join("config");
    ensure_viewer_ingress(data)?;
    // Existing Engine/Exit selection belongs to the Home owner. Setup can
    // replace its exact retired/default local selection. `admit_host_programs`
    // refuses one that starts a program outside a signed release.
    let inline = std::env::var("ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG").ok();
    let mut replace_selection = inline.is_none()
        && fs::read(config.join("browser-engine-adapter.json"))
            .is_ok_and(|bytes| bytes == RETIRED_SELECTION);
    if let Some(mut existing) = read_engine_selection(data, inline.as_deref())? {
        if existing["adapters"].as_array().is_some_and(|adapters| {
            adapters
                .iter()
                .any(|adapter| adapter["kind"] != "chromium_microvm")
        }) {
            tell!("cli.the_selected_browser_engine_is_retired_select");
        }
        replace_selection = inline.is_none()
            && platform == "linux-arm64"
            && existing["adapters"].as_array().is_some_and(|adapters| {
                adapters.len() == 1
                    && adapters[0]["kind"] == "chromium_microvm"
                    && adapters[0]["supervisor"]["program"].as_str()
                        == data.join("bin/browser-vm-engine-supervisor").to_str()
                    && adapters[0]["supervisor"]["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"]
                        .as_str()
                        == data.join("bin/browser-vm-local-crosvm-launcher").to_str()
            });
        if !replace_selection {
            if platform == "darwin-arm64" && inline.is_none() {
                migrate_debugfs(data, &mut existing, DEBUGFS_OS_PATHS)?;
            }
            if inline.is_none() {
                name_release_programs(data, platform, &mut existing)?;
            }
            if let Err(error) = kept_selection(data, platform) {
                tell!(
                    "cli.browser_stays_off_error_to_use_the_engine_of",
                    error = error,
                    config = config.join("browser-engine-adapter.json").display()
                );
            }
            return Ok(());
        }
    }
    if !browser_available(platform) {
        super::atomic_write_file(
            &config.join("browser-engine-adapter.json"),
            RETIRED_SELECTION,
        )?;
        tell!("cli.local_browser_engine_unavailable");
        return Ok(());
    }
    let mut required = vec![
        "bin/browser-engine-adapter",
        "bin/exit-provider",
        "bin/browser-local-exit",
        "bin/browser-vm-engine-supervisor",
        "bin/browser-vm-control-service",
        "scripts/browser-vm-artifact-preflight.sh",
    ];
    required.push("bin/browser-vz-engine-supervisor");
    if platform == "linux-arm64" {
        required.extend(["bin/crosvm", "scripts/browser-vm-linux-network.py"]);
    }
    let mut missing: Vec<_> = required
        .into_iter()
        .filter(|name| !executable(&data.join(name)))
        .map(str::to_owned)
        .collect();
    // Wrappers and their module files form one host helper installation.
    for name in ["browser-vm-engine-supervisor", "browser-vm-control-service"] {
        if !data.join(format!("bin/{name}.mjs")).is_file() {
            missing.push(format!("bin/{name}.mjs"));
        }
    }
    if platform == "darwin-arm64"
        && !data
            .join("scripts/browser-selkies-control-service.mjs")
            .is_file()
    {
        missing.push("scripts/browser-selkies-control-service.mjs".into());
    }
    let node = host_program(data, "node");
    let turn = host_program(data, "turnserver");
    if node.is_none() {
        missing.push("node".into());
    }
    if turn.is_none() {
        missing.push("turnserver".into());
    }
    if !missing.is_empty() {
        tell!(
            "cli.browser_local_engine_setup_needs_host_helpers",
            missing = missing.join(", ")
        );
        return Ok(());
    }
    generate_with_migration(
        data,
        platform,
        release_image,
        &checked_node(data, &node.unwrap())?,
        &turn.unwrap(),
        replace_selection,
    )
}

#[cfg(unix)]
fn checked_node(
    data: &Path,
    node: &Path,
) -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    super::checked_installed_component_start(data, "node", node)
}

#[cfg(windows)]
fn checked_node(
    _data: &Path,
    _node: &Path,
) -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    anyhow::bail!(say!("cli.browser_configuration_requires_a_verified"))
}

#[cfg(unix)]
#[cfg(test)]
fn generate(
    data: &Path,
    platform: &str,
    release_image: bool,
    node: &Path,
    turn: &Path,
) -> anyhow::Result<()> {
    let checked = crate::test_support::fixture_executable(node).with_home_data_dir(data);
    generate_with_migration(data, platform, release_image, &checked, turn, false)
}

#[cfg(unix)]
fn generate_with_migration(
    data: &Path,
    platform: &str,
    release_image: bool,
    node: &elastos_runtime::provider::CheckedExecutable,
    turn: &Path,
    replace_selection: bool,
) -> anyhow::Result<()> {
    fs::create_dir_all(data.join("config"))?;
    let staged = tempfile::tempdir_in(data.join("config"))?;
    let prepared = node.verify_at_spawn().map_err(anyhow::Error::msg)?;
    let debugfs = if platform == "darwin-arm64" {
        resolve_debugfs(data, DEBUGFS_OS_PATHS)?
    } else {
        data.join("bin/debugfs")
    };
    let mut reads = vec![
        data.join("config"),
        data.join("runtime-turn"),
        data.join("bin"),
        debugfs.clone(),
    ];
    // Node reads the system's OpenSSL settings when it starts, if there are any.
    let openssl = Path::new("/etc/ssl/openssl.cnf");
    if cfg!(target_os = "linux") && openssl.is_file() {
        reads.push(openssl.to_path_buf());
    }
    let plan = elastos_runtime::provider::FencePlan::helper(
        Some(data),
        elastos_runtime::provider::HelperGrants {
            reads,
            write_dirs: vec![staged.path().to_path_buf()],
            ..Default::default()
        },
    )
    .map_err(anyhow::Error::msg)?;
    let mut command = tokio::process::Command::from(
        plan.command(prepared.exec_path())
            .map_err(anyhow::Error::msg)?,
    );
    command
        .env("ELASTOS_BROWSER_VM_TURN_PROGRAM", turn)
        .env("ELASTOS_BROWSER_VM_TURNSERVER_BIN", turn)
        .env("ELASTOS_BROWSER_VM_PYTHON", data.join("bin/python3"))
        .env("ELASTOS_DEBUGFS_BIN", debugfs)
        .args(["--input-type=module", "-", "--data-dir"])
        .arg(data)
        .args(["--platform", platform, "--out-dir"])
        .arg(staged.path())
        .arg("--vm-control-socket")
        .arg(runtime_socket_path(data, platform, "vm-control"))
        .arg("--exit-adapter-socket")
        .arg(runtime_socket_path(data, platform, "exit-adapter"))
        .arg("--exit-relay-socket")
        .arg(runtime_socket_path(data, platform, "exit-relay"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if release_image {
        command.arg("--release-image");
    }
    #[cfg(target_os = "linux")]
    prepared.configure_command(&mut command);
    let mut child = command.as_std_mut().spawn()?;
    let written = child.stdin.take().unwrap().write_all(GENERATOR.as_bytes());
    let output = child.wait_with_output()?;
    written?;
    anyhow::ensure!(
        output.status.success(),
        say!("cli.browser_configuration_failed_stderr"),
        stderr = String::from_utf8_lossy(&output.stderr)
    );
    for name in CONFIG_FILES {
        let source = staged.path().join(name);
        if source.exists()
            && (!data.join("config").join(name).exists()
                || (replace_selection && name == "browser-engine-adapter.json"))
        {
            super::atomic_write_file(&data.join("config").join(name), &fs::read(&source)?)?;
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                data.join("config").join(name),
                fs::Permissions::from_mode(0o600),
            )?;
        }
    }
    tell!("cli.browser_local_engine_and_exit_configuration");
    Ok(())
}

#[cfg(windows)]
fn generate_with_migration(
    _data: &Path,
    _platform: &str,
    _release_image: bool,
    _node: &elastos_runtime::provider::CheckedExecutable,
    _turn: &Path,
    _replace_selection: bool,
) -> anyhow::Result<()> {
    Err(super::windows_unsupported(
        "Browser local Engine configuration",
    ))
}

#[cfg(unix)]
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use elastos_common::test_process::TestCommand as _;
    use serde_json::Value;
    use sha2::Digest;
    use std::process::Command;

    /// The check on its own, not as a part of one opening.
    fn check_host_programs<'a>(
        data: &Path,
        manifest: &'a super::super::ComponentsManifest,
        platform: &str,
    ) -> anyhow::Result<Vec<(&'a str, PathBuf)>> {
        super::check_host_programs(data, manifest, platform, &ToolsRead::default())
    }

    async fn ensure_host_components(
        data: &Path,
        manifest: &super::super::ComponentsManifest,
        platform: &str,
        context: super::super::FirstPartyCarrierContext,
    ) -> anyhow::Result<()> {
        let read = ToolsRead::default();
        super::ensure_host_components(data, manifest, platform, context, &read).await
    }

    #[test]
    fn debugfs_upgrade_persists_fixed_path_and_preserves_owner_selection() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("config")).unwrap();
        let tool = data.join("os-debugfs");
        fs::copy("/bin/sh", &tool).unwrap();
        let mut old = serde_json::json!({"adapters": [{"kind": "chromium_microvm", "supervisor": {
            "program": data.join("bin/browser-vm-engine-supervisor"), "env": {"OWNER_VALUE": "keep"}
        }}]});
        let file = data.join("config/browser-engine-adapter.json");
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        migrate_debugfs(data, &mut old, &[tool.to_str().unwrap()]).unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let upgraded: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            upgraded["adapters"][0]["supervisor"]["env"]["ELASTOS_DEBUGFS_BIN"],
            tool.to_str().unwrap()
        );
        assert_eq!(
            upgraded["adapters"][0]["supervisor"]["env"]["OWNER_VALUE"],
            "keep"
        );
        // Once saved, setup keeps the selected path without discovery.
        migrate_debugfs(data, &mut old, &[]).unwrap();
        assert_eq!(old, upgraded);
        // The release's own copy replaces a system path setup chose earlier,
        // and never one the owner chose.
        fs::create_dir_all(data.join("bin")).unwrap();
        fs::copy("/bin/sh", data.join("bin/debugfs")).unwrap();
        migrate_debugfs(data, &mut old, &[]).unwrap();
        assert_eq!(old, upgraded);
        migrate_debugfs(data, &mut old, &[tool.to_str().unwrap()]).unwrap();
        assert_eq!(
            old["adapters"][0]["supervisor"]["env"]["ELASTOS_DEBUGFS_BIN"],
            data.join("bin/debugfs").to_str().unwrap()
        );
    }

    #[test]
    fn debugfs_upgrade_keeps_remote_engine_selection_without_local_tools() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let mut config = serde_json::json!({"adapters": [{"kind": "chromium_microvm", "supervisor": {
            "program": data.join("bin/browser-vm-engine-supervisor"), "env": {
                "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": "/remote/browser-vm-remote-vz-launcher"
            }
        }}]});
        let original = config.clone();
        migrate_debugfs(data, &mut config, &[]).unwrap();
        assert_eq!(config, original);
        assert!(!data.join("config/browser-engine-adapter.json").exists());
    }

    #[test]
    fn debugfs_setup_migrates_existing_local_home() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        for directory in ["capsules/browser", "config", "bin"] {
            fs::create_dir_all(data.join(directory)).unwrap();
        }
        fs::copy("/bin/sh", data.join("bin/debugfs")).unwrap();
        let old = serde_json::json!({"adapters": [{"kind": "chromium_microvm", "supervisor": {
            "program": data.join("bin/browser-vm-engine-supervisor"), "env": {"OWNER_VALUE": "keep"}
        }}]});
        let file = data.join("config/browser-engine-adapter.json");
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        configure(data, "darwin-arm64", true).unwrap();
        let upgraded: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(
            upgraded["adapters"][0]["supervisor"]["env"]["ELASTOS_DEBUGFS_BIN"],
            data.join("bin/debugfs").to_str().unwrap()
        );
        assert_eq!(
            upgraded["adapters"][0]["supervisor"]["env"]["OWNER_VALUE"],
            "keep"
        );
    }

    #[test]
    fn debugfs_upgrade_without_tool_refuses_with_remedy_and_preserves_config() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("config")).unwrap();
        let mut old = serde_json::json!({"adapters": [{"kind": "chromium_microvm", "supervisor": {
            "program": data.join("bin/browser-vm-engine-supervisor")
        }}]});
        let file = data.join("config/browser-engine-adapter.json");
        let bytes = serde_json::to_vec(&old).unwrap();
        fs::write(&file, &bytes).unwrap();
        let error = migrate_debugfs(data, &mut old, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("brew install e2fsprogs"));
        assert!(error.contains("config/browser-engine-adapter.json"));
        assert_eq!(fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn local_exit_relays_have_separate_short_private_parents() {
        let data = Path::new("/tmp/Application Support: Home ?#🦊");
        for platform in ["darwin-arm64", "linux-amd64", "linux-arm64"] {
            let browser = runtime_socket_path(data, platform, "exit-relay");
            let wallet = runtime_socket_path(data, platform, "wc-relay");
            for path in [&browser, &wallet] {
                assert_eq!(path.parent().unwrap().parent(), Some(Path::new("/tmp")));
                assert!(path.as_os_str().len() < 104);
            }
            assert_ne!(browser.parent(), wallet.parent());
            let control = runtime_socket_path(data, platform, "vm-control");
            assert!(control.as_os_str().len() < 104);
            let directory = control.parent().unwrap();
            assert_eq!(directory.parent(), Some(Path::new("/tmp")));
            assert!(directory.to_str().unwrap().starts_with("/tmp/elastos-ipc-"));
            for role in ["exit-adapter", "wc-adapter"] {
                assert_eq!(
                    runtime_socket_path(data, platform, role).parent(),
                    Some(Path::new("/tmp"))
                );
            }
        }
    }

    #[test]
    fn an_earlier_homes_control_socket_moves_into_its_private_directory() {
        let data = Path::new("/tmp/Home");
        let platform = super::super::detect_platform();
        let new = runtime_socket_path(data, &platform, "vm-control");
        let relay = runtime_socket_path(data, &platform, "exit-relay");
        let stem = relay.parent().unwrap().to_str().unwrap();
        let old = stem.replace("exit-relay", "vm-control") + ".sock";
        let config = |path: &str| {
            serde_json::json!({"adapters": [{"supervisor": {
                "control_socket_path": path,
                "env": {"ELASTOS_BROWSER_VM_CONTROL_SOCKET": path, "OWNER_VALUE": path}
            }}]})
        };
        let mut upgraded = config(&old);
        upgrade_vm_control_paths(data, &mut upgraded);
        let supervisor = &upgraded["adapters"][0]["supervisor"];
        assert_eq!(supervisor["control_socket_path"], serde_json::json!(new));
        assert_eq!(
            supervisor["env"]["ELASTOS_BROWSER_VM_CONTROL_SOCKET"],
            serde_json::json!(new)
        );
        assert_eq!(supervisor["env"]["OWNER_VALUE"], serde_json::json!(old));
        let mut owner = config("/owner/private/control.sock");
        upgrade_vm_control_paths(data, &mut owner);
        assert_eq!(owner, config("/owner/private/control.sock"));
    }

    #[test]
    fn local_exit_upgrade_uses_the_requested_platform() {
        let data = Path::new("/tmp/Home");
        for platform in ["darwin-arm64", "linux-arm64"] {
            let relay = runtime_socket_path(data, platform, "exit-relay");
            let old = relay.parent().unwrap().with_extension("sock");
            let mut config = serde_json::json!({"backends":[
                {"id":"source-home-browser-exit","relay_ipc":{"path":old}}
            ]});
            upgrade_local_exit_paths_for_platform(data, platform, &mut config);
            assert_eq!(
                config["backends"][0]["relay_ipc"]["path"],
                serde_json::json!(relay)
            );
        }
    }

    #[test]
    fn local_exit_upgrade_keeps_owner_routes_and_pairs_legacy_sockets() {
        let data = Path::new("/tmp/Application Support: Home ?#🦊");
        let platform = super::super::detect_platform();
        let relay = runtime_socket_path(data, &platform, "exit-relay");
        let wallet = runtime_socket_path(data, &platform, "wc-relay");
        let old = relay.parent().unwrap().with_extension("sock");
        let custom = "/tmp/Owner:Home/Relay?#.sock";
        let mut config = serde_json::json!({"relay_ipc_path":old, "backends":[
            {"id":"source-home-browser-exit","relay_ipc":{"path":old}},
            {"id":"walletconnect-local-exit","relay_ipc":{"path":wallet.parent().unwrap().with_extension("sock")}},
            {"id":"owner","relay_ipc":{"path":old}},
            {"id":"source-home-browser-exit","relay_ipc":{"path":custom}}
        ]});
        upgrade_local_exit_paths(data, &mut config);
        assert_eq!(config["relay_ipc_path"], serde_json::json!(relay));
        assert_eq!(
            config["backends"][0]["relay_ipc"]["path"],
            config["relay_ipc_path"]
        );
        assert_eq!(
            config["backends"][1]["relay_ipc"]["path"],
            serde_json::json!(wallet)
        );
        assert_eq!(
            config["backends"][2]["relay_ipc"]["path"],
            serde_json::json!(old)
        );
        assert_eq!(config["backends"][3]["relay_ipc"]["path"], custom);
    }

    #[test]
    fn local_exit_upgrade_matches_only_exact_generated_values() {
        let data = Path::new("/tmp/Home");
        let path = runtime_socket_path(data, &super::super::detect_platform(), "exit-relay");
        let old = path.parent().unwrap().with_extension("sock");
        let old = old.to_str().unwrap();
        for value in [
            "",
            ".",
            "..",
            "[::1]",
            "Relay",
            "RELAYS",
            "exitRelay",
            "exit-relay?",
            "exit-relay#",
            "/tmp/./relay",
            "/tmp/../relay",
            "/tmp//relay",
            &old.to_uppercase(),
            &format!("{old}?"),
            &format!("{old}#"),
        ] {
            let mut config = serde_json::json!({
                "relay_ipc_path": value,
                "backends": [{"id":"source-home-browser-exit","relay_ipc":{"path":value}}],
                (old): {"owner": {"label": "Home: 🦊", "value": old}}
            });
            let original = config.clone();
            upgrade_local_exit_paths(data, &mut config);
            assert_eq!(config, original);
        }
    }

    #[test]
    fn walletconnect_and_browser_native_socket_names_match_the_existing_generator() {
        for platform in ["darwin-arm64", "linux-amd64", "linux-arm64"] {
            let data = Path::new("/tmp/Application Support/long folder/../elastos");
            let mut child = Command::new("node")
                .args([
                    "--input-type=module",
                    "-",
                    "--walletconnect-socket-paths",
                    "--data-dir",
                ])
                .arg(data)
                .args(["--platform", platform])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let input = GENERATOR.as_bytes().to_vec();
            let output = elastos_common::test_process::finish(&mut child, Some(input)).unwrap();
            assert!(output.status.success());
            let names: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            for (field, role) in [("adapter", "wc-adapter"), ("relay", "wc-relay")] {
                assert_eq!(
                    names[field].as_str().unwrap(),
                    runtime_socket_path(data, platform, role).to_str().unwrap()
                );
            }
        }
    }

    thread_local! {
        /// The time that the last probe of this test was given.
        pub(super) static PROBE_LIMIT: std::cell::Cell<Option<std::time::Duration>> =
            const { std::cell::Cell::new(None) };
    }

    #[test]
    fn setup_gives_a_new_supervisor_a_minute_and_the_app_list_two_seconds() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        fs::create_dir(data.join("bin")).unwrap();
        crate::test_support::write_from_child(
            &data.join("bin/browser-vz-engine-supervisor"),
            b"#!/bin/sh\nexit 1\n",
            0o700,
        );
        for (catalogue, seconds) in [(false, 60), (true, 2)] {
            PROBE_LIMIT.set(None);
            native_host_available(data, catalogue).unwrap_err();
            let limit = PROBE_LIMIT.get().map(|limit| limit.as_secs());
            assert_eq!(limit, Some(seconds), "app list: {catalogue}");
        }
    }

    #[test]
    fn native_host_probe_requires_its_contract_and_has_a_deadline() {
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir(data.join("identity")).unwrap();
        fs::write(data.join("identity/device.key"), b"private").unwrap();
        let program = data.join("probe.sh");
        // The box gives the probe no Home folder, so the program itself holds
        // the answer, and it gives none when it can read the device key.
        let prepare = |answer: &str| {
            crate::test_support::write_from_child(
                &program,
                format!(
                    "#!/bin/sh\n[ \"$1\" = --host-capabilities ] || exit 2\n\
                     if cat \"$ELASTOS_BROWSER_VM_DATA_DIR/identity/device.key\"; then exit 9; fi\n\
                     {answer}\n"
                ),
                0o700,
            );
            let checksum = format!(
                "sha256:{}",
                hex::encode(sha2::Sha256::digest(fs::read(&program).unwrap()))
            );
            super::super::verified_executable::VerifiedExecutable::prepare(&program, &checksum)
                .unwrap()
        };
        for (output, accepted) in [
            (
                r#"{"schema":"elastos.browser.vm-host-capabilities/v1","available":true}"#,
                true,
            ),
            (
                r#"{"schema":"elastos.browser.vm-host-capabilities/v1","available":false}"#,
                false,
            ),
            (r#"{"schema":"other","available":true}"#, false),
            ("invalid", false),
        ] {
            let program = prepare(&format!("printf '%s' '{output}'"));
            // macOS can take several seconds to start a newly created script,
            // including the checked private copy. Give these contract cases
            // time to start; the separate busy-loop case tests the deadline.
            let result = probe_native_host(&program, data, Duration::from_secs(10));
            assert_eq!(
                result.is_ok(),
                accepted,
                "probe output {output:?}: {result:?}"
            );
        }
        let hang = prepare("while :; do :; done");
        let error = probe_native_host(&hang, data, Duration::from_millis(20)).unwrap_err();
        assert!(error.to_string().contains("did not complete"), "{error:#}");
        // Admission precedes execution even when the named file is executable.
        fs::create_dir(temp.path().join("bin")).unwrap();
        fs::copy(
            &program,
            temp.path().join("bin/browser-vz-engine-supervisor"),
        )
        .unwrap();
        assert!(native_host_available(temp.path(), false).is_err());
    }

    #[test]
    fn node_without_a_trusted_source_names_the_source_command() {
        let home = tempfile::tempdir().unwrap();
        let error = checked_node(home.path(), &home.path().join("bin/node"))
            .err()
            .expect("Node requires a trusted source");
        assert!(
            error.to_string().contains("elastos source add"),
            "{error:#}"
        );
    }

    fn fixture_node() -> PathBuf {
        let output = Command::new("node")
            .args(["-p", "process.execPath"])
            .test_output()
            .unwrap();
        assert!(output.status.success());
        PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
    }

    fn install_signed_node(data: &Path, node: &Path) {
        use std::os::unix::fs::symlink;
        let relative = "libexec/browser/node/fixture";
        let binary = data.join(relative).join("bin/node");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        crate::test_support::write_from_child(
            &binary,
            format!(
                "#!/bin/sh\nexec {} \"$@\"\n",
                crate::install_transaction::shell_quote_path(node)
            ),
            0o700,
        );
        symlink(&binary, data.join("bin/node")).unwrap();
        let digest = format!(
            "sha256:{:x}",
            sha2::Sha256::digest(fs::read(&binary).unwrap())
        );
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
                "external":{"node":{"platforms":{(super::super::detect_platform()):{
                    "install_path":relative, "binary_path":"bin/node",
                    "extract_path":"node-fixture", "checksum":format!("sha256:{}", "a".repeat(64)),
                    "executable_checksum":digest,
                    "release_path":"node-fixture.tar.gz", "size":12,
                    "cid":crate::installed_release::tests::raw_cid(b"node archive")
                }}}}
            }))
            .unwrap(),
        )
        .unwrap();
        crate::installed_release::tests::sign_native_test_install(data);
    }

    fn configure_refuses_changed_node(data: &Path, platform: &str) {
        let binary = data.join("libexec/browser/node/fixture/bin/node");
        let backup = binary.with_file_name("node.signed");
        fs::rename(&binary, &backup).unwrap();
        crate::test_support::write_from_child(&binary, b"#!/bin/sh\nexit 0\n", 0o700);
        let result = configure(data, platform, true);
        fs::rename(&backup, &binary).unwrap();
        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("signed release digest"),
            "{error:#}"
        );
    }

    /// A Browser host row's release path passes the one release path check.
    #[test]
    fn host_rows_refuse_a_release_path_of_parts_that_are_not_plain() {
        for path in ["a/./b", "a/", "A/b", "a\\b"] {
            let manifest: super::super::ComponentsManifest =
                serde_json::from_value(serde_json::json!({
                    "schema": "elastos.components/v1", "capsules": {},
                    "profiles": {"browser-host": {"components": ["helper"]}},
                    "external": {"helper": {"platforms": {"darwin-arm64": {
                        "checksum": format!("sha256:{}", "a".repeat(64)),
                        "release_path": path, "install_path": "bin/helper"}}}}
                }))
                .unwrap();
            let Err(error) = host_rows(&manifest, "darwin-arm64") else {
                panic!("host_rows admitted release path {path:?}");
            };
            assert!(
                format!("{error:#}").contains("component 'helper' release_path"),
                "{error:#}"
            );
        }
    }

    #[test]
    fn host_helpers_require_the_managed_installation() {
        for name in ["node", "turnserver"] {
            assert!(host_program(Path::new("/nonexistent"), name).is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kvm_admission_refuses_missing_regular_and_non_kvm_devices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kvm");
        assert!(require_kvm(&path).is_err());
        fs::write(&path, "ordinary file").unwrap();
        assert!(require_kvm(&path).is_err());
        assert!(require_kvm(Path::new("/dev/null")).is_err());
    }

    #[tokio::test]
    async fn failed_browser_preparation_preserves_home_and_profile() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/browser-engine-adapter.json"),
            b"invalid selection",
        )
        .unwrap();
        fs::write(data.join("profile.ext4"), b"owner state").unwrap();
        let manifest = serde_json::from_str::<super::super::ComponentsManifest>(
            r#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        prepare_home(data, &manifest, "darwin-arm64", true).await;
        assert_eq!(fs::read(data.join("profile.ext4")).unwrap(), b"owner state");
        assert_eq!(
            fs::read(data.join("config/browser-engine-adapter.json")).unwrap(),
            b"invalid selection"
        );
    }

    #[test]
    fn setup_summary_counts_the_browser_helpers_and_image_setup_downloads() {
        let mut manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let platform = "darwin-arm64";
        let mut helpers = 0;
        for name in manifest.profiles["browser-host"].components.clone() {
            let component = manifest.external.get_mut(&name).unwrap();
            let Some(info) = component.platforms.get_mut(platform) else {
                continue;
            };
            info.strategy = None;
            info.checksum = Some(format!("sha256:{}", "a".repeat(64)));
            info.size = Some(1000);
            helpers += 1000;
        }
        assert!(helpers > 0);
        let image = manifest
            .external
            .get_mut(super::super::browser_vm_image::NAME)
            .unwrap()
            .platforms
            .get_mut(platform)
            .unwrap();
        image.checksum = Some(format!("sha256:{}", "b".repeat(64)));
        image.size = Some(911_000_000);
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        assert_eq!(
            pending_download_bytes(data, &manifest, platform, true),
            helpers + 911_000_000
        );
        // No Browser selected, a host without Browser, or a remote Engine: nothing.
        assert_eq!(pending_download_bytes(data, &manifest, platform, false), 0);
        assert_eq!(
            pending_download_bytes(data, &manifest, "linux-arm64", true),
            0
        );
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/browser-engine-adapter.json"),
            br#"{"adapters": []}"#,
        )
        .unwrap();
        assert_eq!(pending_download_bytes(data, &manifest, platform, true), 0);
    }

    #[test]
    fn an_engine_launch_needs_every_signed_host_program_unchanged() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let digest = |bytes: &[u8]| format!("sha256:{:x}", sha2::Sha256::digest(bytes));
        let list = list_of(&[("bin/node", b"node")]);
        let manifest = |pin: Option<String>| -> super::super::ComponentsManifest {
            serde_json::from_value(serde_json::json!({
                "schema": "elastos.components/v1", "capsules": {},
                "profiles": {"browser-host": {"components":
                    ["browser-vm-engine-supervisor", "module", "node"]}},
                "external": {
                    "browser-vm-engine-supervisor": {"platforms": {"p": {
                        "release_path": "supervisor", "checksum": digest(b"supervisor"),
                        "install_path": "bin/browser-vm-engine-supervisor", "size": 10}}},
                    "module": {"platforms": {"p": {
                        "release_path": "module", "install_path": "bin/module.mjs",
                        "checksum": digest(b"module"), "size": 6}}},
                    "node": {"platforms": {"p": {
                        "release_path": "node.tar.gz", "install_path": "libexec/node",
                        "extract_path": "node", "binary_path": "bin/node",
                        "checksum": digest(b"archive"), "size": 7,
                        "files_checksum": digest(&list), "executable_checksum": pin}}}
                }
            }))
            .unwrap()
        };
        let release = manifest(Some(digest(b"node")));
        let supervisor = data.join("bin/browser-vm-engine-supervisor");
        let (module, node) = (
            data.join("bin/module.mjs"),
            data.join("libexec/node/bin/node"),
        );
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::create_dir_all(node.parent().unwrap()).unwrap();
        fs::write(data.join("libexec/node/_elastos_object.json"), &list).unwrap();
        let install = || {
            fs::write(&supervisor, b"supervisor").unwrap();
            fs::write(&module, b"module").unwrap();
            fs::write(&node, b"node").unwrap();
            fs::set_permissions(&supervisor, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
        };
        install();
        let link = data.join("bin/node");
        std::os::unix::fs::symlink(&node, &link).unwrap();
        check_host_programs(data, &release, "p").unwrap();
        for (path, name) in [
            (&supervisor, "browser-vm-engine-supervisor"),
            (&module, "module"),
            (&node, "node"),
        ] {
            fs::write(path, b"changed").unwrap();
            let changed = check_host_programs(data, &release, "p").unwrap_err();
            assert!(changed.to_string().starts_with(name), "{changed}");
            fs::remove_file(path).unwrap();
            let missing = check_host_programs(data, &release, "p").unwrap_err();
            assert!(missing.to_string().starts_with(name), "{missing}");
            install();
        }
        let unpinned = check_host_programs(data, &manifest(None), "p").unwrap_err();
        assert_eq!(unpinned.to_string(), "node has no signed executable digest");

        // The others start node through its link, so that is held to it too.
        let other = data.join("other");
        fs::write(&other, b"node").unwrap();
        for target in [Some(&other), None] {
            fs::remove_file(&link).unwrap();
            if let Some(target) = target {
                std::os::unix::fs::symlink(target, &link).unwrap();
            }
            let moved = check_host_programs(data, &release, "p").unwrap_err();
            assert!(moved.to_string().starts_with("bin/node "), "{moved}");
            if target.is_none() {
                std::os::unix::fs::symlink(&node, &link).unwrap();
            }
        }

        // A program must be the release's own file, not a link to one.
        let kept = data.join("kept.mjs");
        fs::rename(&module, &kept).unwrap();
        std::os::unix::fs::symlink(&kept, &module).unwrap();
        let linked = check_host_programs(data, &release, "p").unwrap_err();
        assert!(linked.to_string().contains("through a link"), "{linked}");
        fs::remove_file(&module).unwrap();
        fs::rename(&kept, &module).unwrap();

        // A selection names only the release's own supervisor and launcher.
        let mut checked = check_host_programs(data, &release, "p").unwrap();
        assert_eq!(
            checked,
            [
                ("browser-vm-engine-supervisor", supervisor.clone()),
                ("module", module.clone()),
                ("node", node.clone())
            ]
        );
        let mut env = serde_json::json!({"ELASTOS_BROWSER_VM_DATA_DIR": data,
            "ELASTOS_BROWSER_VM_PLATFORM": "p"});
        for (name, component) in ENGINE_PROGRAM_SETTINGS {
            env[*name] = serde_json::json!(data.join("bin").join(component));
            checked.push((component, data.join("bin").join(component)));
        }
        let check = |program: &Path, args: serde_json::Value, env: serde_json::Value| {
            let selection = serde_json::json!({"adapters": [{"kind": "chromium_microvm",
                "supervisor": {"program": program, "args": args, "env": env}}]});
            require_checked_selection(data, "p", &selection, &checked).map_err(|e| e.to_string())
        };
        let none = serde_json::json!([]);
        check(&supervisor, none.clone(), env.clone()).unwrap();
        // The wrapper starts what lies beside the name it was called by.
        let alias = data.join("alias");
        std::os::unix::fs::symlink(&supervisor, &alias).unwrap();
        for program in [
            Path::new("/tmp/other"),
            Path::new("/owner/browser-vm-remote-vz-launcher"),
            &module,
            &alias,
        ] {
            let refused = check(program, none.clone(), env.clone()).unwrap_err();
            assert!(refused.contains(program.to_str().unwrap()), "{refused}");
        }
        let refused = check(
            &supervisor,
            serde_json::json!(["--import", "/tmp/other"]),
            env.clone(),
        );
        assert!(refused.unwrap_err().contains("takes no arguments"));

        // Left out or empty, a name would be looked up on the PATH.
        for name in ENGINE_REQUIRED_SETTINGS {
            let mut lacking = env.clone();
            lacking.as_object_mut().unwrap().remove(*name);
            let refused = check(&supervisor, none.clone(), lacking).unwrap_err();
            assert_eq!(refused, format!("Browser Engine setting {name} is missing"));
            let mut empty = env.clone();
            empty[*name] = "".into();
            let refused = check(&supervisor, none.clone(), empty).unwrap_err();
            assert!(refused.contains(name), "{refused}");
        }
        let bare = serde_json::json!({"adapters": [{"kind": "chromium_microvm"}]});
        assert!(require_checked_selection(data, "p", &bare, &checked).is_err());
    }

    /// The list that a package carries of its own files.
    fn list_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let files: Vec<_> = (files.iter())
            .map(|(path, bytes)| {
                let sha256 = format!("{:x}", sha2::Sha256::digest(bytes));
                serde_json::json!({"path": path, "sha256": sha256, "size": bytes.len()})
            })
            .collect();
        let schema = "elastos.content.object.manifest/v1";
        serde_json::to_vec(&serde_json::json!({
            "schema": schema, "kind": "capsule", "files": files
        }))
        .unwrap()
    }

    /// A tool as its package unpacks: its files, the package's own list of them
    /// and the two receipts that an install leaves. Returns the release's row.
    pub(crate) fn unpack_tool(
        data: &Path,
        name: &str,
        files: &[(&str, &[u8])],
    ) -> serde_json::Value {
        let digest = |bytes: &[u8]| format!("{:x}", sha2::Sha256::digest(bytes));
        let root = data.join("libexec").join(name);
        for (path, bytes) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
        }
        let list = list_of(files);
        fs::write(root.join("_elastos_object.json"), &list).unwrap();
        let archive = format!("sha256:{}", digest(name.as_bytes()));
        let row = serde_json::json!({
            "release_path": format!("{name}.tar.gz"), "install_path": format!("libexec/{name}"),
            "extract_path": name, "binary_path": files[0].0, "checksum": archive, "size": 7,
            "executable_checksum": format!("sha256:{}", digest(files[0].1)),
            "files_checksum": format!("sha256:{}", digest(&list))
        });
        fs::write(root.join(".elastos-cid"), "cid of the package\n").unwrap();
        super::super::write_artifact_sha256_receipt(&root, &archive).unwrap();
        let program = root.join(files[0].0);
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(data.join("bin")).unwrap();
        std::os::unix::fs::symlink(program, data.join("bin").join(name)).unwrap();
        row
    }

    const PYTHON: &[(&str, &[u8])] = &[
        ("bin/python3.12", b"python"),
        ("lib/libpython3.12.dylib", b"library"),
        ("lib/python3.12/os.py", b"module"),
    ];

    fn python_release(row: serde_json::Value) -> super::super::ComponentsManifest {
        serde_json::from_value(serde_json::json!({
            "schema": "elastos.components/v1", "capsules": {},
            "profiles": {"browser-host": {"components": ["python3"]}},
            "external": {"python3": {"platforms": {"darwin-arm64": row}}}
        }))
        .unwrap()
    }

    /// Python's own code lies in the files beside `bin/python3.12`. Any change
    /// there refuses Browser by the tool's name and the file's, and the next
    /// setup or opening of Browser fetches the tool again.
    #[test]
    fn every_file_beside_a_browser_tool_is_compared_and_a_change_is_repaired() {
        type Change = fn(&Path);
        let changes: &[(&str, &str, Change)] = &[
            ("changed, same size", "lib/libpython3.12.dylib", |root| {
                fs::write(root.join("lib/libpython3.12.dylib"), b"LIBRARY").unwrap()
            }),
            ("longer", "lib/python3.12/os.py", |root| {
                fs::write(root.join("lib/python3.12/os.py"), b"module and more").unwrap()
            }),
            ("gone", "lib/python3.12/os.py", |root| {
                fs::remove_file(root.join("lib/python3.12/os.py")).unwrap()
            }),
            ("added", "lib/python3.12/sitecustomize.py", |root| {
                fs::write(root.join("lib/python3.12/sitecustomize.py"), b"more").unwrap()
            }),
            ("added folder", "lib/python3.12/site", |root| {
                fs::create_dir(root.join("lib/python3.12/site")).unwrap()
            }),
            ("a receipt's name below", "lib/.elastos-cid", |root| {
                fs::write(root.join("lib/.elastos-cid"), b"more").unwrap()
            }),
            ("a link", "lib/python3.12/os.py", |root| {
                fs::rename(root.join("lib/python3.12/os.py"), root.join("../kept.py")).unwrap();
                std::os::unix::fs::symlink(
                    root.join("../kept.py"),
                    root.join("lib/python3.12/os.py"),
                )
                .unwrap()
            }),
            ("the list with it", "_elastos_object.json", |root| {
                fs::write(root.join("lib/python3.12/os.py"), b"MODULE").unwrap();
                let list = fs::read_to_string(root.join("_elastos_object.json")).unwrap();
                let digest = |bytes: &[u8]| format!("{:x}", sha2::Sha256::digest(bytes));
                let list = list.replace(&digest(b"module"), &digest(b"MODULE"));
                fs::write(root.join("_elastos_object.json"), list).unwrap()
            }),
            ("no list", "_elastos_object.json", |root| {
                fs::remove_file(root.join("_elastos_object.json")).unwrap()
            }),
        ];
        for (what, file, change) in changes {
            let temp = tempfile::tempdir().unwrap();
            let data = &temp.path().canonicalize().unwrap();
            let release = python_release(unpack_tool(data, "python3", PYTHON));
            let to_fetch = || pending_download_bytes(data, &release, "darwin-arm64", true);
            check_host_programs(data, &release, "darwin-arm64").unwrap();
            assert_eq!(to_fetch(), 0, "{what}");
            change(&data.join("libexec/python3"));
            let refused = check_host_programs(data, &release, "darwin-arm64")
                .expect_err(what)
                .to_string();
            assert!(
                refused.starts_with("python3 is missing or differs from its signed release digest"),
                "{what}: {refused}"
            );
            assert!(refused.contains(file), "{what}: {refused}");
            assert_eq!(to_fetch(), 7, "{what}");
        }
    }

    /// One opening reads a file once. It is read again when it is no longer the
    /// file that was read, also when its size and its time of writing are the same.
    #[test]
    fn one_opening_reads_a_file_again_only_when_it_is_another_one() {
        use super::super::browser_file_times_read as times_read;
        let temp = tempfile::tempdir().unwrap();
        let data = &temp.path().canonicalize().unwrap();
        let release = python_release(unpack_tool(data, "python3", PYTHON));
        let part = data.join("libexec/python3/lib/libpython3.12.dylib");
        let read = ToolsRead::default();
        let look = || super::check_host_programs(data, &release, "darwin-arm64", &read);
        let at_rest = || std::thread::sleep(std::time::Duration::from_millis(3100));
        // A file written just now can change again without another time.
        look().unwrap();
        look().unwrap();
        assert_eq!(times_read(&part), 2);
        at_rest();
        for _ in 0..4 {
            look().unwrap();
        }
        assert_eq!(times_read(&part), 3);
        // Another opening reads for itself.
        check_host_programs(data, &release, "darwin-arm64").unwrap();
        assert_eq!(times_read(&part), 4);

        let written = fs::metadata(&part).unwrap().modified().unwrap();
        let put_time_back = |path: &Path| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(written).unwrap();
        };
        fs::write(&part, b"LIBRARY").unwrap();
        put_time_back(&part);
        let refused = look().unwrap_err().to_string();
        assert!(
            refused.contains("lib/libpython3.12.dylib was changed"),
            "{refused}"
        );
        fs::write(&part, b"library").unwrap();
        at_rest();
        look().unwrap();
        // Another file under the same name.
        let other = data.join("other");
        fs::write(&other, b"LIBRARY").unwrap();
        put_time_back(&other);
        fs::rename(&other, &part).unwrap();
        let refused = look().unwrap_err().to_string();
        assert!(
            refused.contains("lib/libpython3.12.dylib was changed"),
            "{refused}"
        );
        fs::write(&part, b"library").unwrap();
        look().unwrap();
        // A file more, or one less, is seen without reading.
        let more = part.with_file_name("more");
        fs::write(&more, b"").unwrap();
        look().unwrap_err();
        fs::remove_file(more).unwrap();
        look().unwrap();
        fs::remove_file(&part).unwrap();
        look().unwrap_err();
    }

    /// Home reads the tools when it opens Browser's window. The first page in it
    /// goes on from there, and the next one reads for itself.
    #[tokio::test]
    async fn browser_s_window_and_its_first_page_are_one_opening() {
        use super::super::browser_file_times_read as times_read;
        let temp = tempfile::tempdir().unwrap();
        let data = &temp.path().canonicalize().unwrap();
        let release = python_release(unpack_tool(data, "python3", PYTHON));
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/browser-engine-adapter.json"),
            br#"{"adapters":[{"kind":"chromium_microvm"}]}"#,
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3100));
        ensure_host_components_for_window(data, &release, "darwin-arm64")
            .await
            .unwrap();
        for (home, times) in [
            (data.join("other"), 2),
            (data.clone(), 2),
            (data.clone(), 3),
        ] {
            let read = ToolsRead::of_opening(&home);
            super::check_host_programs(data, &release, "darwin-arm64", &read).unwrap();
            let part = data.join("libexec/python3/lib/libpython3.12.dylib");
            assert_eq!(times_read(&part), times);
        }
    }

    /// An unreadable tool is reported as Unread rather than Changed, while a
    /// symlink to an unreadable path or a FIFO at the tool path is reported as
    /// Changed without following the link or blocking on open.
    #[test]
    fn host_row_fault_reports_unread_and_refuses_symlinks_and_fifos() {
        let temp = tempfile::tempdir().unwrap();
        let data = &temp.path().canonicalize().unwrap();
        let python = unpack_tool(data, "python3", PYTHON);
        let turn_bytes = b"turnserver";
        let turn_path = data.join("bin/turnserver");
        fs::write(&turn_path, turn_bytes).unwrap();
        fs::set_permissions(&turn_path, fs::Permissions::from_mode(0o755)).unwrap();
        let turn_digest = format!("sha256:{:x}", sha2::Sha256::digest(turn_bytes));
        let release: super::super::ComponentsManifest = serde_json::from_value(serde_json::json!({
            "schema": "elastos.components/v1", "capsules": {},
            "profiles": {"browser-host": {"components": ["turnserver", "python3"]}},
            "external": {
                "turnserver": {"platforms": {"darwin-arm64": {
                    "release_path": "turnserver", "install_path": "bin/turnserver",
                    "checksum": turn_digest, "size": turn_bytes.len()
                }}},
                "python3": {"platforms": {"darwin-arm64": python}}
            }
        }))
        .unwrap();
        let rows = super::host_rows(&release, "darwin-arm64").unwrap().unwrap();
        let row = |name: &str| *rows.iter().find(|row| row.name == name).unwrap();
        assert_eq!(row("turnserver").fault(data, &ToolsRead::default()), None);
        assert_eq!(row("python3").fault(data, &ToolsRead::default()), None);

        // Unreadable regular file and unreadable unpacked dir report Unread.
        let python_dir = data.join("libexec/python3");
        fs::set_permissions(&turn_path, fs::Permissions::from_mode(0o000)).unwrap();
        let turn_unread = row("turnserver").fault(data, &ToolsRead::default());
        fs::set_permissions(&turn_path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(turn_unread, Some(Finding::Unread));

        fs::set_permissions(&python_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let python_unread = row("python3").fault(data, &ToolsRead::default());
        fs::set_permissions(&python_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(python_unread, Some(Finding::Unread));

        // Symlink to an unreadable file or directory reports Changed, not Unread.
        let secret_file = data.join("secret-file");
        fs::write(&secret_file, b"secret").unwrap();
        fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o000)).unwrap();
        fs::remove_file(&turn_path).unwrap();
        std::os::unix::fs::symlink(&secret_file, &turn_path).unwrap();
        let turn_link = row("turnserver").fault(data, &ToolsRead::default());
        fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(turn_link, Some(Finding::Changed));

        let secret_dir = data.join("secret-dir");
        fs::create_dir(&secret_dir).unwrap();
        fs::set_permissions(&secret_dir, fs::Permissions::from_mode(0o000)).unwrap();
        fs::remove_dir_all(&python_dir).unwrap();
        std::os::unix::fs::symlink(&secret_dir, &python_dir).unwrap();
        let python_link = row("python3").fault(data, &ToolsRead::default());
        fs::set_permissions(&secret_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(python_link, Some(Finding::Changed));

        // A FIFO at either path reports Changed without blocking on open().
        let mkfifo = |path: &Path| {
            let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
            // SAFETY: `c_path` is a NUL-terminated path in this test's temp directory.
            assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        };
        fs::remove_file(&turn_path).unwrap();
        mkfifo(&turn_path);
        fs::remove_file(&python_dir).unwrap();
        mkfifo(&python_dir);
        let (tx, rx) = std::sync::mpsc::channel();
        let data_owned = data.to_path_buf();
        let release_owned = release.clone();
        std::thread::spawn(move || {
            let rows = super::host_rows(&release_owned, "darwin-arm64")
                .unwrap()
                .unwrap();
            let turn = rows
                .iter()
                .find(|row| row.name == "turnserver")
                .unwrap()
                .fault(&data_owned, &ToolsRead::default());
            let py = rows
                .iter()
                .find(|row| row.name == "python3")
                .unwrap()
                .fault(&data_owned, &ToolsRead::default());
            let _ = tx.send((turn, py));
        });
        let (turn_fifo, py_fifo) = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("HostRow::fault blocked on a FIFO");
        assert_eq!(turn_fifo, Some(Finding::Changed));
        assert_eq!(py_fifo, Some(Finding::Changed));
    }

    /// The release signs the list. Without it nothing says what belongs there,
    /// and fetching the same package again would not help.
    #[test]
    fn a_browser_tool_without_a_signed_list_of_its_files_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let data = &temp.path().canonicalize().unwrap();
        let mut row = unpack_tool(data, "python3", PYTHON);
        row.as_object_mut().unwrap().remove("files_checksum");
        let release = python_release(row);
        let refused = check_host_programs(data, &release, "darwin-arm64").unwrap_err();
        assert_eq!(
            refused.to_string(),
            "python3 has no signed list of its files"
        );
        assert_eq!(
            pending_download_bytes(data, &release, "darwin-arm64", true),
            0
        );
    }

    /// A helper that lost its right to run is refused even when its bytes still
    /// match the signed digest.
    #[test]
    fn a_host_program_that_cannot_run_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let digest = |bytes: &[u8]| format!("sha256:{:x}", sha2::Sha256::digest(bytes));
        let list = list_of(&[("bin/node", b"node")]);
        let release: super::super::ComponentsManifest = serde_json::from_value(serde_json::json!({
            "schema": "elastos.components/v1", "capsules": {},
            "profiles": {"browser-host": {"components":
                ["browser-vm-engine-supervisor", "module", "node"]}},
            "external": {
                "browser-vm-engine-supervisor": {"platforms": {"p": {
                    "release_path": "supervisor", "checksum": digest(b"supervisor"),
                    "install_path": "bin/browser-vm-engine-supervisor", "size": 10}}},
                "module": {"platforms": {"p": {
                    "release_path": "module", "install_path": "bin/module.mjs",
                    "checksum": digest(b"module"), "size": 6}}},
                "node": {"platforms": {"p": {
                    "release_path": "node.tar.gz", "install_path": "libexec/node",
                    "extract_path": "node", "binary_path": "bin/node",
                    "checksum": digest(b"archive"), "size": 7,
                    "files_checksum": digest(&list),
                    "executable_checksum": digest(b"node")}}}
            }
        }))
        .unwrap();
        let supervisor = data.join("bin/browser-vm-engine-supervisor");
        let module = data.join("bin/module.mjs");
        let node = data.join("libexec/node/bin/node");
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::create_dir_all(node.parent().unwrap()).unwrap();
        fs::write(data.join("libexec/node/_elastos_object.json"), &list).unwrap();
        fs::write(&supervisor, b"supervisor").unwrap();
        fs::write(&module, b"module").unwrap();
        fs::write(&node, b"node").unwrap();
        fs::set_permissions(&supervisor, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&node, data.join("bin/node")).unwrap();
        check_host_programs(data, &release, "p").unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o644)).unwrap();
        let lost = check_host_programs(data, &release, "p").unwrap_err();
        assert_eq!(lost.to_string(), "node cannot run");
        fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&supervisor, fs::Permissions::from_mode(0o644)).unwrap();
        let lost = check_host_programs(data, &release, "p").unwrap_err();
        assert_eq!(lost.to_string(), "browser-vm-engine-supervisor cannot run");
    }

    /// The Engine's preflight runs this Home's Node. A Node that cannot run is
    /// refused; a Node on the PATH is not a substitute.
    #[test]
    fn artifact_preflight_refuses_when_home_node_cannot_run() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("bin")).unwrap();
        let home_node = data.join("bin/node");
        fs::write(&home_node, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&home_node, fs::Permissions::from_mode(0o644)).unwrap();
        let path_dir = data.join("path-node");
        fs::create_dir_all(&path_dir).unwrap();
        let marker = data.join("path-node-ran");
        let path_node = path_dir.join("node");
        fs::write(
            &path_node,
            format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&path_node, fs::Permissions::from_mode(0o755)).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let path = format!(
            "{}:{}",
            path_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        for script in [
            "scripts/browser-vm-artifact-preflight.sh",
            "scripts/browser-vm-engine-preflight.sh",
        ] {
            let output = std::process::Command::new("/bin/bash")
                .arg(repo.join(script))
                .env("PATH", &path)
                .env("ELASTOS_BROWSER_VM_DATA_DIR", data)
                .env("ELASTOS_BROWSER_VM_PLATFORM", "darwin-arm64")
                .test_output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success(),
                "{script} ran with a Node that cannot run: {stderr}"
            );
            assert!(
                stderr.contains("Browser needs its managed Node component"),
                "{script}: {stderr}"
            );
            assert!(
                !marker.exists(),
                "{script} ran the Node on the PATH instead of refusing"
            );
        }
    }

    #[test]
    fn an_engine_setting_names_a_checked_program_or_a_known_value() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("bin")).unwrap();
        let install = |name: &str| {
            let path = data.join("bin").join(name);
            fs::write(&path, name).unwrap();
            path
        };
        let other = install("other");
        let checked: Vec<_> = [
            "browser-vz-engine-supervisor",
            "turnserver",
            "python3",
            "debugfs",
        ]
        .map(|name| (name, install(name)))
        .into();
        let check = |name: &str, value: &Path| {
            require_checked_setting(data, "p", name, value.to_str().unwrap(), &checked)
        };
        for (name, component) in ENGINE_PROGRAM_SETTINGS {
            let own = data.join("bin").join(component);
            check(name, &own).unwrap();
            let link = data.join("bin/link");
            std::os::unix::fs::symlink(&own, &link).unwrap();
            check(name, &link).unwrap_err();
            fs::remove_file(&link).unwrap();
            check(name, Path::new(component)).unwrap_err();
            // Another program refuses, and so does a checked one in its place.
            let swapped = checked.iter().find(|row| row.0 != *component).unwrap();
            for wrong in [&other, &swapped.1, &data.join("missing")] {
                let refused = check(name, wrong).unwrap_err().to_string();
                assert!(refused.contains(name), "{refused}");
            }
        }
        check("ELASTOS_BROWSER_VM_DATA_DIR", data).unwrap();
        check("ELASTOS_BROWSER_VM_PLATFORM", Path::new("p")).unwrap();
        for name in ENGINE_VALUE_SETTINGS {
            check(name, Path::new("1")).unwrap();
        }
        for (name, value) in [
            ("ELASTOS_BROWSER_VM_DATA_DIR", "/tmp"),
            ("ELASTOS_BROWSER_VM_PLATFORM", "other"),
            ("ELASTOS_BROWSER_VM_CONTROL_SERVICE", "1"),
            ("ELASTOS_BROWSER_VM_VZ_SUPERVISOR", "1"),
            ("ELASTOS_BROWSER_VM_CROSVM_BIN", "1"),
            ("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", "1"),
            ("NODE_OPTIONS", "1"),
            ("PATH", "/tmp"),
        ] {
            let refused = check(name, Path::new(value)).unwrap_err().to_string();
            assert!(refused.contains(name), "{refused}");
        }
    }

    /// The person reads the command where they find Browser, before they open
    /// it, and setup ends the message.
    #[test]
    fn a_selection_outside_the_release_is_named_until_setup_ran() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        for directory in ["capsules/browser", "config", "bin"] {
            fs::create_dir_all(data.join(directory)).unwrap();
        }
        for name in [
            "browser-vm-engine-supervisor",
            "browser-vz-engine-supervisor",
            "debugfs",
            "python3",
            "turnserver",
        ] {
            fs::copy("/bin/sh", data.join("bin").join(name)).unwrap();
        }
        let system = data.join("system-debugfs");
        fs::copy("/bin/sh", &system).unwrap();
        let mut selection = serde_json::json!({"adapters": [{"kind": "chromium_microvm",
        "supervisor": {"program": data.join("bin/browser-vm-engine-supervisor"), "env": {
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER":
                data.join("bin/browser-vz-engine-supervisor"),
            "ELASTOS_DEBUGFS_BIN": &system,
        }}}]});
        let file = data.join("config/browser-engine-adapter.json");
        fs::write(&file, serde_json::to_vec(&selection).unwrap()).unwrap();
        // A source Home keeps whatever its owner selected.
        assert_eq!(host_setup_message(data, "darwin-arm64"), None);

        let mut source: crate::sources::TrustedSource =
            serde_json::from_value(serde_json::json!({"name": "installed"})).unwrap();
        source.install_path = "/installed/elastos".into();
        let config = crate::sources::TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".into(),
            default_source: source.name.clone(),
            sources: vec![source],
        };
        crate::sources::save_trusted_sources(data, &config).unwrap();
        let message = host_setup_message(data, "darwin-arm64").unwrap();
        assert!(message.contains("run: elastos setup."), "{message}");
        // Setup replaces the system's copy and adds the names it lacks.
        migrate_debugfs(data, &mut selection, &[system.to_str().unwrap()]).unwrap();
        assert!(host_setup_message(data, "darwin-arm64").is_some());
        name_release_programs(data, "darwin-arm64", &mut selection).unwrap();
        assert_eq!(host_setup_message(data, "darwin-arm64"), None);
        let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, selection);
    }

    /// The Engine keeps the selection it was started with. Once the file is
    /// gone or names no Engine, nothing says what to hold it to.
    #[tokio::test]
    async fn a_running_engine_is_refused_when_its_selection_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("config")).unwrap();
        let file = data.join("config/browser-engine-adapter.json");
        let gone = async || {
            let mut refused = Vec::new();
            for content in [None, Some(RETIRED_SELECTION), Some(b"{}".as_slice())] {
                match content {
                    Some(bytes) => fs::write(&file, bytes).unwrap(),
                    None => drop(fs::remove_file(&file)),
                }
                refused.push(
                    super::super::admit_browser_host_use(data, &ToolsRead::default())
                        .await
                        .is_err(),
                );
            }
            refused
        };
        assert_eq!(gone().await, [false; 3], "a source Home decides itself");
        let mut source: crate::sources::TrustedSource =
            serde_json::from_value(serde_json::json!({"name": "installed"})).unwrap();
        source.install_path = "/installed/elastos".into();
        let config = crate::sources::TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".into(),
            default_source: source.name.clone(),
            sources: vec![source],
        };
        crate::sources::save_trusted_sources(data, &config).unwrap();
        assert_eq!(gone().await, [true; 3]);
    }

    /// A setting the generator gains must be put in one of the lists, or a
    /// signed Home would refuse the selection its own setup wrote.
    #[test]
    fn the_engine_settings_cover_what_setup_writes() {
        // Read by the generator, or written for a remote launcher or the
        // retired crosvm launcher, which a signed Home does not start.
        let not_written = [
            "ELASTOS_BROWSER_REMOTE_VZ_",
            "ELASTOS_BROWSER_RUNTIME_",
            "ELASTOS_BROWSER_VZ_",
            "ELASTOS_BROWSER_VM_ROOTFS_COPY_MODE",
            "ELASTOS_BROWSER_VM_ROOTFS_POOL_",
        ];
        let known = |name: &str| {
            ["ELASTOS_BROWSER_VM_DATA_DIR", "ELASTOS_BROWSER_VM_PLATFORM"].contains(&name)
                || ENGINE_VALUE_SETTINGS.contains(&name)
                || ENGINE_PROGRAM_SETTINGS.iter().any(|row| row.0 == name)
        };
        let mut found = 0;
        for word in GENERATOR.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if word.starts_with("ELASTOS_")
                && !not_written.iter().any(|prefix| word.starts_with(prefix))
            {
                assert!(known(word), "{word} is in no list");
                found += 1;
            }
        }
        assert!(found > 30, "the generator was not read");
    }

    #[tokio::test]
    async fn browser_host_profile_is_on_demand_and_setup_uses_admitted_helpers() {
        use std::os::unix::fs::PermissionsExt;
        let mut manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let names = manifest.profiles["browser-host"].components.clone();
        for (profile, value) in &manifest.profiles {
            if profile != "browser-host" {
                // crosvm also belongs to the existing generic VM profiles.
                assert!(value
                    .components
                    .iter()
                    .all(|name| name == "crosvm" || !names.contains(name)));
            }
        }
        let platform = "darwin-arm64";
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        configure(data, platform, true).unwrap();
        assert!(!data.join("config/browser-engine-adapter.json").exists());
        // Each helper is a signed release artifact served over Carrier: a bundle
        // archive, or the program itself.
        let node = fixture_node();
        let mut artifacts = std::collections::HashMap::new();
        let mut turnserver_cid = String::new();
        for name in &names {
            let component = manifest.external.get_mut(name).unwrap();
            let Some(info) = component.platforms.get_mut(platform) else {
                continue;
            };
            let program = if name == "node" {
                // The fixture delegates execution to the test runner's Node;
                // the managed bundle and link still follow installed setup.
                format!(
                    "#!/bin/sh\nexec '{}' \"$@\"\n",
                    node.to_str().unwrap().replace('\'', "'\\''")
                )
                .into_bytes()
            } else {
                format!("{name} release fixture").into_bytes()
            };
            let pin = |bytes: &[u8]| {
                serde_json::json!(format!("sha256:{:x}", sha2::Sha256::digest(bytes)))
            };
            if info.binary_path.is_some() {
                info.extra
                    .insert("executable_checksum".into(), pin(&program));
            }
            let bytes = match (&info.extract_path, &info.binary_path) {
                (Some(root), Some(binary)) => {
                    let encoder =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                    let mut archive = tar::Builder::new(encoder);
                    let list = list_of(&[(binary, &program), ("lib/part", b"signed part")]);
                    info.extra.insert("files_checksum".into(), pin(&list));
                    for (path, bytes, mode) in [
                        (binary.as_str(), &program[..], 0o755),
                        ("lib/part", b"signed part", 0o644),
                        ("_elastos_object.json", &list, 0o644),
                    ] {
                        let mut header = tar::Header::new_gnu();
                        header.set_size(bytes.len() as u64);
                        header.set_mode(mode);
                        header.set_cksum();
                        archive
                            .append_data(&mut header, format!("{root}/{path}"), bytes)
                            .unwrap();
                    }
                    archive.into_inner().unwrap().finish().unwrap()
                }
                _ => program,
            };
            let digest = sha2::Sha256::digest(&bytes);
            let cid = cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap(),
            )
            .to_string();
            info.strategy = None;
            info.checksum = Some(format!("sha256:{digest:x}"));
            info.size = Some(bytes.len() as u64);
            info.cid = Some(cid.clone());
            if name == "turnserver" {
                turnserver_cid = cid.clone();
            }
            artifacts.insert(cid, bytes);
        }
        fs::create_dir_all(data.join("bin")).unwrap();
        for name in [
            "browser-engine-adapter",
            "exit-provider",
            "browser-local-exit",
            "crosvm",
        ] {
            if name == "crosvm" && manifest.external["crosvm"].platforms.contains_key(platform) {
                continue; // The admitted bundle owns this executable link.
            }
            let path = data.join("bin").join(name);
            fs::write(&path, b"fixture").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let source: crate::sources::TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "publisher_dids": [elastos_identity::derive_did(&[217; 32]).1],
            "connect_ticket": "",
            "publisher_node_id": ""
        }))
        .unwrap();
        let (_, server, serving) =
            crate::setup::tests::carrier_cid_source(data, &source, artifacts.clone()).await;
        let runtime = super::super::FirstPartyCarrierContext::Runtime;
        let setup = super::super::FirstPartyCarrierContext::Setup;
        // An open before setup installs the helpers; the first Engine selection
        // stays with setup.
        let error = ensure_host_components(data, &manifest, platform, runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Close Home, run elastos setup"),
            "{platform}: {error:#}"
        );
        assert!(!data.join("config/browser-engine-adapter.json").exists());
        // The source-only transport fixture installs helpers, but configuration
        // waits for a signed release. Generator behavior has its own explicit pin.
        let error = ensure_host_components(data, &manifest, platform, setup)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("No trusted source configured"),
            "{error:#}"
        );
        generate(data, platform, true, &node, Path::new("/host/turnserver")).unwrap();
        assert!(data.join("config/browser-engine-adapter.json").is_file());
        assert!(data.join("config/exit-provider.json").is_file());
        assert!(data.join("bin/node").is_symlink());
        assert!(data.join("bin/turnserver").is_symlink());
        assert_eq!(
            fs::read(data.join("bin/turnserver")).unwrap(),
            b"turnserver release fixture"
        );
        // Setup reinstalls a missing helper, and the next open uses it as is.
        let turnserver = manifest.external["turnserver"].platforms[platform]
            .install_path
            .as_deref()
            .unwrap();
        fs::remove_dir_all(data.join(turnserver)).unwrap();
        ensure_host_components(data, &manifest, platform, setup)
            .await
            .unwrap();
        // A repeated open repairs a missing managed executable link.
        fs::remove_file(data.join("bin/turnserver")).unwrap();
        ensure_host_components(data, &manifest, platform, runtime)
            .await
            .unwrap();
        assert!(data.join("bin/turnserver").is_symlink());
        // A changed file beside the program is put back by the next open, and by
        // the next setup.
        let part = data.join(turnserver).join("lib/part");
        for context in [runtime, setup] {
            fs::write(&part, b"other parts").unwrap();
            check_host_programs(data, &manifest, platform).unwrap_err();
            ensure_host_components(data, &manifest, platform, context)
                .await
                .unwrap();
            assert_eq!(fs::read(&part).unwrap(), b"signed part");
            check_host_programs(data, &manifest, platform).unwrap();
        }
        server.close().await;
        // Without the release source the person reads which part it is.
        fs::write(&part, b"other parts").unwrap();
        let error = ensure_host_components(data, &manifest, platform, runtime)
            .await
            .unwrap_err();
        let refused = error.downcast_ref::<BrowserToolRefused>().unwrap();
        assert_eq!(
            refused.for_person(),
            "A part of Browser was changed or is damaged: turnserver. Home could not fetch it again. Check that this computer is online and has free space, then open Browser again."
        );
        // The files are the signed ones and only the note of the package differs,
        // as after an update that did not finish. Nothing shows a damage.
        fs::write(&part, b"signed part").unwrap();
        let receipt = data.join(turnserver).join(".elastos-artifact-sha256");
        fs::write(&receipt, "another package").unwrap();
        let error = ensure_host_components(data, &manifest, platform, runtime)
            .await
            .unwrap_err();
        let refused = error.downcast_ref::<BrowserToolRefused>().unwrap();
        assert_eq!(
            refused.for_person(),
            "A part of Browser is not ready: turnserver. Home could not fetch it again. Check that this computer is online and has free space, then open Browser again."
        );
        // Each install fetched its helpers once; no later open or setup fetched
        // an installed helper again.
        let mut requested = serving.await.unwrap();
        let mut expected = artifacts
            .into_keys()
            .chain([
                turnserver_cid.clone(),
                turnserver_cid.clone(),
                turnserver_cid,
            ])
            .collect::<Vec<_>>();
        requested.sort();
        expected.sort();
        assert_eq!(requested, expected);
    }

    #[tokio::test]
    async fn browser_host_admission_refuses_unprepared_or_url_only_helpers() {
        let temp = tempfile::tempdir().unwrap();
        let mut manifest: super::super::ComponentsManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"browser-host":{"components":["helper"]}},
            "external":{"helper":{"install_path":"bin/helper","platforms":{"darwin-arm64":{
                "url":"https://upstream.invalid/helper", "checksum":format!("sha256:{}", "a".repeat(64)),
                "strategy":"source-build"}}}}
        })).unwrap();
        let error = ensure_host_components(
            temp.path(),
            &manifest,
            "darwin-arm64",
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("prepared release artifact"));
        manifest
            .external
            .get_mut("helper")
            .unwrap()
            .platforms
            .get_mut("darwin-arm64")
            .unwrap()
            .strategy = None;
        let error = ensure_host_components(
            temp.path(),
            &manifest,
            "darwin-arm64",
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("signed release"));
        assert!(!temp.path().join("bin").exists());
    }

    /// A release names a whole support folder or the model catalogue as a
    /// Browser host helper's install path. The host rows, open/setup and
    /// retirement refuse it by the helper's name before any write: the data
    /// folder and its config files are unchanged.
    #[tokio::test]
    async fn browser_host_refuses_a_support_folder_or_the_catalogue() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        for (path, bytes) in [
            ("model-catalog.json", "catalog"),
            ("capsules/browser/capsule.json", "{}"),
            ("bin/kept", "kept"),
            (
                "config/browser-engine-adapter.json",
                r#"{"adapters":[{"kind":"chromium_microvm"}]}"#,
            ),
        ] {
            fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            fs::write(data.join(path), bytes).unwrap();
        }
        for install_path in ["model-catalog.json", "capsules", "bin"] {
            let manifest: super::super::ComponentsManifest =
                serde_json::from_value(serde_json::json!({
                    "schema": "elastos.components/v1", "capsules": {},
                    "profiles": {"browser-host": {"components": ["helper"]}},
                    "external": {"helper": {"install_path": install_path, "platforms": {
                        "darwin-arm64": {"checksum": format!("sha256:{}", "a".repeat(64)),
                            "release_path": "helper-darwin-arm64", "install_path": install_path}
                    }}}
                }))
                .unwrap();
            let refused = format!("helper install path {install_path} is refused");
            let before = crate::setup::tests::tree_snapshot(data);
            let Err(error) = host_rows(&manifest, "darwin-arm64") else {
                panic!("host_rows admitted {install_path}");
            };
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = ensure_host_components(
                data,
                &manifest,
                "darwin-arm64",
                super::super::FirstPartyCarrierContext::Setup,
            )
            .await
            .expect_err("Browser setup took a whole support folder or the catalogue");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = retire_host(data, &manifest)
                .expect_err("retirement took a whole support folder or the catalogue");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            prepare_home(data, &manifest, "linux-amd64", true).await;
            assert_eq!(
                crate::setup::tests::tree_snapshot(data),
                before,
                "{install_path}"
            );
        }
    }

    /// A release names a store the Runtime owns under `capsules/` or `bin/`:
    /// a helper installed at the bundle store, the install-CID ledger or the
    /// archive cache, or a helper named after the install lock or the update
    /// journal (retirement unlinks `bin/<name>`). Retirement, read from the
    /// release bytes as the Home reads them, refuses by name, and the host
    /// rows and open/setup refuse the install path: nothing is written or
    /// deleted.
    #[tokio::test]
    async fn browser_host_refuses_a_name_the_runtime_owns() {
        let temp = tempfile::tempdir().unwrap();
        // Retirement keeps a path under a linked folder, so the data folder is
        // the canonical one: a removal would happen.
        let data = &temp.path().canonicalize().unwrap();
        for (path, bytes) in [
            ("capsules/browser/capsule.json", "{}"),
            ("capsules/by-cid/bundle.sig.json", "signed"),
            ("capsules/install-cids.json", "{}"),
            ("capsules/.archives/release", "archive"),
            ("bin/.elastos.install.lock", ""),
            ("bin/.elastos.update-journal.json", "{}"),
        ] {
            fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            fs::write(data.join(path), bytes).unwrap();
        }
        let release = |name: &str, install_path: &str| {
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1", "capsules": {},
                "profiles": {"browser-host": {"components": [name]}},
                "external": {name: {"install_path": install_path, "platforms": {
                    "linux-amd64": {"checksum": format!("sha256:{}", "a".repeat(64)),
                        "release_path": "helper-linux-amd64", "install_path": install_path,
                        "binary_path": "h"}
                }}}
            }))
            .unwrap()
        };
        let retire = |bytes: &[u8]| {
            serde_json::from_slice::<super::super::ComponentsManifest>(bytes)
                .map_err(anyhow::Error::from)
                .and_then(|manifest| retire_host(data, &manifest))
        };
        let before = crate::setup::tests::tree_snapshot(data);
        for name in [".elastos.install.lock", ".elastos.update-journal.json"] {
            let error = retire(&release(name, "libexec/h/1"))
                .expect_err("retirement unlinked a file the Runtime owns");
            let refused = format!("release name {name:?} is refused");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(crate::setup::tests::tree_snapshot(data), before, "{name}");
        }
        for install_path in [
            "capsules/by-cid",
            "capsules/install-cids.json",
            "capsules/.archives",
        ] {
            let bytes = release("helper", install_path);
            let refused = format!("helper install path {install_path} is refused");
            let error = retire(&bytes).expect_err("retirement removed a Runtime store");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let manifest: super::super::ComponentsManifest =
                serde_json::from_slice(&bytes).unwrap();
            let Err(error) = host_rows(&manifest, "linux-amd64") else {
                panic!("host_rows admitted {install_path}");
            };
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = ensure_host_components(
                data,
                &manifest,
                "linux-amd64",
                super::super::FirstPartyCarrierContext::Setup,
            )
            .await
            .expect_err("Browser setup took a Runtime store");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(
                crate::setup::tests::tree_snapshot(data),
                before,
                "{install_path}"
            );
        }
    }

    /// The Runtime binary lives at `bin/elastos` on a source or live Home. A
    /// release names a Browser host helper `elastos` (retirement unlinks
    /// `bin/<name>`), or installs one at `bin/elastos` in any case.
    /// Retirement refuses by name, the host rows and open/setup refuse the
    /// install path, and the Runtime binary is neither replaced nor unlinked.
    #[tokio::test]
    async fn browser_host_never_touches_the_runtime_binary() {
        let temp = tempfile::tempdir().unwrap();
        let data = &temp.path().canonicalize().unwrap();
        for (path, bytes) in [
            ("capsules/browser/capsule.json", "{}"),
            ("bin/elastos", "runtime"),
        ] {
            fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            fs::write(data.join(path), bytes).unwrap();
        }
        let release = |name: &str, install_path: &str| {
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1", "capsules": {},
                "profiles": {"browser-host": {"components": [name]}},
                "external": {name: {"install_path": install_path, "platforms": {
                    "linux-amd64": {"checksum": format!("sha256:{}", "a".repeat(64)),
                        "release_path": "helper-linux-amd64", "install_path": install_path,
                        "binary_path": "h"}
                }}}
            }))
            .unwrap()
        };
        let retire = |bytes: &[u8]| {
            serde_json::from_slice::<super::super::ComponentsManifest>(bytes)
                .map_err(anyhow::Error::from)
                .and_then(|manifest| retire_host(data, &manifest))
        };
        let before = crate::setup::tests::tree_snapshot(data);
        let error = retire(&release("elastos", "libexec/h/1"))
            .expect_err("retirement unlinked the Runtime binary");
        assert!(
            format!("{error:#}").contains(r#"release name "elastos" is refused"#),
            "{error:#}"
        );
        assert_eq!(crate::setup::tests::tree_snapshot(data), before);
        for install_path in ["bin/elastos", "bin/Elastos"] {
            let bytes = release("helper", install_path);
            let refused = format!("helper install path {install_path} is refused");
            let error = retire(&bytes).expect_err("retirement removed the Runtime binary");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let manifest: super::super::ComponentsManifest =
                serde_json::from_slice(&bytes).unwrap();
            let Err(error) = host_rows(&manifest, "linux-amd64") else {
                panic!("host_rows admitted {install_path}");
            };
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            let error = ensure_host_components(
                data,
                &manifest,
                "linux-amd64",
                super::super::FirstPartyCarrierContext::Setup,
            )
            .await
            .expect_err("Browser setup replaced the Runtime binary");
            assert!(format!("{error:#}").contains(&refused), "{error:#}");
            assert_eq!(
                crate::setup::tests::tree_snapshot(data),
                before,
                "{install_path}"
            );
        }
    }

    #[tokio::test]
    async fn enabled_linux_home_refreshes_changed_helpers_on_setup() {
        check_enabled_linux_helper_refresh(super::super::FirstPartyCarrierContext::Setup).await;
    }

    #[tokio::test]
    async fn enabled_linux_home_refreshes_changed_helpers_on_open() {
        check_enabled_linux_helper_refresh(super::super::FirstPartyCarrierContext::Runtime).await;
    }

    async fn check_enabled_linux_helper_refresh(context: super::super::FirstPartyCarrierContext) {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/browser-engine-adapter.json"),
            serde_json::to_vec(
                &serde_json::json!({"adapters":[{"kind":"chromium_microvm","supervisor":{
                    "program":data.join("bin/browser-vz-engine-supervisor")
                }}]}),
            )
            .unwrap(),
        )
        .unwrap();
        let mut manifest: super::super::ComponentsManifest = serde_json::from_value(
            serde_json::json!({"schema":"elastos.components/v1", "capsules":{},
                "profiles":{"browser-host":{"components":[
                    "browser-vz-engine-supervisor", "browser-vm-linux-network"
                ]}}, "external":{}}),
        )
        .unwrap();
        let mut artifacts = std::collections::HashMap::new();
        let helpers = [
            (
                "browser-vz-engine-supervisor",
                "bin/browser-vz-engine-supervisor",
            ),
            (
                "browser-vm-linux-network",
                "scripts/browser-vm-linux-network.py",
            ),
        ];
        for (name, relative) in helpers {
            let bytes = format!("{name} current release").into_bytes();
            let digest = sha2::Sha256::digest(&bytes);
            let cid = cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap(),
            )
            .to_string();
            manifest.external.insert(
                name.into(),
                serde_json::from_value(serde_json::json!({
                    "install_path":relative, "platforms":{"*":{
                        "release_path":name, "checksum":format!("sha256:{digest:x}"),
                        "size":bytes.len(), "cid":cid
                    }}
                }))
                .unwrap(),
            );
            // Same-size stale bytes exercise checksum validation.
            let old_bytes = vec![b'x'; bytes.len()];
            artifacts.insert(cid, bytes);
            let path = data.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, old_bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        for (name, relative) in helpers {
            let info = &manifest.external[name].platforms["*"];
            assert!(super::super::verify_checksum(
                name,
                &fs::read(data.join(relative)).unwrap(),
                info
            )
            .unwrap_err()
            .to_string()
            .contains("Checksum mismatch"));
        }
        let source = serde_json::from_value(serde_json::json!({
            "name":"fixture", "publisher_dids":[elastos_identity::derive_did(&[217;32]).1],
            "connect_ticket":"", "publisher_node_id":""
        }))
        .unwrap();
        let (_, server, serving) =
            crate::setup::tests::carrier_cid_source(&data, &source, artifacts).await;
        let pending = pending_download_bytes(&data, &manifest, "linux-arm64", true);
        if matches!(context, super::super::FirstPartyCarrierContext::Setup) {
            prepare_home(&data, &manifest, "linux-arm64", true).await;
        } else {
            ensure_host_components(&data, &manifest, "linux-arm64", context)
                .await
                .unwrap();
        }
        for (name, relative) in helpers {
            assert_eq!(
                fs::read(data.join(relative)).unwrap(),
                format!("{name} current release").as_bytes(),
                "{name}"
            );
            super::super::verify_installed_component_binary(&data, name, &data.join(relative))
                .unwrap();
        }
        assert!(pending > 0);
        assert_eq!(
            pending_download_bytes(&data, &manifest, "linux-arm64", true),
            0
        );
        server.close().await;
        assert_eq!(serving.await.unwrap().len(), 2);
    }

    #[test]
    fn installed_browser_network_helper_requires_its_exact_path_and_manifest_checksum() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let name = "browser-vm-linux-network";
        let helper = data.join("scripts/browser-vm-linux-network.py");
        let bytes = b"signed network fixture";
        fs::create_dir_all(helper.parent().unwrap()).unwrap();
        fs::write(&helper, bytes).unwrap();
        let manifest: super::super::ComponentsManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.components/v1", "profiles":{}, "capsules":{},
            "external":{name:{"install_path":"scripts/browser-vm-linux-network.py",
                "platforms":{"*":{"checksum":format!("sha256:{:x}", sha2::Sha256::digest(bytes))}}}}
        })).unwrap();
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        super::super::verify_installed_component_binary(data, name, &helper).unwrap();
        let other = data.join("scripts/other.py");
        fs::write(&other, bytes).unwrap();
        assert!(super::super::verify_installed_component_binary(data, name, &other).is_err());
        fs::write(&helper, b"changed network bytes").unwrap();
        assert!(
            super::super::verify_installed_component_binary(data, name, &helper)
                .unwrap_err()
                .to_string()
                .contains("failed checksum verification")
        );
    }

    #[tokio::test]
    async fn linux_setup_leaves_browser_helpers_and_image_for_explicit_setup() {
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        prepare_home(data, &manifest, "linux-arm64", true).await;
        for path in ["scripts", "bin", "browser-vm", "config"] {
            assert!(!data.join(path).exists(), "Linux setup prepared {path}");
        }
        assert_eq!(
            pending_download_bytes(data, &manifest, "linux-arm64", true),
            0
        );
    }

    #[tokio::test]
    async fn linux_browser_open_explains_setup_before_admitting_helpers() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        assert_eq!(
            linux_host_setup_message_with_kvm(data, "linux-arm64", true),
            Some(super::super::browser_linux::SETUP_MESSAGE)
        );
        assert_eq!(
            linux_host_setup_message_with_kvm(data, "linux-arm64", false),
            Some(super::super::browser_linux::KVM_MESSAGE)
        );
        assert_eq!(linux_host_setup_message(data, "darwin-arm64"), None);
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        ensure_host_components(
            data,
            &manifest,
            "linux-arm64",
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .await
        .unwrap();
        assert!(!data.join("bin").exists());
        assert!(!data.join("browser-vm").exists());
        fs::write(data.join("config/browser-engine-adapter.json"),
            br#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"/remote/bin/browser-vm-remote-vz-launcher"}}]}"#).unwrap();
        assert_eq!(linux_host_setup_message(data, "linux-arm64"), None);
    }

    #[tokio::test]
    async fn linux_setup_installs_no_browser_host_helpers_or_image() {
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        assert!(manifest.profiles["browser-host"]
            .components
            .iter()
            .any(|name| name == "browser-vm-linux-network"));
        let platform = "linux-amd64";
        assert!(!browser_available(platform));
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        prepare_home(data, &manifest, platform, true).await;
        assert!(!local_vm_selected(data, platform).unwrap());
        // An unsupported host keeps its existing retirement behavior.
        assert!(!data.join("scripts/browser-vm-linux-network.py").exists());
        assert!(!data.join("scripts").exists());
        assert!(!data.join("bin").exists());
        assert!(!data.join("browser-vm").exists());
        let config: Value = serde_json::from_slice(
            &fs::read(data.join("config/browser-engine-adapter.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(config["adapters"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn linux_setup_removes_browser_host_files_an_earlier_release_installed() {
        use std::os::unix::fs::symlink;
        let mut manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        // A component another profile also lists keeps its files.
        manifest.profiles.insert(
            "other".into(),
            super::super::Profile {
                extra: Default::default(),
                description: None,
                components: vec!["browser-vm-artifact-preflight".into()],
            },
        );
        let temp = tempfile::tempdir().unwrap();
        let canonical = temp.path().canonicalize().unwrap();
        let data = canonical.as_path();
        let crosvm = "libexec/browser/crosvm/0.1.0-2ac141082d17/linux-arm64";
        // This Home supplies the manifest of the earlier installed release.
        // Keep its exact path independent of the current producer version.
        manifest
            .external
            .get_mut("crosvm")
            .unwrap()
            .platforms
            .get_mut("linux-arm64")
            .unwrap()
            .install_path = Some(crosvm.into());
        let removed = [
            "scripts/browser-vm-linux-network.py",
            "bin/browser-vm-control-service",
            "bin/browser-vm-control-service.mjs",
            "bin/browser-vm-local-crosvm-launcher",
            "bin/browser-vm-local-crosvm-launcher.mjs",
            "bin/browser-vm-prepare-rootfs-pool",
            "scripts/browser-vm-prepare-rootfs-pool.mjs",
            "browser-vm/image-set/rootfs.ext4",
            "libexec/browser/crosvm/0.1.0-2ac141082d17/linux-arm64/bin/crosvm",
        ];
        let kept = [
            "Users/owner/BrowserProfiles/default/profile.ext4",
            "bin/browser-engine-adapter",
            "bin/elastos-unrelated",
            "scripts/unrelated.sh",
            "capsules/browser/capsule.json",
            "scripts/browser-vm-artifact-preflight.sh",
            // Only exact component paths go; a matching name alone does not.
            "scripts/browser-vm-retired-by-an-earlier-release.mjs",
        ];
        for name in removed.iter().chain(&kept) {
            let path = data.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name.as_bytes()).unwrap();
        }
        symlink(
            data.join(crosvm).join("bin/crosvm"),
            data.join("bin/crosvm"),
        )
        .unwrap();
        fs::create_dir_all(data.join("config")).unwrap();
        let selection = data.join("config/browser-engine-adapter.json");
        fs::write(
            &selection,
            r#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"/vm/local"}}]}"#,
        )
        .unwrap();
        prepare_home(data, &manifest, "linux-amd64", true).await;
        for name in removed {
            assert!(!data.join(name).exists(), "{name}");
        }
        assert!(data.join("bin/crosvm").symlink_metadata().is_err());
        assert!(!data.join(crosvm).exists());
        assert!(!data.join("browser-vm/image-set").exists());
        for name in kept {
            assert_eq!(
                fs::read(data.join(name)).unwrap(),
                name.as_bytes(),
                "{name}"
            );
        }
        let config: Value = serde_json::from_slice(&fs::read(&selection).unwrap()).unwrap();
        assert_eq!(config["adapters"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn linux_setup_never_removes_through_a_linked_folder() {
        use std::os::unix::fs::symlink;
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (data, outside) = (base.join("elastos"), base.join("outside"));
        let kept = [
            data.join("Users/owner/image-set/profile.ext4"),
            outside.join("browser-vm-control-service"),
            outside.join("crosvm"),
        ];
        for path in &kept {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"owner data").unwrap();
        }
        symlink(data.join("Users/owner"), data.join("browser-vm")).unwrap();
        symlink(&outside, data.join("bin")).unwrap();
        fs::create_dir_all(data.join("scripts")).unwrap();
        fs::write(data.join("scripts/browser-vm-linux-network.py"), b"helper").unwrap();
        prepare_home(&data, &manifest, "linux-amd64", true).await;
        for path in &kept {
            assert_eq!(fs::read(path).unwrap(), b"owner data", "{}", path.display());
        }
        assert!(data.join("bin").symlink_metadata().unwrap().is_symlink());
        assert!(data
            .join("browser-vm")
            .symlink_metadata()
            .unwrap()
            .is_symlink());
        // Paths under real folders are still removed.
        assert!(!data.join("scripts/browser-vm-linux-network.py").exists());
    }

    #[test]
    fn removal_never_goes_through_a_linked_data_directory() {
        use std::os::unix::fs::symlink;
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (real, linked) = (base.join("real"), base.join("elastos"));
        let image = real.join(super::super::browser_vm_image::INSTALL_PATH);
        fs::create_dir_all(&image).unwrap();
        fs::write(image.join("rootfs.ext4"), b"owner data").unwrap();
        symlink(&real, &linked).unwrap();
        retire_host(&linked, &manifest).unwrap();
        assert_eq!(fs::read(image.join("rootfs.ext4")).unwrap(), b"owner data");
        retire_host(&real, &manifest).unwrap();
        assert!(!image.exists());
    }

    #[test]
    fn retirement_keeps_launchers_under_a_linked_data_ancestor() {
        use std::os::unix::fs::symlink;
        let manifest: super::super::ComponentsManifest =
            serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let real = base.join("real");
        let data = real.join("elastos");
        let names = [
            "bin/browser-vm-local-crosvm-launcher",
            "bin/browser-vm-local-crosvm-launcher.mjs",
            "bin/browser-vm-prepare-rootfs-pool",
            "scripts/browser-vm-prepare-rootfs-pool.mjs",
        ];
        for name in names {
            let path = data.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"kept helper").unwrap();
        }
        symlink(&real, base.join("linked")).unwrap();
        retire_host(&base.join("linked/elastos"), &manifest).unwrap();
        for name in names {
            assert_eq!(fs::read(data.join(name)).unwrap(), b"kept helper");
        }
    }

    #[test]
    fn inline_engine_selection_is_json_and_overrides_the_owner_file() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let local =
            r#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"/vm/local"}}]}"#;
        fs::create_dir_all(data.join("config")).unwrap();
        let file = data.join("config/browser-engine-adapter.json");
        fs::write(&file, local).unwrap();
        assert!(local_vm_selected_with_override(data, "darwin-arm64", None).unwrap());
        for (platform, selected) in [("linux-arm64", true), ("linux-amd64", false)] {
            assert_eq!(
                local_vm_selected_with_override(data, platform, None).unwrap(),
                selected
            );
            assert_eq!(
                local_vm_selected_with_override(data, platform, Some(local)).unwrap(),
                selected
            );
        }
        for inline in [
            r#"{"adapters":[]}"#,
            r#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"/vm/browser-vm-remote-vz-launcher"}}]}"#,
        ] {
            assert!(!local_vm_selected_with_override(data, "darwin-arm64", Some(inline)).unwrap());
        }
        assert!(local_vm_selected_with_override(data, "darwin-arm64", Some(local)).unwrap());
        assert!(local_vm_selected_with_override(data, "darwin-arm64", Some("invalid")).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), local);
    }

    #[test]
    fn normal_browser_setup_reuses_generator_for_each_host() {
        let node = fixture_node();
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            fs::create_dir_all(data.join("bin")).unwrap();
            fs::copy("/bin/sh", data.join("bin/debugfs")).unwrap();
            generate(data, platform, true, &node, Path::new("/host/turnserver")).unwrap();
            let read = |name| -> Value {
                serde_json::from_slice(&fs::read(data.join("config").join(name)).unwrap()).unwrap()
            };
            let adapter = read("browser-engine-adapter.json");
            let env = &adapter["adapters"][0]["supervisor"]["env"];
            assert_eq!(adapter["adapters"][0]["network_mode"], "runtime_net_only");
            assert_eq!(
                adapter["adapters"][0]["display_modes"][0],
                "webrtc_remote_display"
            );
            assert_eq!(
                env["ELASTOS_BROWSER_VM_KERNEL"],
                data.join("browser-vm/image-set/vmlinux").to_str().unwrap()
            );
            assert_eq!(
                env["ELASTOS_BROWSER_VM_ROOTFS"],
                data.join("browser-vm/image-set/rootfs.ext4")
                    .to_str()
                    .unwrap()
            );
            assert!(env.get("ELASTOS_BROWSER_VM_PROFILE_ROOT").is_none());
            assert_eq!(
                env["ELASTOS_BROWSER_VM_PYTHON"],
                data.join("bin/python3").to_str().unwrap()
            );
            assert_eq!(
                env["ELASTOS_DEBUGFS_BIN"],
                data.join("bin/debugfs").to_str().unwrap()
            );
            let exit = read("exit-provider.json");
            assert_eq!(
                exit["backends"][0]["relay_ipc"]["path"],
                read("browser-local-exit.json")["relay_ipc_path"]
            );
            if platform == "darwin-arm64" {
                assert_eq!(read("browser-vz-vsock-transport.json")["enabled"], true);
                assert_eq!(env["ELASTOS_BROWSER_VM_TURN_PROGRAM"], "/host/turnserver");
            }
        }
    }

    #[test]
    fn fresh_linux_setup_uses_private_bound_session_transport() {
        let platform = "linux-arm64";
        let node = fixture_node();
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        generate(data, platform, true, &node, Path::new("/host/turnserver")).unwrap();
        let read = |name: &str| -> Value {
            serde_json::from_slice(&fs::read(data.join("config").join(name)).unwrap()).unwrap()
        };
        let adapter = read("browser-engine-adapter.json");
        let env = &adapter["adapters"][0]["supervisor"]["env"];
        assert_eq!(
            env["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"],
            data.join("bin/browser-vz-engine-supervisor")
                .to_str()
                .unwrap()
        );
        assert_eq!(env["ELASTOS_BROWSER_VM_TURN_PROGRAM"], "/host/turnserver");
        assert!(env
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.starts_with("ELASTOS_BROWSER_VM_ICE_")));
        assert!(env.get("ELASTOS_BROWSER_VM_ROOTFS_COPY_MODE").is_none());
        // A launch boots an overlay of the seed: no rootfs pool (#90).
        assert!(env.get("ELASTOS_BROWSER_VM_ROOTFS_POOL_DIR").is_none());
        let transport = read("browser-vz-vsock-transport.json");
        assert_eq!(transport["enabled"], true);
        assert_eq!(transport["turn_advertised_host"], "127.0.0.1");
        let issued = fs::read(data.join("config/browser-vz-vsock-transport.json")).unwrap();
        generate(data, platform, true, &node, Path::new("/host/turnserver")).unwrap();
        assert_eq!(
            fs::read(data.join("config/browser-vz-vsock-transport.json")).unwrap(),
            issued
        );
        // Runtime issues credentials for each launch authority. The setup
        // configuration owns port policy, rather than a reusable secret.
        assert!(transport.get("auth_secret").is_none());
        assert!(transport.get("credential").is_none());
    }

    #[test]
    fn normal_browser_setup_initializes_only_after_host_helpers_arrive() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        configure(data, "darwin-arm64", true).unwrap();
        assert!(!data.join("config/browser-engine-adapter.json").exists());
        let node = fixture_node();
        for name in [
            "bin/browser-engine-adapter",
            "bin/exit-provider",
            "bin/browser-local-exit",
            "bin/browser-vm-engine-supervisor",
            "bin/browser-vm-control-service",
            "bin/browser-vm-engine-supervisor.mjs",
            "bin/browser-vm-control-service.mjs",
            "bin/browser-vz-engine-supervisor",
            "scripts/browser-vm-artifact-preflight.sh",
            "scripts/browser-selkies-control-service.mjs",
            "bin/turnserver",
            "bin/debugfs",
        ] {
            let file = data.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, b"isolated helper presence fixture").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        install_signed_node(data, &node);
        configure_refuses_changed_node(data, "darwin-arm64");
        assert!(!data.join("config/browser-engine-adapter.json").exists());
        configure(data, "darwin-arm64", true).unwrap();
        let selection = data.join("config/browser-engine-adapter.json");
        let generated = fs::read(&selection).unwrap();
        let adapter: Value = serde_json::from_slice(&generated).unwrap();
        assert_eq!(adapter["adapters"][0]["kind"], "chromium_microvm");
        assert!(data
            .join("config/browser-vz-vsock-transport.json")
            .is_file());
        // A later setup also replaces this release's exact retired selection.
        fs::write(&selection, RETIRED_SELECTION).unwrap();
        configure(data, "darwin-arm64", true).unwrap();
        assert_eq!(fs::read(selection).unwrap(), generated);
    }

    #[test]
    fn normal_browser_setup_preserves_selection_and_waits_for_helpers() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("capsules/browser")).unwrap();
        configure(data, "darwin-arm64", true).unwrap();
        assert!(!data.join("config/browser-engine-adapter.json").exists());
        fs::create_dir_all(data.join("config")).unwrap();
        let selection = data.join("config/browser-engine-adapter.json");
        let owner_selection = b"{\"adapters\": []}";
        fs::write(&selection, owner_selection).unwrap();
        configure(data, "darwin-arm64", true).unwrap();
        assert_eq!(fs::read(selection).unwrap(), owner_selection);
        assert!(!data.join("config/exit-provider.json").exists());
    }

    #[test]
    fn arm_setup_migrates_only_its_retired_or_default_local_selection() {
        use std::os::unix::fs::PermissionsExt;
        let node = fixture_node();
        for selection in ["retired", "legacy", "owner-off", "remote"] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            for directory in ["capsules/browser", "config", "bin", "scripts"] {
                fs::create_dir_all(data.join(directory)).unwrap();
            }
            for name in [
                "bin/browser-engine-adapter",
                "bin/exit-provider",
                "bin/browser-local-exit",
                "bin/browser-vm-engine-supervisor",
                "bin/browser-vm-control-service",
                "bin/browser-vm-engine-supervisor.mjs",
                "bin/browser-vm-control-service.mjs",
                "bin/browser-vz-engine-supervisor",
                "bin/crosvm",
                "bin/turnserver",
                "scripts/browser-vm-artifact-preflight.sh",
                "scripts/browser-vm-linux-network.py",
            ] {
                fs::write(data.join(name), b"presence fixture").unwrap();
                fs::set_permissions(data.join(name), fs::Permissions::from_mode(0o700)).unwrap();
            }
            install_signed_node(data, &node);
            let bytes = match selection {
                "retired" => RETIRED_SELECTION.to_vec(),
                "owner-off" => br#"{"adapters":[]}"#.to_vec(),
                _ => serde_json::to_vec(&serde_json::json!({"adapters":[{
                    "kind":"chromium_microvm", "supervisor":{
                        "program":data.join("bin/browser-vm-engine-supervisor"),
                        "env":{"ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": data.join("bin").join(
                            if selection == "legacy" { "browser-vm-local-crosvm-launcher" }
                            else { "browser-vm-remote-vz-launcher" })}
                    }
                }]}))
                .unwrap(),
            };
            let file = data.join("config/browser-engine-adapter.json");
            fs::write(&file, &bytes).unwrap();
            if matches!(selection, "retired" | "legacy") {
                configure_refuses_changed_node(data, "linux-arm64");
                assert_eq!(fs::read(&file).unwrap(), bytes, "{selection}");
            }
            configure(data, "linux-arm64", true).unwrap();
            let migrated = fs::read(&file).unwrap();
            if matches!(selection, "retired" | "legacy") {
                assert_ne!(migrated, bytes, "{selection}");
                let adapter: Value = serde_json::from_slice(&migrated).unwrap();
                let supervisor = &adapter["adapters"][0]["supervisor"];
                assert_eq!(adapter["adapters"][0]["kind"], "chromium_microvm");
                assert_eq!(
                    supervisor["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"],
                    data.join("bin/browser-vz-engine-supervisor")
                        .to_str()
                        .unwrap()
                );
                assert!(data.join("config/exit-provider.json").is_file());
                configure(data, "linux-arm64", true).unwrap();
                assert_eq!(fs::read(&file).unwrap(), migrated);
            } else {
                assert_eq!(migrated, bytes, "{selection}");
                assert!(!data.join("config/exit-provider.json").exists());
                assert!(!data.join("runtime-turn/turn-credentials.env").exists());
            }
        }
    }

    #[test]
    fn interrupted_configuration_preserves_completed_files_and_finishes_selection() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        fs::create_dir_all(data.join("config")).unwrap();
        fs::write(
            data.join("config/exit-provider.json"),
            b"owner exit configuration",
        )
        .unwrap();
        let node = fixture_node();
        fs::create_dir_all(data.join("bin")).unwrap();
        fs::copy("/bin/sh", data.join("bin/debugfs")).unwrap();
        generate(
            data,
            "darwin-arm64",
            true,
            &node,
            Path::new("/host/turnserver"),
        )
        .unwrap();
        assert_eq!(
            fs::read(data.join("config/exit-provider.json")).unwrap(),
            b"owner exit configuration"
        );
        assert!(data.join("config/browser-engine-adapter.json").is_file());
        assert!(data.join("config/browser-local-exit.json").is_file());
    }
}

#[cfg(all(test, unix))]
mod checked_bytes_swap_tests {
    use super::*;

    #[test]
    fn swapped_program_refuses_before_spawn() {
        crate::test_support::assert_prepared_spawn(
            include_str!("browser_config.rs"),
            "generate_with_migration",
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
        let error = generate_with_migration(
            temp.path(),
            "darwin-arm64",
            false,
            &checked,
            Path::new("/unused/turnserver"),
            false,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differs from verified release checksum"),
            "{error:#}"
        );
        assert!(!marker.exists(), "replaced executable started");
    }
}
