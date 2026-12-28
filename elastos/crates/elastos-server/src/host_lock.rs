use std::fs::{self, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _};
use serde::{Deserialize, Serialize};

/// An exclusive flock held for this guard's scope.
#[derive(Debug)]
pub struct FileLock {
    file: Option<fs::File>,
    /// Canonical data directory when this flock is the Home host lock.
    host_dir: Option<PathBuf>,
}

impl FileLock {
    /// Waits until this open file holds the exclusive lock.
    pub(crate) fn exclusive(file: fs::File) -> std::io::Result<Self> {
        file.lock()?;
        Ok(Self {
            file: Some(file),
            host_dir: None,
        })
    }

    /// Takes the exclusive lock now or fails with `WouldBlock`.
    pub(crate) fn try_exclusive(file: fs::File) -> std::io::Result<Self> {
        Self::exclusive_within(file, Duration::ZERO)
    }

    /// Retries a busy lock until `wait` passes, then fails with `WouldBlock`.
    pub(crate) fn exclusive_within(file: fs::File, wait: Duration) -> std::io::Result<Self> {
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        file: Some(file),
                        host_dir: None,
                    })
                }
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Unlocks now and reports the result; dropping instead discards it.
    pub(crate) fn release(mut self) -> std::io::Result<()> {
        self.forget_host_dir();
        self.file.take().map_or(Ok(()), |file| file.unlock())
    }

    fn record_host(mut self, data_dir: &Path) -> Self {
        let key = host_lock_key(data_dir);
        {
            let mut held = HELD_HOST_LOCKS.lock().expect("host lock record");
            *held.entry(key.clone()).or_insert(0) += 1;
        }
        self.host_dir = Some(key);
        self
    }

    /// Record the listening address after admission, while retaining host custody.
    pub fn set_host_process_addr(&self, addr: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.host_dir.is_some(), "This lock does not own a Home");
        let mut file: &fs::File = self;
        file.seek(SeekFrom::Start(0))?;
        let mut meta: HostProcessMeta = serde_json::from_reader(file)?;
        meta.addr = addr.to_owned();
        write_lock_metadata(&mut file, &meta)
    }

    fn forget_host_dir(&mut self) {
        if let Some(dir) = self.host_dir.take() {
            forget_host_lock(&dir);
        }
    }
}

impl std::ops::Deref for FileLock {
    type Target = fs::File;

    fn deref(&self) -> &fs::File {
        self.file.as_ref().expect("only release takes the file")
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Clear the in-process record before the flock. A provider start in
        // this process then cannot treat a released guard as still held.
        self.forget_host_dir();
        // A command spawned meanwhile by another thread can retain this
        // description until its CLOEXEC fd closes at exec. The guard's scope
        // owns the lock, so release it before closing our fd.
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

static HELD_HOST_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, usize>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn host_lock_key(data_dir: &Path) -> PathBuf {
    fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf())
}

fn forget_host_lock(data_dir: &Path) {
    let mut held = HELD_HOST_LOCKS.lock().expect("host lock record");
    let remaining = held.get(data_dir).copied().unwrap_or(0).saturating_sub(1);
    if remaining == 0 {
        held.remove(data_dir);
    } else {
        held.insert(data_dir.to_path_buf(), remaining);
    }
}

/// This process holds the Home host lock for `data_dir`.
pub(crate) fn process_holds_host_lock(data_dir: &Path) -> bool {
    let key = host_lock_key(data_dir);
    HELD_HOST_LOCKS
        .lock()
        .expect("host lock record")
        .get(&key)
        .copied()
        .unwrap_or(0)
        > 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostProcessInfo {
    pub pid: u32,
    pub role: String,
    pub addr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAddrHealth {
    NotApplicable,
    Reachable,
    Unreachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPidState {
    SameProcessAlive,
    NotRunning,
    RecycledOrUnverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLockHolderStatus {
    pub pid: u32,
    pub role: String,
    pub addr: String,
    pub pid_state: HostPidState,
    pub addr_health: HostAddrHealth,
}

#[derive(Debug, Serialize, Deserialize)]
struct HostProcessMeta {
    pid: u32,
    role: String,
    addr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    generation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    process_birth: String,
}

/// The managed runtime is a subordinate `elastos serve`. It does not heal
/// agent spend and it does not run agents.
pub(crate) fn is_subordinate_managed_runtime() -> bool {
    std::env::var_os("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST").as_deref()
        == Some(std::ffi::OsStr::new("1"))
}

/// Take the host lock, run `prepare_files`, then write every non-retired
/// agent's stored total up to its signed spend floor when that write can be
/// done. A refused prepare has not made `ElastOS`, so the heal is not opened.
/// The signed history keeps its last 512 events. A floor is kept by the file
/// once any heal or charge has written it. If a write of the file was lost
/// and no heal succeeded and 512 other events came after, the floor is the
/// file's.
///
/// `elastos gateway` and `elastos home --browser` (it starts this gateway)
/// pass `gateway`. The public gateway passes `gateway-public`. Standalone
/// `elastos serve` passes `serve`. The managed runtime does not call this.
/// The heal holds the agent file lock. The floor is already a signed spend
/// event, so the heal appends none. When the heal cannot be done, the cause
/// is logged once and this still returns the host lock.
pub fn start_host_for_agents<P>(
    data_dir: &Path,
    role: &str,
    addr: &str,
    prepare_files: P,
) -> anyhow::Result<FileLock>
where
    P: FnOnce(&Path) -> anyhow::Result<()>,
{
    let lock = acquire_host_process_lock(data_dir, role, addr)?;
    prepare_files(data_dir)?;
    if crate::local_apps::refusal_leaves_elastos_unmade(data_dir) {
        tracing::warn!("agent spend heal skipped: local apps are off");
        return Ok(lock);
    }
    if let Err(reason) = crate::agents::raise_spend_file_to_signed_floor(data_dir) {
        tracing::warn!("agent spend heal did not run: {reason}");
    }
    Ok(lock)
}

pub fn acquire_host_process_lock(
    data_dir: &Path,
    role: &str,
    addr: &str,
) -> anyhow::Result<FileLock> {
    // Managed serve shares the gateway executable. The gateway alone owns
    // the installation journal and the copies under its root. Take the child host lock
    // before any slot lock. Both attempts are nonblocking.
    let child = role == "serve" && crate::runtime_control::is_managed_child_root(data_dir);
    if !child && !matches!(role, "update" | "update-recovery") {
        authorize_host_process_start(data_dir)?;
    }
    let lock = acquire_host_process_lock_inner(data_dir, role, addr)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // A managed Runtime keeps its copies under its own root. It clears what
        // its last run left there, and so does the Home that starts it.
        let mut roots = vec![data_dir.to_path_buf()];
        if !child {
            roots.extend(crate::runtime_control::managed_child_data_dirs(data_dir));
        }
        for root in roots {
            if let Err(reason) = elastos_runtime::provider::recover_verified_copies(&root) {
                tracing::warn!("provider copy recovery skipped: {reason}");
            }
        }
    }
    if let Err(reason) = crate::enclave::recover_abandoned_enclaves(data_dir) {
        tracing::warn!("enclave recovery skipped: {reason}");
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if !child {
        recover_managed_child_enclaves(data_dir, role, addr);
    }
    Ok(lock)
}

/// Guests of an installed Home run in its managed Runtime, which starts again
/// only when someone opens an app. Wipe what its last run left as Home starts.
/// The child's host lock comes before any slot lock and is nonblocking, so a
/// child that is still closing keeps its slots and wipes them itself.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn recover_managed_child_enclaves(data_dir: &Path, role: &str, addr: &str) {
    for dir in crate::runtime_control::managed_child_data_dirs(data_dir) {
        if dir.join("enclaves").symlink_metadata().is_err() {
            continue;
        }
        let swept = acquire_host_process_lock_inner(&dir, role, addr).and_then(|_lock| {
            crate::enclave::recover_abandoned_enclaves(&dir)?;
            Ok(())
        });
        if let Err(reason) = swept {
            tracing::warn!("managed enclave recovery skipped: {reason}");
        }
    }
}

pub(crate) fn acquire_principal_root_update_lock(
    data_dir: &Path,
    activation: &crate::install_transaction::SupportActivation<'_>,
) -> anyhow::Result<FileLock> {
    activation.authorize_principal_root_migration(data_dir)?;
    acquire_host_process_lock_inner(data_dir, "principal-root-upgrade", "offline")
}

fn try_lock_preserving_file(file: fs::File) -> Result<FileLock, (std::io::Error, fs::File)> {
    match file.try_lock() {
        Ok(()) => Ok(FileLock {
            file: Some(file),
            host_dir: None,
        }),
        Err(err) => Err((err.into(), file)),
    }
}

#[cfg(unix)]
fn lock_matches_path_inode(lock: &fs::File, lock_path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    let fd_meta = lock.metadata()?;
    let path_meta = match fs::metadata(lock_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    Ok(fd_meta.dev() == path_meta.dev() && fd_meta.ino() == path_meta.ino())
}

#[cfg(not(unix))]
fn lock_matches_path_inode(_lock: &fs::File, _lock_path: &Path) -> std::io::Result<bool> {
    Ok(true)
}

fn current_process_birth() -> String {
    #[cfg(unix)]
    {
        elastos_common::process_identity::process_identity(std::process::id())
            .ok()
            .flatten()
            .unwrap_or_default()
    }
    #[cfg(not(unix))]
    {
        String::new()
    }
}

fn write_lock_metadata(file: &mut &fs::File, meta: &HostProcessMeta) -> anyhow::Result<()> {
    let mut payload = serde_json::to_vec_pretty(meta)?;
    payload.push(b'\n');
    // Write complete JSON first, then shrink the file to payload length so a
    // concurrent contender reading our locked descriptor never sees a 0-byte window.
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&payload)?;
    file.set_len(payload.len() as u64)?;
    file.sync_data()?;
    Ok(())
}

fn acquire_host_process_lock_inner(
    data_dir: &Path,
    role: &str,
    addr: &str,
) -> anyhow::Result<FileLock> {
    fs::create_dir_all(data_dir)?;
    let lock_path = host_lock_path(data_dir);
    for attempt in 0..4 {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .with_context(|| format!("open host lock {}", lock_path.display()))?;

        let lock = match try_lock_preserving_file(file) {
            Ok(lock) => lock,
            Err((err, mut file)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                let holder = read_lock_metadata_from_file(&mut file);
                let message = holder
                    .map(|meta| host_lock_conflict_message(&lock_path, &meta))
                    .unwrap_or_else(|| {
                        format!(
                            "another ElastOS host already owns {} (another ElastOS host process). Stop it before starting a second live host with the same runtime identity.",
                            lock_path.display()
                        )
                    });
                return Err(anyhow!("{message}"));
            }
            Err((err, _)) => {
                return Err(err)
                    .with_context(|| format!("lock host process file {}", lock_path.display()));
            }
        };

        if !lock_matches_path_inode(&lock, &lock_path)
            .with_context(|| format!("verify host lock inode {}", lock_path.display()))?
        {
            drop(lock);
            if attempt == 3 {
                return Err(anyhow!(
                    "host lock {} kept changing inode during acquisition; retry host startup cleanly",
                    lock_path.display()
                ));
            }
            continue;
        }

        let meta = HostProcessMeta {
            pid: std::process::id(),
            role: role.to_string(),
            addr: addr.to_string(),
            generation: std::env::var("ELASTOS_UPDATE_GENERATION").unwrap_or_default(),
            process_birth: current_process_birth(),
        };
        let mut locked_file: &fs::File = &lock;
        #[cfg(all(test, unix))]
        crate::install_transaction::room_for(&lock_path)?;
        write_lock_metadata(&mut locked_file, &meta)?;

        return Ok(lock.record_host(data_dir));
    }

    Err(anyhow!(
        "failed to acquire stable host lock inode at {}",
        lock_path.display()
    ))
}

pub fn authorize_host_process_start(data_dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    crate::update_controller::leave_old_place(data_dir)?;
    crate::install_transaction::authorize_running_host_start(data_dir)
}

pub fn active_host_process(data_dir: &Path) -> anyhow::Result<Option<HostProcessInfo>> {
    let lock_path = host_lock_path(data_dir);
    if !lock_path.exists() {
        return Ok(None);
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("open host lock {}", lock_path.display()))?;

    match try_lock_preserving_file(file) {
        Ok(free) => {
            free.release()?;
            Ok(None)
        }
        Err((err, mut file)) if err.kind() == std::io::ErrorKind::WouldBlock => {
            Ok(read_lock_metadata_from_file(&mut file).map(Into::into))
        }
        Err((err, _)) => {
            Err(err).with_context(|| format!("inspect host lock {}", lock_path.display()))
        }
    }
}

fn host_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("host-process.lock")
}

fn read_lock_metadata_from_file(file: &mut fs::File) -> Option<HostProcessMeta> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn host_pid_state(pid: u32, process_birth: &str) -> HostPidState {
    if pid == 0 {
        return HostPidState::NotRunning;
    }
    #[cfg(unix)]
    {
        if !process_birth.is_empty() {
            match elastos_common::process_identity::process_identity(pid) {
                Ok(Some(current)) if current == process_birth => {
                    return HostPidState::SameProcessAlive;
                }
                Ok(Some(_)) => return HostPidState::RecycledOrUnverified,
                Ok(None) => return HostPidState::NotRunning,
                Err(_) => return legacy_pid_state_platform(pid),
            }
        }
        legacy_pid_state_platform(pid)
    }
    #[cfg(not(unix))]
    {
        let _ = process_birth;
        HostPidState::RecycledOrUnverified
    }
}

#[cfg(unix)]
fn legacy_pid_state_platform(pid: u32) -> HostPidState {
    let ret = unsafe { libc::kill(pid as i32, 0) };
    if ret == 0 {
        return HostPidState::RecycledOrUnverified;
    }
    match std::io::Error::last_os_error().raw_os_error() {
        // EPERM proves a live process owns this PID under another user/sandbox.
        Some(libc::EPERM) => HostPidState::RecycledOrUnverified,
        Some(libc::ESRCH) => HostPidState::NotRunning,
        _ => HostPidState::RecycledOrUnverified,
    }
}

fn probe_host_addr(addr: &str) -> HostAddrHealth {
    if matches!(addr, "offline" | "fixture" | "online") || addr.trim().is_empty() {
        return HostAddrHealth::NotApplicable;
    }
    let Some(target) = parse_loopback_probe_addr(addr) else {
        return HostAddrHealth::NotApplicable;
    };
    if TcpStream::connect_timeout(&target, Duration::from_millis(250)).is_ok() {
        HostAddrHealth::Reachable
    } else {
        HostAddrHealth::Unreachable
    }
}

fn parse_loopback_probe_addr(addr: &str) -> Option<SocketAddr> {
    let normalized = if let Some(port) = addr.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{port}")
    } else {
        addr.to_string()
    };
    normalized.to_socket_addrs().ok()?.find(SocketAddr::is_ipv4)
}

fn probe_lock_holder(meta: &HostProcessMeta) -> HostLockHolderStatus {
    HostLockHolderStatus {
        pid: meta.pid,
        role: meta.role.clone(),
        addr: meta.addr.clone(),
        pid_state: host_pid_state(meta.pid, &meta.process_birth),
        addr_health: probe_host_addr(&meta.addr),
    }
}

fn host_lock_conflict_message(lock_path: &Path, meta: &HostProcessMeta) -> String {
    let status = probe_lock_holder(meta);
    let liveness = match status.pid_state {
        HostPidState::SameProcessAlive => "running, birth verified",
        HostPidState::NotRunning => "not running",
        HostPidState::RecycledOrUnverified => "pid generation unverified",
    };
    let addr_note = match status.addr_health {
        HostAddrHealth::NotApplicable => String::new(),
        HostAddrHealth::Reachable => "; addr accepts TCP on loopback".to_string(),
        HostAddrHealth::Unreachable => {
            "; addr does not currently accept TCP on loopback".to_string()
        }
    };
    let detail = format!(
        "pid {} ({liveness}), role '{}', addr {}{addr_note}",
        status.pid, status.role, status.addr
    );
    let recovery = match (status.pid_state, status.addr_health) {
        (HostPidState::NotRunning, _) => {
            "The recorded pid is not running, but another process still holds host-process.lock for this data root. Stop any stray elastos host for this home before starting another.".to_string()
        }
        (HostPidState::RecycledOrUnverified, _) => {
            "The recorded pid could not be verified as the same process generation holding host-process.lock (the pid may have been recycled or belong to another user). Do not kill that pid blindly; check `ps` or your service manager. Where this home runs in a terminal, Ctrl+C there stops it.".to_string()
        }
        (HostPidState::SameProcessAlive, HostAddrHealth::Unreachable) => {
            format!(
                "Pid {} still holds host-process.lock while addr {} is not currently accepting TCP on loopback (it may still be starting up or be unresponsive). Wait briefly if it just started, or press Ctrl+C in the terminal where it runs (stop pid {} only after confirming it is hung).",
                status.pid, status.addr, status.pid
            )
        }
        (HostPidState::SameProcessAlive, _) => {
            "Stop it before starting a second live host with the same runtime identity. Use exactly one live host for this home, typically `elastos serve` or `elastos gateway`.".to_string()
        }
    };
    format!(
        "another ElastOS host already owns {} ({detail}). {recovery}",
        lock_path.display()
    )
}

impl From<HostProcessMeta> for HostProcessInfo {
    fn from(value: HostProcessMeta) -> Self {
        Self {
            pid: value.pid,
            role: value.role,
            addr: value.addr,
        }
    }
}

#[derive(Debug, Clone)]
struct BinarySupersessionWatch {
    watch_path: PathBuf,
    watch_stamp: BinaryFileStamp,
    watch_sha256: String,
    /// The watched path is the canonical signed install, which is not the
    /// checked copy this process may have been exec'd from.
    follows_install: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BinaryFileStamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    device_id: u64,
    #[cfg(unix)]
    inode: u64,
}

trait BinarySnapshotReader {
    fn current_exe_path_raw(&self) -> anyhow::Result<PathBuf>;
    #[cfg(unix)]
    fn running_sha256(&self) -> anyhow::Result<String>;
    fn metadata_stamp(&self, path: &Path) -> anyhow::Result<BinaryFileStamp>;
    fn digest_snapshot(&self, path: &Path) -> anyhow::Result<BinarySnapshot>;
}

#[derive(Debug, Clone, Copy)]
struct RealBinarySnapshotReader;

#[derive(Debug, Clone, PartialEq, Eq)]
struct BinarySnapshot {
    stamp: BinaryFileStamp,
    sha256: String,
}

/// This process's private exec copy, when it was started from one.
#[cfg(target_os = "macos")]
pub type RunningExecCopy = Option<crate::setup::verified_executable::ExecCopyGuard>;
/// Other platforms do not exec from a private copy.
#[cfg(not(target_os = "macos"))]
pub type RunningExecCopy = Option<()>;

/// The running image keeps its private copy. On other platforms this is empty.
pub fn hold_running_exec_copy() -> anyhow::Result<RunningExecCopy> {
    #[cfg(target_os = "macos")]
    {
        crate::setup::verified_executable::adopt_running_exec_copy()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(None)
    }
}

pub fn spawn_installed_binary_supersession_watch(data_dir: &Path, role: &str) {
    let mut watch = match BinarySupersessionWatch::from_data_dir(data_dir) {
        Ok(watch) => watch,
        Err(err) => {
            // A signed host or checked copy needs an install it can watch.
            #[cfg(unix)]
            if crate::setup::installed_release_source(data_dir).is_ok_and(|source| source.is_some())
                || crate::running_executable::RunningExecutable::current()
                    .is_ok_and(|image| image.is_held_copy())
            {
                eprintln!("[{role}] {err:#}. Exiting stale host.");
                std::process::exit(75);
            }
            let _ = err;
            return;
        }
    };
    let role = role.to_string();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Some(reason) = watch.superseded_reason() {
                eprintln!("[{}] {}", role, reason);
                #[cfg(target_os = "macos")]
                crate::setup::verified_executable::release_running_exec_copy();
                std::process::exit(75);
            }
        }
    });
}

impl BinarySupersessionWatch {
    fn from_data_dir(data_dir: &Path) -> anyhow::Result<Self> {
        Self::from_reader(data_dir, &RealBinarySnapshotReader)
    }

    fn from_reader(data_dir: &Path, reader: &impl BinarySnapshotReader) -> anyhow::Result<Self> {
        #[cfg(not(unix))]
        let _ = data_dir;
        #[cfg(unix)]
        if let Some((install, sha256)) = crate::binaries::signed_runtime_install(data_dir)? {
            anyhow::ensure!(
                reader.running_sha256()? == sha256,
                "running binary is not the installed release"
            );
            let snapshot = reader.digest_snapshot(&install)?;
            anyhow::ensure!(
                snapshot.sha256 == sha256,
                "installed binary does not match its signed digest"
            );
            return Ok(Self {
                watch_path: install,
                watch_stamp: snapshot.stamp,
                watch_sha256: snapshot.sha256,
                follows_install: true,
            });
        }
        // A dev Home has no signed release. macOS execs that source path, so replacing it still exits 75.
        let executing = normalize_deleted_exe_path(&reader.current_exe_path_raw()?);
        let snapshot = reader.digest_snapshot(&executing)?;
        Ok(Self {
            watch_path: executing,
            watch_stamp: snapshot.stamp,
            watch_sha256: snapshot.sha256,
            follows_install: false,
        })
    }

    fn superseded_reason(&mut self) -> Option<String> {
        self.superseded_reason_with(&RealBinarySnapshotReader)
    }

    fn superseded_reason_with(&mut self, reader: &impl BinarySnapshotReader) -> Option<String> {
        if !self.follows_install {
            let raw = match reader.current_exe_path_raw() {
                Ok(path) => path,
                Err(err) => {
                    return Some(format!(
                        "host executable path could not be read for {}: {err:#}. Exiting stale host.",
                        self.watch_path.display()
                    ));
                }
            };
            if raw.to_string_lossy().ends_with(" (deleted)") {
                return Some(format!(
                    "host executable {} was replaced on disk. Exiting stale host.",
                    self.watch_path.display()
                ));
            }
            let current_exe = normalize_deleted_exe_path(&raw);
            if current_exe != self.watch_path {
                return Some(format!(
                    "host executable moved from {} to {}. Exiting stale host.",
                    self.watch_path.display(),
                    current_exe.display()
                ));
            }
        }

        let current_stamp = match reader.metadata_stamp(&self.watch_path) {
            Ok(stamp) => stamp,
            Err(err) => {
                return Some(format!(
                    "host executable {} could not be verified on disk: {err:#}. Exiting stale host.",
                    self.watch_path.display()
                ));
            }
        };

        if current_stamp == self.watch_stamp {
            return None;
        }

        let current_snapshot = match reader.digest_snapshot(&self.watch_path) {
            Ok(snapshot) => snapshot,
            Err(err) => {
                return Some(format!(
                    "host executable {} changed on disk and could not be re-verified: {err:#}. Exiting stale host.",
                    self.watch_path.display()
                ));
            }
        };
        if current_snapshot.sha256 != self.watch_sha256 {
            return Some(format!(
                "host binary {} changed on disk. Exiting stale host so the newer binary can take over.",
                self.watch_path.display()
            ));
        }

        self.watch_stamp = current_snapshot.stamp;
        None
    }
}

fn current_exe_path_raw() -> anyhow::Result<PathBuf> {
    #[cfg(unix)]
    {
        fs::read_link("/proc/self/exe")
            .or_else(|_| std::env::current_exe())
            .map_err(Into::into)
    }

    #[cfg(not(unix))]
    {
        std::env::current_exe().map_err(Into::into)
    }
}

fn normalize_deleted_exe_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    path.to_path_buf()
}

fn metadata_stamp(path: &Path) -> anyhow::Result<BinaryFileStamp> {
    let metadata = fs::metadata(path)?;
    binary_file_stamp_from_metadata(&metadata)
}

fn sha256_file_streaming(path: &Path) -> anyhow::Result<BinarySnapshot> {
    let mut file = fs::File::open(path)?;
    let stamp = metadata_stamp_from_file(&file)?;
    Ok(BinarySnapshot {
        stamp,
        sha256: crate::running_executable::sha256_of_all(&mut file)?,
    })
}

fn metadata_stamp_from_file(file: &fs::File) -> anyhow::Result<BinaryFileStamp> {
    let metadata = file.metadata()?;
    binary_file_stamp_from_metadata(&metadata)
}

fn binary_file_stamp_from_metadata(metadata: &fs::Metadata) -> anyhow::Result<BinaryFileStamp> {
    Ok(BinaryFileStamp {
        len: metadata.len(),
        modified: metadata.modified()?,
        #[cfg(unix)]
        device_id: {
            use std::os::unix::fs::MetadataExt as _;
            metadata.dev()
        },
        #[cfg(unix)]
        inode: {
            use std::os::unix::fs::MetadataExt as _;
            metadata.ino()
        },
    })
}

impl BinarySnapshotReader for RealBinarySnapshotReader {
    fn current_exe_path_raw(&self) -> anyhow::Result<PathBuf> {
        current_exe_path_raw()
    }

    #[cfg(unix)]
    fn running_sha256(&self) -> anyhow::Result<String> {
        Ok(crate::running_executable::RunningExecutable::current()?.sha256)
    }

    fn metadata_stamp(&self, path: &Path) -> anyhow::Result<BinaryFileStamp> {
        metadata_stamp(path)
    }

    fn digest_snapshot(&self, path: &Path) -> anyhow::Result<BinarySnapshot> {
        sha256_file_streaming(path)
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod test_support {
    use std::os::fd::{FromRawFd as _, RawFd};
    use std::os::unix::fs::MetadataExt as _;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    /// A command another thread spawns while this process has `path` open
    /// shares each open description of it until exec closes its CLOEXEC
    /// copies. This command keeps its copies across exec to hold that window
    /// open until the value drops.
    pub(crate) struct SpawnedWhileOpen(Child);

    impl SpawnedWhileOpen {
        pub(crate) fn new(path: &Path) -> Self {
            let target = std::fs::metadata(path).unwrap();
            let open: Vec<RawFd> = std::fs::read_dir("/dev/fd")
                .unwrap()
                .filter_map(|entry| {
                    let fd: RawFd = entry.ok()?.file_name().to_str()?.parse().ok()?;
                    // Inspect without owning: the descriptor is never closed here.
                    let open =
                        std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
                    let open = open.metadata().ok()?;
                    (open.dev() == target.dev() && open.ino() == target.ino()).then_some(fd)
                })
                .collect();
            assert!(!open.is_empty(), "{} is not open", path.display());
            let mut command = Command::new("/bin/sleep");
            command
                .arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(move || {
                    for &fd in &open {
                        if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            Self(command.spawn().unwrap())
        }
    }

    impl Drop for SpawnedWhileOpen {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Whether another open description can take the exclusive lock on `path` now.
    pub(crate) fn lock_is_free(path: &Path) -> bool {
        super::FileLock::try_exclusive(std::fs::File::open(path).unwrap()).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Debug, Clone)]
    struct TestBinarySnapshotReader {
        state: Rc<TestBinarySnapshotReaderState>,
    }

    #[derive(Debug)]
    struct TestBinarySnapshotReaderState {
        current_exe_raw: RefCell<PathBuf>,
        digest_reads: Cell<usize>,
    }

    impl TestBinarySnapshotReader {
        fn new(path: PathBuf) -> Self {
            Self {
                state: Rc::new(TestBinarySnapshotReaderState {
                    current_exe_raw: RefCell::new(path),
                    digest_reads: Cell::new(0),
                }),
            }
        }

        fn set_current_exe_raw(&self, path: PathBuf) {
            *self.state.current_exe_raw.borrow_mut() = path;
        }

        fn digest_reads(&self) -> usize {
            self.state.digest_reads.get()
        }
    }

    impl BinarySnapshotReader for TestBinarySnapshotReader {
        fn current_exe_path_raw(&self) -> anyhow::Result<PathBuf> {
            Ok(self.state.current_exe_raw.borrow().clone())
        }

        #[cfg(unix)]
        fn running_sha256(&self) -> anyhow::Result<String> {
            Ok(sha256_file_streaming(&self.current_exe_path_raw()?)?.sha256)
        }

        fn metadata_stamp(&self, path: &Path) -> anyhow::Result<BinaryFileStamp> {
            metadata_stamp(path)
        }

        fn digest_snapshot(&self, path: &Path) -> anyhow::Result<BinarySnapshot> {
            self.state
                .digest_reads
                .set(self.state.digest_reads.get().saturating_add(1));
            sha256_file_streaming(path)
        }
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).expect("write file");
    }

    fn test_watch(path: &Path) -> (BinarySupersessionWatch, TestBinarySnapshotReader) {
        let reader = TestBinarySnapshotReader::new(path.to_path_buf());
        let watch =
            BinarySupersessionWatch::from_reader(Path::new("/unused"), &reader).expect("watch");
        (watch, reader)
    }
    #[cfg(unix)]
    #[test]
    fn second_host_lock_for_same_data_dir_is_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _first = acquire_host_process_lock(temp.path(), "gateway", "127.0.0.1:8090")
            .expect("first lock");
        let err = acquire_host_process_lock(temp.path(), "serve", "0.0.0.0:3000")
            .expect_err("second lock should fail");
        assert!(
            err.to_string()
                .contains("another ElastOS host already owns"),
            "unexpected error: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn process_holds_host_lock_tracks_the_guard() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert!(!process_holds_host_lock(temp.path()));
        let guard = acquire_host_process_lock(temp.path(), "serve", "fixture").expect("host lock");
        assert!(process_holds_host_lock(temp.path()));
        drop(guard);
        assert!(!process_holds_host_lock(temp.path()));
    }

    #[cfg(target_os = "macos")]
    fn live_copy_ready(ready: &Path) -> Option<PathBuf> {
        match fs::read_to_string(ready) {
            Ok(path) if !path.is_empty() => Some(PathBuf::from(path)),
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("cannot read {}: {error}", ready.display()),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_copy_ready_waits_for_complete_path() {
        let home = tempfile::tempdir().unwrap();
        let ready = home.path().join("copy-ready");
        assert_eq!(live_copy_ready(&ready), None);
        // Hold the exact create-before-write state that raced with the parent.
        fs::write(&ready, b"").unwrap();
        assert_eq!(live_copy_ready(&ready), None);
        let copy = home.path().join("provider-copies/copy");
        fs::write(&ready, copy.to_str().unwrap()).unwrap();
        assert_eq!(live_copy_ready(&ready), Some(copy));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_provider_copy_survives_host_recovery_then_is_reaped() {
        use sha2::Digest as _;
        use std::io::Read as _;
        use std::os::unix::process::ExitStatusExt as _;
        use std::time::{Duration, Instant};

        const CHILD_HOME: &str = "ELASTOS_TEST_LIVE_COPY_HOME";
        if let Some(home) = std::env::var_os(CHILD_HOME) {
            let home = PathBuf::from(home);
            let binary = home.join("provider");
            let checksum = format!(
                "sha256:{:x}",
                sha2::Sha256::digest(fs::read(&binary).unwrap())
            );
            let _copy = elastos_runtime::provider::CheckedExecutable::pinned(&binary, &checksum)
                .unwrap()
                .with_home_data_dir(&home)
                .verify_at_spawn()
                .unwrap();
            let copy_dir = fs::read_dir(home.join("provider-copies"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let pending = home.join("copy-ready.tmp");
            fs::write(&pending, copy_dir.to_str().unwrap()).unwrap();
            fs::rename(pending, home.join("copy-ready")).unwrap();
            std::io::stdin().read_exact(&mut [0u8]).unwrap();
            return;
        }

        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("provider"), b"#!/bin/sh\nexit 0\n").unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_lock::tests::live_provider_copy_survives_host_recovery_then_is_reaped",
            ])
            .env(CHILD_HOME, home.path())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let ready = home.path().join("copy-ready");
        let root = home.path().join("provider-copies");
        let deadline = Instant::now() + Duration::from_secs(30);
        let copy = loop {
            if let Some(copy) = live_copy_ready(&ready) {
                break copy;
            }
            let status = child.try_wait().unwrap();
            assert!(
                status.is_none() && Instant::now() < deadline,
                "copy owner did not become ready: child={status:?}, root={:?}",
                fs::read_dir(&root).map(|entries| entries.collect::<Vec<_>>())
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(
            fs::read(copy.join("provider")).unwrap(),
            fs::read(home.path().join("provider")).unwrap(),
            "the ready provider copy is complete"
        );
        let copy_lock = fs::File::open(copy.join(".copy-live.lock")).unwrap();
        let error =
            FileLock::try_exclusive(copy_lock).expect_err("the ready provider owns its copy lock");
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        let lock = acquire_host_process_lock(home.path(), "serve", "fixture").unwrap();
        assert!(copy.exists(), "the live provider owns this copy");
        drop(lock);
        child.kill().unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        assert!(copy.exists(), "SIGKILL leaves the copy for recovery");
        let _lock = acquire_host_process_lock(home.path(), "serve", "fixture").unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    /// Apps run in the managed Runtime, which keeps its copies under its own
    /// root. Home's next start clears that root too, before any app is opened.
    #[cfg(target_os = "macos")]
    #[test]
    fn home_start_removes_the_copies_its_crashed_managed_runtime_left() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = tempfile::tempdir().unwrap();
        let data = home.path().canonicalize().unwrap();
        let child = crate::runtime_control::managed_child_data_dirs(&data);
        assert!(child.is_empty(), "none yet");
        let (_, child) = crate::runtime_control::managed_runtime_data_dirs(&data).remove(0);
        let root = child.join("provider-copies");
        let left = root.join("elastos-provider-ABC123");
        fs::create_dir_all(&left).unwrap();
        for private in [&child, &root, &left] {
            fs::set_permissions(private, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let marker = left.join(".copy-live.lock");
        fs::write(&marker, b"").unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
        let _lock = acquire_host_process_lock(&data, "gateway", "fixture").unwrap();
        assert!(!left.exists() && root.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn provider_copy_recovery_problem_does_not_abort_host_start() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("provider-copies");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(elastos_runtime::provider::recover_verified_copies(home.path()).is_err());
        let lock = acquire_host_process_lock(home.path(), "serve", "fixture").unwrap();
        drop(lock);

        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let stale = root.join("elastos-provider-ABC123");
        fs::create_dir(&stale).unwrap();
        fs::set_permissions(&stale, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(stale.join(".copy-live.lock"), b"").unwrap();
        fs::set_permissions(
            stale.join(".copy-live.lock"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let _lock = acquire_host_process_lock(home.path(), "serve", "fixture").unwrap();
        assert!(!stale.exists(), "host start also performs recovery");
    }

    #[cfg(unix)]
    #[test]
    fn model_host_lock_is_data_root_scoped() {
        let temp = tempfile::tempdir().expect("tempdir");
        let first_root = temp.path().join("first-home");
        let second_root = temp.path().join("second-home");
        let first = acquire_host_process_lock(&first_root, "serve", "127.0.0.1:3100")
            .expect("first Home owns its data root");
        let second = acquire_host_process_lock(&second_root, "serve", "127.0.0.1:3101")
            .expect("a distinct Home in the same process owns a separate data root");
        for root in [&first_root, &second_root] {
            assert!(acquire_host_process_lock(root, "serve", "127.0.0.1:3102").is_err());
        }
        drop(first);
        let first = acquire_host_process_lock(&first_root, "serve", "127.0.0.1:3100")
            .expect("release affects only the first data root");
        assert!(acquire_host_process_lock(&second_root, "serve", "127.0.0.1:3102").is_err());
        drop(second);
        let _second = acquire_host_process_lock(&second_root, "serve", "127.0.0.1:3101")
            .expect("the second data root can take its own released lock");
        assert!(acquire_host_process_lock(&first_root, "serve", "127.0.0.1:3102").is_err());
        drop(first);
    }

    #[cfg(unix)]
    #[test]
    fn ended_host_lock_is_free_while_a_command_spawned_under_it_runs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let host = acquire_host_process_lock(temp.path(), "update-recovery", "offline")
            .expect("first lock");
        let _command = test_support::SpawnedWhileOpen::new(&host_lock_path(temp.path()));
        drop(host);
        acquire_host_process_lock(temp.path(), "update-recovery", "offline")
            .expect("the next host must not wait for a command spawned under the last");
    }

    #[cfg(unix)]
    #[test]
    fn released_lock_reports_ok_and_is_free_while_a_command_spawned_under_it_runs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("released.lock");
        let lock = FileLock::try_exclusive(fs::File::create(&path).expect("lock file"))
            .expect("first lock");
        let _command = test_support::SpawnedWhileOpen::new(&path);
        lock.release().expect("release reports its unlock");
        assert!(test_support::lock_is_free(&path));
    }
    #[cfg(unix)]
    #[test]
    fn active_host_process_reports_live_owner() {
        let temp = tempfile::tempdir().expect("tempdir");
        let first = acquire_host_process_lock(temp.path(), "gateway", "127.0.0.1:8090")
            .expect("first lock");
        let owner = active_host_process(temp.path())
            .expect("inspect owner")
            .expect("owner present");
        assert_eq!(owner.role, "gateway");
        assert_eq!(owner.addr, "127.0.0.1:8090");

        first.set_host_process_addr("127.0.0.1:8091").unwrap();
        let updated = active_host_process(temp.path()).unwrap().unwrap();
        assert_eq!(updated.pid, owner.pid);
        assert_eq!(updated.role, owner.role);
        assert_eq!(updated.addr, "127.0.0.1:8091");
    }

    #[test]
    fn normalize_deleted_exe_path_strips_linux_deleted_suffix() {
        let raw = PathBuf::from("/home/test/.local/bin/elastos (deleted)");
        assert_eq!(
            normalize_deleted_exe_path(&raw),
            PathBuf::from("/home/test/.local/bin/elastos")
        );
    }

    #[test]
    fn supersession_watch_startup_reads_one_digest() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (_watch, reader) = test_watch(&exe);
        assert_eq!(reader.digest_reads(), 1);
    }

    #[test]
    fn supersession_watch_skips_digest_when_stamp_is_unchanged() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        for _ in 0..100 {
            assert_eq!(watch.superseded_reason_with(&reader), None);
        }
        assert_eq!(reader.digest_reads(), 1);
    }

    #[test]
    fn supersession_watch_updates_stamp_after_identical_bytes_rewrite() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"same bytes");

        let (mut watch, reader) = test_watch(&exe);
        let initial_reads = reader.digest_reads();

        let replacement = temp.path().join("replacement");
        write_file(&replacement, b"same bytes");
        // Two writes microseconds apart can share one file-clock tick (Windows ticks
        // are coarse), so give the replacement a clearly different mtime.
        // On Unix keep the original mtime so only the inode and device can reveal
        // the swap; Windows has no inode, so there the replacement is later.
        let original_mtime = fs::metadata(&exe)
            .expect("original metadata")
            .modified()
            .expect("mtime");
        #[cfg(not(unix))]
        let replacement_mtime = original_mtime + std::time::Duration::from_secs(2);
        #[cfg(unix)]
        let replacement_mtime = original_mtime;
        fs::File::options()
            .write(true)
            .open(&replacement)
            .expect("open replacement")
            .set_modified(replacement_mtime)
            .expect("set replacement mtime");
        fs::rename(&replacement, &exe).expect("replace file");

        assert_eq!(watch.superseded_reason_with(&reader), None);
        assert_eq!(reader.digest_reads(), initial_reads + 1);

        for _ in 0..100 {
            assert_eq!(watch.superseded_reason_with(&reader), None);
        }
        assert_eq!(reader.digest_reads(), initial_reads + 1);
    }

    #[test]
    fn supersession_watch_detects_same_path_content_replacement() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        let initial_reads = reader.digest_reads();
        write_file(&exe, b"changed content with a different length");

        let reason = watch.superseded_reason_with(&reader).expect("superseded");
        assert!(reason.contains("changed on disk"), "{reason}");
        assert_eq!(reader.digest_reads(), initial_reads + 1);
    }

    #[test]
    fn supersession_watch_detects_atomic_inode_replacement() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        let initial_reads = reader.digest_reads();
        let replacement = temp.path().join("replacement");
        write_file(&replacement, b"modified");
        // Same size as the original and written within one Windows file-clock
        // tick; Windows has no inode, so give the replacement a clearly later
        // mtime, as a real replacement has.
        // On Unix keep the original mtime so only the inode and device can reveal
        // the swap; Windows has no inode, so there the replacement is later.
        let original_mtime = fs::metadata(&exe)
            .expect("original metadata")
            .modified()
            .expect("mtime");
        #[cfg(not(unix))]
        let replacement_mtime = original_mtime + std::time::Duration::from_secs(2);
        #[cfg(unix)]
        let replacement_mtime = original_mtime;
        fs::File::options()
            .write(true)
            .open(&replacement)
            .expect("open replacement")
            .set_modified(replacement_mtime)
            .expect("set replacement mtime");
        fs::rename(&replacement, &exe).expect("replace file");

        let reason = watch.superseded_reason_with(&reader).expect("superseded");
        assert!(reason.contains("changed on disk"), "{reason}");
        assert_eq!(reader.digest_reads(), initial_reads + 1);
    }

    #[test]
    fn supersession_watch_detects_moved_executable_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        let moved = temp.path().join("elastos-new");
        reader.set_current_exe_raw(moved.clone());

        let reason = watch.superseded_reason_with(&reader).expect("superseded");
        assert!(reason.contains("moved"), "{reason}");
        assert!(reason.contains(&moved.display().to_string()), "{reason}");
    }

    #[test]
    fn supersession_watch_detects_deleted_executable() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        fs::remove_file(&exe).expect("remove file");

        let reason = watch.superseded_reason_with(&reader).expect("superseded");
        assert!(reason.contains("could not be verified on disk"), "{reason}");
    }

    #[cfg(unix)]
    #[test]
    fn supersession_watch_follows_the_signed_install_not_the_private_copy() {
        let fixture = crate::installed_release::tests::Fixture::new();
        let install = fixture.data.join("runtime");
        let copy_dir = tempfile::tempdir().expect("copy dir");
        let copy = copy_dir.path().join("executable");
        fs::copy(&install, &copy).expect("copy install");
        let reader = TestBinarySnapshotReader::new(copy.clone());
        fs::write(&copy, b"wrong Runtime bytes").unwrap();
        let error = BinarySupersessionWatch::from_reader(&fixture.data, &reader)
            .expect_err("wrong copy must be refused");
        assert!(error
            .to_string()
            .contains("running binary is not the installed release"));
        fs::copy(&install, &copy).expect("restore matching copy");
        let mut watch = BinarySupersessionWatch::from_reader(&fixture.data, &reader)
            .expect("watch the signed install");
        assert_eq!(watch.watch_path, fs::canonicalize(&install).unwrap());
        reader.set_current_exe_raw(PathBuf::from("/memfd:runtime (deleted)"));
        fs::remove_file(&copy).expect("delete private copy");
        assert!(
            watch.superseded_reason_with(&reader).is_none(),
            "a missing private copy is not a replaced install"
        );
        fs::write(&install, b"replaced signed runtime bytes").expect("replace install");
        let reason = watch
            .superseded_reason_with(&reader)
            .expect("replaced install");
        assert!(reason.contains("changed on disk"), "{reason}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sealed_running_image_admits_against_the_signed_install() {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};
        use std::process::Command;

        const TEST: &str =
            "host_lock::tests::sealed_running_image_admits_against_the_signed_install";
        const DATA: &str = "ELASTOS_TEST_SEALED_RUNTIME_DATA";
        if let Some(data) = std::env::var_os(DATA) {
            let data = PathBuf::from(data);
            let image = crate::running_executable::RunningExecutable::current().unwrap();
            assert!(image.sealed);
            assert_eq!(
                crate::binaries::checked_running_runtime(&data)
                    .unwrap()
                    .signed_checksum()
                    .unwrap(),
                format!("sha256:{}", image.sha256)
            );
            let mut watch = BinarySupersessionWatch::from_data_dir(&data).unwrap();
            assert!(watch.superseded_reason().is_none());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let install = crate::binaries::InstallableRuntime::of(&exe);
        let fixture = crate::installed_release::tests::Fixture::bound_to(&install.path);
        // Test-only copy. Production preparation does not create memfds in this slice.
        let fd = unsafe {
            libc::memfd_create(
                c"elastos-test-image".as_ptr(),
                libc::MFD_ALLOW_SEALING | libc::MFD_CLOEXEC,
            )
        };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let mut file = unsafe { fs::File::from_raw_fd(fd) };
        std::io::copy(&mut fs::File::open(&exe).unwrap(), &mut file).unwrap();
        let seals =
            libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;
        assert_eq!(
            unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) },
            0
        );
        let output = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .args(["--exact", TEST, "--nocapture"])
            .env(DATA, &fixture.data)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn watch_setup_error_returns_when_this_process_is_not_a_private_copy() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(temp.path().join("sources.json"), b"{").expect("sources");
        let error = BinarySupersessionWatch::from_data_dir(temp.path())
            .expect_err("malformed sources must not arm the watch");
        assert!(
            crate::setup::verified_executable::private_exec_dir(&std::env::current_exe().unwrap())
                .is_none(),
            "the test process is not a private exec copy"
        );
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn supersession_watch_detects_linux_deleted_suffix() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("elastos");
        write_file(&exe, b"original");

        let (mut watch, reader) = test_watch(&exe);
        reader.set_current_exe_raw(PathBuf::from(format!("{} (deleted)", exe.display())));

        let reason = watch.superseded_reason_with(&reader).expect("superseded");
        assert!(reason.contains("replaced on disk"), "{reason}");
    }

    #[test]
    fn host_pid_state_reports_dead_verified_and_mismatched_birth() {
        assert_eq!(host_pid_state(0, ""), HostPidState::NotRunning);
        assert_eq!(host_pid_state(9_999_999, ""), HostPidState::NotRunning);
        assert_eq!(
            host_pid_state(std::process::id(), ""),
            HostPidState::RecycledOrUnverified
        );
        let birth = current_process_birth();
        if !birth.is_empty() {
            assert_eq!(
                host_pid_state(std::process::id(), &birth),
                HostPidState::SameProcessAlive
            );
            assert_eq!(
                host_pid_state(std::process::id(), "mismatched-birth"),
                HostPidState::RecycledOrUnverified
            );
        }
    }

    #[test]
    fn probe_host_addr_reports_unreachable_when_nothing_listens() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        assert_eq!(probe_host_addr("127.0.0.1:1"), HostAddrHealth::Unreachable);
        let reachable = listener.local_addr().expect("addr").to_string();
        assert_eq!(probe_host_addr(&reachable), HostAddrHealth::Reachable);
    }

    #[test]
    fn host_lock_conflict_reports_non_listening_verified_holder_without_false_orphan() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _first =
            acquire_host_process_lock(temp.path(), "serve", "127.0.0.1:9").expect("first lock");
        let err = acquire_host_process_lock(temp.path(), "gateway", "127.0.0.1:10")
            .expect_err("second lock should fail");
        let text = err.to_string();
        assert!(
            text.contains("not currently accepting TCP on loopback"),
            "unexpected error: {text}"
        );
        assert!(
            text.contains("press Ctrl+C in the terminal where it runs"),
            "{text}"
        );
        assert!(text.contains("pid"), "{text}");
    }

    #[test]
    fn probe_lock_holder_surfaces_structured_owner_metadata() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let meta = HostProcessMeta {
            pid: std::process::id(),
            role: "gateway".to_string(),
            addr,
            generation: String::new(),
            process_birth: current_process_birth(),
        };
        let status = probe_lock_holder(&meta);
        if !meta.process_birth.is_empty() {
            assert_eq!(status.pid_state, HostPidState::SameProcessAlive);
        } else {
            assert_eq!(status.pid_state, HostPidState::RecycledOrUnverified);
        }
        assert_eq!(status.role, "gateway");
        assert_eq!(status.addr_health, HostAddrHealth::Reachable);
    }

    #[test]
    fn recycled_or_unverified_pid_refuses_blind_kill_advice() {
        let meta = HostProcessMeta {
            pid: std::process::id(),
            role: "serve".to_string(),
            addr: "127.0.0.1:8090".to_string(),
            generation: String::new(),
            process_birth: "stale-generation".to_string(),
        };
        let message = host_lock_conflict_message(Path::new("/tmp/host-process.lock"), &meta);
        assert!(message.contains("pid generation unverified"), "{message}");
        assert!(
            message.contains("Do not kill that pid blindly"),
            "{message}"
        );
        assert!(!message.contains("orphaned"), "{message}");
    }

    #[test]
    fn host_lock_conflict_reports_dead_recorded_pid() {
        let meta = HostProcessMeta {
            pid: 9_999_999,
            role: "serve".to_string(),
            addr: "127.0.0.1:8090".to_string(),
            generation: String::new(),
            process_birth: String::new(),
        };
        let message = host_lock_conflict_message(Path::new("/tmp/host-process.lock"), &meta);
        assert!(message.contains("not running"), "{message}");
        assert!(message.contains("pid 9999999"), "{message}");
    }

    #[test]
    fn write_lock_metadata_truncates_cleanly_on_shorter_payload() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("host-process.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .expect("open");
        let long_meta = HostProcessMeta {
            pid: 123,
            role: "very-long-role-name-for-padding-test".to_string(),
            addr: "127.0.0.1:8090".to_string(),
            generation: "gen-longer-string".to_string(),
            process_birth: "birth-longer-string".to_string(),
        };
        let short_meta = HostProcessMeta {
            pid: 45,
            role: "s".to_string(),
            addr: "127.0.0.1:9".to_string(),
            generation: String::new(),
            process_birth: String::new(),
        };
        write_lock_metadata(&mut &file, &long_meta).expect("write long");
        write_lock_metadata(&mut &file, &short_meta).expect("write short");
        let mut reader = OpenOptions::new().read(true).open(&path).expect("reopen");
        let read_back = read_lock_metadata_from_file(&mut reader).expect("valid short json");
        assert_eq!(read_back.pid, 45);
        assert_eq!(read_back.role, "s");
    }
}
