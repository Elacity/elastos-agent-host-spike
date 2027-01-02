#[cfg(any(unix, test))]
use std::future::Future;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitStatus;
use std::time::Duration;

use crate::local_http::LoopbackHttpBaseUrl;
use sha2::Digest;

#[cfg(unix)]
pub(crate) mod gateway_children;
#[cfg(windows)]
#[path = "runtime_control/gateway_children_windows.rs"]
pub(crate) mod gateway_children;
mod terminal;
pub use gateway_children::watch_gateway_owner;
pub use terminal::{enable_host_raw_mode_pub, TermiosGuard};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeCoords {
    pub api_url: String,
    /// Opaque secret exchanged at `/api/auth/attach` for a short-lived bearer
    /// token.  Never used directly as a bearer — callers must call the attach
    /// endpoint first.
    pub attach_secret: String,
    pub pid: u32,
    #[serde(default = "default_runtime_kind")]
    pub runtime_kind: String,
    #[serde(default)]
    pub binary_sha256: String,
    #[serde(default)]
    pub policy_sha256: String,
    #[serde(default)]
    pub dependency_sha256: String,
    #[serde(default)]
    pub generation: String,
    /// Kernel birth of `pid` (`process_start`). With `generation`, this is the
    /// process identity. Empty when the file only names a pid.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub process_start: String,
    /// Gateway Home URL published after its listener and router are ready.
    #[serde(default)]
    pub home_url: String,
}

pub const RUNTIME_KIND_OPERATOR: &str = "operator";
pub const RUNTIME_KIND_GATEWAY: &str = "gateway";
pub const RUNTIME_KIND_MANAGED_IDENTITY: &str = "managed-identity";
pub const RUNTIME_KIND_MANAGED_CHAT: &str = "managed-chat";
pub const RUNTIME_KIND_MANAGED_HOME: &str = "managed-home";
pub fn serve_is_subordinate_runtime() -> bool {
    std::env::var("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST")
        .ok()
        .as_deref()
        == Some("1")
        || std::env::var("ELASTOS_RUNTIME_KIND")
            .ok()
            .is_some_and(|kind| {
                matches!(
                    kind.as_str(),
                    RUNTIME_KIND_MANAGED_IDENTITY | RUNTIME_KIND_MANAGED_CHAT
                )
            })
}
pub const OPERATOR_RUNTIME_REQUIRED_MESSAGE: &str =
    say!("cli.this_command_requires_a_running_runtime");
pub const GATEWAY_OWNED_HOME_TERMINAL_ENV: &str = "ELASTOS_GATEWAY_OWNED_HOME_TERMINAL";

/// Why a command found no Runtime of `elastos serve`, and the way on. Beside a
/// Home with pages a second one does not start, so the way on is the page.
pub async fn operator_runtime_required(data_dir: &Path) -> anyhow::Error {
    match read_attachable_runtime_coords(data_dir, AttachableRuntimeKind::Gateway).await {
        Some(home) => anyhow::anyhow!(
            say!("cli.home_to_run_this_command_instead_stop_home"),
            home = already_runs(&home)
        ),
        None => anyhow::anyhow!(OPERATOR_RUNTIME_REQUIRED_MESSAGE),
    }
}

fn already_runs(home: &RuntimeCoords) -> String {
    let page = match home.home_url.as_str() {
        "" => "it",
        url => url,
    };
    format!(
        say!("cli.home_already_runs_open_page_in_your_browser"),
        page = page
    )
}
#[cfg(any(unix, test))]
const MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS: &[&str] = &["localhost-provider", "did-provider"];
#[cfg(any(unix, test))]
const MANAGED_RUNTIME_REQUIRED_COMPONENTS: &[&str] = &[];
/// Runs each app in its own process. The child Runtime starts it, so the child
/// needs its own copy. Without one the rest of Home still starts.
#[cfg(any(unix, test))]
const APP_WORKER: &str = "elastos-component-worker";

#[cfg(any(unix, test))]
enum ManagedRuntimeStart {
    Owner(ManagedRuntimeStartGuard),
    Waiter,
}

#[cfg(any(unix, test))]
struct ManagedRuntimeStartGuard {
    path: PathBuf,
    owner_token: String,
}

fn default_runtime_kind() -> String {
    RUNTIME_KIND_OPERATOR.to_string()
}

#[cfg(any(unix, test))]
fn managed_runtime_start_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("managed-runtime-start.lock")
}

#[cfg(any(unix, test))]
fn acquire_managed_runtime_start_lock(data_dir: &Path) -> anyhow::Result<ManagedRuntimeStart> {
    std::fs::create_dir_all(data_dir)?;
    let path = managed_runtime_start_lock_path(data_dir);
    let _edit = lock_start_marker_edits(&path)?;
    if managed_runtime_start_marker_is_stale(&path) {
        std::fs::remove_file(&path)?;
    }
    let mut file = match std::fs::File::create_new(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(ManagedRuntimeStart::Waiter);
        }
        Err(err) => {
            return Err(anyhow::anyhow!(
                "create managed runtime start lock {}: {}",
                path.display(),
                err
            ))
        }
    };
    // Consecutive launches can share both a process and a millisecond.
    let owner_token = format!(
        "{{\"pid\":{},\"process_start\":\"{}\",\"created_at_ms\":{},\"owner\":\"{:032x}\"}}\n",
        std::process::id(),
        crate::update_controller::child::process_start(std::process::id()).unwrap_or_default(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        rand::random::<u128>()
    );
    use std::io::Write as _;
    if let Err(err) = file.write_all(owner_token.as_bytes()) {
        let _ = std::fs::remove_file(&path);
        return Err(err.into());
    }
    Ok(ManagedRuntimeStart::Owner(ManagedRuntimeStartGuard {
        path,
        owner_token,
    }))
}

// Keep this file in place across marker replacements. Hold it only while
// editing the marker so stale takeover and compare-and-remove cannot race.
#[cfg(any(unix, test))]
fn lock_start_marker_edits(path: &Path) -> anyhow::Result<crate::host_lock::FileLock> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path.with_extension("guard"))?;
    anyhow::ensure!(file.metadata()?.is_file(), "invalid start marker guard");
    Ok(crate::host_lock::FileLock::exclusive_within(
        file,
        Duration::from_secs(1),
    )?)
}

// The owner publishes archives, runs setup and then waits for readiness.
#[cfg(any(unix, test))]
const MANAGED_RUNTIME_START_LOCK_LIFETIME: Duration = RUNTIME_READY_TIMEOUT
    .saturating_add(Duration::from_secs(30))
    .saturating_add(crate::release_closure::RUNTIME_PUBLICATION_TIMEOUT);

#[cfg(any(unix, test))]
fn managed_runtime_start_marker_is_stale(path: &Path) -> bool {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|elapsed| elapsed > MANAGED_RUNTIME_START_LOCK_LIFETIME)
}

/// A launch whose process was ended leaves its marker, and the next launch would
/// wait for it. A new Home calls this before it opens an app. A launch from a
/// terminal that still runs keeps its marker.
#[cfg(unix)]
fn drop_ended_start_marker(data_dir: &Path) -> anyhow::Result<()> {
    #[derive(serde::Deserialize)]
    struct Marker {
        pid: u32,
        #[serde(default)]
        process_start: String,
    }
    let path = managed_runtime_start_lock_path(data_dir);
    if !path.exists() {
        return Ok(());
    }
    let _edit = lock_start_marker_edits(&path)?;
    // The marker is written under this lock, so nobody is still writing a cut one.
    let ended = match serde_json::from_slice::<Marker>(&std::fs::read(&path)?) {
        Ok(marker) => gateway_children::process_ended(marker.pid, &marker.process_start)?,
        Err(_) => true,
    };
    if ended {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

#[cfg(any(unix, test))]
impl Drop for ManagedRuntimeStartGuard {
    fn drop(&mut self) {
        let Ok(_edit) = lock_start_marker_edits(&self.path) else {
            return;
        };
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| meta.is_file() && meta.len() == self.owner_token.len() as u64)
            && std::fs::read(&self.path).is_ok_and(|bytes| bytes == self.owner_token.as_bytes())
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Every Home or managed Runtime start, first or after an update, gets this one
/// readiness budget. A slow device (Jetson: Runtime ready after 49-79 s) must not
/// fail a start for being slow.
pub(crate) const RUNTIME_READY_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(any(unix, test))]
enum StartWait<T, E> {
    Ready(T),
    Exited(E),
    TimedOut,
}

#[cfg(any(unix, test))]
/// Polls `ask_ready` every 200 ms until it returns a value, `exited` reports an exit,
/// or `budget` has passed.
async fn poll_until_ready<T, E, Fut>(
    budget: Duration,
    mut exited: impl FnMut() -> anyhow::Result<Option<E>>,
    mut ask_ready: impl FnMut() -> Fut,
) -> anyhow::Result<StartWait<T, E>>
where
    Fut: Future<Output = Option<T>>,
{
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if let Some(status) = exited()? {
            return Ok(StartWait::Exited(status));
        }
        if let Some(ready) = ask_ready().await {
            return Ok(StartWait::Ready(ready));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(StartWait::TimedOut);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[cfg(unix)]
async fn wait_for_managed_runtime_ready(
    coords_path: &Path,
    expected_version: &str,
    budget: Duration,
) -> Option<RuntimeCoords> {
    let ready = poll_until_ready(
        budget,
        || Ok(None::<()>),
        || managed_runtime_ready(coords_path, expected_version),
    )
    .await;
    match ready {
        Ok(StartWait::Ready(coords)) => Some(coords),
        _ => None,
    }
}

/// The app Runtimes of this kind that this process started and that still run.
/// Every app launch asks. The gateway's own records say it, so no program is
/// started and nothing is judged by its looks: a process without a record is
/// not ours.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn own_managed_runtimes(data_dir: &Path, runtime_kind: &str) -> Vec<u32> {
    let coords_path = managed_runtime_coord_path(data_dir, runtime_kind);
    gateway_children::own_running(data_dir, &coords_path)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn own_managed_runtimes(_data_dir: &Path, runtime_kind: &str) -> Vec<u32> {
    let mut children = current_process_child_pids();
    children.retain(|pid| process_env_contains_runtime_kind(*pid, runtime_kind));
    children
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn current_process_child_pids() -> Vec<u32> {
    let parent_pid = std::process::id();
    let Ok(output) = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut children = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        if ppid == parent_pid {
            children.push(pid);
        }
    }
    children.sort_unstable();
    children.dedup();
    children
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process_env_contains_runtime_kind(pid: u32, runtime_kind: &str) -> bool {
    let _ = runtime_kind;
    let Ok(output) = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let command = String::from_utf8_lossy(&output.stdout);
    command.contains("elastos") && command.contains(" serve ") && command.contains(" --addr ")
}

#[cfg(unix)]
fn terminate_sibling_managed_runtime_children(data_dir: &Path, runtime_kind: &str, keep_pid: u32) {
    for pid in own_managed_runtimes(data_dir, runtime_kind) {
        if pid != keep_pid {
            // SAFETY: a signal to one process by its number.
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
    }
}

#[cfg(unix)]
fn is_managed_user_runtime_kind(kind: &str) -> bool {
    matches!(
        kind,
        RUNTIME_KIND_MANAGED_IDENTITY | RUNTIME_KIND_MANAGED_CHAT | RUNTIME_KIND_MANAGED_HOME
    )
}

#[cfg(any(unix, test))]
fn managed_runtime_kind_label(kind: &str) -> &str {
    match kind {
        RUNTIME_KIND_MANAGED_IDENTITY => "identity",
        RUNTIME_KIND_MANAGED_CHAT => "chat",
        RUNTIME_KIND_MANAGED_HOME => "home",
        _ => kind,
    }
}

impl RuntimeCoords {
    pub fn is_operator_runtime(&self) -> bool {
        self.runtime_kind == RUNTIME_KIND_OPERATOR
    }

    pub fn is_gateway_runtime(&self) -> bool {
        self.runtime_kind == RUNTIME_KIND_GATEWAY
    }
}

#[cfg(any(unix, test))]
fn managed_runtime_lane_conflict_message(
    surface_name: &str,
    owner: &crate::host_lock::HostProcessInfo,
) -> String {
    let next_step = match owner.role.as_str() {
        "serve" => format!(
            say!("cli.elastos_serve_already_owns_this_home_stop_it"),
            surface_name = surface_name
        ),
        "gateway" | "gateway-public" => format!(
            say!("cli.a_gateway_host_already_owns_this_home_stop"),
            surface_name = surface_name
        ),
        other => format!(
            say!("cli.host_role_the_other_already_owns_this_home"),
            the_other = other,
            surface_name = surface_name
        ),
    };

    format!(
        say!("cli.cannot_auto_start_local_surface_name_runtime"),
        surface_name = surface_name,
        pid = owner.pid,
        role = owner.role,
        addr = owner.addr,
        next_step = next_step
    )
}

#[cfg(any(unix, test))]
fn gateway_owner_allows_subordinate_managed_runtime(
    owner: &crate::host_lock::HostProcessInfo,
) -> bool {
    if !matches!(owner.role.as_str(), "gateway" | "gateway-public") {
        return false;
    }
    if owner.pid == std::process::id() {
        return true;
    }
    std::env::var_os(GATEWAY_OWNED_HOME_TERMINAL_ENV).as_deref() == Some(std::ffi::OsStr::new("1"))
        && parent_process_id() == Some(owner.pid)
}

#[cfg(any(unix, test))]
fn parent_process_id() -> Option<u32> {
    #[cfg(unix)]
    {
        let ppid = unsafe { libc::getppid() };
        if ppid > 0 {
            Some(ppid as u32)
        } else {
            None
        }
    }

    #[cfg(not(unix))]
    {
        None
    }
}

/// Where the Runtime of a Home in this terminal is written down.
static TERMINAL_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// From now on this process, and what it starts, uses the Runtime of the Home
/// in this terminal and prints no notices about it into its screen.
pub fn use_terminal_home(data_dir: &Path) {
    let _ = TERMINAL_HOME.set(home_runtime_coord_path(data_dir));
}

/// What `use_terminal_home` means for a program that this process starts.
/// The environment of this process stays as it is: its threads read it.
pub fn terminal_home_environment() -> Vec<(&'static str, std::ffi::OsString)> {
    let Some(path) = TERMINAL_HOME.get() else {
        return Vec::new();
    };
    vec![
        ("ELASTOS_RUNTIME_COORDS_FILE", path.clone().into()),
        ("ELASTOS_QUIET_RUNTIME_NOTICES", "1".into()),
    ]
}

pub fn runtime_coord_path(data_dir: &Path) -> PathBuf {
    if let Some(path) = TERMINAL_HOME.get() {
        return path.clone();
    }
    if let Some(path) = std::env::var_os("ELASTOS_RUNTIME_COORDS_FILE") {
        return PathBuf::from(path);
    }
    data_dir.join("runtime-coords.json")
}

pub(crate) fn gateway_runtime_coord_path(data_dir: &Path) -> PathBuf {
    data_dir.join("gateway-runtime-coords.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum AttachableRuntimeKind {
    Operator,
    Gateway,
}

impl AttachableRuntimeKind {
    pub(crate) fn coord_path(self, data_dir: &Path) -> PathBuf {
        match self {
            Self::Operator => runtime_coord_path(data_dir),
            Self::Gateway => gateway_runtime_coord_path(data_dir),
        }
    }

    fn matches(self, coords: &RuntimeCoords) -> bool {
        match self {
            Self::Operator => coords.is_operator_runtime(),
            Self::Gateway => coords.is_gateway_runtime(),
        }
    }
}

/// Portable PID liveness check.
///
/// Previously the codebase used `PathBuf::from(format!("/proc/{}", pid)).exists()`,
/// which works on Linux but silently always returns `false` on macOS (no /proc).
/// That caused `read_runtime_coords` to delete the coords file every time it was
/// invoked on Darwin, which in turn made `elastos home` / `elastos chat` /
/// gateway-launch paths time out waiting for a runtime that was actually alive.
///
/// Home does not collect its children, so an ended one still has its number: it
/// is dead. A process that this one may not signal is alive.
///
/// Pid 0 does not name one process, so a coordinates file that names pid 0 would
/// stay forever. A value that does not fit in a positive pid does not name
/// one process either. Both are dead, and the file is removed.
pub(crate) fn pid_is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use elastos_common::process_identity::{has_ended, valid_pid};
        valid_pid(pid).is_ok() && !has_ended(pid)
    }
    #[cfg(not(unix))]
    {
        // No Win32 process identity check exists. A pid that cannot be proved
        // alive is not admitted, so runtime coordinate validation drops it.
        let _ = pid;
        false
    }
}

#[cfg(any(unix, test))]
fn managed_runtime_coord_path(data_dir: &Path, runtime_kind: &str) -> PathBuf {
    if runtime_kind == RUNTIME_KIND_MANAGED_HOME {
        return home_runtime_coord_path(data_dir);
    }
    runtime_coord_path(data_dir)
}

pub fn home_runtime_coord_path(data_dir: &Path) -> PathBuf {
    data_dir.join("home-runtime-coords.json")
}

#[cfg(any(unix, test))]
fn managed_runtime_child_home_dir(data_dir: &Path, runtime_kind: &str) -> PathBuf {
    data_dir
        .join("managed-runtimes")
        .join(managed_runtime_kind_label(runtime_kind))
        .join("home")
}

#[cfg(any(unix, test))]
fn managed_runtime_child_xdg_data_home(child_home: &Path) -> PathBuf {
    child_home.join(".local").join("share")
}

#[cfg(any(unix, test))]
fn managed_runtime_child_data_dir_for_os(child_home: &Path, os: &str) -> PathBuf {
    match os {
        "macos" => child_home
            .join("Library")
            .join("Application Support")
            .join("elastos"),
        _ => managed_runtime_child_xdg_data_home(child_home).join("elastos"),
    }
}

#[cfg(any(unix, test))]
fn managed_runtime_child_data_dir(child_home: &Path) -> PathBuf {
    managed_runtime_child_data_dir_for_os(child_home, std::env::consts::OS)
}

/// The Runtimes that the Home at `parent` starts for its apps: what each one runs,
/// and its data folder. Each of them keeps its own permission key.
pub fn managed_runtime_data_dirs(parent: &Path) -> Vec<(&'static str, PathBuf)> {
    #[cfg(unix)]
    return [
        ("apps", RUNTIME_KIND_MANAGED_HOME),
        ("identity", RUNTIME_KIND_MANAGED_IDENTITY),
        ("chat", RUNTIME_KIND_MANAGED_CHAT),
    ]
    .map(|(name, kind)| {
        let home = managed_runtime_child_home_dir(parent, kind);
        (name, managed_runtime_child_data_dir(&home))
    })
    .to_vec();
    #[cfg(not(unix))]
    {
        let _ = parent;
        Vec::new()
    }
}

/// Only a managed serve in its own child directory shares the gateway's
/// executable without owning installation recovery for it.
pub fn is_managed_child_root(data: &Path) -> bool {
    #[cfg(unix)]
    if crate::host_lock::is_subordinate_managed_runtime() {
        let kind = std::env::var("ELASTOS_RUNTIME_KIND").unwrap_or_default();
        let parent = crate::api::gateway::home_launch_auth_data_dir(data);
        if is_managed_user_runtime_kind(&kind) {
            if let (Ok(root), Ok(child)) = (parent.canonicalize(), data.canonicalize()) {
                return child
                    == managed_runtime_child_data_dir(&managed_runtime_child_home_dir(
                        &root, &kind,
                    ));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = data;
    false
}

/// Data roots of the managed Runtimes under this gateway Home. A root that is
/// missing, or redirected to another directory, is left out.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn managed_child_data_dirs(parent: &Path) -> Vec<PathBuf> {
    let Ok(root) = parent.canonicalize() else {
        return Vec::new();
    };
    managed_runtime_data_dirs(&root)
        .into_iter()
        .map(|(_, dir)| dir)
        .filter(|dir| dir.canonicalize().is_ok_and(|real| real == *dir))
        .collect()
}

/// Managed runtimes copy the signed release and the executables they require.
/// The owning Home keeps every capsule folder and the archive cache. A child
/// with no local folder admits any signed capsule member from that Home.
#[cfg(unix)]
pub(crate) fn managed_native_capsule_owner<'a>(data: &'a Path, name: &str) -> Option<&'a Path> {
    // An empty name is not a capsule member. The path check below is the
    // whole gate: the signed release still has to name this component.
    if name.is_empty() {
        return None;
    }
    let owner = data.ancestors().nth(6)?;
    [
        RUNTIME_KIND_MANAGED_HOME,
        RUNTIME_KIND_MANAGED_CHAT,
        RUNTIME_KIND_MANAGED_IDENTITY,
    ]
    .into_iter()
    .any(|kind| {
        data == managed_runtime_child_data_dir(&managed_runtime_child_home_dir(owner, kind))
    })
    .then_some(owner)
}

#[cfg(unix)]
pub(crate) fn managed_home_child_data_dir(parent: &Path) -> PathBuf {
    managed_runtime_child_data_dir(&managed_runtime_child_home_dir(
        parent,
        RUNTIME_KIND_MANAGED_HOME,
    ))
}

#[cfg(any(unix, test))]
fn sync_managed_runtime_child_components_manifest(
    parent_data_dir: &Path,
    child_home: &Path,
) -> anyhow::Result<()> {
    let parent_manifest = parent_data_dir.join("components.json");
    let manifest_bytes = std::fs::read(&parent_manifest).map_err(|error| {
        anyhow::anyhow!(
            "managed home runtime requires installed manifest at {}: {}",
            parent_manifest.display(),
            error
        )
    })?;
    let mut verified_binaries = Vec::with_capacity(
        MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS.len() + MANAGED_RUNTIME_REQUIRED_COMPONENTS.len(),
    );
    for name in MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS {
        let parent_binary = crate::binaries::resolve_verified_native_provider_binary_with_data_dir(
            parent_data_dir,
            name,
        )?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "managed home runtime requires verified '{}' install at {}",
                name,
                parent_data_dir.join(format!("bin/{name}")).display()
            )
        })?;
        verified_binaries.push((*name, parent_binary));
    }
    for name in MANAGED_RUNTIME_REQUIRED_COMPONENTS {
        let parent_binary = parent_data_dir.join(format!("bin/{name}"));
        crate::binaries::verify_component_binary_with_data_dir(
            parent_data_dir,
            name,
            &parent_binary,
        )
        .map_err(|_| {
            anyhow::anyhow!(
                "managed home runtime requires verified '{}' install at {}",
                name,
                parent_binary.display()
            )
        })?;
        verified_binaries.push((*name, parent_binary));
    }
    let child_data_dir = managed_runtime_child_data_dir(child_home);
    let child_bin_dir = child_data_dir.join("bin");
    std::fs::create_dir_all(&child_bin_dir)?;
    std::fs::write(child_data_dir.join("components.json"), &manifest_bytes)?;
    let verified_manifest: crate::setup::ComponentsManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|error| {
            anyhow::anyhow!("managed home runtime requires a valid parent manifest: {error}")
        })?;
    // Home starts without a catalogue its source could not provide; Local AI
    // reports it unavailable, and no earlier copy outlives the parent's pin.
    if let Err(error) = crate::setup::install_signed_model_catalog(
        &child_data_dir,
        &verified_manifest,
        &parent_manifest,
    ) {
        match std::fs::remove_file(child_data_dir.join("model-catalog.json")) {
            Err(remove) if remove.kind() != std::io::ErrorKind::NotFound => {
                return Err(remove.into())
            }
            _ => {}
        }
        tell_error!(
            "cli.local_ai_model_catalogue_unavailable_error",
            error = format_args!("{:#}", error)
        );
    }
    for (name, parent_binary) in verified_binaries {
        replace_program(&parent_binary, &child_bin_dir.join(name))?;
    }
    let parent_worker = parent_data_dir.join("bin").join(APP_WORKER);
    let child_worker = child_bin_dir.join(APP_WORKER);
    match crate::binaries::verify_component_binary_with_data_dir(
        parent_data_dir,
        APP_WORKER,
        &parent_worker,
    ) {
        Ok(()) => {
            replace_program(&parent_worker, &child_worker)?;
        }
        Err(error) => {
            // No earlier copy outlives the parent's. Each app launch is refused.
            match std::fs::remove_file(child_worker) {
                Err(remove) if remove.kind() != std::io::ErrorKind::NotFound => {
                    return Err(remove.into())
                }
                _ => {}
            }
            tell_error!(
                "cli.apps_cannot_start_error",
                error = format_args!("{:#}", error)
            );
        }
    }
    match crate::setup::installed_release_source(parent_data_dir)? {
        Some(source) => {
            crate::installed_release::project_verified_release(
                parent_data_dir,
                &child_data_dir,
                &source,
            )?;
            #[cfg(unix)]
            if child_data_dir == managed_home_child_data_dir(parent_data_dir) {
                crate::installed_release::configure_managed_home_capsule_parent(
                    parent_data_dir,
                    &child_data_dir,
                )?;
            }
        }
        None => crate::installed_release::clear_projected_release(&child_data_dir)?,
    }
    Ok(())
}

#[cfg(unix)]
pub fn write_runtime_coords(path: &Path, coords: &RuntimeCoords) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(coords)?;
    std::fs::write(path, &data)?;
    // Restrict to owner-only (contains attach secret).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn write_runtime_coords(_path: &Path, _coords: &RuntimeCoords) -> anyhow::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "owner-only runtime coordinates are unsupported on Windows",
    )
    .into())
}

pub(crate) struct GatewayRuntimeCoordsGuard {
    path: PathBuf,
    coords: RuntimeCoords,
}

// The standalone preview holds the Home host lock. Its Inbox attaches
// separately from operator, gateway and managed Runtime clients.
// `addr` is the loopback socket this process already bound for Inbox.
// Rewriting a content address onto that same port would name a socket
// this preview does not hold.
pub fn publish_preview(
    data: &Path,
    addr: std::net::SocketAddr,
) -> anyhow::Result<(String, impl Drop)> {
    anyhow::ensure!(
        addr.ip().is_loopback() && addr.port() != 0,
        "preview inbox requires the bound loopback socket it listens on, not {addr}"
    );
    LoopbackHttpBaseUrl::parse(&format!("http://{addr}"))?;
    let secret = hex::encode(rand::random::<[u8; 32]>());
    let path = data.join("preview-coords.json");
    let coords = serde_json::from_value(serde_json::json!({
        "api_url": format!("http://{addr}"), "pid": std::process::id(),
        "attach_secret": secret, "runtime_kind":"preview"
    }))?;
    write_private_runtime_coords_atomically(&path, &coords)?;
    Ok((secret, GatewayRuntimeCoordsGuard { path, coords }))
}

pub fn preview_coords(data: &Path) -> Option<RuntimeCoords> {
    let path = data.join("preview-coords.json");
    let judged = read_private_runtime_coord_bytes(&path)?;
    let coords: RuntimeCoords = serde_json::from_slice(&judged).ok()?;
    // A dead pid is the same stale file read_runtime_coords removes. Drop
    // it only while the bytes just read are still the file on disk.
    if !pid_is_alive(coords.pid) {
        if read_private_runtime_coord_bytes(&path).as_deref() == Some(judged.as_slice()) {
            let _ = std::fs::remove_file(&path);
        }
        return None;
    }
    LoopbackHttpBaseUrl::parse(&coords.api_url).ok()?;
    (coords.runtime_kind == "preview" && !coords.attach_secret.is_empty()).then_some(coords)
}

pub(crate) fn publish_gateway_runtime_coords(
    data_dir: &Path,
    coords: RuntimeCoords,
) -> anyhow::Result<GatewayRuntimeCoordsGuard> {
    anyhow::ensure!(
        coords.is_gateway_runtime(),
        "gateway coordinates must declare gateway runtime kind"
    );
    anyhow::ensure!(
        coords.pid == std::process::id(),
        "gateway coordinates must name the publishing process"
    );
    LoopbackHttpBaseUrl::parse(&coords.api_url)
        .map_err(|error| anyhow::anyhow!("gateway control URL must be loopback: {error}"))?;
    let path = gateway_runtime_coord_path(data_dir);
    write_private_runtime_coords_atomically(&path, &coords)?;
    Ok(GatewayRuntimeCoordsGuard { path, coords })
}

#[cfg(unix)]
fn write_private_runtime_coords_atomically(
    path: &Path,
    coords: &RuntimeCoords,
) -> anyhow::Result<()> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("runtime coordinate path has no parent"))?;
    let parent_metadata = std::fs::symlink_metadata(parent)
        .map_err(|error| anyhow::anyhow!("runtime coordinate directory unavailable: {error}"))?;
    anyhow::ensure!(
        parent_metadata.file_type().is_dir() && !parent_metadata.file_type().is_symlink(),
        "runtime coordinate parent must be a real directory"
    );
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        anyhow::ensure!(
            metadata.file_type().is_file() && !metadata.file_type().is_symlink(),
            "runtime coordinate target must be a regular file"
        );
    }

    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|error| {
        anyhow::anyhow!(say!("cli.os_randomness_unavailable_error"), error = error)
    })?;
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| anyhow::anyhow!("runtime coordinate filename is invalid"))?;
    let temporary_path = parent.join(format!(".{file_name}.{}.tmp", hex::encode(nonce)));

    let write_result = (|| -> anyhow::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&temporary_path)?;
        let data = serde_json::to_vec_pretty(coords)?;
        file.write_all(&data)?;
        file.sync_all()?;
        std::fs::rename(&temporary_path, path)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temporary_path);
    }
    write_result
}

#[cfg(windows)]
fn write_private_runtime_coords_atomically(
    _path: &Path,
    _coords: &RuntimeCoords,
) -> anyhow::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "private gateway coordinates are unsupported on Windows",
    )
    .into())
}

#[cfg(unix)]
pub(crate) fn read_private_runtime_coord_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;

    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        if metadata.mode() & 0o777 != 0o600 || metadata.uid() != unsafe { libc::geteuid() } {
            return None;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true).custom_flags(libc::O_NOFOLLOW);
        let file = options.open(path).ok()?;
        let opened_metadata = file.metadata().ok()?;
        if !opened_metadata.is_file()
            || opened_metadata.mode() & 0o777 != 0o600
            || opened_metadata.uid() != unsafe { libc::geteuid() }
        {
            return None;
        }
        let mut data = Vec::new();
        file.take(64 * 1024 + 1).read_to_end(&mut data).ok()?;
        if data.len() > 64 * 1024 {
            return None;
        }
        Some(data)
    }
    #[cfg(not(unix))]
    {
        let mut data = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(64 * 1024 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > 64 * 1024 {
            return None;
        }
        Some(data)
    }
}

#[cfg(windows)]
pub(crate) fn read_private_runtime_coord_bytes(_path: &Path) -> Option<Vec<u8>> {
    // Unknown file custody cannot establish a Runtime attach authority.
    None
}

pub(crate) fn read_private_runtime_coords(path: &Path) -> Option<RuntimeCoords> {
    let data = read_private_runtime_coord_bytes(path)?;
    serde_json::from_slice(&data).ok()
}

impl Drop for GatewayRuntimeCoordsGuard {
    fn drop(&mut self) {
        if read_private_runtime_coords(&self.path).as_ref() == Some(&self.coords) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
struct CoordsRemovePause {
    entered: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
static COORDS_BEFORE_REMOVE: std::sync::Mutex<Vec<(std::path::PathBuf, CoordsRemovePause)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
async fn pause_before_coords_remove(path: &Path) {
    let gate = {
        let mut gates = COORDS_BEFORE_REMOVE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let pos = gates.iter().position(|(stored, _)| stored == path);
        pos.map(|pos| gates.swap_remove(pos).1)
    };
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
}

#[cfg(test)]
fn arm_coords_before_remove(path: &Path) -> CoordsRemovePause {
    let pause = CoordsRemovePause {
        entered: std::sync::Arc::new(tokio::sync::Notify::new()),
        release: std::sync::Arc::new(tokio::sync::Notify::new()),
    };
    let handed = CoordsRemovePause {
        entered: std::sync::Arc::clone(&pause.entered),
        release: std::sync::Arc::clone(&pause.release),
    };
    COORDS_BEFORE_REMOVE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((path.to_path_buf(), pause));
    handed
}

pub async fn read_runtime_coords(path: &Path) -> Option<RuntimeCoords> {
    read_live_runtime(path).await.map(|(coords, _)| coords)
}

/// The same with the version that the Runtime named when it was asked whether
/// it is well.
async fn read_live_runtime(path: &Path) -> Option<(RuntimeCoords, Option<String>)> {
    let data = std::fs::read(path).ok()?;
    let coords: RuntimeCoords = serde_json::from_slice(&data).ok()?;
    if names_no_runtime(&coords) {
        #[cfg(test)]
        pause_before_coords_remove(path).await;
        // Only while the file still holds the bytes this call judged, and never
        // Home's own file, however the caller came by its path.
        if !coords.is_gateway_runtime() && std::fs::read(path).ok() == Some(data) {
            let _ = std::fs::remove_file(path);
        }
        return None;
    }
    live_runtime(coords).await
}

/// A dead process, or a blank attach secret, which never proves a runtime
/// (upstream 2.0.2). Unlike a failed health or attach read neither is transient.
fn names_no_runtime(coords: &RuntimeCoords) -> bool {
    !pid_is_alive(coords.pid) || coords.attach_secret.is_empty()
}

/// Leaves the file alone, whatever it says.
async fn validate_runtime_coords(coords: RuntimeCoords) -> Option<RuntimeCoords> {
    live_runtime(coords).await.map(|(coords, _)| coords)
}

async fn live_runtime(coords: RuntimeCoords) -> Option<(RuntimeCoords, Option<String>)> {
    if names_no_runtime(&coords) {
        return None;
    }
    let api_base = LoopbackHttpBaseUrl::parse(&coords.api_url).ok()?;
    let client = crate::tls_provider::short_loopback_client().ok()?;
    let health = client
        .get(api_base.join("/api/health").ok()?)
        .send()
        .await
        .ok()
        .filter(|response| response.status().is_success())?;
    let version = health_version(health).await;
    if !attach_secret_matches(client, &api_base, &coords.attach_secret).await {
        return None;
    }
    Some((coords, version))
}

async fn health_version(health: reqwest::Response) -> Option<String> {
    let json: serde_json::Value = health.json().await.ok()?;
    json.get("version")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Home opens no session for this. One from before opens one that nobody uses.
async fn attach_secret_matches(
    client: &reqwest::Client,
    api_base: &LoopbackHttpBaseUrl,
    attach_secret: &str,
) -> bool {
    let Ok(url) = api_base.join("/api/auth/attach") else {
        return false;
    };
    let body = serde_json::json!({ "secret": attach_secret, "scope": "check" });
    let answer = client.post(url).json(&body).send().await;
    !attach_secret.is_empty() && answer.is_ok_and(|answer| answer.status().is_success())
}

async fn runtime_version_from_health(api_url: &str) -> Option<String> {
    let api_base = LoopbackHttpBaseUrl::parse(api_url).ok()?;

    let client = crate::tls_provider::short_loopback_client().ok()?;

    let resp = client
        .get(api_base.join("/api/health").ok()?)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    health_version(resp).await
}

/// This Home's Runtime goes on, and the open apps with it, but it gave no answer
/// for as long as a new one may take to start. Home's page shows this sentence.
#[derive(Debug)]
pub struct RuntimeLeftRunning;

impl std::fmt::Display for RuntimeLeftRunning {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            say!("cli.runtime_gave_no_answer_for_as_secs_seconds_it"),
            as_secs = RUNTIME_READY_TIMEOUT.as_secs()
        )
    }
}

impl std::error::Error for RuntimeLeftRunning {}

#[cfg(unix)]
fn left_running(pid: u32) -> anyhow::Error {
    tracing::warn!(pid, "Runtime gave no answer in time and was left running");
    RuntimeLeftRunning.into()
}

/// The version named by a Runtime that has just answered. The open apps run in
/// it, so an answer that does not come ends nothing: it is asked again for as
/// long as a new one may take to start. `None` if its process ended meanwhile.
#[cfg(unix)]
async fn version_of_answering_runtime(coords: &RuntimeCoords) -> anyhow::Result<Option<String>> {
    let ended = || !pid_is_alive(coords.pid);
    let asked = poll_until_ready(
        RUNTIME_READY_TIMEOUT,
        || Ok(ended().then_some(())),
        || runtime_version_from_health(&coords.api_url),
    );
    match asked.await? {
        StartWait::Ready(version) => Ok(Some(version)),
        StartWait::Exited(()) => Ok(None),
        StartWait::TimedOut => Err(left_running(coords.pid)),
    }
}

/// Ends a Runtime which coordinates name, and only one that this Home's gateway
/// has on record.
#[cfg(unix)]
async fn terminate_managed_chat_runtime(
    data_dir: &Path,
    coords: &RuntimeCoords,
    coords_path: &Path,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        gateway_children::may_end(data_dir, coords_path, coords.pid),
        say!("cli.another_runtime_pid_pid_answers_for_this_home"),
        pid = coords.pid
    );
    end_named_runtime(coords, coords_path).await;
    Ok(())
}

/// Ends the Runtime that `coords` name. Both callers have asked the records.
#[cfg(unix)]
async fn end_named_runtime(coords: &RuntimeCoords, coords_path: &Path) {
    let _ = std::fs::remove_file(coords_path);

    #[cfg(unix)]
    unsafe {
        libc::kill(coords.pid as i32, libc::SIGTERM);
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while pid_is_alive(coords.pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    #[cfg(unix)]
    if pid_is_alive(coords.pid) {
        let helpers = gateway_children::HelperGroups::of_killed(coords.pid, || {
            unsafe { libc::kill(coords.pid as i32, libc::SIGKILL) };
            Ok(())
        })
        .unwrap_or_default();
        let kill_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (pid_is_alive(coords.pid) || !helpers.gone(gateway_children::HELPER_GRACE))
            && std::time::Instant::now() < kill_deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

/// Ends the apps' Runtime of an earlier gateway that did not end well. It has
/// no door to this one, so its apps could not use messages. Called once,
/// before Home is ready: later on, ending it would end the apps a person is
/// using. A Runtime that no earlier gateway recorded is left alone, and Home
/// starts all the same. The marker of a launch that ended goes as well.
#[cfg(unix)]
pub(crate) async fn stop_earlier_home_runtime(data_dir: &Path) {
    let path = home_runtime_coord_path(data_dir);
    match read_runtime_coords(&path).await {
        Some(coords) if coords.runtime_kind == RUNTIME_KIND_MANAGED_HOME => {
            stop_if_recorded_earlier(data_dir, &coords, &path).await
        }
        _ => {}
    }
    if let Err(error) = drop_ended_start_marker(data_dir) {
        tracing::warn!(%error, "the start marker of an earlier launch stays until its time is over");
    }
}

#[cfg(unix)]
async fn stop_if_recorded_earlier(data_dir: &Path, coords: &RuntimeCoords, path: &Path) {
    if gateway_children::an_earlier_gateway_started(data_dir, path, coords.pid) {
        tracing::info!(
            pid = coords.pid,
            "ending the apps' Runtime of an earlier Home"
        );
        end_named_runtime(coords, path).await;
    } else {
        tracing::warn!(
            pid = coords.pid,
            "another Runtime answers for this Home's apps. No Home of this folder started it, so it was left running"
        );
    }
}

pub async fn read_operator_runtime_coords(path: &Path) -> Option<RuntimeCoords> {
    let coords = read_runtime_coords(path).await?;
    if coords.is_operator_runtime() {
        Some(coords)
    } else {
        None
    }
}

pub async fn read_attachable_runtime_coords(
    data_dir: &Path,
    runtime_kind: AttachableRuntimeKind,
) -> Option<RuntimeCoords> {
    let path = runtime_kind.coord_path(data_dir);
    let coords = match runtime_kind {
        AttachableRuntimeKind::Operator => read_runtime_coords(&path).await?,
        AttachableRuntimeKind::Gateway => {
            let data = read_private_runtime_coord_bytes(&path)?;
            // Home's file stays also when its process is gone: another Home may
            // write its own at any moment. The next one replaces it.
            validate_runtime_coords(serde_json::from_slice(&data).ok()?).await?
        }
    };
    runtime_kind.matches(&coords).then_some(coords)
}

/// Tokens returned by the attach endpoint.
pub struct AttachTokens {
    pub shell_token: String,
    pub client_token: String,
}

pub(crate) fn require_attach_target(coords: &RuntimeCoords) -> anyhow::Result<LoopbackHttpBaseUrl> {
    if coords.attach_secret.is_empty() {
        anyhow::bail!(say!("cli.runtime_coords_missing_attach_secret_restart"));
    }
    LoopbackHttpBaseUrl::parse(&coords.api_url).map_err(|e| {
        anyhow::anyhow!(
            "runtime API URL must remain local-only for attach/session control: {}",
            e
        )
    })
}

fn attach_http_client() -> anyhow::Result<reqwest::Client> {
    crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(Into::into)
}

/// Exchange the attach secret for one shell session.
pub async fn attach_shell_to_runtime(coords: &RuntimeCoords) -> anyhow::Result<String> {
    let api_base = require_attach_target(coords)?;
    let client = attach_http_client()?;
    call_attach(&client, &api_base, &coords.attach_secret, "shell").await
}

const UNLOCK_FIRST: &str = say!("cli.home_is_locked_so_it_starts_no_app_open_home");
const START_HOME_FIRST: &str = say!("cli.this_home_has_a_passphrase_so_an_app_starts");
const HOME_LOCKED_NOW: &str = say!("cli.home_is_locked_so_this_app_has_ended_open");
const HOME_ENDED_NOW: &str = say!("cli.home_does_not_run_any_more_so_this_app_has");
const HOME_SILENT: &str = say!("cli.home_did_not_say_whether_it_is_open_so_it");
const HOME_SILENT_NOW: &str = say!("cli.home_did_not_say_whether_it_is_open_so_this");
const HOME_HAS_A_PASSPHRASE: &str = say!("cli.this_home_has_a_passphrase_so_this_command");
const START_ITS_PAGES: &str = say!("cli.open_home_with_elastos_home_browser_and_use");
const SERVED_WITHOUT_PAGES: &str = say!("cli.home_runs_without_its_pages_now_stop_elastos");
const ASK_HOME_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// A command starts an app in its own process, where Home's keys are never
/// open. So it asks the running Home before the start. A Home without a
/// passphrase has no lock to ask about.
pub async fn refuse_start_while_home_is_locked(data_dir: &Path) -> anyhow::Result<()> {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    if !only_home_knows_whether_it_is_open(&home).await {
        return Ok(());
    }
    let coords = running_home(&home).await;
    let coords = coords.ok_or_else(|| anyhow::anyhow!(START_HOME_FIRST))?;
    let open = ask_whether_home_is_open(&coords)
        .await
        .inspect_err(|error| tracing::warn!(%error, "Home did not say whether it is open"));
    anyhow::ensure!(
        open.map_err(|_| anyhow::anyhow!(HOME_SILENT))?,
        UNLOCK_FIRST
    );
    Ok(())
}

/// For a command that works in the place of Home. Only Home itself takes the
/// passphrase, so nobody could unlock what this command starts, and no lock
/// would reach it.
pub async fn refuse_with_a_passphrase(data_dir: &Path) -> anyhow::Result<()> {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    if !only_home_knows_whether_it_is_open(&home).await {
        return Ok(());
    }
    let way_on = match running_home(&home).await {
        None => START_ITS_PAGES.to_string(),
        Some(home) if home.is_operator_runtime() => SERVED_WITHOUT_PAGES.to_string(),
        Some(home) => already_runs(&home),
    };
    anyhow::bail!("{HOME_HAS_A_PASSPHRASE} {way_on}")
}

/// Runs an app of the command line only if Home is open now, and for as long as
/// it stays open. A Home lock does not reach this process, so this asks Home every few seconds
/// and ends the app when Home is locked or gone.
pub async fn while_home_stays_open<T>(
    data_dir: &Path,
    runtime: &crate::runtime::Runtime,
    app: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    refuse_start_while_home_is_locked(data_dir).await?;
    tokio::pin!(app);
    let ended = match until_home_locks_or_ends(data_dir, &mut app).await {
        Ok(done) => return done,
        Err(ended) => ended,
    };
    // The app's own start goes on meanwhile: its entry on that list ends with it.
    let limit = std::time::Duration::from_secs(5);
    let stopped = tokio::select! {
        stopped = tokio::time::timeout(limit, runtime.stop_unlisted_apps()) => stopped,
        _ = &mut app => Ok(true),
    };
    if !stopped.unwrap_or(false) {
        tracing::warn!("the app did not end in time; it ends with this command");
    }
    Err(ended)
}

/// What `work` gives, or the reason when Home is locked or gone before that.
pub async fn until_home_locks_or_ends<T>(
    data_dir: &Path,
    work: impl std::future::Future<Output = T>,
) -> anyhow::Result<T> {
    let mut asked = None;
    let done = tokio::select! {
        done = work => Ok(done),
        ended = home_locks_or_ends(data_dir, &mut asked) => Err(ended),
    };
    end_asked(&mut asked).await;
    done
}

/// Ends the session of these questions, if there is one.
async fn end_asked(asked: &mut Option<(RuntimeCoords, Option<String>)>) {
    if let Some((coords, Some(token))) = asked.take() {
        let _ = end_session(&coords, &token).await;
    }
}

/// Waits until Home is locked or gone, and says which. A Home that gives no
/// answer is asked once more, as a new one may just have started. `asked` is the
/// one session for all questions: Home keeps every session it opens.
async fn home_locks_or_ends(
    data_dir: &Path,
    asked: &mut Option<(RuntimeCoords, Option<String>)>,
) -> anyhow::Error {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let mut unanswered = false;
    loop {
        tokio::time::sleep(ASK_HOME_EVERY).await;
        if !only_home_knows_whether_it_is_open(&home).await {
            continue;
        }
        let (open, why) = match running_home(&home).await {
            Some(coords) => {
                let token = asked.take().and_then(|(_, token)| token);
                let (coords, token) = asked.insert((coords, token));
                (home_says_it_is_open(coords, token).await, HOME_SILENT_NOW)
            }
            None => (Err(anyhow::anyhow!("no Home runs")), HOME_ENDED_NOW),
        };
        match open {
            Ok(true) => unanswered = false,
            Ok(false) => return anyhow::anyhow!(HOME_LOCKED_NOW),
            Err(_) if unanswered => return anyhow::anyhow!(why),
            Err(error) => {
                tracing::debug!(%error, "Home did not say whether it is open");
                end_asked(asked).await;
                unanswered = true;
            }
        }
    }
}

/// Whether this Home has a passphrase. This process never opens its keys, so
/// they look locked here for as long as the passphrase exists. A computer that
/// has no Home yet has no passphrase either.
async fn only_home_knows_whether_it_is_open(home: &Path) -> bool {
    let home = home.to_path_buf();
    let locked =
        move || home.try_exists().unwrap_or(true) && crate::shared_files::home_is_locked(&home);
    tokio::task::spawn_blocking(locked).await.unwrap_or(true)
}

/// The Home that a command asks, the same one for all of them: the one with
/// pages, or the one that runs without. Only these two take a passphrase.
pub async fn running_home(home: &Path) -> Option<RuntimeCoords> {
    match read_attachable_runtime_coords(home, AttachableRuntimeKind::Gateway).await {
        Some(coords) => Some(coords),
        None => read_attachable_runtime_coords(home, AttachableRuntimeKind::Operator).await,
    }
}

async fn home_says_it_is_open(
    coords: &RuntimeCoords,
    session: &mut Option<String>,
) -> anyhow::Result<bool> {
    let token = match session {
        Some(token) => token.clone(),
        None => session
            .insert(attach_shell_to_runtime(coords).await?)
            .clone(),
    };
    let state = attach_http_client()?
        .post(require_attach_target(coords)?.join("/api/security/status")?)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;
    let open = state["open"].as_bool();
    open.ok_or_else(|| anyhow::anyhow!("the answer does not say whether Home is open"))
}

/// Whether the running Home is open. The session of this question ends here.
pub async fn ask_whether_home_is_open(coords: &RuntimeCoords) -> anyhow::Result<bool> {
    let mut session = None;
    let open = home_says_it_is_open(coords, &mut session).await;
    if let Some(token) = session {
        let _ = end_session(coords, &token).await;
    }
    open
}

/// Ends a session that this program opened with the attach secret.
pub(crate) async fn end_session(coords: &RuntimeCoords, token: &str) -> anyhow::Result<()> {
    attach_http_client()?
        .post(require_attach_target(coords)?.join("/api/auth/detach")?)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Tells Home that the program of this client session ends, so that its open
/// questions leave the owner's Inbox.
pub async fn take_back_questions(api_url: &str, client_token: &str) -> anyhow::Result<()> {
    attach_http_client()?
        .delete(LoopbackHttpBaseUrl::parse(api_url)?.join("/api/capability/request")?)
        .bearer_auth(client_token)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Exchange the attach secret for short-lived session tokens.
///
/// Calls `/api/auth/attach` twice — once for shell scope, once for client scope.
pub async fn attach_to_runtime(coords: &RuntimeCoords) -> anyhow::Result<AttachTokens> {
    let api_base = require_attach_target(coords)?;
    let client = attach_http_client()?;
    let shell_token = call_attach(&client, &api_base, &coords.attach_secret, "shell").await?;
    let client_token = call_attach(&client, &api_base, &coords.attach_secret, "client").await?;

    Ok(AttachTokens {
        shell_token,
        client_token,
    })
}

pub async fn attach_client_token_to_operator_runtime(
    data_dir: &Path,
) -> anyhow::Result<(RuntimeCoords, String)> {
    let coords_path = runtime_coord_path(data_dir);
    let Some(coords) = read_operator_runtime_coords(&coords_path).await else {
        return Err(operator_runtime_required(data_dir).await);
    };
    if let Some(reason) = operator_runtime_staleness_reason(&coords).await? {
        anyhow::bail!("{}", reason);
    }
    let tokens = attach_to_runtime(&coords).await?;
    Ok((coords, tokens.client_token))
}

pub async fn operator_runtime_staleness_reason(
    coords: &RuntimeCoords,
) -> anyhow::Result<Option<String>> {
    if !coords.is_operator_runtime() {
        return Ok(None);
    }

    let expected_version = env!("ELASTOS_VERSION");
    match runtime_version_from_health(&coords.api_url).await {
        Some(actual) if actual != expected_version => {
            return Ok(Some(format!(
                say!("cli.local_operator_runtime_is_stale_running"),
                actual = actual,
                expected_version = expected_version
            )));
        }
        Some(_) => {}
        None => {
            return Ok(Some(format!(
                say!("cli.local_operator_runtime_version_is_unknown"),
                expected_version = expected_version
            )));
        }
    }

    let expected_binary_sha256 = crate::running_executable::RunningExecutable::current()?.sha256;
    if coords.binary_sha256.is_empty() {
        return Ok(Some(
            say!("cli.local_operator_runtime_fingerprint_is_missing").to_string(),
        ));
    }
    if coords.binary_sha256 != expected_binary_sha256 {
        return Ok(Some(
            say!("cli.local_operator_runtime_binary_changed_on_disk").to_string(),
        ));
    }

    Ok(None)
}

async fn call_attach(
    client: &reqwest::Client,
    api_base: &LoopbackHttpBaseUrl,
    secret: &str,
    scope: &str,
) -> anyhow::Result<String> {
    let url = api_base.join("/api/auth/attach")?;
    let body = serde_json::json!({ "secret": secret, "scope": scope });
    let resp = client.post(url).json(&body).send().await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("attach failed ({}): {}", status, body);
    }

    let json: serde_json::Value = resp.json().await?;
    let token = json["token"].as_str().map(str::to_owned);
    token.ok_or_else(|| anyhow::anyhow!("attach response missing token"))
}

/// Attach Chat to Home or start a managed Runtime.
pub async fn ensure_runtime_for_chat(data_dir: &Path) -> anyhow::Result<RuntimeCoords> {
    if let Some(coords) = reuse_home_runtime_for_chat(data_dir).await {
        return Ok(coords);
    }

    ensure_managed_runtime(
        data_dir,
        RUNTIME_KIND_MANAGED_CHAT,
        managed_chat_allow_resources(),
        "chat",
        None,
    )
    .await
}

async fn reuse_home_runtime_for_chat(data_dir: &Path) -> Option<RuntimeCoords> {
    let coords = read_runtime_coords(&home_runtime_coord_path(data_dir)).await?;
    if coords.runtime_kind != RUNTIME_KIND_MANAGED_HOME {
        return None;
    }

    let expected = env!("ELASTOS_VERSION");
    match runtime_version_from_health(&coords.api_url).await {
        Some(actual) if actual == expected => {
            if runtime_notices_enabled() {
                tell_error!("cli.reusing_local_home_runtime_for_chat");
            }
            Some(coords)
        }
        _ => None,
    }
}

/// Ensure a runtime is running for Home. Like native chat,
/// this is a managed one-terminal bootstrap that hides runtime plumbing from
/// the user-facing home surface.
pub async fn ensure_runtime_for_home(data_dir: &Path) -> anyhow::Result<RuntimeCoords> {
    ensure_runtime_for_home_after(data_dir, None).await
}

/// One terminal's use of the program that Home, Chat and interactive apps of
/// several terminals share while no Home with pages runs.
pub struct TerminalUse(std::fs::File);

impl TerminalUse {
    /// Call it before that program is looked for. If the last terminal is just
    /// ending it, this waits until it is gone.
    pub fn begin(data_dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(data_dir.join("terminal-use.lock"))?;
        file.lock_shared()?;
        Ok(Self(file))
    }

    /// The terminal is left. The program that this process started for it ends
    /// too and gives this Home free. One that was only joined goes on, and so
    /// does one that another terminal still uses.
    pub async fn end(self, data_dir: &Path, coords: &RuntimeCoords) -> anyhow::Result<()> {
        let holder = crate::host_lock::active_host_process(data_dir)?;
        if holder.is_none_or(|holder| holder.pid != coords.pid) {
            return Ok(());
        }
        self.0.unlock()?;
        if self.0.try_lock().is_err() {
            return Ok(());
        }
        #[cfg(unix)]
        gateway_children::end_own_child(coords.pid).await?;
        Ok(())
    }
}

/// A program that is started meanwhile keeps the open file until it runs, so
/// closing ours alone would hold the lock longer, and the last terminal would
/// leave its program behind.
impl Drop for TerminalUse {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// What helps when the program that holds this Home was started for a terminal.
/// A window that is closed does not end it, and nothing else names it.
pub(crate) fn held_for_a_terminal(
    data_dir: &Path,
    holder: &crate::host_lock::HostProcessInfo,
) -> Option<String> {
    let started = [
        (home_runtime_coord_path(data_dir), RUNTIME_KIND_MANAGED_HOME),
        (runtime_coord_path(data_dir), RUNTIME_KIND_MANAGED_CHAT),
    ];
    let named = started.into_iter().any(|(path, kind)| {
        read_private_runtime_coords(&path)
            .is_some_and(|coords| coords.pid == holder.pid && coords.runtime_kind == kind)
    });
    named.then(|| {
        format!(
            say!("cli.home_still_runs_for_a_terminal_process_pid_if"),
            pid = holder.pid
        )
    })
}

/// `early` is the check of the running program, when the caller has begun it.
pub(crate) async fn ensure_runtime_for_home_after(
    data_dir: &Path,
    early: Option<crate::binaries::EarlyAdmission>,
) -> anyhow::Result<RuntimeCoords> {
    let coords = ensure_managed_runtime(
        data_dir,
        RUNTIME_KIND_MANAGED_HOME,
        managed_home_allow_resources(),
        "home",
        early,
    )
    .await?;
    #[cfg(unix)]
    crate::api::home_lock_gateway::open_started_runtime(data_dir, &coords).await?;
    Ok(coords)
}

// Retain the resource lists only as inputs to the managed Runtime reuse
// fingerprint. They confer no rights and are never sent to the child.
fn managed_chat_allow_resources() -> &'static [&'static str] {
    &[
        "elastos://peer/*",
        "elastos://did/*",
        // The capsule bridge maps `Users/self` to the active principal root
        // before policy evaluation and rejects foreign user roots.
        "localhost://Users/*",
    ]
}

pub(crate) fn managed_home_allow_resources() -> &'static [&'static str] {
    &[
        "elastos://peer/*",
        "elastos://did/*",
        // Broad namespace allowance is safe only because the bridge scopes
        // `Users/self` and rejects explicit non-active `Users/<root>` requests.
        "localhost://Users/*",
        "localhost://Local/SharedByLocalUsersAndBots/Home/*",
    ]
}

/// Digest `ensure_managed_runtime` compares with a running Home runtime.
/// A signed release uses its signed digest. A source Home uses the running
/// image. Both sides of a reuse must call this so the bytes cannot drift.
#[cfg(unix)]
pub(crate) fn reuse_binary_sha256(signed_sha: Option<&str>) -> anyhow::Result<String> {
    if let Some(sha) = signed_sha {
        return Ok(sha.to_string());
    }
    Ok(crate::running_executable::RunningExecutable::current()?.sha256)
}

/// The folder itself, also when `folder` leads to it by a link. Home can be
/// started one way and a terminal the other, and both mean the same Home.
#[cfg(unix)]
fn real_folder(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
}

/// Digest of the launch policy. Home reuse accepts a runtime only when the
/// stored digest equals this value for the same allow list and signer.
#[cfg(unix)]
pub(crate) fn managed_runtime_policy_sha256(
    data_dir: &Path,
    allow_resources: &[&str],
    signer_did: &str,
) -> anyhow::Result<String> {
    let policy = serde_json::json!({
        "allow": allow_resources,
        "home_launch_signer_did": signer_did,
        "home_launch_auth_data_dir": real_folder(data_dir).display().to_string(),
    });
    Ok(sha256_bytes(serde_json::to_vec(&policy)?.as_slice()))
}

#[cfg(unix)]
struct ManagedRuntimeStamp {
    binary_sha256: String,
    policy_sha256: String,
    dependency_sha256: String,
    signer_did: String,
}

#[cfg(unix)]
fn stamp_managed_runtime(
    data_dir: &Path,
    admitted: &crate::binaries::AdmittedRuntime,
    allow_resources: &[&str],
) -> anyhow::Result<ManagedRuntimeStamp> {
    let signed_sha = admitted
        .signed_checksum()
        .ok()
        .map(|checksum| checksum.strip_prefix("sha256:").unwrap_or(checksum));
    let signer_did = elastos_identity::runtime_did(data_dir)?;
    Ok(ManagedRuntimeStamp {
        binary_sha256: reuse_binary_sha256(signed_sha)?,
        policy_sha256: managed_runtime_policy_sha256(data_dir, allow_resources, &signer_did)?,
        dependency_sha256: managed_runtime_dependency_sha256(),
        signer_did,
    })
}

fn runtime_notices_enabled() -> bool {
    TERMINAL_HOME.get().is_none()
        && std::env::var("ELASTOS_QUIET_RUNTIME_NOTICES")
            .ok()
            .as_deref()
            != Some("1")
}

/// A managed child has its own Home and shares the gateway's provider binaries.
#[cfg(unix)]
pub fn configure_subordinate_runtime(
    child: &mut std::process::Command,
    data_dir: &Path,
    child_home: &Path,
) {
    child.env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1");
    child.env("ELASTOS_CAPSULE_BIN_DIR", data_dir.join("bin"));
    child.env("HOME", child_home).env(
        "XDG_DATA_HOME",
        managed_runtime_child_xdg_data_home(child_home),
    );
    // Home answers these names for the apps, also when all it has is `did://`.
    child.env(crate::built_webspaces::FOR_APPS, "1");
}

#[cfg(unix)]
fn managed_runtime_command(
    executable: &Path,
    addr: &str,
    runtime_kind: &str,
    binary_sha256: &str,
    policy_sha256: &str,
    dependency_sha256: &str,
) -> std::process::Command {
    let mut child = std::process::Command::new(executable);
    child
        .arg("serve")
        .arg("--addr")
        .arg(addr)
        .env_remove("ELASTOS_POLICY_FILE")
        .env("ELASTOS_RUNTIME_KIND", runtime_kind)
        .env("ELASTOS_RUNTIME_BINARY_SHA256", binary_sha256)
        .env("ELASTOS_RUNTIME_POLICY_SHA256", policy_sha256)
        .env("ELASTOS_RUNTIME_DEPENDENCY_SHA256", dependency_sha256)
        .envs(terminal_home_environment());
    child
}

/// After an update Home answers while its updater still checks the new files and
/// removes the saved copies. The release is not final before that, so no app
/// starts. What a person opens meanwhile waits here for the updater.
#[cfg(unix)]
pub(crate) async fn wait_for_own_update(data_dir: &Path) -> anyhow::Result<()> {
    // Without an installed program there is no update; the start checks say so.
    let source = crate::setup::installed_release_source(data_dir);
    let program = source.ok().flatten();
    let program = program.and_then(|source| crate::binaries::installed_program(&source).ok());
    let Some(program) = program else {
        return Ok(());
    };
    let finishing = || crate::install_transaction::own_update_is_finishing(data_dir, &program);
    let ended = poll_until_ready(
        crate::release_closure::RUNTIME_PUBLICATION_TIMEOUT,
        || Ok(None::<()>),
        || async { (!finishing()).then_some(()) },
    )
    .await?;
    anyhow::ensure!(
        matches!(ended, StartWait::Ready(())),
        say!("cli.home_is_finishing_the_update_try_again_in_a")
    );
    Ok(())
}

/// For a step that reads or copies the whole program, or waits until macOS has looked at it. That
/// takes about a second, and after each start of Home every other request, also the one for the
/// smallest picture of the desktop, stood still for as long as an async thread did it.
pub(crate) fn beside_the_requests<T>(step: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor::MultiThread};
    match Handle::try_current() {
        Ok(here) if here.runtime_flavor() == MultiThread => tokio::task::block_in_place(step),
        _ => step(),
    }
}

#[cfg(unix)]
async fn ensure_managed_runtime(
    data_dir: &Path,
    runtime_kind: &str,
    allow_resources: &[&str],
    surface_name: &str,
    mut early: Option<crate::binaries::EarlyAdmission>,
) -> anyhow::Result<RuntimeCoords> {
    wait_for_own_update(data_dir).await?;
    let coords_path = managed_runtime_coord_path(data_dir, runtime_kind);
    // Home boot can issue concurrent app/system/browser requests. Serialize the
    // check/start sequence across processes so only one managed runtime can be
    // spawned for a runtime data directory.
    // A launch that finds another one at it waits until that one has decided,
    // and then makes every check itself, like the first. What answers meanwhile
    // may be the very Runtime that the other launch is about to replace.
    let give_up = tokio::time::Instant::now() + MANAGED_RUNTIME_START_LOCK_LIFETIME;
    let (admitted, start_guard) = loop {
        // Nothing below runs before the running program has passed its check.
        let admitted = match early.take() {
            Some(early) => early.finish(data_dir).await?,
            None => beside_the_requests(|| crate::binaries::checked_running_runtime(data_dir))?,
        };
        if let ManagedRuntimeStart::Owner(guard) = acquire_managed_runtime_start_lock(data_dir)? {
            break (admitted, guard);
        }
        let marker = managed_runtime_start_lock_path(data_dir);
        let decided = poll_until_ready(
            give_up.saturating_duration_since(tokio::time::Instant::now()),
            || Ok(None::<()>),
            || async {
                (!marker.exists() || managed_runtime_start_marker_is_stale(&marker)).then_some(())
            },
        )
        .await?;
        anyhow::ensure!(
            matches!(decided, StartWait::Ready(())),
            "managed {} runtime start is already in progress but did not become ready within {} seconds",
            surface_name,
            MANAGED_RUNTIME_START_LOCK_LIFETIME.as_secs()
        );
    };
    // Reuse keeps this digest. Holding waits until a spawn.
    let signed_sha = admitted.signed_checksum().ok().map(|checksum| {
        checksum
            .strip_prefix("sha256:")
            .unwrap_or(checksum)
            .to_string()
    });

    // A separate Runtime can only read the shared archive cache. Finish
    // the gateway's cutover under the start lock before reuse or spawn.
    crate::release_closure::RestartArchives::publish_for_runtime(data_dir).await?;
    let stamp = beside_the_requests(|| {
        let stamp = stamp_managed_runtime(data_dir, &admitted, allow_resources)?;
        anyhow::Ok(stamp)
    })?;
    let home_launch_signer_did = stamp.signer_did;
    let policy_sha256 = stamp.policy_sha256;
    let dependency_sha256 = stamp.dependency_sha256;
    // The one comparison for a Runtime that is already there, however it was
    // found: it must have been started from this program, with this policy and
    // these helper programs. This program must still be the installed release.
    let fits = |coords: &RuntimeCoords| -> anyhow::Result<bool> {
        admitted.ensure_still_installed(data_dir)?;
        Ok(coords.binary_sha256 == stamp.binary_sha256
            && coords.policy_sha256 == policy_sha256
            && coords.dependency_sha256 == dependency_sha256)
    };

    // 1. Check for existing runtime (operator-started or previous chat-started)
    if let Some((coords, version)) = read_live_runtime(&coords_path).await {
        if is_managed_user_runtime_kind(&coords.runtime_kind) {
            if coords.runtime_kind != runtime_kind {
                if runtime_notices_enabled() {
                    tell_error!(
                        "cli.managed_runtime_kind_runtime_cannot_satisfy",
                        runtime_kind = managed_runtime_kind_label(&coords.runtime_kind),
                        surface_name = surface_name
                    );
                }
                terminate_managed_chat_runtime(data_dir, &coords, &coords_path).await?;
            } else {
                let expected = env!("ELASTOS_VERSION");
                // Dev-build restart disabled: multiple chat surfaces share the
                // same managed runtime. Restarting would
                // kill all existing sessions. Always reuse the running runtime.
                {
                    // The answer that proved this Runtime alive names its version already.
                    let version = match version {
                        Some(version) => Some(version),
                        None => version_of_answering_runtime(&coords).await?,
                    };
                    match version {
                        Some(actual) if actual == expected => {
                            if fits(&coords)? {
                                let child = managed_runtime_child_home_dir(data_dir, runtime_kind);
                                if let Err(error) = repair_child_app_worker(data_dir, &child) {
                                    tell_error!(
                                        "cli.apps_may_not_start_error",
                                        error = format_args!("{:#}", error)
                                    );
                                }
                                terminate_sibling_managed_runtime_children(
                                    data_dir,
                                    runtime_kind,
                                    coords.pid,
                                );
                                return Ok(coords);
                            }
                            if runtime_notices_enabled() {
                                tell_error!(
                                    "cli.managed_surface_name_runtime_fingerprint",
                                    surface_name = surface_name
                                );
                            }
                            terminate_managed_chat_runtime(data_dir, &coords, &coords_path).await?;
                        }
                        Some(actual) => {
                            if runtime_notices_enabled() {
                                tell_error!(
                                    "cli.managed_surface_name_runtime_is_stale_running",
                                    surface_name = surface_name,
                                    actual = actual,
                                    expected = expected
                                );
                            }
                            terminate_managed_chat_runtime(data_dir, &coords, &coords_path).await?;
                        }
                        // It ended by itself. A new one is started below.
                        None => {}
                    }
                }
            }
        } else {
            admitted.ensure_still_installed(data_dir)?;
            return Ok(coords);
        }
    }

    let subordinate_gateway_host = match crate::host_lock::active_host_process(data_dir)? {
        Some(owner) if gateway_owner_allows_subordinate_managed_runtime(&owner) => true,
        Some(owner) => anyhow::bail!(managed_runtime_lane_conflict_message(surface_name, &owner)),
        None => false,
    };
    let gateway_owner = subordinate_gateway_host
        .then(|| gateway_children::Owner::read(data_dir))
        .transpose()?;
    let child_home_dir =
        subordinate_gateway_host.then(|| managed_runtime_child_home_dir(data_dir, runtime_kind));
    if let Some(child_home_dir) = child_home_dir.as_ref() {
        std::fs::create_dir_all(managed_runtime_child_xdg_data_home(child_home_dir))?;
    }

    if let Some(pid) = own_managed_runtimes(data_dir, runtime_kind).first() {
        if runtime_notices_enabled() {
            tell_error!(
                "cli.managed_surface_name_runtime_is_already",
                surface_name = surface_name,
                pid = pid
            );
        }
        let Some(coords) = wait_for_managed_runtime_ready(
            &coords_path,
            env!("ELASTOS_VERSION"),
            RUNTIME_READY_TIMEOUT,
        )
        .await
        else {
            if own_managed_runtimes(data_dir, runtime_kind).contains(pid) {
                return Err(left_running(*pid));
            }
            anyhow::bail!(
                "managed {} runtime child {} did not become ready within {} seconds",
                surface_name,
                pid,
                RUNTIME_READY_TIMEOUT.as_secs()
            );
        };
        // Another Runtime can have written these coordinates meanwhile. It may
        // be used if it fits.
        if coords.runtime_kind == runtime_kind && fits(&coords)? {
            if own_managed_runtimes(data_dir, runtime_kind).contains(&coords.pid) {
                terminate_sibling_managed_runtime_children(data_dir, runtime_kind, coords.pid);
            }
            drop(start_guard);
            return Ok(coords);
        }
        terminate_managed_chat_runtime(data_dir, &coords, &coords_path).await?;
    }

    if runtime_notices_enabled() {
        tell_error!(
            "cli.no_runtime_found_starting_local_surface_name",
            surface_name = surface_name
        );
    }

    // 2. Check that the minimal host provider binaries exist.
    //    components.json alone is not sufficient — it's written by install.sh before
    //    any provider binaries are installed.
    let mut missing: Vec<&str> = Vec::new();
    for name in MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS
        .iter()
        .chain(MANAGED_RUNTIME_REQUIRED_COMPONENTS.iter())
    {
        if crate::binaries::find_installed_provider_binary(name).is_none() {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        anyhow::bail!(
            say!("cli.to_ascii_uppercase_prerequisites_not"),
            to_ascii_uppercase = surface_name.to_ascii_uppercase(),
            missing = missing.join(", ")
        );
    }

    let managed_addr = reserve_managed_chat_addr().map_err(|e| {
        anyhow::anyhow!(
            say!("cli.failed_to_reserve_managed_runtime_port_value"),
            value = e
        )
    })?;

    // 4. Create log directory
    let log_dir = data_dir.join("logs");
    std::fs::create_dir_all(&log_dir)?;
    let log_path = log_dir.join("runtime.log");
    let log_file = std::fs::File::create(&log_path)
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_create_runtime_log_value"), value = e))?;

    let mut prepared = beside_the_requests(|| {
        admitted.ensure_still_installed(data_dir)?;
        let prepared = admitted.prepare()?;
        anyhow::Ok(prepared)
    })?;
    let binary_sha256 = match signed_sha {
        Some(sha) => sha,
        None => prepared.held_content_sha256().to_string(),
    };
    let mut child = managed_runtime_command(
        prepared.exec_path(),
        &managed_addr,
        runtime_kind,
        &binary_sha256,
        &policy_sha256,
        &dependency_sha256,
    );
    // Only the process that owns this Home opens the door, and only for the
    // Runtime that runs its apps.
    let mut door = match runtime_kind {
        RUNTIME_KIND_MANAGED_HOME => crate::api::home_door::open(data_dir)?,
        _ => None,
    };
    child
        .stdout(std::process::Stdio::from(log_file.try_clone()?))
        .stderr(std::process::Stdio::from(log_file))
        .stdin(match door.as_mut() {
            Some(door) => door.childs_end(),
            None => std::process::Stdio::null(),
        });
    if let Some(child_home_dir) = child_home_dir.as_ref() {
        beside_the_requests(|| {
            sync_managed_runtime_child_components_manifest(data_dir, child_home_dir)
        })?;
        configure_subordinate_runtime(&mut child, data_dir, child_home_dir);
        child.env("ELASTOS_RUNTIME_COORDS_FILE", &coords_path);
        child.env(
            crate::api::gateway::HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV,
            &home_launch_signer_did,
        );
        child.env(
            crate::api::gateway::HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV,
            data_dir,
        );
    }
    if let Some(owner) = gateway_owner.as_ref() {
        owner.configure(&mut child)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        child.process_group(0);
    }
    // Before the lock: macOS may check the program first.
    beside_the_requests(|| prepared.attach_std(&mut child, false))?;
    // Registration and owner retirement share a cross-process lock. There is no
    // await between acquiring this lock and publishing the complete child record.
    let ownership_lock = gateway_owner
        .as_ref()
        .map(|owner| owner.lock_start())
        .transpose()?;
    let child = child
        .spawn()
        .map_err(|e| anyhow::anyhow!(say!("cli.failed_to_start_runtime_value"), value = e))?;
    let mut child =
        gateway_children::StartingChild::new(child, gateway_owner.as_ref(), &coords_path)?;
    drop(ownership_lock);
    if let Some(door) = door {
        door.serve(child.child.id())?;
    }

    if runtime_notices_enabled() {
        tell_error!(
            "cli.runtime_started_pid_id_log_log_path",
            id = child.child.id(),
            log_path = log_path.display()
        );
    }

    let expected_version = env!("ELASTOS_VERSION");

    // 6. Wait for runtime to become ready (coords file + health check)
    let ready = poll_until_ready(
        RUNTIME_READY_TIMEOUT,
        || {
            child.observed_exit().map_err(|e| {
                anyhow::anyhow!(say!("cli.failed_to_check_runtime_status_value"), value = e)
            })
        },
        || managed_runtime_ready(&coords_path, expected_version),
    )
    .await?;
    match ready {
        StartWait::Ready(coords) => {
            terminate_sibling_managed_runtime_children(data_dir, runtime_kind, coords.pid);
            child.ready();
            drop(start_guard);
            // The child adopted the private copy before it became ready.
            // Drop must not delete that directory out from under it.
            prepared.persist_private_copy();
            Ok(coords)
        }
        StartWait::Exited(status) => anyhow::bail!(
            "{}",
            format_runtime_start_exit_message(surface_name, &log_path, status)
        ),
        StartWait::TimedOut => anyhow::bail!(
            "{}",
            format_runtime_start_timeout_message(surface_name, &log_path)
        ),
    }
}

#[cfg(windows)]
async fn ensure_managed_runtime(
    data_dir: &Path,
    _runtime_kind: &str,
    _allow_resources: &[&str],
    _surface_name: &str,
    early: Option<crate::binaries::EarlyAdmission>,
) -> anyhow::Result<RuntimeCoords> {
    if let Some(early) = early {
        early.finish(data_dir).await?;
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "managed Runtime process ownership is unsupported on Windows",
    )
    .into())
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn windows_refuses_managed_runtime_before_start() {
    let temp = tempfile::tempdir().unwrap();
    let error = ensure_managed_runtime(temp.path(), "test", &[], "test", None)
        .await
        .err()
        .unwrap();
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::Unsupported)
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

/// While a step stands still, the only async thread there was goes on with the other requests.
#[cfg(all(test, unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_long_step_holds_up_no_other_request() {
    let (say, heard) = std::sync::mpsc::channel();
    let step = tokio::spawn(async move {
        tokio::spawn(async move { say.send(()).unwrap() });
        beside_the_requests(|| heard.recv_timeout(std::time::Duration::from_secs(20)))
    });
    let answered = step.await.unwrap();
    answered.expect("another request was answered during the step");
}

/// A Runtime of ours that was still starting is taken over only if it passes
/// the comparison every other one passes, and only one of ours is ever ended.
#[cfg(all(test, unix))]
#[tokio::test]
async fn a_runtime_found_starting_is_reused_only_if_it_still_fits() {
    use axum::{routing::get, Json, Router};
    use std::os::unix::process::CommandExt as _;
    if !crate::binaries::run_isolated(
        "runtime_control::a_runtime_found_starting_is_reused_only_if_it_still_fits",
    ) {
        return;
    }
    // This process has no Home of its own, whatever is installed here.
    let empty = tempfile::tempdir().unwrap();
    for name in ["HOME", "XDG_DATA_HOME", "ELASTOS_DATA_DIR", "PATH"] {
        std::env::set_var(name, empty.path());
    }
    for name in [
        "ELASTOS_CAPSULE_BIN_DIR",
        "ELASTOS_LOCALHOST_PROVIDER_BIN",
        "ELASTOS_DID_PROVIDER_BIN",
    ] {
        std::env::remove_var(name);
    }
    let install = crate::binaries::InstallableRuntime::of(&std::env::current_exe().unwrap());
    let sleeping = |kind: &str| {
        std::process::Command::new("/bin/sleep")
            .arg("60")
            .env("ELASTOS_RUNTIME_KIND", kind)
            .process_group(0)
            .spawn()
            .unwrap()
    };
    // Whose coordinates appear, whether a helper program has changed since that
    // one was started, whether another launch is still deciding about it,
    // whether an update comes right after this launch checked its program, and
    // whether this launch comes by a link above Home's folder.
    for (its_own, changed, deciding, updated, by_link) in [
        (true, false, false, false, false),
        (true, true, false, false, false),
        (false, false, false, false, false),
        (false, true, false, false, false),
        (true, false, true, false, false),
        (true, true, true, false, false),
        (true, false, false, true, false),
        (true, false, true, false, true),
        (true, true, true, false, true),
    ] {
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install.path);
        let data = fixture.data.clone();
        let allow = managed_home_allow_resources();
        let _published = publish_gateway_runtime_coords(
            &data,
            RuntimeCoords {
                api_url: "http://127.0.0.1:1".into(),
                attach_secret: "test".into(),
                pid: std::process::id(),
                runtime_kind: RUNTIME_KIND_GATEWAY.into(),
                binary_sha256: String::new(),
                policy_sha256: String::new(),
                dependency_sha256: String::new(),
                generation: "found".into(),
                process_start: String::new(),
                home_url: String::new(),
            },
        )
        .unwrap();
        let owner = gateway_children::Owner::read(&data).unwrap();
        let coords_path = home_runtime_coord_path(&data);
        let child = sleeping(RUNTIME_KIND_MANAGED_HOME);
        let mut child =
            gateway_children::StartingChild::new(child, Some(&owner), &coords_path).unwrap();
        child.ready();
        // It looks the same, but no record names it.
        let mut other = sleeping(RUNTIME_KIND_MANAGED_HOME);
        let pid = if its_own {
            child.child.id()
        } else {
            other.id()
        };

        let health = || async {
            Json(serde_json::json!({"status": "ok", "version": env!("ELASTOS_VERSION")}))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let attach = || async { Json(serde_json::json!({"token": "test"})) };
        let server = Router::new()
            .route("/api/health", get(health))
            .route("/api/auth/attach", axum::routing::post(attach));
        let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });

        // It writes its coordinates only after Home has looked for them once.
        let (home, path) = (data.clone(), coords_path.clone());
        let written = tokio::spawn(async move {
            if !deciding {
                while !home.join("identity/device.key").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            let (_key, did) = elastos_identity::load_or_create_did(&home).unwrap();
            let policy = serde_json::json!({
                "allow": allow,
                "home_launch_signer_did": did,
                "home_launch_auth_data_dir": home.display().to_string(),
            });
            let helpers = managed_runtime_dependency_sha256();
            let coords = serde_json::json!({
                "api_url": api_url,
                "attach_secret": "secret",
                "pid": pid,
                "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
                "binary_sha256":
                    crate::running_executable::RunningExecutable::current().unwrap().sha256,
                "policy_sha256": sha256_bytes(&serde_json::to_vec(&policy).unwrap()),
                "dependency_sha256": if changed { "older helpers".into() } else { helpers },
            });
            let partial = path.with_extension("partial");
            std::fs::write(&partial, serde_json::to_vec(&coords).unwrap()).unwrap();
            std::fs::rename(partial, path).unwrap();
        });
        let other_launch = deciding.then(|| acquire_managed_runtime_start_lock(&data).unwrap());
        let next = crate::installed_release::tests::Fixture::new();
        let update = next.data.clone();
        let early = updated.then(|| {
            crate::binaries::EarlyAdmission::begin_with(&data, move |home| {
                let checked = crate::binaries::checked_running_runtime(home)?;
                for file in [
                    elastos_common::localhost::publisher_release_head_path,
                    elastos_common::localhost::publisher_release_manifest_path,
                    |home: &Path| home.join("sources.json"),
                ] {
                    std::fs::copy(file(&update), file(home))?;
                }
                Ok(checked)
            })
        });
        let links = tempfile::tempdir().unwrap();
        let above = links.path().join("above");
        std::os::unix::fs::symlink(data.parent().unwrap(), &above).unwrap();
        let asked = match by_link {
            true => above.join(data.file_name().unwrap()),
            false => data.clone(),
        };
        let launch =
            ensure_managed_runtime(&asked, RUNTIME_KIND_MANAGED_HOME, allow, "home", early);
        tokio::pin!(launch);
        if let Some(other_launch) = other_launch {
            assert!(matches!(other_launch, ManagedRuntimeStart::Owner(_)));
            written.await.unwrap();
            let early = tokio::time::timeout(Duration::from_secs(2), &mut launch).await;
            assert!(early.is_err(), "it did not wait for the other launch");
            assert!(child.child.try_wait().unwrap().is_none());
            drop(other_launch);
        } else {
            tokio::spawn(written);
        }
        let found = launch.await;
        match (its_own, changed) {
            (_, false) if updated => {
                let error = found.expect_err("used after another release was installed");
                assert!(
                    error.to_string().contains("not the installed release"),
                    "{error:#}"
                );
            }
            (_, false) => assert_eq!(found.unwrap().pid, pid),
            // It is ended, and Home goes on to start a new one. This Home has
            // no helper programs, so it says so instead.
            (true, true) => {
                let error = found.expect_err("an outdated Runtime was reused");
                let said = error.to_string();
                assert!(said.contains("prerequisites not installed"), "{error:#}");
            }
            (false, true) => {
                let error = found.expect_err("an outdated Runtime was reused");
                assert!(
                    error.to_string().contains(&format!("`kill {pid}`")),
                    "{error:#}"
                );
                // Asked again, Home finds the same coordinates at once.
                assert!(coords_path.exists());
                let again =
                    ensure_managed_runtime(&data, RUNTIME_KIND_MANAGED_HOME, allow, "home", None);
                let error = again.await.expect_err("an outdated Runtime was reused");
                assert!(
                    error.to_string().contains(&format!("`kill {pid}`")),
                    "{error:#}"
                );
            }
        }
        server.abort();
        let ended = child.child.try_wait().unwrap().is_some();
        assert_eq!(ended, its_own && changed);
        assert!(other.try_wait().unwrap().is_none(), "one that is not ours");
        for child in [&mut child.child, &mut other] {
            let _ = child.kill();
            child.wait().unwrap();
        }
    }
}

/// The Runtime of the open apps answers twice at once, and then not in time. It
/// goes on running and is asked again. Only an answer ends it, and only one
/// that names another version. While it stays silent, a second try says the same
/// as the first.
#[cfg(all(test, unix))]
#[tokio::test]
async fn a_late_answer_does_not_end_the_runtime_of_the_open_apps() {
    use axum::{response::IntoResponse as _, routing::get, Json, Router};
    use std::os::unix::process::CommandExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    if !crate::binaries::run_isolated(
        "runtime_control::a_late_answer_does_not_end_the_runtime_of_the_open_apps",
    ) {
        return;
    }
    // This process has no Home of its own, whatever is installed here. Where
    // Home goes on to start a new Runtime, it says that its programs are missing.
    let empty = tempfile::tempdir().unwrap();
    for name in ["HOME", "XDG_DATA_HOME", "ELASTOS_DATA_DIR", "PATH"] {
        std::env::set_var(name, empty.path());
    }
    for name in [
        "ELASTOS_CAPSULE_BIN_DIR",
        "ELASTOS_LOCALHOST_PROVIDER_BIN",
        "ELASTOS_DID_PROVIDER_BIN",
    ] {
        std::env::remove_var(name);
    }
    #[derive(Clone, Copy, Debug)]
    enum Then {
        SameVersion,
        AnotherVersion,
        Ends,
        Silent,
    }
    let install = crate::binaries::InstallableRuntime::of(&std::env::current_exe().unwrap());
    let mut wrong = Vec::new();
    for then in [
        Then::SameVersion,
        Then::AnotherVersion,
        Then::Ends,
        Then::Silent,
    ] {
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install.path);
        let data = fixture.data.clone();
        let allow = managed_home_allow_resources();
        let coords = |api_url: String, pid: u32, runtime_kind: &str| RuntimeCoords {
            api_url,
            attach_secret: "secret".into(),
            pid,
            runtime_kind: runtime_kind.into(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: "open apps".into(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let nowhere = "http://127.0.0.1:1".to_string();
        let gateway = coords(nowhere, std::process::id(), RUNTIME_KIND_GATEWAY);
        let _published = publish_gateway_runtime_coords(&data, gateway).unwrap();
        let owner = gateway_children::Owner::read(&data).unwrap();
        let coords_path = home_runtime_coord_path(&data);
        let child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child =
            gateway_children::StartingChild::new(child, Some(&owner), &coords_path).unwrap();
        child.ready();
        let pid = child.child.id();

        let asked = AtomicUsize::new(0);
        let health = std::sync::Arc::new(move || {
            let version = match (asked.fetch_add(1, Ordering::SeqCst), then) {
                // Well, but this answer names no version, so Home asks once more.
                (0, _) => Some(None),
                (2.., Then::SameVersion) => Some(Some(env!("ELASTOS_VERSION"))),
                (2.., Then::AnotherVersion) => Some(Some("0.0.1")),
                (1, Then::Ends) => {
                    // SAFETY: a signal to this test's own child, not collected yet.
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                    None
                }
                (1, Then::Silent) => {
                    // No answer comes any more, so the clock may run ahead.
                    tokio::time::pause();
                    None
                }
                _ => None,
            };
            let answer = version.map(|version| {
                Json(serde_json::json!({"status": "ok", "version": version})).into_response()
            });
            async move {
                match answer {
                    Some(answer) => answer,
                    None => std::future::pending().await,
                }
            }
        });
        let attach = || async { Json(serde_json::json!({"token": "test"})) };
        let server = Router::new()
            .route("/api/health", get(move || health()))
            .route("/api/auth/attach", axum::routing::post(attach));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let (_key, did) = elastos_identity::load_or_create_did(&data).unwrap();
        let running = RuntimeCoords {
            binary_sha256: fixture.binary_sha256(),
            policy_sha256: managed_runtime_policy_sha256(&data, allow, &did).unwrap(),
            dependency_sha256: managed_runtime_dependency_sha256(),
            ..coords(api_url, pid, RUNTIME_KIND_MANAGED_HOME)
        };
        write_runtime_coords(&coords_path, &running).unwrap();

        let started = tokio::time::Instant::now();
        let launch =
            || ensure_managed_runtime(&data, RUNTIME_KIND_MANAGED_HOME, allow, "home", None);
        let found = launch()
            .await
            .map(|found| found.pid)
            .map_err(|error| format!("{error:#}"));
        let waited = started.elapsed();
        let mut again = None;
        if matches!(then, Then::Silent) {
            again = launch().await.err();
            tokio::time::resume();
        }
        server.abort();
        let ended = child.child.try_wait().unwrap().is_some();
        let _ = child.child.kill();
        child.child.wait().unwrap();
        let said = |words: &str| found.as_ref().is_err_and(|error| error.contains(words));
        let starts_a_new_one = said("prerequisites not installed");
        let right = match then {
            Then::SameVersion => !ended && found == Ok(pid),
            Then::AnotherVersion => ended && starts_a_new_one,
            Then::Ends => starts_a_new_one && waited < RUNTIME_READY_TIMEOUT / 2,
            Then::Silent => {
                !ended
                    && said("It was left running")
                    && waited >= RUNTIME_READY_TIMEOUT
                    && again
                        .as_ref()
                        .is_some_and(|error| error.is::<RuntimeLeftRunning>())
            }
        };
        if !right || managed_runtime_start_lock_path(&data).exists() {
            wrong.push(format!(
                "{then:?}: ended {ended}, {found:?} after {waited:?}, then {again:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The launch's other work ends first, and a Runtime is there that answers.
/// Home still waits for the check of its own program, and then refuses,
/// because that program is not the one its release was signed for.
#[cfg(all(test, unix))]
#[tokio::test]
async fn a_changed_program_is_refused_although_everything_else_is_ready() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Signed for another program than the one that runs here.
    let fixture = crate::installed_release::tests::Fixture::new();
    let data = fixture.data.clone();
    let asked = std::sync::Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let server = axum::Router::new().fallback(move || {
        count.fetch_add(1, Ordering::SeqCst);
        async { axum::Json(serde_json::json!({"version": env!("ELASTOS_VERSION"), "token": "t"})) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coords_path = home_runtime_coord_path(&data);
    let coords = serde_json::json!({
        "api_url": format!("http://{}", listener.local_addr().unwrap()),
        "attach_secret": "secret",
        "pid": std::process::id(),
        "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
    });
    std::fs::write(&coords_path, serde_json::to_vec(&coords).unwrap()).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    assert!(
        read_runtime_coords(&coords_path).await.is_some(),
        "it answers"
    );
    asked.store(0, Ordering::SeqCst);

    let (go, wait) = std::sync::mpsc::channel::<()>();
    let early = crate::binaries::EarlyAdmission::begin_with(&data, move |home| {
        wait.recv().unwrap();
        crate::binaries::checked_running_runtime(home)
    });
    let home = data.clone();
    let launch =
        tokio::spawn(async move { ensure_runtime_for_home_after(&home, Some(early)).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!launch.is_finished(), "Home went on without the result");
    assert_eq!(asked.load(Ordering::SeqCst), 0, "the Runtime was asked");
    assert!(!data.join("identity").exists());
    go.send(()).unwrap();
    let error = launch
        .await
        .unwrap()
        .expect_err("a changed program was used");
    assert!(
        format!("{error:#}").contains("running binary is not the installed release"),
        "{error:#}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert!(!data.join("managed-runtime-start.lock").exists());
    server.abort();

    // A result for one Home is none for another.
    let other = tempfile::tempdir().unwrap();
    let early = crate::binaries::EarlyAdmission::begin(&data);
    let error = ensure_runtime_for_home_after(other.path(), Some(early)).await;
    let error = format!("{:#}", error.unwrap_err());
    assert!(error.contains("checked for another Home"), "{error}");
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn ensure_managed_runtime_refuses_a_changed_runtime_before_exec() {
    if !crate::binaries::run_isolated(
        "runtime_control::ensure_managed_runtime_refuses_a_changed_runtime_before_exec",
    ) {
        return;
    }
    let source = include_str!("runtime_control.rs");
    // Stop at each top-level closing brace so this test cannot match its own needles.
    let function = |signature: &str| {
        source
            .split_once(signature)
            .and_then(|(_, rest)| rest.split_once("\n}"))
            .unwrap_or_else(|| panic!("missing function {signature}"))
            .0
    };
    let stamp = function("\nfn stamp_managed_runtime(");
    assert!(
        stamp.contains("runtime_did(data_dir)?"),
        "stamp_managed_runtime must load the device identity"
    );
    let body = function("\nasync fn ensure_managed_runtime(");
    let pos = |needle: &str| {
        body.find(needle)
            .unwrap_or_else(|| panic!("ensure_managed_runtime lost {needle}"))
    };
    let door = pos("checked_running_runtime(data_dir)");
    let lock = pos("acquire_managed_runtime_start_lock(data_dir)?");
    let identity = pos("stamp_managed_runtime(data_dir, &admitted, allow_resources)?");
    let prerequisite = pos("say!(\"cli.to_ascii_uppercase_prerequisites_not\")");
    let ready = pos("StartWait::Ready");
    let persist = pos("persist_private_copy()");
    let exited = pos("StartWait::Exited");
    assert!(
        door < lock && lock < identity && identity < prerequisite,
        "admission must precede the lock, the identity write, and the prerequisite check"
    );
    assert!(
        ready < persist && persist < exited,
        "the private copy is kept only after the child is ready"
    );
    let fixture = crate::installed_release::tests::Fixture::new();
    fixture.substitute_runtime();
    let bins = tempfile::tempdir().unwrap();
    for name in ["localhost-provider", "did-provider"] {
        let path = bins.path().join(name);
        std::fs::write(&path, b"provider").unwrap();
        let key = format!(
            "ELASTOS_{}_BIN",
            name.to_ascii_uppercase().replace('-', "_")
        );
        std::env::set_var(&key, &path);
    }
    let error = ensure_managed_runtime(
        &fixture.data,
        "managed-home",
        &["localhost://Users/*"],
        "home",
        None,
    )
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("Installed artifact differs from its signed checksum"),
        "{message}"
    );
    assert!(
        !message.contains("prerequisites not installed"),
        "{message}"
    );
    assert!(!fixture.data.join("identity").join("device.key").exists());
    assert!(!fixture.data.join("managed-runtime-start.lock").exists());
    assert!(!fixture.data.join("logs").exists());
    assert!(!fixture.data.join("policy").exists());
    assert!(!fixture.data.join("did").exists());
}

#[cfg(all(unix, test))]
struct KillChild(std::process::Child);

#[cfg(all(unix, test))]
impl Drop for KillChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

#[cfg(all(unix, test))]
#[tokio::test]
async fn reuse_makes_no_private_copy() {
    if !crate::binaries::run_isolated("runtime_control::reuse_makes_no_private_copy") {
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let install = crate::binaries::InstallableRuntime::of(&exe);
    let fixture = crate::installed_release::tests::Fixture::bound_to(&install.path);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route(
            "/api/health",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "status": "ok",
                    "version": env!("ELASTOS_VERSION"),
                }))
            }),
        )
        // A reused runtime proves itself by its attach secret (a blank one never does).
        .route(
            "/api/auth/attach",
            axum::routing::post(|| async { axum::Json(serde_json::json!({ "token": "t" })) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let health = format!("http://{addr}/api/health");
    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..50 {
        if client
            .get(&health)
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(ready, "health server did not accept a connection");
    let (_key, did) = elastos_identity::load_or_create_did(&fixture.data).unwrap();
    let allow = managed_home_allow_resources();
    // Written out here, so a change to the stored policy text is noticed.
    let policy = serde_json::json!({
        "allow": allow,
        "home_launch_signer_did": did,
        "home_launch_auth_data_dir": fixture.data.display().to_string(),
    });
    let policy_sha256 = sha256_bytes(serde_json::to_vec(&policy).unwrap().as_slice());
    let sleeper = KillChild(
        std::process::Command::new("/bin/sleep")
            .arg("300")
            .spawn()
            .unwrap(),
    );
    let coords = RuntimeCoords {
        api_url: format!("http://{addr}"),
        attach_secret: "reuse-fixture-secret".to_string(),
        pid: sleeper.0.id(),
        runtime_kind: RUNTIME_KIND_MANAGED_HOME.to_string(),
        binary_sha256: fixture.binary_sha256(),
        policy_sha256,
        dependency_sha256: managed_runtime_dependency_sha256(),
        generation: String::new(),
        process_start: String::new(),
        home_url: String::new(),
    };
    std::fs::write(
        managed_runtime_coord_path(&fixture.data, RUNTIME_KIND_MANAGED_HOME),
        serde_json::to_vec(&coords).unwrap(),
    )
    .unwrap();
    let readonly = crate::binaries::ReadonlyTemp::enter();
    let result = ensure_managed_runtime(
        &fixture.data,
        RUNTIME_KIND_MANAGED_HOME,
        managed_home_allow_resources(),
        "home",
        None,
    )
    .await;
    drop(readonly);
    drop(sleeper);
    server.abort();
    result.expect("reuse must admit without a private copy");
}

#[cfg(any(unix, test))]
async fn managed_runtime_ready(
    coords_path: &Path,
    expected_version: &str,
) -> Option<RuntimeCoords> {
    let coords = read_runtime_coords(coords_path).await?;
    match runtime_version_from_health(&coords.api_url).await {
        Some(actual) if actual == expected_version => Some(coords),
        _ => None,
    }
}

#[cfg(unix)]
fn format_runtime_start_exit_message(
    surface_name: &str,
    log_path: &Path,
    status: ExitStatus,
) -> String {
    let exit = status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".to_string());

    if let Some(summary) = summarize_runtime_start_failure(log_path) {
        format!(
            "{} runtime exited before becoming ready (exit {}).\n{}\nCheck log: {}",
            surface_name,
            exit,
            summary,
            log_path.display()
        )
    } else {
        format!(
            "{} runtime exited before becoming ready (exit {}).\nCheck log: {}",
            surface_name,
            exit,
            log_path.display()
        )
    }
}

#[cfg(unix)]
fn format_runtime_start_timeout_message(surface_name: &str, log_path: &Path) -> String {
    if let Some(summary) = summarize_runtime_start_failure(log_path) {
        format!(
            "{} runtime did not become ready within {} seconds.\n{}\nCheck log: {}",
            surface_name,
            RUNTIME_READY_TIMEOUT.as_secs(),
            summary,
            log_path.display()
        )
    } else {
        format!(
            "{} runtime did not become ready within {} seconds.\nCheck log: {}",
            surface_name,
            RUNTIME_READY_TIMEOUT.as_secs(),
            log_path.display()
        )
    }
}

fn sha256_bytes(bytes: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(bytes))
}

pub(crate) fn sha256_file(path: &Path) -> anyhow::Result<String> {
    crate::running_executable::sha256_of_file(&mut std::fs::File::open(path)?)
}

/// After `elastos setup` repaired the app worker, give the running child
/// Runtime its copy again. The child checks its own manifest at every launch, so
/// no restart is needed, and the apps that run in it keep running.
#[cfg(unix)]
fn repair_child_app_worker(data_dir: &Path, child_home: &Path) -> anyhow::Result<()> {
    let child = managed_runtime_child_data_dir(child_home);
    let named_by_child =
        |path: &Path| crate::setup::verify_replacement_binary(&child, APP_WORKER, path).is_ok();
    let (from, to) = (
        data_dir.join("bin").join(APP_WORKER),
        child.join("bin").join(APP_WORKER),
    );
    if !child.join("components.json").is_file() || named_by_child(&to) || !named_by_child(&from) {
        return Ok(());
    }
    Ok(replace_program(&from, &to)?)
}

/// Give a program a new file under its old name. A launch sees the old file or
/// the whole new one, and a program that still runs keeps the file it runs from.
#[cfg(any(unix, test))]
fn replace_program(from: &Path, to: &Path) -> std::io::Result<()> {
    let whole = to.with_extension("new");
    // A copy that a stopped start left there may be read-only.
    match std::fs::remove_file(&whole) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::fs::copy(from, &whole)?;
    std::fs::rename(whole, to)
}

#[cfg(unix)]
pub(crate) fn managed_runtime_dependency_sha256() -> String {
    let mut input = String::new();
    for name in MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS
        .iter()
        .chain(MANAGED_RUNTIME_REQUIRED_COMPONENTS.iter())
    {
        input.push_str(name);
        input.push('\n');
        match crate::binaries::find_installed_provider_binary(name) {
            Some(path) => {
                input.push_str(&path.display().to_string());
                input.push('\n');
                match sha256_file(&path) {
                    Ok(hash) => input.push_str(&hash),
                    Err(err) => input.push_str(&format!("unreadable:{err}")),
                }
            }
            None => input.push_str("missing"),
        }
        input.push('\n');
    }
    sha256_bytes(input.as_bytes())
}

#[cfg(unix)]
fn summarize_runtime_start_failure(log_path: &Path) -> Option<String> {
    let contents = std::fs::read_to_string(log_path).ok()?;
    summarize_runtime_start_failure_contents(&contents)
}

#[cfg(any(unix, test))]
fn summarize_runtime_start_failure_contents(contents: &str) -> Option<String> {
    let last_line = contents
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;

    if last_line.contains("failed checksum verification against")
        && last_line.contains("components.json")
    {
        return Some(format!(
            say!("cli.installed_core_components_are_out_of_sync"),
            last_line = last_line
        ));
    }

    if contents.contains("Installed artifact differs from its signed checksum") {
        return Some(format!(
            say!("cli.the_managed_runtime_is_still_on_the_release"),
            last_line = last_line
        ));
    }

    Some(format!(
        say!("cli.last_runtime_error_last_line"),
        last_line = last_line
    ))
}

#[cfg(unix)]
fn reserve_managed_chat_addr() -> std::io::Result<String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    Ok(format!("127.0.0.1:{}", addr.port()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};

    // A Runtime on a Jetson is ready after 49-79 s; every managed start waits
    // RUNTIME_READY_TIMEOUT for it, and stops waiting once that budget is spent.
    #[tokio::test(start_paused = true)]
    async fn managed_start_waits_the_shared_budget_for_a_slow_runtime() {
        let started = tokio::time::Instant::now();
        let slow = Duration::from_secs(79);
        let ready = poll_until_ready(
            RUNTIME_READY_TIMEOUT,
            || Ok(None::<()>),
            || async move { (started.elapsed() >= slow).then_some("coords") },
        )
        .await
        .unwrap();
        assert!(matches!(ready, StartWait::Ready("coords")));
        assert!(started.elapsed() >= slow);

        let started = tokio::time::Instant::now();
        let never = poll_until_ready(
            RUNTIME_READY_TIMEOUT,
            || Ok(None::<()>),
            || async { None::<()> },
        )
        .await
        .unwrap();
        assert!(matches!(never, StartWait::TimedOut));
        let waited = started.elapsed();
        assert!(waited >= RUNTIME_READY_TIMEOUT);
        assert!(waited < RUNTIME_READY_TIMEOUT + Duration::from_secs(1));

        let mut polls = 0;
        let exited = poll_until_ready(
            RUNTIME_READY_TIMEOUT,
            || {
                polls += 1;
                Ok((polls == 3).then_some(1))
            },
            || async { None::<()> },
        )
        .await
        .unwrap();
        assert!(matches!(exited, StartWait::Exited(1)));
    }

    fn age_marker(path: &Path, age: Duration) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_lock_covers_publication_setup_and_readiness() {
        use crate::install_transaction::InstallationGuard;
        use crate::release_closure::RestartArchives;
        use crate::setup::release_closure_tests::{installed_without_archives, transport};
        use tokio::time::{timeout, Instant};

        let (home, _, served) = installed_without_archives().await;
        let writer = InstallationGuard::acquire(&home.data).unwrap();
        let _archives = transport::FILES
            .scope(served, RestartArchives::prepare(&home.data))
            .await
            .unwrap();
        let ManagedRuntimeStart::Owner(owner) =
            acquire_managed_runtime_start_lock(&home.data).unwrap()
        else {
            panic!("first launch must own the lock");
        };
        tokio::time::pause();
        let start = Instant::now();
        let publish = RestartArchives::publish_for_runtime(&home.data);
        tokio::pin!(publish);
        timeout(Duration::from_secs(19), &mut publish)
            .await
            .expect_err("the owner is still waiting for the writer");
        let second_launch = || {
            assert!(matches!(
                acquire_managed_runtime_start_lock(&home.data).unwrap(),
                ManagedRuntimeStart::Waiter
            ));
        };
        second_launch();
        drop(writer);
        publish.await.unwrap();

        // File timestamps use wall time. Include the publication delay when
        // simulating the end of setup and the full readiness wait.
        let age = start.elapsed() + Duration::from_secs(30) + RUNTIME_READY_TIMEOUT;
        age_marker(&owner.path, age);
        second_launch();
        drop(owner);
        assert!(!managed_runtime_start_lock_path(&home.data).exists());
    }

    /// Home starts a program while one of two terminals is left. The program has
    /// the open file until it runs, and is no terminal that still uses Home.
    #[test]
    fn a_program_that_starts_meanwhile_uses_no_terminal() {
        let home = tempfile::tempdir().unwrap();
        let last = TerminalUse::begin(home.path()).unwrap();
        let left = TerminalUse::begin(home.path()).unwrap();
        let of_the_child = left.0.try_clone().unwrap();
        last.0.unlock().unwrap();
        assert!(last.0.try_lock().is_err(), "the other terminal is there");
        drop(left);
        assert!(last.0.try_lock().is_ok(), "nobody else is there any more");
        drop(of_the_child);
    }

    #[test]
    fn start_lock_old_owner_leaves_the_replacement_marker_intact() {
        let data = tempfile::tempdir().unwrap();
        let acquire = || acquire_managed_runtime_start_lock(data.path()).unwrap();
        let ManagedRuntimeStart::Owner(old) = acquire() else {
            panic!("first launch must own the lock");
        };
        age_marker(
            &old.path,
            MANAGED_RUNTIME_START_LOCK_LIFETIME + Duration::from_secs(1),
        );
        let ManagedRuntimeStart::Owner(new) = acquire() else {
            panic!("the expired marker must be replaced");
        };
        let path = managed_runtime_start_lock_path(data.path());
        let marker = std::fs::read(&path).unwrap();
        drop(old);
        assert_eq!(std::fs::read(&path).unwrap(), marker);
        assert!(matches!(acquire(), ManagedRuntimeStart::Waiter));
        drop(new);
        assert!(!path.exists());
    }

    // A start that is still waiting for a slow Runtime keeps its lock; only a
    // marker older than the whole start is taken over.
    #[test]
    fn start_lock_outlives_a_slow_owner_and_expires_after_the_budget() {
        let data = tempfile::tempdir().unwrap();
        let path = managed_runtime_start_lock_path(data.path());
        let ManagedRuntimeStart::Owner(_owner) =
            acquire_managed_runtime_start_lock(data.path()).unwrap()
        else {
            panic!("first start must own the lock");
        };
        age_marker(&path, RUNTIME_READY_TIMEOUT - Duration::from_secs(1));
        assert!(matches!(
            acquire_managed_runtime_start_lock(data.path()).unwrap(),
            ManagedRuntimeStart::Waiter
        ));
        age_marker(
            &path,
            MANAGED_RUNTIME_START_LOCK_LIFETIME + Duration::from_secs(1),
        );
        assert!(matches!(
            acquire_managed_runtime_start_lock(data.path()).unwrap(),
            ManagedRuntimeStart::Owner(_)
        ));
    }

    // A Home that was ended in the middle of a launch leaves its marker. The next
    // Home drops it, so its first launch owns the start at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_new_home_drops_the_start_marker_of_an_ended_launch() {
        let data = tempfile::tempdir().unwrap();
        let path = managed_runtime_start_lock_path(data.path());
        let ManagedRuntimeStart::Owner(running) =
            acquire_managed_runtime_start_lock(data.path()).unwrap()
        else {
            panic!("first launch must own the lock");
        };
        let written = std::fs::read(&path).unwrap();
        stop_earlier_home_runtime(data.path()).await;
        let kept = "a launch that still runs keeps its marker";
        assert_eq!(std::fs::read(&path).unwrap(), written, "{kept}");
        let marker = |pid: u32, start: Option<&str>| {
            let mut marker: serde_json::Value = serde_json::from_slice(&written).unwrap();
            marker["pid"] = pid.into();
            match start {
                Some(start) => marker["process_start"] = start.into(),
                None => drop(marker.as_object_mut().unwrap().remove("process_start")),
            }
            serde_json::to_vec(&marker).unwrap()
        };
        let mut ended = std::process::Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        // Its parent has not asked about this one.
        let mut unasked = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let unasked_start = gateway_children::process_start(unasked.id()).unwrap();
        unasked.kill().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while pid_is_alive(unasked.id()) {
            assert!(std::time::Instant::now() < deadline, "it has ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        let own = std::process::id();
        for (case, left) in [
            ("ended", marker(ended.id(), Some("an ended start"))),
            ("unasked", marker(unasked.id(), Some(&unasked_start))),
            (
                "the number is in use again",
                marker(own, Some("an earlier start")),
            ),
            ("cut", written[..written.len() / 2].to_vec()),
            ("empty", Vec::new()),
        ] {
            std::fs::write(&path, left).unwrap();
            stop_earlier_home_runtime(data.path()).await;
            assert!(!path.exists(), "{case}");
        }
        // An earlier version wrote no start. Its process may still be at work.
        std::fs::write(&path, marker(own, None)).unwrap();
        stop_earlier_home_runtime(data.path()).await;
        assert!(path.exists());
        drop(running);
        unasked.wait().unwrap();
    }

    /// Home waits no longer than its Runtime takes to end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_runtime_that_home_started_is_ended_without_a_second_signal() {
        let data = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let coords: RuntimeCoords = serde_json::from_value(serde_json::json!({
            "api_url": "http://127.0.0.1:1", "pid": child.id(),
            "attach_secret": "test", "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
        }))
        .unwrap();
        let asked = std::time::Instant::now();
        end_named_runtime(&coords, &data.path().join("coords.json")).await;
        let took = asked.elapsed();
        assert!(!pid_is_alive(child.id()));
        // Asking first and then forcing takes at least 5 seconds.
        assert!(took < Duration::from_secs(5), "{took:?}");
        child.wait().unwrap();
    }

    #[test]
    fn runtime_start_failure_summary_surfaces_setup_guidance_for_checksum_mismatch() {
        let summary = summarize_runtime_start_failure_contents(
            "2026-03-24T00:00:00Z  INFO boot\nError: installed component 'localhost-provider' at /tmp/x failed checksum verification against /tmp/components.json",
        )
        .unwrap();

        assert!(summary.contains("Run `elastos setup` to reconcile"));
        assert!(
            summary.contains("Last runtime error: Error: installed component 'localhost-provider'")
        );
    }

    #[test]
    fn runtime_start_failure_summary_uses_last_nonempty_line() {
        let summary = summarize_runtime_start_failure_contents(
            "line one\n\nError: something else went wrong\n",
        )
        .unwrap();

        assert_eq!(
            summary,
            "Last runtime error: Error: something else went wrong"
        );
    }

    #[tokio::test]
    async fn runtime_version_from_health_returns_reported_version() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api/health",
            get(|| async {
                Json(serde_json::json!({
                    "status": "ok",
                    "version": "0.20.0-rc99",
                }))
            }),
        );

        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let version = runtime_version_from_health(&format!("http://{}", addr)).await;
        assert_eq!(version.as_deref(), Some("0.20.0-rc99"));
        let made = crate::tls_provider::LOOPBACK_CLIENTS.get();
        let again = runtime_version_from_health(&format!("http://{}", addr)).await;
        assert_eq!(again, version);
        assert_eq!(crate::tls_provider::LOOPBACK_CLIENTS.get(), made);

        server.abort();
    }

    #[tokio::test]
    async fn runtime_version_from_health_rejects_non_loopback_url() {
        let version = runtime_version_from_health("https://example.com").await;
        assert!(version.is_none());
    }

    #[tokio::test]
    async fn managed_runtime_ready_requires_runtime_health() {
        let temp_dir = tempfile::tempdir().unwrap();
        let coords_path = temp_dir.path().join("runtime-coords.json");
        std::fs::write(
            &coords_path,
            serde_json::to_vec_pretty(&serde_json::json!({
                "api_url": "http://127.0.0.1:9",
                "attach_secret": "secret",
                "pid": 1,
                "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
                "binary_sha256": "",
                "policy_sha256": "",
            }))
            .unwrap(),
        )
        .unwrap();

        let ready = managed_runtime_ready(&coords_path, env!("ELASTOS_VERSION")).await;
        assert!(ready.is_none());
    }

    /// Pid 0 names this process group, not one process. A coordinates file
    /// that names it is removed, for a non-loopback URL and for a loopback URL.
    #[tokio::test]
    async fn a_pid_that_names_no_process_is_not_a_live_owner() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad-url.json");
        std::fs::write(
            &bad,
            br#"{"api_url":"http://192.0.2.1:9","attach_secret":"dummy-fixture","pid":0}"#,
        )
        .unwrap();
        let good = dir.path().join("good-url.json");
        std::fs::write(
            &good,
            br#"{"api_url":"http://127.0.0.1:9","attach_secret":"dummy-fixture","pid":0}"#,
        )
        .unwrap();
        assert!(read_runtime_coords(&bad).await.is_none());
        assert!(read_runtime_coords(&good).await.is_none());
        assert!(
            !bad.try_exists().unwrap(),
            "pid 0 with a bad URL was left in place"
        );
        assert!(
            !good.try_exists().unwrap(),
            "pid 0 with a loopback URL was left in place"
        );
    }

    /// The dead owner's bytes were judged, then the file was replaced. The
    /// replacement is kept.
    #[tokio::test]
    async fn a_coords_file_replaced_after_the_read_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coords.json");
        let judged = br#"{"api_url":"http://127.0.0.1:9","attach_secret":"judged","pid":0}"#;
        let replacement =
            br#"{"api_url":"http://127.0.0.1:9","attach_secret":"live-owner","pid":1}"#;
        std::fs::write(&path, judged).unwrap();
        let pause = super::arm_coords_before_remove(&path);
        let path_for_read = path.clone();
        let task = tokio::spawn(async move { read_runtime_coords(&path_for_read).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), pause.entered.notified())
            .await
            .expect("coords validation did not pause before remove");
        std::fs::write(&path, replacement).unwrap();
        pause.release.notify_one();
        let read = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .expect("coords read did not finish")
            .expect("coords read task panicked");
        assert!(read.is_none());
        assert!(
            std::fs::read(&path).ok().as_deref() == Some(replacement.as_slice()),
            "a coordinates file replaced after the read was removed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_runtime_ready_accepts_matching_health() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/health",
                get(|| async {
                    Json(serde_json::json!({
                        "status": "ok",
                        "version": env!("ELASTOS_VERSION"),
                    }))
                }),
            )
            .route(
                "/api/auth/attach",
                axum::routing::post(|| async {
                    Json(serde_json::json!({
                        "session_type": "client",
                        "token": "test-token",
                    }))
                }),
            );

        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let temp_dir = tempfile::tempdir().unwrap();
        let coords_path = temp_dir.path().join("runtime-coords.json");
        std::fs::write(
            &coords_path,
            serde_json::to_vec_pretty(&serde_json::json!({
                "api_url": format!("http://{}", addr),
                "attach_secret": "secret",
                "pid": 1,
                "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
                "binary_sha256": "",
                "policy_sha256": "",
            }))
            .unwrap(),
        )
        .unwrap();

        let mut ready = None;
        for _ in 0..20 {
            ready = managed_runtime_ready(&coords_path, env!("ELASTOS_VERSION")).await;
            if ready.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        server.abort();
        assert!(ready.is_some());
    }

    #[tokio::test]
    async fn read_runtime_coords_rejects_an_empty_attach_secret() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/api/health",
            get(|| async { Json(serde_json::json!({"status": "ok"})) }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let temp_dir = tempfile::tempdir().unwrap();
        let coords_path = temp_dir.path().join("runtime-coords.json");
        std::fs::write(
            &coords_path,
            serde_json::to_vec_pretty(&serde_json::json!({
                "api_url": format!("http://{addr}"),
                "attach_secret": "",
                "pid": std::process::id(),
                "runtime_kind": RUNTIME_KIND_OPERATOR,
            }))
            .unwrap(),
        )
        .unwrap();

        let coords = read_runtime_coords(&coords_path).await;
        server.abort();
        assert!(
            coords.is_none(),
            "an empty attach secret is not this runtime"
        );
        assert!(
            !coords_path.exists(),
            "a blank secret does not stay as proof"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_runtime_keeps_reuse_digest_and_removes_shell_policy_file() {
        for kind in [RUNTIME_KIND_MANAGED_HOME, RUNTIME_KIND_MANAGED_CHAT] {
            let child = managed_runtime_command(
                Path::new("elastos"),
                "127.0.0.1:0",
                kind,
                "binary",
                "reuse",
                "dependencies",
            );
            assert!(child.get_envs().any(|(key, value)| {
                key == "ELASTOS_RUNTIME_POLICY_SHA256" && value == Some("reuse".as_ref())
            }));
            // An omitted key would inherit a policy file from the parent.
            assert!(child
                .get_envs()
                .any(|(key, value)| key == "ELASTOS_POLICY_FILE" && value.is_none()));
        }
        // Restoring the obsolete policy-file write alone must fail this pin.
        let source = include_str!("runtime_control.rs");
        let helper = source
            .find("fn managed_runtime_command(")
            .expect("managed_runtime_command");
        let helper_body = &source[helper..];
        let helper_end = helper_body
            .find("\nasync fn ensure_managed_runtime(")
            .expect("ensure_managed_runtime follows the helper");
        let helper_body = &helper_body[..helper_end];
        assert!(
            helper_body.contains(".env_remove(\"ELASTOS_POLICY_FILE\")"),
            "managed_runtime_command must clear a parent policy file"
        );
        assert!(
            !helper_body.contains(".env(\"ELASTOS_POLICY_FILE\""),
            "managed_runtime_command must not set ELASTOS_POLICY_FILE"
        );
        let ensure = source
            .find("async fn ensure_managed_runtime(")
            .expect("unix ensure_managed_runtime");
        let ensure_body = &source[ensure..];
        let ensure_end = ensure_body
            .find("\n#[cfg(windows)]\nasync fn ensure_managed_runtime(")
            .or_else(|| ensure_body.find("\nfn runtime_notices_enabled("))
            .unwrap_or(ensure_body.len());
        let ensure_body = &ensure_body[..ensure_end];
        assert!(
            !ensure_body.contains("ELASTOS_POLICY_FILE"),
            "ensure_managed_runtime must not name ELASTOS_POLICY_FILE"
        );
        assert!(
            !ensure_body.contains("policy_dir.join(")
                && !ensure_body.contains("std::fs::write(&policy_path"),
            "ensure_managed_runtime must not write a shell policy file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn publish_preview_refuses_a_lan_address_that_it_does_not_listen_on() {
        let dir = tempfile::tempdir().unwrap();
        let lan: std::net::SocketAddr = "192.168.50.20:8765".parse().unwrap();
        let error = publish_preview(dir.path(), lan)
            .map(|_| ())
            .expect_err("a LAN address is not the inbox socket");
        assert!(error.to_string().contains("bound loopback"), "{error}");
        assert!(!dir.path().join("preview-coords.json").exists());
        for raw in ["0.0.0.0:8765", "[::]:8765", "127.0.0.1:0", "[::1]:0"] {
            let addr: std::net::SocketAddr = raw.parse().unwrap();
            assert!(
                publish_preview(dir.path(), addr).is_err(),
                "{raw} must not be published as the inbox"
            );
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (secret, guard) = publish_preview(dir.path(), addr).unwrap();
        let coords = preview_coords(dir.path()).unwrap();
        assert_eq!(coords.api_url, format!("http://{addr}"));
        assert_eq!(coords.attach_secret, secret);
        assert!(addr.ip().is_loopback());
        assert_ne!(addr.port(), 0);
        drop(guard);
        assert!(!dir.path().join("preview-coords.json").exists());
        drop(listener);
    }

    #[test]
    fn managed_home_policy_uses_principal_root_namespace() {
        let allow = managed_home_allow_resources();
        assert!(allow.contains(&"localhost://Users/*"));
        assert!(!allow
            .iter()
            .any(|resource| resource.contains("localhost://Users/self")));
        assert!(allow.contains(&"localhost://Local/SharedByLocalUsersAndBots/Home/*"));
    }

    /// `ELASTOS_RUNTIME_COORDS_FILE` is process-global, so the tests that set
    /// it cannot run beside each other: without this they read whichever
    /// tempdir the other one set, and fail on a path that looks unrelated.
    static COORDS_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct ScopedCoordsEnv {
        previous: Option<std::ffi::OsString>,
    }

    impl ScopedCoordsEnv {
        fn set(value: impl Into<std::ffi::OsString>) -> Self {
            let previous = std::env::var_os("ELASTOS_RUNTIME_COORDS_FILE");
            std::env::set_var("ELASTOS_RUNTIME_COORDS_FILE", value.into());
            Self { previous }
        }
    }

    impl Drop for ScopedCoordsEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("ELASTOS_RUNTIME_COORDS_FILE", value),
                None => std::env::remove_var("ELASTOS_RUNTIME_COORDS_FILE"),
            }
        }
    }

    /// The Home of a terminal tells the programs it starts where its Runtime is,
    /// and changes nothing in its own environment. It holds for the whole
    /// process, so this test is a process of its own.
    #[cfg(unix)]
    #[test]
    fn a_terminal_home_tells_the_programs_it_starts_and_keeps_its_environment() {
        const CHILD: &str = "TERMINAL_HOME_FIXTURE";
        const NAMES: [&str; 2] = [
            "ELASTOS_RUNTIME_COORDS_FILE",
            "ELASTOS_QUIET_RUNTIME_NOTICES",
        ];
        if std::env::var_os(CHILD).is_none() {
            let test = "runtime_control::tests::a_terminal_home_tells_the_programs_it_starts_and_keeps_its_environment";
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, "1")
                .env_remove(NAMES[0])
                .env_remove(NAMES[1])
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let started = || {
            let command = managed_runtime_command(
                Path::new("/elastos"),
                "127.0.0.1:1",
                RUNTIME_KIND_MANAGED_HOME,
                "a",
                "b",
                "c",
            );
            NAMES.map(|name| {
                let mut set = command.get_envs();
                let (_, value) = set.find(|(key, _)| *key == name)?;
                Some(value?.to_os_string())
            })
        };
        assert!(runtime_notices_enabled());
        assert_eq!(started(), [None, None]);
        assert!(runtime_coord_path(tmp.path()).ends_with("runtime-coords.json"));

        use_terminal_home(tmp.path());
        let home = tmp.path().join("home-runtime-coords.json");
        assert_eq!(runtime_coord_path(tmp.path()), home);
        assert!(!runtime_notices_enabled());
        assert_eq!(started(), [Some(home.into()), Some("1".into())]);
        assert_eq!(NAMES.map(std::env::var_os), [None, None]);
    }

    #[test]
    fn home_runtime_coord_path_uses_data_dir_and_not_env_override() {
        let _guard = COORDS_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let _coords = ScopedCoordsEnv::set(tmp.path().join("override.json"));

        assert_eq!(
            home_runtime_coord_path(tmp.path()),
            tmp.path().join("home-runtime-coords.json")
        );
    }

    #[test]
    fn managed_home_runtime_uses_home_coord_path() {
        let _guard = COORDS_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let override_path = tmp.path().join("override.json");
        let _coords = ScopedCoordsEnv::set(&override_path);

        assert_eq!(
            managed_runtime_coord_path(tmp.path(), RUNTIME_KIND_MANAGED_HOME),
            tmp.path().join("home-runtime-coords.json")
        );
        assert_eq!(
            managed_runtime_coord_path(tmp.path(), RUNTIME_KIND_MANAGED_CHAT),
            override_path
        );
    }

    #[test]
    fn subordinate_managed_runtime_home_is_nested_under_parent_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);

        assert!(home.starts_with(tmp.path()));
        assert!(home.ends_with("managed-runtimes/home/home"));
        assert_eq!(
            managed_runtime_child_xdg_data_home(&home),
            home.join(".local/share")
        );
        assert_eq!(
            managed_runtime_child_data_dir_for_os(&home, "linux"),
            home.join(".local/share/elastos")
        );
        assert_eq!(
            managed_runtime_child_data_dir_for_os(&home, "macos"),
            home.join("Library/Application Support/elastos")
        );
    }
    #[cfg(unix)]
    #[test]
    fn subordinate_managed_runtime_copies_parent_components_manifest_into_child_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
        let manifest_bytes = write_managed_runtime_parent_support_artifacts(tmp.path());

        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();

        let child_data_dir = managed_runtime_child_data_dir(&home);
        assert_eq!(
            std::fs::read(child_data_dir.join("components.json")).unwrap(),
            manifest_bytes
        );
        for name in MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS {
            let expected_bytes = format!("{name}-binary").into_bytes();
            let child_binary = child_data_dir.join("bin").join(name);
            assert_eq!(std::fs::read(&child_binary).unwrap(), expected_bytes);
            assert_eq!(
                crate::binaries::resolve_verified_native_provider_binary_with_data_dir(
                    &child_data_dir,
                    name
                )
                .unwrap(),
                Some(child_binary)
            );
        }
        let parent_data_dir = tmp.path();
        let shell_binary = parent_data_dir.join("bin/shell");
        assert_eq!(std::fs::read(&shell_binary).unwrap(), b"shell-binary");
        crate::binaries::verify_component_binary_with_data_dir(
            parent_data_dir,
            "shell",
            &shell_binary,
        )
        .unwrap();
        assert!(
            crate::binaries::resolve_verified_native_provider_binary_with_data_dir(
                &child_data_dir,
                "shell"
            )
            .is_err()
        );
        assert!(!child_data_dir.join("model-catalog.json").exists());
    }

    /// Home opens apps in the child Runtime, so that one needs the app worker.
    /// A changed parent copy is not passed on, and an earlier copy goes.
    #[cfg(unix)]
    #[test]
    fn subordinate_managed_runtime_gets_only_a_verified_app_worker() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
        let bytes = write_managed_runtime_parent_support_artifacts(tmp.path());
        let mut manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let mut row = manifest["external"]["shell"].clone();
        row["install_path"] = serde_json::json!(format!("bin/{APP_WORKER}"));
        for info in row["platforms"].as_object_mut().unwrap().values_mut() {
            info["checksum"] = serde_json::json!(format!("sha256:{}", sha256_bytes(b"worker")));
            info["install_path"] = serde_json::json!(format!("bin/{APP_WORKER}"));
        }
        manifest["external"][APP_WORKER] = row;
        std::fs::write(tmp.path().join("components.json"), manifest.to_string()).unwrap();
        let parent = tmp.path().join("bin").join(APP_WORKER);
        let child = managed_runtime_child_data_dir(&home)
            .join("bin")
            .join(APP_WORKER);

        std::fs::write(&parent, b"worker").unwrap();
        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
        // The next start gives every program a new file. The one before, which
        // may still run or be read, stays as it is.
        let bin = child.parent().unwrap();
        let before = [APP_WORKER, MANAGED_RUNTIME_REQUIRED_NATIVE_PROVIDERS[0]]
            .map(|name| (name, std::fs::File::open(bin.join(name)).unwrap()));
        // A start that was stopped in the middle left a read-only copy behind.
        for (name, _) in &before {
            use std::os::unix::fs::PermissionsExt as _;
            let left = bin.join(name).with_extension("new");
            std::fs::write(&left, b"half").unwrap();
            std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();
        for (name, before) in before {
            use std::os::unix::fs::MetadataExt as _;
            let (before, now) = (
                before.metadata().unwrap(),
                bin.join(name).metadata().unwrap(),
            );
            assert_eq!(before.nlink(), 0, "{name} was written again in place");
            assert_ne!(before.ino(), now.ino(), "{name}");
        }
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
        std::fs::write(&parent, b"changed").unwrap();
        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();
        assert!(!child.exists());
        std::fs::remove_file(&parent).unwrap();
        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();
        assert!(!child.exists());

        // The child runs on. Only a copy that its own manifest names repairs it.
        let repair = || repair_child_app_worker(tmp.path(), &home).unwrap();
        repair();
        assert!(!child.exists());
        std::fs::write(&parent, b"changed").unwrap();
        repair();
        assert!(!child.exists());
        std::fs::write(&parent, b"worker").unwrap();
        repair();
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
        std::fs::write(&child, b"spoiled").unwrap();
        repair();
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
        // Setup installed another worker. The child would refuse it at every
        // launch, so its own copy stays as it is until the child starts anew.
        let update = |bytes: &[u8]| {
            std::fs::write(&parent, bytes).unwrap();
            let mut updated = manifest.clone();
            let rows = &mut updated["external"][APP_WORKER]["platforms"];
            for info in rows.as_object_mut().unwrap().values_mut() {
                info["checksum"] = serde_json::json!(format!("sha256:{}", sha256_bytes(bytes)));
            }
            std::fs::write(tmp.path().join("components.json"), updated.to_string()).unwrap();
        };
        update(b"next worker");
        std::fs::remove_file(&child).unwrap();
        repair();
        assert!(!child.exists());
        update(b"worker");
        repair();
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
        // A good copy stays, whatever becomes of the parent's.
        std::fs::remove_file(&parent).unwrap();
        repair();
        assert_eq!(std::fs::read(&child).unwrap(), b"worker");
    }

    #[cfg(unix)]
    #[test]
    fn subordinate_managed_runtime_copies_signed_model_catalog_into_child_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
        write_managed_runtime_parent_support_artifacts(tmp.path());
        let catalog = br#"{"payload":{"schema":"elastos.model.catalog/v1"},"signature":"ab","signer_did":"did:key:z"}"#;
        write_parent_signed_model_catalog(tmp.path(), catalog);

        sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();

        let child_catalog = managed_runtime_child_data_dir(&home).join("model-catalog.json");
        assert_eq!(std::fs::read(&child_catalog).unwrap(), catalog);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&child_catalog)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn subordinate_managed_runtime_starts_without_a_missing_or_mismatched_catalogue() {
        for case in ["missing", "mismatched"] {
            let tmp = tempfile::tempdir().unwrap();
            let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
            write_managed_runtime_parent_support_artifacts(tmp.path());
            // A copy from the release before stays only while its pin does.
            write_parent_signed_model_catalog(tmp.path(), b"catalog-a");
            sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();
            let child_catalog = managed_runtime_child_data_dir(&home).join("model-catalog.json");
            assert!(child_catalog.exists());
            if case == "missing" {
                std::fs::remove_file(tmp.path().join("model-catalog.json")).unwrap();
            }
            pin_parent_model_catalog_head(
                tmp.path(),
                &crate::setup::catalog_head_cid(b"catalog-b").unwrap(),
            );

            sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap();

            assert!(!child_catalog.exists(), "{case}");
            assert!(managed_runtime_child_data_dir(&home)
                .join("components.json")
                .exists());
        }
    }

    #[cfg(unix)]
    fn sign_managed_provider_home() -> crate::installed_release::tests::Fixture {
        sign_managed_provider_home_with(&[])
    }

    #[cfg(unix)]
    fn sign_managed_provider_home_with(
        extra: &[(&str, &str)],
    ) -> crate::installed_release::tests::Fixture {
        let mut fixture = crate::installed_release::tests::Fixture::new();
        let script = b"#!/bin/sh\nprintf started > \"$1\"\n";
        let platform = crate::setup::detect_platform();
        let bin_dir = fixture.data.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let mut external = serde_json::Map::new();
        for (name, provides) in [
            ("localhost-provider", "localhost://*"),
            ("did-provider", "elastos://did/*"),
            ("object-provider", "elastos://object/*"),
        ]
        .into_iter()
        .chain(extra.iter().copied())
        {
            let path = bin_dir.join(name);
            // Same mode as installed_release::tests::start_fixture. Linux
            // fexecve refuses a script with no execute bit.
            crate::test_support::write_from_child(&path, script, 0o755);
            let folder = fixture.data.join("capsules").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let manifest: serde_json::Value = serde_json::from_str(match name {
                "localhost-provider" => {
                    include_str!("../../../capsules/localhost-provider/capsule.json")
                }
                "did-provider" => include_str!("../../../../capsules/did-provider/capsule.json"),
                "object-provider" => {
                    include_str!("../../../../capsules/object-provider/capsule.json")
                }
                "model-provider" => {
                    include_str!("../../../../capsules/model-provider/capsule.json")
                }
                "wallet-provider" => {
                    include_str!("../../../../capsules/wallet-provider/capsule.json")
                }
                _ => unreachable!(),
            })
            .unwrap();
            std::fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            let archive = crate::setup::tests::pack_manifest(&manifest, &[]);
            let metadata = crate::installed_release::tests::cache_native_capsule(
                &fixture.data,
                &folder,
                &archive,
            );
            external.insert(
                name.to_string(),
                serde_json::json!({
                    "install_path": format!("bin/{name}"),
                    "capsule_metadata": {"install_path": format!("capsules/{name}"), "platforms": {"*": metadata}},
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": provides
                    },
                    "platforms": {
                        platform.as_str(): {
                            "checksum": format!("sha256:{}", sha256_bytes(script)),
                            "release_path": name, "size": script.len(),
                            "cid": crate::installed_release::tests::raw_cid(script),
                            "install_path": format!("bin/{name}")
                        }
                    }
                }),
            );
        }
        let shell = bin_dir.join("shell");
        crate::test_support::write_from_child(&shell, script, 0o755);
        external.insert(
            "shell".to_string(),
            serde_json::json!({
                "install_path": "bin/shell",
                "platforms": {
                    platform.as_str(): {
                        "checksum": format!("sha256:{}", sha256_bytes(script)),
                        "release_path": "shell", "size": script.len(),
                        "cid": crate::installed_release::tests::raw_cid(script),
                        "install_path": "bin/shell"
                    }
                }
            }),
        );
        std::fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1",
                "external": external,
                "capsules": {},
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
        fixture.bind_native_records();
        // A signed Home can also carry the parent opt-in. The child must not
        // inherit it: admission stays on the publisher signature.
        std::fs::write(fixture.data.join("config.toml"), "dev_mode = true\n").unwrap();
        fixture
    }

    #[cfg(unix)]
    fn sync_managed_child(parent: &Path) -> PathBuf {
        let home = managed_runtime_child_home_dir(parent, RUNTIME_KIND_MANAGED_HOME);
        sync_managed_runtime_child_components_manifest(parent, &home).unwrap();
        managed_runtime_child_data_dir(&home)
    }

    #[cfg(unix)]
    fn run_signed_home_command(command: &mut std::process::Command) -> ExitStatus {
        // The Home under test may have written this program a moment ago.
        let mut child =
            crate::install_transaction::retry_text_file_busy(|| command.spawn()).unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if start.elapsed() >= Duration::from_secs(10) {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("signed Home command timed out: {command:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn start_signed_provider(data: &Path, name: &str) -> String {
        let path = data.join("bin").join(name);
        let prepared = crate::setup::verify_installed_component_start(data, name, &path)
            .expect("signed release admission");
        let checksum = prepared.signed_checksum().unwrap().to_string();
        let marker = data.join(format!(".{name}.started"));
        let mut command = std::process::Command::new(prepared.exec_path());
        command.arg(&marker);
        prepared.attach_std(&mut command, false).unwrap();
        assert!(
            run_signed_home_command(&mut command).success(),
            "{name} did not start"
        );
        assert_eq!(std::fs::read(&marker).unwrap(), b"started");
        crate::binaries::checked_native_provider_with_data_dir(data, &path)
            .verify_at_spawn()
            .unwrap();
        checksum
    }

    /// The plant is a publisher-signed older pair over the same artifacts.
    /// `installation/` is the pair admission reads when it is present.
    #[cfg(unix)]
    fn plant_older_release(data: &Path, head: &[u8], release: &[u8]) {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        let head_path = elastos_common::localhost::publisher_release_head_path(data);
        let release_path = elastos_common::localhost::publisher_release_manifest_path(data);
        std::fs::write(&head_path, head).unwrap();
        std::fs::write(&release_path, release).unwrap();
        let install = data.join("installation");
        let _ = std::fs::remove_dir_all(&install);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&install)
            .unwrap();
        std::fs::set_permissions(&install, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (name, bytes) in [("release-head.json", head), ("release.json", release)] {
            let path = install.join(name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_starts_localhost_provider_and_did_provider() {
        let parent = sign_managed_provider_home();
        assert!(parent.data.join("bin/shell").is_file());
        let child = sync_managed_child(&parent.data);
        assert!(!child.join("bin/shell").exists());
        // A previous Home can leave a helper in the child as well.
        let leftover = child.join("bin/shell");
        std::fs::write(&leftover, b"old helper").unwrap();
        assert_eq!(sync_managed_child(&parent.data), child);
        assert_eq!(std::fs::read(leftover).unwrap(), b"old helper");
        for name in ["localhost-provider", "did-provider"] {
            let child_sum = start_signed_provider(&child, name);
            let parent_sum = start_signed_provider(&parent.data, name);
            assert_eq!(child_sum, parent_sum, "{name}");
        }
        assert!(
            !child.join("config.toml").exists(),
            "dev_mode stays on the signed parent"
        );
        assert_eq!(
            std::fs::read(child.join("sources.json")).unwrap(),
            std::fs::read(parent.data.join("sources.json")).unwrap()
        );
        assert_eq!(projected_mode(&child.join("sources.json")), 0o600);
        let head = elastos_common::localhost::publisher_release_head_path(&child);
        assert_eq!(projected_mode(&head), 0o600);
        assert_eq!(
            projected_mode(&elastos_common::localhost::publisher_release_manifest_path(
                &child
            )),
            0o600
        );
        assert_eq!(projected_mode(head.parent().unwrap()), 0o700);
        for name in ["localhost-provider", "did-provider"] {
            assert_eq!(
                projected_mode(&child.join("bin").join(name)),
                0o755,
                "{name} copied into the child keeps its execute bit"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_leaves_model_repair_to_the_gateway() {
        use crate::binaries::{resolve_verified_native_provider_binary, AdmittedProvider};

        const NAME: &str = "model-provider";
        const PROBE: &str = "ELASTOS_TEST_MODEL_REPAIR_CHILD";
        if let Some(child) = std::env::var_os(PROBE) {
            let data = crate::sources::default_data_dir();
            assert_eq!(data, PathBuf::from(child));
            // The signed capsule is visible through the shared bin directory.
            // Starting it here would give the repair journey a second provider.
            assert!(AdmittedProvider::admit(&data, NAME).unwrap().is_some());
            assert!(
                resolve_verified_native_provider_binary(NAME)
                    .unwrap()
                    .is_none(),
                "the managed child selected a second model provider"
            );
            assert!(
                resolve_verified_native_provider_binary("localhost-provider")
                    .unwrap()
                    .is_some()
            );
            start_signed_provider(&data, "localhost-provider");
            return;
        }

        let parent = sign_managed_provider_home_with(&[(NAME, "elastos://model/*")]);
        let child = sync_managed_child(&parent.data);
        let home = managed_runtime_child_home_dir(&parent.data, RUNTIME_KIND_MANAGED_HOME);
        start_signed_provider(&parent.data, NAME);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        configure_subordinate_runtime(&mut command, &parent.data, &home);
        let status = run_signed_home_command(
            command
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(PROBE, &child),
        );
        assert!(
            status.success() && child.join(".localhost-provider.started").is_file(),
            "managed child failed: {status}"
        );
    }

    /// `object-provider` is a native provider the primary Runtime starts. The
    /// managed child does not copy its binary or its capsule folder. Admission
    /// uses the owning Home's folder and still refuses a changed manifest.
    #[cfg(unix)]
    #[test]
    fn signed_home_child_starts_object_provider_that_main_starts() {
        let parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        let name = "object-provider";
        let binary = parent.data.join("bin").join(name);
        assert!(
            !child.join("bin").join(name).exists(),
            "the child does not copy a non-core provider binary"
        );
        assert!(
            !child.join("capsules").join(name).exists(),
            "the child does not copy the capsule folder"
        );
        let parent_sum = start_signed_provider(&parent.data, name);
        let prepared = crate::setup::verify_installed_component_start(&child, name, &binary)
            .expect("child admits the owning Home capsule");
        assert_eq!(prepared.signed_checksum().unwrap().to_string(), parent_sum);
        let marker = child.join(format!(".{name}.started"));
        let mut command = std::process::Command::new(prepared.exec_path());
        command.arg(&marker);
        prepared.attach_std(&mut command, false).unwrap();
        assert!(
            run_signed_home_command(&mut command).success(),
            "{name} did not start"
        );
        assert_eq!(std::fs::read(&marker).unwrap(), b"started");
        let admitted = crate::binaries::AdmittedProvider::admit_path(&child, name, &binary)
            .expect("object-provider admission")
            .expect("object-provider has authority");
        assert_eq!(admitted.key(), name);
        assert_eq!(admitted.path(), binary.as_path());
        admitted
            .checked_executable(&child)
            .expect("allow-listed start admits the same folder");

        let manifest = parent.data.join("capsules").join(name).join("capsule.json");
        let mut changed = std::fs::read(&manifest).unwrap();
        changed.push(b' ');
        std::fs::write(&manifest, changed).unwrap();
        let error =
            crate::setup::verify_installed_component_start(&child, name, &binary).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
                Some(error) if error.code() == "bundle_cid_mismatch"
            ),
            "{error:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_follows_the_consumed_release_not_a_stale_publisher_copy() {
        let parent = sign_managed_provider_home();
        parent.publish_consumed();
        let (head, release) = parent.release_pair_at_version("0.6.0");
        std::fs::write(
            elastos_common::localhost::publisher_release_head_path(&parent.data),
            &head,
        )
        .unwrap();
        std::fs::write(
            elastos_common::localhost::publisher_release_manifest_path(&parent.data),
            &release,
        )
        .unwrap();
        start_signed_provider(&parent.data, "localhost-provider");
        let child = sync_managed_child(&parent.data);
        start_signed_provider(&child, "localhost-provider");
        start_signed_provider(&child, "did-provider");
        assert_eq!(
            std::fs::read(elastos_common::localhost::installation_release_manifest_path(&child))
                .unwrap(),
            std::fs::read(
                elastos_common::localhost::installation_release_manifest_path(&parent.data)
            )
            .unwrap()
        );
        assert!(!elastos_common::localhost::publisher_release_manifest_path(&child).exists());
        assert_eq!(projected_mode(&child.join("installation")), 0o700);
        assert_eq!(
            projected_mode(&elastos_common::localhost::installation_release_head_path(
                &child
            )),
            0o600
        );
        assert_eq!(projected_mode(&child.join("sources.json")), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_refuses_a_changed_provider_capsule_at_the_owner() {
        let parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        let name = "localhost-provider";
        let exe = child.join("bin").join(name);
        let manifest = parent.data.join("capsules").join(name).join("capsule.json");
        let mut changed = std::fs::read(&manifest).unwrap();
        changed.push(b' ');
        std::fs::write(manifest, changed).unwrap();
        let error = crate::setup::verify_installed_component_start(&child, name, &exe).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
                Some(error) if error.code() == "bundle_cid_mismatch"
            ),
            "{error:#}"
        );
    }

    /// Home projects the release into the child and copies no wallet program
    /// and no capsule folder. The child admits both from the owning Home.
    #[cfg(unix)]
    #[test]
    fn signed_home_child_admits_did_and_wallet_from_the_owner() {
        let wallet = ("wallet-provider", "elastos://wallet/meta/status");
        let parent = sign_managed_provider_home_with(&[wallet]);
        let child = sync_managed_child(&parent.data);
        assert!(!child.join("bin/wallet-provider").exists());
        for name in ["did-provider", "wallet-provider"] {
            assert!(!child.join("capsules").join(name).exists());
            let program = parent.data.join("bin").join(name);
            let manifest = parent.data.join("capsules").join(name).join("capsule.json");
            let admit = || {
                crate::setup::verify_installed_component_start(&child, name, &program)
                    .map(|_| ())
                    .map_err(|error| format!("{error:#}"))
            };
            admit().unwrap();
            for (path, reason) in [
                (&manifest, "bundle_cid_mismatch"),
                (&program, "Installed component binary verification failed"),
            ] {
                let kept = std::fs::read(path).unwrap();
                let mut changed = kept.clone();
                changed.push(b' ');
                std::fs::write(path, changed).unwrap();
                let error = admit().unwrap_err();
                assert!(error.contains(reason), "{name}: {error}");
                std::fs::write(path, kept).unwrap();
            }
            admit().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_refuses_a_changed_helper() {
        let parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        let path = child.join("bin/localhost-provider");
        // Door-removal plant: a different executable at the child path, plus
        // dev_mode. The parent's copy of the helper still admits. Removing the
        // digest check, or honouring dev_mode ahead of the signed release,
        // starts this file.
        std::fs::write(&path, b"#!/bin/sh\nprintf tampered\n").unwrap();
        std::fs::write(child.join("config.toml"), "dev_mode = true\n").unwrap();
        start_signed_provider(&parent.data, "localhost-provider");
        let error =
            crate::setup::verify_installed_component_start(&child, "localhost-provider", &path)
                .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("installed executable differs from signed release digest"),
            "{message}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_refuses_an_older_release() {
        let parent = sign_managed_provider_home();
        let (head, release) = parent.release_pair_at_version("0.6.0");
        // Door-removal plant: the same older pair admits when the source
        // record names it. Copied over the child alone, the parent's head CID
        // still has to refuse it.
        let mut twin = sign_managed_provider_home();
        twin.publish_exact("0.6.0", head.clone(), release.clone());
        start_signed_provider(&twin.data, "localhost-provider");
        let child = sync_managed_child(&parent.data);
        plant_older_release(&child, &head, &release);
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("Release metadata bytes do not match requested CID"),
            "{message}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn signed_home_child_replaces_a_leftover_older_release() {
        let parent = sign_managed_provider_home();
        let (head, release) = parent.release_pair_at_version("0.6.0");
        let child = sync_managed_child(&parent.data);
        plant_older_release(&child, &head, &release);
        let child = sync_managed_child(&parent.data);
        assert!(
            !child.join("installation").exists(),
            "a leftover consumed pair must not shadow the parent's release"
        );
        start_signed_provider(&child, "did-provider");
        assert_eq!(
            std::fs::read(elastos_common::localhost::publisher_release_manifest_path(
                &child
            ))
            .unwrap(),
            std::fs::read(elastos_common::localhost::publisher_release_manifest_path(
                &parent.data
            ))
            .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_home_without_dev_mode_stays_refused() {
        let tmp = tempfile::tempdir().unwrap();
        write_managed_runtime_parent_support_artifacts(tmp.path());
        let child = sync_managed_child(tmp.path());
        let path = child.join("bin/localhost-provider");
        // Door-removal plant: the helper matches the manifest. A start that
        // trusts the checksum alone admits it. A source Home has no release
        // and no dev_mode, so admission stays refused.
        crate::binaries::verify_component_binary_with_data_dir(&child, "localhost-provider", &path)
            .unwrap();
        let error =
            crate::setup::verify_installed_component_start(&child, "localhost-provider", &path)
                .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("No trusted source configured"),
            "{message}"
        );
        assert!(!child.join("config.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn source_home_child_stays_refused_when_dev_mode_is_only_on_the_parent() {
        // Today's source Home: dev_mode is read from the data dir of the
        // process that admits the helper. The managed child has its own data
        // dir, and the parent opt-in is not copied, so the child stays refused.
        let tmp = tempfile::tempdir().unwrap();
        write_managed_runtime_parent_support_artifacts(tmp.path());
        std::fs::write(tmp.path().join("config.toml"), "dev_mode = true\n").unwrap();
        let parent_bin = tmp.path().join("bin/localhost-provider");
        let parent_start = crate::setup::verify_installed_component_start(
            tmp.path(),
            "localhost-provider",
            &parent_bin,
        )
        .unwrap();
        assert!(
            parent_start.signed_checksum().is_err(),
            "the parent source Home starts unchecked"
        );
        let child = sync_managed_child(tmp.path());
        assert!(!child.join("config.toml").exists());
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("No trusted source configured"),
            "{message}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_home_capsule_parent_must_own_child_and_match_projection() {
        let mut parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        let resolve = crate::installed_release::verified_managed_home_capsule_parent;
        assert_eq!(resolve(&child).unwrap(), Some(parent.data.clone()));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(crate::chain_web_access::owner_home(&child), parent.data);

        let foreign = sign_managed_provider_home();
        assert!(
            crate::installed_release::configure_managed_home_capsule_parent(&foreign.data, &child,)
                .is_err()
        );

        let components = parent.data.join("components.json");
        let mut bytes = std::fs::read(&components).unwrap();
        bytes.push(b' ');
        std::fs::write(components, bytes).unwrap();
        parent.bind_components();
        assert!(
            resolve(&child).is_err(),
            "child projects the previous release"
        );
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(crate::chain_web_access::owner_home(&child), child);
        assert_eq!(sync_managed_child(&parent.data), child);
        assert_eq!(resolve(&child).unwrap(), Some(parent.data.clone()));

        crate::installed_release::clear_projected_release(&child).unwrap();
        assert_eq!(resolve(&child).unwrap(), None);
    }

    #[cfg(unix)]
    fn projected_mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    /// The head copied into the child is the head the parent verified. A write
    /// to the head file after that read must not reach the child.
    #[cfg(unix)]
    #[test]
    fn signed_home_child_keeps_the_head_from_the_verified_read() {
        let parent = sign_managed_provider_home();
        let head_path = elastos_common::localhost::publisher_release_head_path(&parent.data);
        let original = std::fs::read(&head_path).unwrap();
        let hooked = head_path.clone();
        let _interrupt = crate::installed_release::tests::VerifiedReadInterrupt::arm(move || {
            std::fs::write(&hooked, b"changed-after-the-verified-read").unwrap();
        });
        let child = sync_managed_child(&parent.data);
        let copied = std::fs::read(elastos_common::localhost::publisher_release_head_path(
            &child,
        ))
        .unwrap();
        assert_eq!(copied, original);
        start_signed_provider(&child, "localhost-provider");
    }

    /// Door-removal plant: `fs::read` follows the symlink and the child receives
    /// the target. A bounded no-follow read refuses, and the child has no copy.
    #[cfg(unix)]
    #[test]
    fn signed_home_child_does_not_follow_or_overread_sources() {
        let parent = sign_managed_provider_home();
        let real = parent.data.join("sources-real.json");
        std::fs::rename(parent.data.join("sources.json"), &real).unwrap();
        std::os::unix::fs::symlink(&real, parent.data.join("sources.json")).unwrap();
        let home = managed_runtime_child_home_dir(&parent.data, RUNTIME_KIND_MANAGED_HOME);
        let error =
            sync_managed_runtime_child_components_manifest(&parent.data, &home).unwrap_err();
        let child = managed_runtime_child_data_dir(&home);
        assert!(
            !child.join("sources.json").exists(),
            "symlink sources reached the child: {error}"
        );

        let parent = sign_managed_provider_home();
        let mut bytes = std::fs::read(parent.data.join("sources.json")).unwrap();
        bytes.pop();
        bytes.extend(br#","pad":""#);
        bytes.extend(std::iter::repeat_n(b'x', (256 * 1024) + 1));
        bytes.extend(br#""}"#);
        std::fs::write(parent.data.join("sources.json"), &bytes).unwrap();
        let home = managed_runtime_child_home_dir(&parent.data, RUNTIME_KIND_MANAGED_HOME);
        let error =
            sync_managed_runtime_child_components_manifest(&parent.data, &home).unwrap_err();
        let child = managed_runtime_child_data_dir(&home);
        assert!(
            !child.join("sources.json").exists(),
            "oversized sources reached the child: {error:#}"
        );
    }

    /// A crash leftover inside `installation/` refuses admission. The next sync
    /// removes it, and that sync fsyncs the installation directory.
    #[cfg(unix)]
    #[test]
    fn crash_leftover_refuses_until_sync_and_the_installation_dir_is_fsynced() {
        let parent = sign_managed_provider_home();
        parent.publish_consumed();
        let capture = crate::installed_release::tests::SyncCapture::start();
        let child = sync_managed_child(&parent.data);
        assert!(
            capture.includes(&child.join("installation")),
            "projection must fsync the installation directory"
        );
        drop(capture);
        let leftover = child.join("installation/.release-head.json.project");
        std::fs::write(&leftover, b"torn").unwrap();
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("require repair"), "{error:#}");
        let child = sync_managed_child(&parent.data);
        assert!(!leftover.exists());
        start_signed_provider(&child, "localhost-provider");
    }

    /// While the child is still on the release it started with, an updated
    /// parent runtime refuses the next helper start. The owner sees that
    /// refusal through the runtime-start summary. The runtime hash no longer
    /// matches, so the next ensure leaves the reuse branch and syncs the child.
    #[cfg(unix)]
    #[test]
    fn running_child_refuses_the_next_helper_after_an_update_until_ensure_restarts_it() {
        let mut parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        start_signed_provider(&child, "localhost-provider");
        let runtime = std::path::PathBuf::from(
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(parent.data.join("sources.json")).unwrap(),
            )
            .unwrap()["sources"][0]["install_path"]
                .as_str()
                .unwrap(),
        );
        let running_hash = sha256_file(&runtime).unwrap();
        std::fs::write(&runtime, b"updated signed runtime").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (head, release) = parent.release_pair_at_version("0.8.0");
        parent.publish_exact("0.8.0", head, release);
        let updated_hash = sha256_file(&runtime).unwrap();
        assert_ne!(running_hash, updated_hash);
        start_signed_provider(&parent.data, "localhost-provider");
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        let refusal = format!("{error:#}");
        assert!(
            refusal.contains("Installed artifact differs from its signed checksum"),
            "{refusal}"
        );
        let log = child.join("runtime.log");
        std::fs::write(&log, &refusal).unwrap();
        let summary = summarize_runtime_start_failure(&log).unwrap();
        assert!(
            summary.contains("Open Home again to restart it"),
            "{summary}"
        );
        let owner = format_runtime_start_exit_message(
            "home",
            &log,
            std::process::Command::new("false").status().unwrap(),
        );
        assert!(owner.contains(&summary), "{owner}");
        // ensure reuses the running child only when the stored binary, policy
        // and dependency hashes all match. This binary hash changed, so ensure
        // does not reuse it and syncs the replacement before that child starts.
        assert_ne!(running_hash, updated_hash);
        let child = sync_managed_child(&parent.data);
        start_signed_provider(&child, "did-provider");
    }

    /// A pending journal beside the parent's install path names the parent Home.
    /// The child's host-start gate refuses it as another Home.
    #[cfg(unix)]
    #[test]
    fn pending_journal_beside_the_parent_install_refuses_the_child() {
        let parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        start_signed_provider(&child, "did-provider");
        let runtime = std::path::PathBuf::from(
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(child.join("sources.json")).unwrap(),
            )
            .unwrap()["sources"][0]["install_path"]
                .as_str()
                .unwrap(),
        );
        let journal = runtime
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json");
        std::fs::write(
            &journal,
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.install-transaction/v1",
                "transaction_id": "0123456789abcdef0123456789abcdef",
                "data_dir": parent.data.display().to_string(),
                "binary_basename": runtime.file_name().unwrap().to_str().unwrap(),
                "phase": "committing",
                "entries": []
            }))
            .unwrap(),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("Installation recovery belongs to a different Home"),
            "{message}"
        );
    }

    /// A parent that no longer has a release clears the child's projection,
    /// including a symlink, and the child is refused again.
    #[cfg(unix)]
    #[test]
    fn parent_without_a_source_clears_the_child_projection() {
        let parent = sign_managed_provider_home();
        let child = sync_managed_child(&parent.data);
        start_signed_provider(&child, "localhost-provider");
        let secret = child.join("secret-sources");
        std::fs::write(&secret, b"keep").unwrap();
        std::fs::remove_file(child.join("sources.json")).unwrap();
        std::os::unix::fs::symlink(&secret, child.join("sources.json")).unwrap();
        std::fs::create_dir_all(child.join("installation")).unwrap();
        std::fs::write(child.join("installation/release-head.json"), b"stale").unwrap();
        std::fs::remove_file(parent.data.join("sources.json")).unwrap();
        let child = sync_managed_child(&parent.data);
        assert!(!child.join("sources.json").exists());
        assert_eq!(std::fs::read(&secret).unwrap(), b"keep");
        assert!(!elastos_common::localhost::publisher_release_head_path(&child).exists());
        assert!(!elastos_common::localhost::publisher_release_manifest_path(&child).exists());
        assert!(!child.join("installation").exists());
        assert!(child.join("components.json").exists());
        let error = crate::setup::verify_installed_component_start(
            &child,
            "localhost-provider",
            &child.join("bin/localhost-provider"),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("No trusted source configured"),
            "{error:#}"
        );
    }

    #[test]
    fn subordinate_managed_runtime_requires_parent_components_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);

        let error = sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap_err();

        assert!(error
            .to_string()
            .contains("managed home runtime requires installed manifest"));
        assert!(error.to_string().contains("components.json"));
    }
    #[cfg(unix)]
    #[test]
    fn managed_home_sync_succeeds_without_shell_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
        write_managed_runtime_parent_support_artifacts(tmp.path());
        std::fs::remove_file(tmp.path().join("bin/shell")).unwrap();

        let result = sync_managed_runtime_child_components_manifest(tmp.path(), &home);
        assert!(matches!(result, Ok(())), "{result:?}");
        let child = managed_runtime_child_data_dir(&home);
        assert!(!child.join("bin/shell").exists());
    }

    #[cfg(unix)]
    #[test]
    fn subordinate_managed_runtime_requires_verified_parent_provider_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let home = managed_runtime_child_home_dir(tmp.path(), RUNTIME_KIND_MANAGED_HOME);
        write_managed_runtime_parent_support_artifacts(tmp.path());
        std::fs::remove_file(tmp.path().join("bin/did-provider")).unwrap();

        let error = sync_managed_runtime_child_components_manifest(tmp.path(), &home).unwrap_err();

        assert!(error
            .to_string()
            .contains("managed home runtime requires verified 'did-provider' install"));
    }

    #[test]
    fn managed_runtime_lane_conflict_mentions_operator_lane_when_serve_owns_home() {
        let owner = crate::host_lock::HostProcessInfo {
            pid: 123,
            role: "serve".to_string(),
            addr: "0.0.0.0:3000".to_string(),
        };

        let message = managed_runtime_lane_conflict_message("home", &owner);

        assert!(message.contains("`elastos serve` already owns this home."));
        assert!(message.contains("managed home lane"));
        assert!(message.contains("`elastos node ...`"));
    }

    #[test]
    fn managed_runtime_lane_conflict_mentions_gateway_when_gateway_owns_home() {
        let owner = crate::host_lock::HostProcessInfo {
            pid: 456,
            role: "gateway".to_string(),
            addr: "127.0.0.1:8090".to_string(),
        };

        let message = managed_runtime_lane_conflict_message("chat", &owner);

        assert!(message.contains("gateway host already owns this home"));
        assert!(message.contains("managed chat lane"));
    }

    #[test]
    fn current_gateway_host_allows_subordinate_managed_runtime() {
        let owner = crate::host_lock::HostProcessInfo {
            pid: std::process::id(),
            role: "gateway".to_string(),
            addr: "127.0.0.1:8090".to_string(),
        };

        assert!(gateway_owner_allows_subordinate_managed_runtime(&owner));
    }

    #[cfg(unix)]
    #[cfg(test)]
    fn write_managed_runtime_parent_support_artifacts(data_dir: &Path) -> Vec<u8> {
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-amd64",
            ("linux", "aarch64") => "linux-arm64",
            ("macos", "aarch64") => "darwin-arm64",
            (os, arch) => panic!("unsupported test platform {os}-{arch}"),
        };
        let bin_dir = data_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        let mut external = serde_json::Map::new();
        for (name, provides) in [
            ("localhost-provider", "localhost://*"),
            ("did-provider", "elastos://did/*"),
        ] {
            let binary_bytes = format!("{name}-binary").into_bytes();
            std::fs::write(bin_dir.join(name), &binary_bytes).unwrap();
            external.insert(
                name.to_string(),
                serde_json::json!({
                    "install_path": format!("bin/{name}"),
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": provides
                    },
                    "platforms": {
                        platform: {
                            "checksum": format!("sha256:{}", sha256_bytes(&binary_bytes)),
                            "install_path": format!("bin/{name}")
                        }
                    }
                }),
            );
        }
        let shell_bytes = b"shell-binary".to_vec();
        std::fs::write(bin_dir.join("shell"), &shell_bytes).unwrap();
        external.insert(
            "shell".to_string(),
            serde_json::json!({
                "install_path": "bin/shell",
                "platforms": {
                    platform: {
                        "checksum": format!("sha256:{}", sha256_bytes(&shell_bytes)),
                        "install_path": "bin/shell"
                    }
                }
            }),
        );

        let manifest_bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "external": external,
            "capsules": {},
            "profiles": {}
        }))
        .unwrap();
        std::fs::write(data_dir.join("components.json"), &manifest_bytes).unwrap();
        manifest_bytes
    }

    #[cfg(unix)]
    #[cfg(test)]
    fn pin_parent_model_catalog_head(data_dir: &Path, head_cid: &str) {
        let path = data_dir.join("components.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["model_catalog"] = serde_json::json!({
            "head_cid": head_cid,
            "publisher_dids": ["did:key:z6Mkabcdefghijklmnopqrstuvwxyz0123456789ABCDE"]
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[cfg(test)]
    fn write_parent_signed_model_catalog(data_dir: &Path, catalog: &[u8]) {
        std::fs::write(data_dir.join("model-catalog.json"), catalog).unwrap();
        pin_parent_model_catalog_head(data_dir, &crate::setup::catalog_head_cid(catalog).unwrap());
    }

    #[test]
    #[cfg(unix)]
    fn gateway_owned_terminal_child_allows_parent_gateway_subordinate_runtime() {
        let _guard = EnvRestore::set(GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
        let owner = crate::host_lock::HostProcessInfo {
            pid: parent_process_id().expect("test process should have a parent"),
            role: "gateway".to_string(),
            addr: "127.0.0.1:8090".to_string(),
        };

        assert!(gateway_owner_allows_subordinate_managed_runtime(&owner));
    }

    #[test]
    #[cfg(unix)]
    fn unmarked_terminal_child_does_not_bypass_foreign_gateway_owner() {
        let _guard = EnvRestore::remove(GATEWAY_OWNED_HOME_TERMINAL_ENV);
        let owner = crate::host_lock::HostProcessInfo {
            pid: parent_process_id().expect("test process should have a parent"),
            role: "gateway".to_string(),
            addr: "127.0.0.1:8090".to_string(),
        };

        assert!(!gateway_owner_allows_subordinate_managed_runtime(&owner));
    }

    #[test]
    fn foreign_gateway_host_still_conflicts_with_managed_runtime() {
        let owner = crate::host_lock::HostProcessInfo {
            pid: std::process::id().saturating_add(1),
            role: "gateway-public".to_string(),
            addr: "127.0.0.1:8090".to_string(),
        };

        assert!(!gateway_owner_allows_subordinate_managed_runtime(&owner));
    }

    #[cfg(unix)]
    #[cfg(test)]
    struct EnvRestore {
        key: &'static str,
        value: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    #[cfg(test)]
    impl EnvRestore {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            std::env::set_var(key, value);
            Self {
                key,
                value: previous,
            }
        }

        fn remove(key: &'static str) -> Self {
            let previous = std::env::var_os(key);
            std::env::remove_var(key);
            Self {
                key,
                value: previous,
            }
        }
    }

    #[cfg(unix)]
    #[cfg(test)]
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.value {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[cfg(unix)]
    fn live_gateway_coords(url: &str, secret: &str) -> RuntimeCoords {
        RuntimeCoords {
            api_url: url.to_string(),
            attach_secret: secret.to_string(),
            pid: std::process::id(),
            runtime_kind: RUNTIME_KIND_GATEWAY.to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: "generation".to_string(),
            process_start: String::new(),
            home_url: String::new(),
        }
    }

    #[cfg(unix)]
    async fn status_server(
        health: axum::http::StatusCode,
        attach: axum::http::StatusCode,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/api/health", get(move || async move { health }))
            .route(
                "/api/auth/attach",
                axum::routing::post(move || async move { attach }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (url, server)
    }

    /// A crashed or interrupted preview leaves a dead pid in
    /// `preview-coords.json`. The next read removes that file. A live preview
    /// keeps its file.
    #[cfg(unix)]
    #[test]
    fn preview_coords_unlinks_a_dead_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview-coords.json");
        let mut coords = RuntimeCoords {
            api_url: "http://127.0.0.1:9".to_string(),
            attach_secret: "secret".to_string(),
            pid: u32::MAX,
            runtime_kind: "preview".to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };
        write_runtime_coords(&path, &coords).unwrap();
        assert!(preview_coords(dir.path()).is_none());
        assert!(
            !path.exists(),
            "a dead pid left its preview coordinates file"
        );
        coords.pid = std::process::id();
        write_runtime_coords(&path, &coords).unwrap();
        let live = preview_coords(dir.path()).expect("a live preview pid stays readable");
        assert_eq!(live.pid, std::process::id());
        assert!(
            path.exists(),
            "a live preview pid keeps its coordinates file"
        );
    }

    /// A validating read must not delete a live owner's file when health,
    /// attach, or the URL fails, nor a dead owner's: another Home may have
    /// written its own by then. Both leftover files allow a later start.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_health_read_keeps_a_live_owner_and_a_stale_file_does_not_block_start() {
        let dead = tempfile::tempdir().unwrap();
        let dead_path = gateway_runtime_coord_path(dead.path());
        let mut dead_coords = live_gateway_coords("http://127.0.0.1:9", "secret");
        dead_coords.pid = u32::MAX;
        for secret in ["", "secret"] {
            dead_coords.attach_secret = secret.into();
            write_runtime_coords(&dead_path, &dead_coords).unwrap();
            let left = std::fs::read(&dead_path).unwrap();
            assert!(
                read_attachable_runtime_coords(dead.path(), AttachableRuntimeKind::Gateway)
                    .await
                    .is_none()
            );
            // As when ELASTOS_RUNTIME_COORDS_FILE names Home's file.
            assert!(read_runtime_coords(&dead_path).await.is_none());
            assert_eq!(std::fs::read(&dead_path).unwrap(), left);
        }
        let restarted = crate::api::gateway_local_control::start_gateway_local_control(
            dead.path(),
            std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .expect("a later start over a dead owner's file");
        let restarted_coords =
            read_attachable_runtime_coords(dead.path(), AttachableRuntimeKind::Gateway).await;
        assert_eq!(
            restarted_coords.as_ref().map(|coords| coords.pid),
            Some(std::process::id()),
            "a stale dead-pid file blocked a later start: {restarted_coords:?}"
        );
        restarted.shutdown().await.unwrap();

        let (bad_health_url, bad_health) = status_server(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::http::StatusCode::OK,
        )
        .await;
        let (bad_attach_url, bad_attach) = status_server(
            axum::http::StatusCode::OK,
            axum::http::StatusCode::UNAUTHORIZED,
        )
        .await;
        let cases = [
            ("bad url", "not a url", "secret"),
            ("health", bad_health_url.as_str(), "secret"),
            ("attach", bad_attach_url.as_str(), "secret"),
        ];
        let mut deleted = Vec::new();
        let mut health_dir = None;
        for (name, url, secret) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = gateway_runtime_coord_path(dir.path());
            write_runtime_coords(&path, &live_gateway_coords(url, secret)).unwrap();
            assert!(
                read_attachable_runtime_coords(dir.path(), AttachableRuntimeKind::Gateway)
                    .await
                    .is_none(),
                "{name} read accepted bad coordinates"
            );
            if !path.exists() {
                deleted.push(name);
            }
            if name == "health" {
                health_dir = Some(dir);
            }
        }
        let health_dir = health_dir.unwrap();
        let health_path = gateway_runtime_coord_path(health_dir.path());
        let owner_held = health_path.exists()
            && super::gateway_children::Owner::read(health_dir.path())
                .and_then(|owner| owner.lock_start())
                .is_ok();
        let mut later = String::from("file was deleted before a later start");
        if health_path.exists() {
            match crate::api::gateway_local_control::start_gateway_local_control(
                health_dir.path(),
                std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
            )
            .await
            {
                Ok(control) => {
                    let coords = read_attachable_runtime_coords(
                        health_dir.path(),
                        AttachableRuntimeKind::Gateway,
                    )
                    .await;
                    later = match coords {
                        Some(coords)
                            if coords.pid == std::process::id()
                                && coords.api_url != bad_health_url =>
                        {
                            "started".to_string()
                        }
                        other => format!("later start left {other:?}"),
                    };
                    control.shutdown().await.unwrap();
                }
                Err(error) => later = format!("later start failed: {error:#}"),
            }
        }
        bad_health.abort();
        bad_attach.abort();
        assert!(
            deleted.is_empty() && owner_held && later == "started",
            "a live owner's coordinates were deleted on read ({deleted:?}); owner lock held={owner_held}; later start over the leftover file: {later}"
        );
    }
}
