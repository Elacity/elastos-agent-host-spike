//! Provider bridge for capsule-based providers
//!
//! Manages stdin/stdout communication with a provider capsule process.
//! The runtime sends ProviderRequests and receives ProviderResponses
//! over line-delimited JSON.
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::collections::BTreeMap;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::Mutex as StdMutex;
use std::task::{ready, Context, Poll};
use std::{path::Path, pin::Pin};

use elastos_common::ProviderAuthority;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use elastos_model_contract::{model_input_hash, model_run_id, RuntimeCreateBinding};

#[cfg(test)]
use elastos_provider_fence::process_group::test_hooks::*;
#[cfg(test)]
use elastos_provider_fence::{signal_provider_tree, ProviderPid};
use elastos_provider_fence::{FencePlan, ForkChild, GroupChild, CONFINEMENT_REFUSAL};
use serde::Serialize;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::{process::Command, sync::Mutex};
use tracing::{instrument::WithSubscriber, Instrument};

use super::checked_executable::PreparedExecutable;
use super::registry::{
    EntryType, Provider, ProviderError, ResourceAction, ResourceEntry, ResourceRequest,
    ResourceResponse,
};
use super::CheckedExecutable;

#[cfg(any(target_os = "linux", test))]
mod startup_stderr;

#[cfg(all(test, not(target_os = "linux")))]
use tests::spawn_browser_fixture;

#[cfg(test)]
thread_local! {
    static AFTER_VERIFY_SWAP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn swap_after_verify() {
    AFTER_VERIFY_SWAP.with(|slot| {
        if let Some(swap) = slot.borrow_mut().take() {
            swap();
        }
    });
}

#[cfg(not(test))]
fn swap_after_verify() {}

enum BridgeCommand {
    Provider(FencePlan),
    #[cfg(test)]
    TransportFixture(Box<Command>),
}

impl BridgeCommand {
    fn prepare_provider(plan: FencePlan, executable: &Path) -> Result<Command, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        if cfg!(elastos_unsupported_os_check) {
            return Err(refusal());
        }
        let command = plan.command(executable).map_err(|_| refusal())?;
        Ok(Command::from(command))
    }

    #[cfg(not(test))]
    fn prepare(self, executable: &Path) -> Result<Command, BridgeError> {
        let Self::Provider(plan) = self;
        Self::prepare_provider(plan, executable)
    }

    #[cfg(test)]
    fn prepare(self, executable: &Path) -> Result<Command, BridgeError> {
        match self {
            Self::TransportFixture(command) => Ok(*command),
            Self::Provider(plan) => Self::prepare_provider(plan, executable),
        }
    }
}

/// Timeout for provider requests (30 seconds)
pub(super) const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Above this, a provider call is slow enough to be worth a DEBUG line even
/// when it succeeded: it is the kind of thing someone asking "where did the
/// time go" needs, and it is rare enough not to drown the log.
const SLOW_PROVIDER_REQUEST_MS: u64 = 1_000;
/// How often a still-pending raw provider request is named at warn.
const PENDING_REQUEST_WARN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Timeout for provider init (10 seconds)
pub(super) const INIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Timeout for provider shutdown (5 seconds)
const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The longest line that Home reads from the provider of a bundle.
const BUNDLE_ANSWER_MAX: u64 = 4 << 20;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const MAX_LOCAL_MODEL_SLOTS: usize = 64;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const HOSTED_RUN_BINDING_TTL: std::time::Duration = std::time::Duration::from_secs(7200);
#[cfg(any(target_os = "macos", target_os = "linux"))]
// Bounds unobserved hosted runs as well as active runs. Terminal replies retire
// entries immediately; an unpolled completion remains until the two-hour TTL.
const MAX_HOSTED_RUN_BINDINGS: usize = 4096;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn local_llama_ids(offers: &[serde_json::Value]) -> Result<Vec<&str>, BridgeError> {
    offers
        .iter()
        .filter(|offer| {
            offer
                .pointer("/adapter/kind")
                .and_then(serde_json::Value::as_str)
                == Some("local_llama_cpp_text")
        })
        .map(|offer| {
            offer
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| BridgeError::InitFailed("local offer id unavailable".into()))
        })
        .collect()
}

pub use super::bridge_protocol::{
    is_bridge_transport_failure, BridgeError, LifecycleReader, ObjectLifecycle, ObjectLine,
    ProviderConfig, ProviderRequest, ProviderResponse,
};

// === ProviderBridge ===

/// Internal I/O state for the bridge
struct ProviderIo {
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    reader: Box<dyn AsyncBufRead + Unpin + Send>,
}

/// A started model provider, its engine sockets (assigned and free), the settings
/// it accepted, and the socket on which Runtime takes its online requests.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub type ConfinedModel = (
    ProviderBridge,
    BTreeMap<String, String>,
    Vec<String>,
    ProviderConfig,
    tokio::net::UnixListener,
);

/// Bridge to a provider capsule process.
///
/// Manages serial request/response communication over stdin/stdout.
/// All requests are serialized through a mutex (the provider processes
/// them one at a time).
pub struct ProviderBridge {
    io: Arc<Mutex<ProviderIo>>,
    child: Arc<Mutex<Option<GroupChild>>>,
    /// A forked provider whose pid this process owns. At most one of `child`
    /// and `fork` is set. The host adapter owns signalling and reaping.
    fork: Mutex<Option<ForkChild>>,
    /// The private verified copy the provider was started from. The bridge's
    /// exit watcher takes it as soon as the child is reaped, even if a Runtime
    /// registry still holds the bridge. Linux holds one only when the provider
    /// starts companion programs from the copy's directory.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    executable_copy: Arc<Mutex<Option<PreparedExecutable>>>,
    #[cfg(unix)]
    helper_owner: Mutex<Option<elastos_common::process_lifetime::ParentLifetime>>,
    /// Shutdown, the chain resolver, and the local-model bookkeeping. One
    /// value so every constructor starts from the same defaults.
    tail: BridgeTail,
}

/// An admission refusal supplies a local reply instead of a line to send.
pub type ObjectAdmission = dyn Fn(String) -> Result<ObjectLine, String> + Send + Sync;

/// Shared defaults behind [`ProviderBridge`]. Field access goes through `Deref`.
#[derive(Default)]
pub struct BridgeTail {
    pub object_admission: std::sync::OnceLock<Arc<ObjectAdmission>>,
    /// The most that one answer of this provider may hold. Only the provider of
    /// a bundle has a limit. What is over it is no answer, and its caller ends it.
    answer_max: std::sync::OnceLock<u64>,
    shutdown_lock: Mutex<()>,
    /// True once a shutdown attempt has completed (child reaped, or the
    /// protocol shutdown was delivered on a childless bridge). Later
    /// shutdown() calls are idempotent no-ops.
    shutdown_completed: std::sync::atomic::AtomicBool,
    /// A shutdown attempt makes worker pipe transfer terminal, even if cancelled.
    shutdown_started: std::sync::atomic::AtomicBool,
    /// Provider transport has ended; retries only owe engine settlement.
    fork_reaped: std::sync::atomic::AtomicBool,
    /// Timeout applied to each shutdown settle stage (protocol request,
    /// child wait, force reap). Tests inject a short value.
    shutdown_timeout: std::time::Duration,
    /// Goes with the bridge, after its `child`. Whoever subscribed learns of the drop.
    held: tokio::sync::watch::Sender<()>,
    /// The S1 worker settles on pipe EOF and accepts no provider requests.
    worker: bool,
    worker_stderr: std::sync::Mutex<Option<super::os_entry::WorkerStderr>>,
    /// Optional libraries the plan left out. Named when init sees the helper
    /// exit before it answers.
    omitted_libraries: std::sync::Mutex<Vec<String>>,
    #[cfg(any(target_os = "linux", test))]
    stderr: Option<startup_stderr::Capture>,
    /// Chain's resolver file. Empty for every other helper. A restart keeps
    /// the new helper here, on the bridge the caller already holds.
    chain_resolver: std::sync::Mutex<Option<Arc<super::chain_resolver::ChainResolver>>>,
    chain_routes: Option<Arc<std::sync::Mutex<super::chain_routes::ChainRouteState>>>,
    pub(super) resolv_opened: std::sync::OnceLock<Option<(u64, u64)>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _local_brokers: Mutex<BrokerTasks>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    model_owner: std::sync::OnceLock<super::engine_owner::EngineOwner>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _local_ipc_dir: Mutex<Option<(tempfile::TempDir, std::fs::File)>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _local_provider_pid: Arc<AtomicU32>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _local_provider_birth: Arc<AtomicU64>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    hosted_run_bindings: Arc<StdMutex<BTreeMap<String, HostedRunBinding>>>,
}

impl BridgeTail {
    fn new(shutdown_timeout: std::time::Duration, omitted: Vec<String>) -> Self {
        Self {
            shutdown_timeout,
            omitted_libraries: std::sync::Mutex::new(omitted),
            ..Self::default()
        }
    }
}

impl std::ops::Deref for ProviderBridge {
    type Target = BridgeTail;
    fn deref(&self) -> &Self::Target {
        &self.tail
    }
}

struct ChainHop {
    observed: u64,
    resolver: Option<Arc<super::chain_resolver::ChainResolver>>,
    target: Option<Arc<ProviderBridge>>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
struct HostedRunBinding {
    offer_id: String,
    request_id: String,
    operation: String,
    input_hash: String,
    effect_input_hash: Option<String>,
    input_schema: Option<String>,
    pending: usize,
    accepted: bool,
    dispatched: bool,
    terminal: bool,
    expires_at: std::time::Instant,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct BrokerTasks(Vec<tokio::task::JoinHandle<()>>);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for BrokerTasks {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static REPORT_LAUNCHED_PID: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next confined start writes the launched pid as the child's first stdin
/// line. The probe records that line.
#[cfg(all(test, target_os = "linux"))]
fn set_report_launched_pid(enabled: bool) {
    REPORT_LAUNCHED_PID.with(|cell| cell.set(enabled));
}

#[cfg(all(test, target_os = "linux"))]
fn launched_pid_line(pid: libc::pid_t) -> Option<String> {
    REPORT_LAUNCHED_PID
        .with(|cell| cell.get())
        .then(|| format!("{pid}\n"))
}

#[cfg(not(all(test, target_os = "linux")))]
fn launched_pid_line(_pid: libc::pid_t) -> Option<String> {
    None
}

#[cfg(test)]
fn swap_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
struct HeldUnlinkSwap {
    dev: u64,
    ino: u64,
    aside: std::ffi::CString,
    canary: std::ffi::CString,
}

#[cfg(test)]
static HELD_UNLINK_SWAP: std::sync::Mutex<Option<HeldUnlinkSwap>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn arm_held_unlink_swap(dev: u64, ino: u64, aside: &std::ffi::CStr, canary: &std::ffi::CStr) {
    *HELD_UNLINK_SWAP.lock().expect("held unlink swap") = Some(HeldUnlinkSwap {
        dev,
        ino,
        aside: aside.to_owned(),
        canary: canary.to_owned(),
    });
}

#[cfg(test)]
fn held_unlink_swap_is_armed() -> bool {
    HELD_UNLINK_SWAP.lock().expect("held unlink swap").is_some()
}

/// Tests can move the live name aside and put another directory there before
/// the remove. The swap is for one directory. Production returns at once.
#[cfg(test)]
fn pause_before_held_unlink(parent: &OwnedFd, directory: &OwnedFd, name: &std::ffi::CStr) {
    let Ok(info) = stat_fd(directory.as_raw_fd()) else {
        return;
    };
    let swap = {
        let mut slot = HELD_UNLINK_SWAP.lock().expect("held unlink swap");
        if slot
            .as_ref()
            .is_some_and(|swap| swap.dev != stat_dev(&info) || swap.ino != stat_ino(&info))
        {
            return;
        }
        slot.take()
    };
    let Some(swap) = swap else {
        return;
    };
    unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            name.as_ptr(),
            parent.as_raw_fd(),
            swap.aside.as_ptr(),
        );
        libc::renameat(
            parent.as_raw_fd(),
            swap.canary.as_ptr(),
            parent.as_raw_fd(),
            name.as_ptr(),
        );
    }
}

#[cfg(not(test))]
fn pause_before_held_unlink(_parent: &OwnedFd, _directory: &OwnedFd, _name: &std::ffi::CStr) {}

#[cfg(test)]
struct MismatchSwap {
    dev: u64,
    ino: u64,
    aside: std::ffi::CString,
    canary: std::ffi::CString,
    blocker: std::ffi::CString,
}

#[cfg(test)]
static MISMATCH_SWAP: std::sync::Mutex<Option<MismatchSwap>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn arm_mismatch_swap(
    dev: u64,
    ino: u64,
    aside: &std::ffi::CStr,
    canary: &std::ffi::CStr,
    blocker: &std::ffi::CStr,
) {
    *MISMATCH_SWAP.lock().expect("mismatch swap") = Some(MismatchSwap {
        dev,
        ino,
        aside: aside.to_owned(),
        canary: canary.to_owned(),
        blocker: blocker.to_owned(),
    });
}

/// Tests can replace the private name after the rename and occupy the public
/// name. Production returns at once.
#[cfg(test)]
fn pause_after_quarantine_rename(
    parent: &OwnedFd,
    directory: &OwnedFd,
    quarantine: &std::ffi::CStr,
    name: &std::ffi::CStr,
) {
    let Ok(info) = stat_fd(directory.as_raw_fd()) else {
        return;
    };
    let swap = {
        let mut slot = MISMATCH_SWAP.lock().expect("mismatch swap");
        let matches = slot
            .as_ref()
            .is_some_and(|swap| swap.dev == stat_dev(&info) && swap.ino == stat_ino(&info));
        if !matches {
            return;
        }
        slot.take()
    };
    let Some(swap) = swap else {
        return;
    };
    let aside = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            quarantine.as_ptr(),
            parent.as_raw_fd(),
            swap.aside.as_ptr(),
        )
    };
    let canary = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            swap.canary.as_ptr(),
            parent.as_raw_fd(),
            quarantine.as_ptr(),
        )
    };
    let blocker = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            swap.blocker.as_ptr(),
            parent.as_raw_fd(),
            name.as_ptr(),
        )
    };
    assert_eq!(
        (aside, canary, blocker),
        (0, 0, 0),
        "the identity-check swap could not be arranged"
    );
}

#[cfg(not(test))]
fn pause_after_quarantine_rename(
    _parent: &OwnedFd,
    _directory: &OwnedFd,
    _quarantine: &std::ffi::CStr,
    _name: &std::ffi::CStr,
) {
}

#[cfg(test)]
struct PrivateUnlinkSwap {
    dev: u64,
    ino: u64,
    aside: std::ffi::CString,
    canary: std::ffi::CString,
}

#[cfg(test)]
static PRIVATE_UNLINK_SWAP: std::sync::Mutex<Option<PrivateUnlinkSwap>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn arm_private_unlink_swap(dev: u64, ino: u64, aside: &std::ffi::CStr, canary: &std::ffi::CStr) {
    *PRIVATE_UNLINK_SWAP.lock().expect("private unlink swap") = Some(PrivateUnlinkSwap {
        dev,
        ino,
        aside: aside.to_owned(),
        canary: canary.to_owned(),
    });
}

/// Tests can replace the private name after it has matched the held object.
/// Production returns at once.
#[cfg(test)]
fn pause_before_private_unlink(
    parent: &OwnedFd,
    expected: &libc::stat,
    quarantine: &std::ffi::CStr,
) {
    let swap = {
        let mut slot = PRIVATE_UNLINK_SWAP.lock().expect("private unlink swap");
        let matches = slot
            .as_ref()
            .is_some_and(|swap| swap.dev == stat_dev(expected) && swap.ino == stat_ino(expected));
        if !matches {
            return;
        }
        slot.take()
    };
    let Some(swap) = swap else {
        return;
    };
    let aside = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            quarantine.as_ptr(),
            parent.as_raw_fd(),
            swap.aside.as_ptr(),
        )
    };
    let canary = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            swap.canary.as_ptr(),
            parent.as_raw_fd(),
            quarantine.as_ptr(),
        )
    };
    assert_eq!(
        (aside, canary),
        (0, 0),
        "the private-name swap could not be arranged"
    );
}

#[cfg(not(test))]
fn pause_before_private_unlink(
    _parent: &OwnedFd,
    _expected: &libc::stat,
    _quarantine: &std::ffi::CStr,
) {
}

#[cfg(test)]
struct UnopenedSwap {
    parent_dev: u64,
    parent_ino: u64,
    name: std::ffi::CString,
    aside: std::ffi::CString,
    canary: std::ffi::CString,
}

#[cfg(test)]
static UNOPENED_SWAP: std::sync::Mutex<Option<UnopenedSwap>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn arm_unopened_swap(
    parent: &OwnedFd,
    name: &std::ffi::CStr,
    aside: &std::ffi::CStr,
    canary: &std::ffi::CStr,
) {
    let info = stat_fd(parent.as_raw_fd()).expect("unopened root parent");
    *UNOPENED_SWAP.lock().expect("unopened root") = Some(UnopenedSwap {
        parent_dev: stat_dev(&info),
        parent_ino: stat_ino(&info),
        name: name.to_owned(),
        aside: aside.to_owned(),
        canary: canary.to_owned(),
    });
}

/// Tests can replace one root under their unique fixture parent before it is opened.
/// Production returns at once.
#[cfg(test)]
fn pause_after_creating_root(parent: &OwnedFd, name: &std::ffi::CStr) {
    let Ok(info) = stat_fd(parent.as_raw_fd()) else {
        return;
    };
    let swap = {
        let mut slot = UNOPENED_SWAP.lock().expect("unopened root");
        let matches = slot.as_ref().is_some_and(|swap| {
            swap.parent_dev == stat_dev(&info)
                && swap.parent_ino == stat_ino(&info)
                && swap.name.as_c_str() == name
        });
        if !matches {
            return;
        }
        slot.take()
    };
    let Some(swap) = swap else {
        return;
    };
    let aside = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            name.as_ptr(),
            parent.as_raw_fd(),
            swap.aside.as_ptr(),
        )
    };
    let canary = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            swap.canary.as_ptr(),
            parent.as_raw_fd(),
            name.as_ptr(),
        )
    };
    let hidden = unsafe { libc::fchmodat(parent.as_raw_fd(), name.as_ptr(), 0, 0) };
    assert_eq!(
        (aside, canary, hidden),
        (0, 0, 0),
        "the unopened-root swap could not be arranged"
    );
}

#[cfg(not(test))]
fn pause_after_creating_root(_parent: &OwnedFd, _name: &std::ffi::CStr) {}

/// A provider that was confined at launch and answered `Init`.
///
/// The field is private. `spawn_confined` and `spawn_path_allow` construct it.
/// There is no `From<ProviderBridge>`, so a plain spawn cannot be dressed as confined.
pub struct Confined {
    bridge: Arc<ProviderBridge>,
}

impl Confined {
    pub fn bridge(&self) -> &Arc<ProviderBridge> {
        &self.bridge
    }

    /// Move a verified worker's pipes once into its duplex owner.
    ///
    /// Ready is verified by `spawn_path_allow` before it returns `Confined`.
    /// The transfer has no suspension point. A shared bridge is refused so
    /// the channel alone controls the lifetime of the existing child owner.
    ///
    /// ```compile_fail
    /// use elastos_runtime::provider::bridge::Confined;
    /// fn take_twice(worker: Confined) {
    ///     let first = worker.into_worker_channel();
    ///     let second = worker.into_worker_channel(); // worker was moved
    /// }
    /// ```
    pub fn into_worker_channel(self) -> Result<WorkerChannel, BridgeError> {
        let mut bridge = Arc::try_unwrap(self.bridge)
            .map_err(|_| BridgeError::Refused("worker bridge is shared".into()))?;
        if !bridge.worker
            || *bridge.tail.shutdown_started.get_mut()
            || *bridge.tail.shutdown_completed.get_mut()
        {
            return Err(BridgeError::Refused(
                "channel requires a ready worker".into(),
            ));
        }
        let io = Arc::get_mut(&mut bridge.io)
            .ok_or_else(|| BridgeError::Refused("worker pipes are shared".into()))?
            .get_mut();
        let io = std::mem::replace(
            io,
            ProviderIo {
                writer: Box::new(tokio::io::sink()),
                reader: Box::new(tokio::io::empty()),
            },
        );
        #[cfg(feature = "test-hooks")]
        if let Some(child) = bridge.fork.get_mut() {
            WORKER_TRANSFERS
                .lock()
                .unwrap()
                .push(child.pid().get() as u32);
        }
        Ok(WorkerChannel {
            io,
            input_closed: false,
            _owner: bridge,
        })
    }

    /// Test launches build the bridge; production uses the confined entries.
    #[cfg(test)]
    fn from_ready_worker(bridge: ProviderBridge) -> Self {
        Self {
            bridge: Arc::new(bridge),
        }
    }
}

impl std::fmt::Debug for Confined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Confined")
    }
}

/// One admitted worker's duplex channel. Tokio may split this value for a
/// future pump; both halves then keep this owner alive. Dropping the channel
/// closes both pipe ends and drops the bridge's existing child/reaper owner.
/// Shutdown flushes and closes worker stdin while stdout remains readable.
/// The channel has no cloning or second-take operation.
pub struct WorkerChannel {
    io: ProviderIo,
    input_closed: bool,
    _owner: ProviderBridge,
}

// Transfer runs on the blocking pool. The isolated test reads from its executor.
#[cfg(feature = "test-hooks")]
static WORKER_TRANSFERS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

#[cfg(feature = "test-hooks")]
pub fn take_worker_transfers() -> Vec<u32> {
    std::mem::take(&mut *WORKER_TRANSFERS.lock().unwrap())
}

impl WorkerChannel {
    /// The process that owns this channel, for Home's memory reading.
    pub fn worker_pid(&mut self) -> Option<u32> {
        self._owner
            .fork
            .get_mut()
            .as_ref()
            .map(|child| child.pid().get() as u32)
    }

    /// Keep both pipes open until the reaper confirms the signal on the exit watch.
    pub fn signal_kill(&mut self) {
        if let Some(child) = self._owner.fork.get_mut() {
            child.signal_kill();
        }
    }
}

impl tokio::io::AsyncRead for WorkerChannel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io.reader).poll_read(cx, buffer)
    }
}

impl AsyncWrite for WorkerChannel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.input_closed {
            return Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "worker stdin is closed",
            )));
        }
        Pin::new(&mut self.io.writer).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io.writer).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        // File::poll_shutdown only flushes a pipe. Settle buffered writes,
        // then drop the write end so the worker sees EOF with the reader alive.
        let result = ready!(Pin::new(&mut self.io.writer).poll_flush(cx));
        self.io.writer = Box::new(tokio::io::sink());
        self.input_closed = true;
        Poll::Ready(result)
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl WorkerChannel {
    /// Close the worker's stdout pipe and leave stdin open.
    ///
    /// The worker's next write on that pipe fails. A split read half does not
    /// close this pipe while the write half still owns the channel.
    pub fn close_stdout(&mut self) {
        self.io.reader = Box::new(tokio::io::empty());
    }
}

/// A storage root this start created. Drop removes that directory through the
/// descriptor opened at creation. A root that already existed stays. A later
/// name at the same path is a different file, so it is left in place.
struct CreatedStorageRoot {
    parent: OwnedFd,
    name: std::ffi::CString,
    directory: OwnedFd,
    armed: bool,
}

impl CreatedStorageRoot {
    fn disarm(&mut self) {
        self.armed = false;
    }

    fn remove_opened_root(&self) {
        let _ = unlink_held_directory(&self.parent, &self.directory, Some(&self.name));
    }
}

/// The bridge owns the child. Dropping it reaps that child before `root`
/// removes the directory this start created.
struct ConfinedStart {
    bridge: Option<ProviderBridge>,
    root: CreatedStorageRoot,
}

impl Drop for ConfinedStart {
    fn drop(&mut self) {
        // The child is reaped before the storage root is removed.
        self.bridge.take();
    }
}

impl Drop for CreatedStorageRoot {
    fn drop(&mut self) {
        if self.armed {
            self.remove_opened_root();
        }
    }
}

#[cfg(test)]
struct CheckedLaunchSwap {
    dev: u64,
    ino: u64,
    aside: std::ffi::CString,
    canary: std::ffi::CString,
}

#[cfg(test)]
static CHECKED_LAUNCH_SWAP: std::sync::Mutex<Option<CheckedLaunchSwap>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "linux"))]
fn arm_checked_launch_swap(dev: u64, ino: u64, aside: &std::ffi::CStr, canary: &std::ffi::CStr) {
    *CHECKED_LAUNCH_SWAP.lock().expect("checked launch") = Some(CheckedLaunchSwap {
        dev,
        ino,
        aside: aside.to_owned(),
        canary: canary.to_owned(),
    });
}

/// Tests can place another directory at the storage root after this start has
/// opened it and before the launcher opens that path. The placement is for one
/// directory. Production returns at once.
#[cfg(test)]
fn pause_before_launcher(parent: &OwnedFd, directory: &OwnedFd, name: &std::ffi::CStr) {
    let Ok(info) = stat_fd(directory.as_raw_fd()) else {
        return;
    };
    let swap = {
        let mut slot = CHECKED_LAUNCH_SWAP.lock().expect("checked launch");
        let matches = slot
            .as_ref()
            .is_some_and(|swap| swap.dev == stat_dev(&info) && swap.ino == stat_ino(&info));
        if !matches {
            return;
        }
        slot.take()
    };
    let Some(swap) = swap else {
        return;
    };
    let aside = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            name.as_ptr(),
            parent.as_raw_fd(),
            swap.aside.as_ptr(),
        )
    };
    let canary = unsafe {
        libc::renameat(
            parent.as_raw_fd(),
            swap.canary.as_ptr(),
            parent.as_raw_fd(),
            name.as_ptr(),
        )
    };
    assert_eq!(
        (aside, canary),
        (0, 0),
        "the checked directory could not be set aside"
    );
}

#[cfg(not(test))]
fn pause_before_launcher(_parent: &OwnedFd, _directory: &OwnedFd, _name: &std::ffi::CStr) {}

fn refused(reason: &str) -> BridgeError {
    BridgeError::Refused(reason.to_string())
}

pub(super) fn open_directory(path: &Path) -> std::io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let fd = unsafe {
        libc::open(
            bytes.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

pub(super) fn open_directory_at(
    parent: &OwnedFd,
    name: &std::ffi::CStr,
) -> std::io::Result<OwnedFd> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

fn stat_fd(fd: i32) -> std::io::Result<libc::stat> {
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, info.as_mut_ptr()) } < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { info.assume_init() })
    }
}

fn stat_dev(info: &libc::stat) -> u64 {
    #[cfg(target_os = "linux")]
    {
        info.st_dev
    }
    #[cfg(not(target_os = "linux"))]
    {
        info.st_dev as u64
    }
}

fn stat_ino(info: &libc::stat) -> u64 {
    info.st_ino
}

pub(super) fn lstat_at(directory: &OwnedFd, name: &std::ffi::CStr) -> std::io::Result<libc::stat> {
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            info.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { info.assume_init() })
    }
}

pub(super) fn list_entries(directory: &OwnedFd) -> std::io::Result<Vec<std::ffi::CString>> {
    let duplicate = directory.try_clone()?;
    let stream = unsafe { libc::fdopendir(duplicate.as_raw_fd()) };
    if stream.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // `closedir` closes it. It goes on where the last list through `directory` ended.
    std::mem::forget(duplicate);
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    let mut entry = unsafe { libc::readdir(stream) };
    while !entry.is_null() {
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name != c"." && name != c".." {
            names.push(name.to_owned());
        }
        entry = unsafe { libc::readdir(stream) };
    }
    unsafe { libc::closedir(stream) };
    Ok(names)
}

/// Remove entries through `directory`. A symlink is unlinked itself.
fn remove_children(directory: &OwnedFd) {
    let Ok(names) = list_entries(directory) else {
        return;
    };
    for name in names {
        let Ok(info) = lstat_at(directory, &name) else {
            continue;
        };
        if info.st_mode & libc::S_IFMT == libc::S_IFDIR {
            let Ok(child) = open_directory_at(directory, &name) else {
                continue;
            };
            let Ok(opened) = stat_fd(child.as_raw_fd()) else {
                continue;
            };
            if stat_dev(&opened) == stat_dev(&info) && stat_ino(&opened) == stat_ino(&info) {
                let _ = unlink_held_directory(directory, &child, Some(&name));
            }
        } else {
            unlink_listed_file(directory, &name, &info);
        }
    }
}

/// The last component of the directory this descriptor holds.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn held_directory_name(_directory: &OwnedFd) -> Option<std::ffi::CString> {
    None
}

/// The last component of the directory this descriptor holds.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn held_directory_name(directory: &OwnedFd) -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    #[cfg(target_os = "linux")]
    let bytes = {
        let link = std::fs::read_link(format!("/proc/self/fd/{}", directory.as_raw_fd())).ok()?;
        link.file_name()?.as_bytes().to_vec()
    };
    #[cfg(target_os = "macos")]
    let bytes = {
        let mut buf = [0u8; 1024];
        let rc = unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr().cast()) };
        let path = Path::new(std::ffi::OsStr::from_bytes(text.to_bytes()));
        path.file_name()?.as_bytes().to_vec()
    };
    std::ffi::CString::new(bytes).ok()
}

fn same_directory(left: &libc::stat, right: &libc::stat) -> bool {
    stat_dev(left) == stat_dev(right) && stat_ino(left) == stat_ino(right)
}

fn fill_random(bytes: &mut [u8]) -> bool {
    #[cfg(target_os = "linux")]
    {
        let wrote = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
        wrote == bytes.len() as isize
    }
    #[cfg(not(target_os = "linux"))]
    {
        unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) == 0 }
    }
}

/// A sibling name that no caller chooses. The 16 hex digits come from the
/// kernel random source.
fn private_component() -> Option<std::ffi::CString> {
    let mut bytes = [0u8; 8];
    if !fill_random(&mut bytes) {
        return None;
    }
    let mut name = *b".elastos-held-0000000000000000\0";
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (index, byte) in bytes.iter().enumerate() {
        name[14 + index * 2] = HEX[(byte >> 4) as usize];
        name[15 + index * 2] = HEX[(byte & 0xf) as usize];
    }
    std::ffi::CStr::from_bytes_with_nul(&name)
        .ok()
        .map(std::ffi::CString::from)
}

/// A parent of a storage root or of a cleanup entry is owned by the effective
/// user and has no group or other write permission.
fn parent_is_private(info: &libc::stat) -> bool {
    info.st_uid == unsafe { libc::geteuid() } && info.st_mode & 0o022 == 0
}

fn held_parent_is_private(parent: &OwnedFd) -> bool {
    stat_fd(parent.as_raw_fd()).is_ok_and(|info| parent_is_private(&info))
}

/// Rename without replacing a name that already exists. A parent that is not
/// owned by the effective user, or that is writable by group or other, stays
/// as it is.
fn rename_exclusive(parent: &OwnedFd, from: &std::ffi::CStr, to: &std::ffi::CStr) -> bool {
    if !held_parent_is_private(parent) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        const RENAME_NOREPLACE: libc::c_uint = 1;
        unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                parent.as_raw_fd(),
                from.as_ptr(),
                parent.as_raw_fd(),
                to.as_ptr(),
                RENAME_NOREPLACE,
            ) == 0
        }
    }
    #[cfg(target_os = "macos")]
    {
        const RENAME_EXCL: libc::c_uint = 0x0004;
        unsafe {
            libc::renameatx_np(
                parent.as_raw_fd(),
                from.as_ptr(),
                parent.as_raw_fd(),
                to.as_ptr(),
                RENAME_EXCL,
            ) == 0
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (parent, from, to);
        false
    }
}

/// Put the private name back on the public name. A failed check does not remove
/// the private entry: that entry may be a different file.
fn restore_name(parent: &OwnedFd, quarantine: &std::ffi::CStr, name: &std::ffi::CStr) {
    let _ = rename_exclusive(parent, quarantine, name);
}

fn entry_matches(
    parent: &OwnedFd,
    name: &std::ffi::CStr,
    flags: libc::c_int,
    expected: &libc::stat,
) -> bool {
    if flags == libc::AT_REMOVEDIR {
        let Ok(opened) = open_directory_at(parent, name) else {
            return false;
        };
        let Ok(info) = stat_fd(opened.as_raw_fd()) else {
            return false;
        };
        return same_directory(&info, expected);
    }
    let Ok(info) = lstat_at(parent, name) else {
        return false;
    };
    same_directory(&info, expected)
}

/// Remove the private name only when it is still `expected` and the parent is
/// owned by the effective user with no group or other write permission. A
/// mismatch is renamed back and left in place. A parent that fails that check
/// is left in place.
fn release_private_name(
    parent: &OwnedFd,
    quarantine: &std::ffi::CStr,
    original: &std::ffi::CStr,
    flags: libc::c_int,
    expected: &libc::stat,
) -> bool {
    pause_before_private_unlink(parent, expected, quarantine);
    if !entry_matches(parent, quarantine, flags, expected) {
        restore_name(parent, quarantine, original);
        return false;
    }
    if !held_parent_is_private(parent) {
        return false;
    }
    unsafe { libc::unlinkat(parent.as_raw_fd(), quarantine.as_ptr(), flags) == 0 }
}

/// Move `name` to a private sibling, and remove that sibling only when it is
/// still the held directory. A different directory at the private name is
/// renamed back. `unlinkat` accepts `AT_REMOVEDIR` and rejects every other
/// flag, so the remove names the private entry and only after that check.
fn relocate_held_directory(parent: &OwnedFd, directory: &OwnedFd, name: &std::ffi::CStr) -> bool {
    let Some(quarantine) = private_component() else {
        return false;
    };
    if !rename_exclusive(parent, name, &quarantine) {
        return false;
    }
    pause_after_quarantine_rename(parent, directory, &quarantine, name);
    let Ok(held) = stat_fd(directory.as_raw_fd()) else {
        restore_name(parent, &quarantine, name);
        return false;
    };
    if !entry_matches(parent, &quarantine, libc::AT_REMOVEDIR, &held) {
        restore_name(parent, &quarantine, name);
        return false;
    }
    remove_children(directory);
    release_private_name(parent, &quarantine, name, libc::AT_REMOVEDIR, &held)
}

/// Unlink a non-directory only when its dev and inode are still the listed ones.
fn unlink_listed_file(parent: &OwnedFd, name: &std::ffi::CStr, listed: &libc::stat) -> bool {
    let Some(quarantine) = private_component() else {
        return false;
    };
    if !rename_exclusive(parent, name, &quarantine) {
        return false;
    }
    if !entry_matches(parent, &quarantine, 0, listed) {
        restore_name(parent, &quarantine, name);
        return false;
    }
    release_private_name(parent, &quarantine, name, 0, listed)
}

fn unlink_name_if_held(parent: &OwnedFd, directory: &OwnedFd, name: &std::ffi::CStr) -> bool {
    pause_before_held_unlink(parent, directory, name);
    relocate_held_directory(parent, directory, name)
}

/// Remove the directory this descriptor holds. The current name is read twice
/// so a test can move the directory aside between the reads. The remembered
/// name is the last place to look. Each attempt removes only the directory
/// this descriptor still holds.
fn unlink_held_directory(
    parent: &OwnedFd,
    directory: &OwnedFd,
    remembered: Option<&std::ffi::CStr>,
) -> bool {
    for _ in 0..2 {
        if let Some(name) = held_directory_name(directory) {
            if unlink_name_if_held(parent, directory, &name) {
                return true;
            }
        }
    }
    match remembered {
        Some(name) => unlink_name_if_held(parent, directory, name),
        None => false,
    }
}

fn create_directory_at(parent: &OwnedFd, name: &std::ffi::CStr) -> Result<bool, BridgeError> {
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EEXIST) {
        Ok(false)
    } else {
        Err(BridgeError::Io(error))
    }
}

/// A directory this start created and never opened stays. Removing the name
/// can remove a different directory.
fn keep_unopened_root(parent: &OwnedFd, name: &std::ffi::CStr) {
    // The name stays because this start never opened the directory.
    let _ = (parent, name);
}

fn name_is_symlink(parent: &OwnedFd, name: &std::ffi::CStr) -> bool {
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            info.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc < 0 {
        return false;
    }
    let info = unsafe { info.assume_init() };
    info.st_mode & libc::S_IFMT == libc::S_IFLNK
}

/// Create `storage_root` at 0700 under a parent owned by the effective user
/// with no group or other write permission, and open it with
/// `O_DIRECTORY | O_NOFOLLOW`. The returned guard holds that descriptor.
fn create_storage_root(storage_root: &Path) -> Result<CreatedStorageRoot, BridgeError> {
    use std::os::unix::ffi::OsStrExt;
    let parent_path = storage_root
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            refused("provider start is refused: the storage root has no parent directory")
        })?;
    let name = storage_root.file_name().ok_or_else(|| {
        refused("provider start is refused: the storage root has no directory name")
    })?;
    let parent = open_directory(parent_path).map_err(|error| {
        let symlink = std::fs::symlink_metadata(parent_path)
            .ok()
            .is_some_and(|meta| meta.file_type().is_symlink());
        if symlink || error.raw_os_error() == Some(libc::ELOOP) {
            refused("provider start is refused: the storage root's parent is a symlink")
        } else {
            BridgeError::Io(error)
        }
    })?;
    let parent_stat = stat_fd(parent.as_raw_fd()).map_err(BridgeError::Io)?;
    if !parent_is_private(&parent_stat) {
        return Err(refused(
            if parent_stat.st_uid != unsafe { libc::geteuid() } {
                "provider start is refused: the storage root's parent is not owned by the effective user"
            } else {
                "provider start is refused: the storage root's parent is writable by group or other"
            },
        ));
    }
    let name_c = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| refused("provider start is refused: the storage root name contains NUL"))?;
    let created = create_directory_at(&parent, &name_c)?;
    if created {
        pause_after_creating_root(&parent, &name_c);
    }
    let directory = match open_directory_at(&parent, &name_c) {
        Ok(directory) => directory,
        Err(error) => {
            if created {
                keep_unopened_root(&parent, &name_c);
            }
            let symlink = name_is_symlink(&parent, &name_c);
            return Err(match error.raw_os_error() {
                _ if symlink || error.raw_os_error() == Some(libc::ELOOP) => {
                    refused("provider start is refused: the storage root is a symlink")
                }
                Some(libc::ENOTDIR) => {
                    refused("provider start is refused: the storage root is not a directory")
                }
                _ => BridgeError::Io(error),
            });
        }
    };
    let info = match stat_fd(directory.as_raw_fd()) {
        Ok(info) => info,
        Err(error) => {
            if created {
                let _ = unlink_held_directory(&parent, &directory, Some(&name_c));
            }
            return Err(BridgeError::Io(error));
        }
    };
    if info.st_uid != unsafe { libc::geteuid() } {
        // The opened directory is not ours. Removing `name` can delete a
        // different directory, so both stay.
        return Err(refused(
            "provider start is refused: the storage root is not owned by the effective user",
        ));
    }
    if unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) } < 0
        || unsafe { libc::fsync(directory.as_raw_fd()) } < 0
    {
        let error = std::io::Error::last_os_error();
        if created {
            let _ = unlink_held_directory(&parent, &directory, Some(&name_c));
        }
        return Err(BridgeError::Io(error));
    }
    Ok(CreatedStorageRoot {
        parent,
        name: name_c,
        directory,
        armed: created,
    })
}

fn pipe_writer(pipe: std::fs::File) -> std::io::Result<impl AsyncWrite> {
    // Sender writes the borrowed slice directly to the nonblocking pipe.
    // A Tokio file would keep a second copy after the object wire is wiped.
    tokio::net::unix::pipe::Sender::from_file(pipe)
}

fn pipe_pair() -> Result<(OwnedFd, OwnedFd), BridgeError> {
    let mut fds = [-1; 2];
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
            return Err(BridgeError::Spawn(std::io::Error::last_os_error()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            return Err(BridgeError::Spawn(std::io::Error::last_os_error()));
        }
        for &fd in &fds {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0
            {
                let error = std::io::Error::last_os_error();
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                return Err(BridgeError::Spawn(error));
            }
        }
    }
    if fds[0] < 3 || fds[1] < 3 {
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        return Err(refused(
            "provider start is refused: a pipe descriptor is below fd 3",
        ));
    }
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

/// The chain settings `config.rs`, `rpc.rs`, and `outbound_tls.rs` use.
/// Runtime copies only these names from its own environment. Empty values
/// are left out. Nothing here is logged.
const CHAIN_OPERATOR_KEYS: &[&str] = &[
    "BASE_RPC_URL",
    "BITCOIN_REST_URL",
    "BITCOIN_RPC_USER",
    "BITCOIN_RPC_PASSWORD",
    "ELASTOS_TLS_PQ",
];

fn chain_operator_settings_from(lookup: impl Fn(&str) -> Option<String>) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for key in CHAIN_OPERATOR_KEYS {
        if let Some(value) = lookup(key) {
            if !value.is_empty() {
                map.insert((*key).to_string(), serde_json::Value::String(value));
            }
        }
    }
    serde_json::Value::Object(map)
}

fn chain_resolver_changed(result: &Result<ProviderResponse, BridgeError>) -> bool {
    let name = super::chain_resolver::CHAIN_RESOLVER_CHANGED;
    matches!(result, Err(BridgeError::Refused(message)) if message == name)
}

fn insert_chain_operator_settings(config: &mut ProviderConfig) {
    let settings = chain_operator_settings_from(|key| std::env::var(key).ok());
    if config.extra.is_null() {
        config.extra = serde_json::json!({});
    }
    if let Some(object) = config.extra.as_object_mut() {
        object.insert("operator_settings".to_string(), settings);
    }
}

fn push_config_path(
    paths: &mut Vec<std::path::PathBuf>,
    value: Option<&serde_json::Value>,
) -> Result<(), &'static str> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let Some(text) = value.as_str() else {
        return Err(CONFINEMENT_REFUSAL);
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(CONFINEMENT_REFUSAL);
    }
    let path = std::path::PathBuf::from(text);
    if !paths.contains(&path) {
        paths.push(path);
    }
    Ok(())
}

fn custody_root_names(config: &ProviderConfig) -> Result<Option<Vec<String>>, &'static str> {
    if config.extra.is_null() {
        return Ok(None);
    }
    let Some(roots) = config.extra.get("roots").and_then(|value| value.as_array()) else {
        return Err(CONFINEMENT_REFUSAL);
    };
    if roots.is_empty() || roots.len() > 8 {
        return Err(CONFINEMENT_REFUSAL);
    }
    let mut names = Vec::with_capacity(roots.len());
    for root in roots {
        let Some(name) = root.get("path").and_then(|value| value.as_str()) else {
            return Err(CONFINEMENT_REFUSAL);
        };
        if names.iter().any(|seen| seen == name) {
            return Err(CONFINEMENT_REFUSAL);
        }
        names.push(name.to_owned());
    }
    Ok(Some(names))
}

fn tunnel_cloudflared(config: &ProviderConfig) -> Result<Option<std::path::PathBuf>, &'static str> {
    let Some(value) = config.extra.get("cloudflared_path") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(text) = value.as_str() else {
        return Err(CONFINEMENT_REFUSAL);
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(Some(std::path::PathBuf::from(text)))
}

fn site_root_path(config: &ProviderConfig) -> Result<std::path::PathBuf, &'static str> {
    if let Ok(path) = one_config_path(&config.extra, "site_root") {
        return Ok(path);
    }
    let base = config.base_path.trim();
    if base.is_empty() {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(std::path::PathBuf::from(base))
}

fn one_config_path(
    extra: &serde_json::Value,
    key: &str,
) -> Result<std::path::PathBuf, &'static str> {
    let mut paths = Vec::new();
    push_config_path(&mut paths, extra.get(key))?;
    let Some(path) = paths.pop() else {
        return Err(CONFINEMENT_REFUSAL);
    };
    if !paths.is_empty() {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(path)
}

fn exit_socket_paths(extra: &serde_json::Value) -> Result<Vec<std::path::PathBuf>, &'static str> {
    let Some(backends) = extra.get("backends") else {
        return Ok(Vec::new());
    };
    if backends.is_null() {
        return Ok(Vec::new());
    }
    let Some(backends) = backends.as_array() else {
        return Err(CONFINEMENT_REFUSAL);
    };
    let mut sockets = Vec::new();
    for backend in backends {
        if !backend.is_object() {
            return Err(CONFINEMENT_REFUSAL);
        }
        for name in ["adapter_ipc", "relay_ipc"] {
            let Some(ipc) = backend.get(name) else {
                continue;
            };
            if ipc.is_null() {
                continue;
            }
            if !ipc.is_object() || ipc.get("path").is_none() {
                return Err(CONFINEMENT_REFUSAL);
            }
            push_config_path(&mut sockets, ipc.get("path"))?;
        }
    }
    Ok(sockets)
}

struct BrowserEnginePaths {
    helpers: Vec<std::path::PathBuf>,
    sockets: Vec<std::path::PathBuf>,
    roots: Vec<std::path::PathBuf>,
    /// The Home of an engine that starts a machine, here or on a paired Mac.
    vm_home: Option<std::path::PathBuf>,
}

fn browser_engine_paths(extra: &serde_json::Value) -> Result<BrowserEnginePaths, &'static str> {
    let mut paths = BrowserEnginePaths {
        helpers: Vec::new(),
        sockets: Vec::new(),
        roots: Vec::new(),
        vm_home: None,
    };
    let Some(adapters) = extra.get("adapters") else {
        return Ok(paths);
    };
    if adapters.is_null() {
        return Ok(paths);
    }
    let Some(adapters) = adapters.as_array() else {
        return Err(CONFINEMENT_REFUSAL);
    };
    for adapter in adapters {
        let Some(supervisor) = adapter.get("supervisor") else {
            continue;
        };
        if supervisor.is_null() {
            continue;
        }
        if !supervisor.is_object() {
            return Err(CONFINEMENT_REFUSAL);
        }
        push_config_path(&mut paths.helpers, supervisor.get("program"))?;
        push_config_path(&mut paths.sockets, supervisor.get("control_socket_path"))?;
        let Some(env) = supervisor.get("env") else {
            continue;
        };
        if env.is_null() {
            continue;
        }
        if !env.is_object() {
            return Err(CONFINEMENT_REFUSAL);
        }
        for key in [
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER",
            "ELASTOS_DEBUGFS_BIN",
            "ELASTOS_BROWSER_VM_PYTHON",
        ] {
            push_config_path(&mut paths.helpers, env.get(key))?;
        }
        push_config_path(
            &mut paths.sockets,
            env.get("ELASTOS_BROWSER_VM_CONTROL_SOCKET"),
        )?;
        for key in [
            "ELASTOS_BROWSER_VM_ROOT",
            "ELASTOS_BROWSER_VM_HIBERNATION_DIR",
        ] {
            push_config_path(&mut paths.roots, env.get(key))?;
        }
        if env
            .get("ELASTOS_BROWSER_VM_CONTROL_LAUNCHER")
            .and_then(|value| value.as_str())
            .is_some_and(|path| !path.trim().is_empty())
        {
            paths.vm_home = Some(one_config_path(env, "ELASTOS_BROWSER_VM_DATA_DIR")?);
        }
    }
    Ok(paths)
}

impl ProviderBridge {
    async fn force_child_reap(
        child: &mut GroupChild,
        shutdown_timeout: std::time::Duration,
    ) -> Result<(), BridgeError> {
        child.start_kill().map_err(BridgeError::Io)?;
        match tokio::time::timeout(shutdown_timeout, child.wait()).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(BridgeError::Io(error)),
            Err(_) => Err(BridgeError::Timeout),
        }
    }

    async fn terminate_child_for_init_failure(
        child_mutex: &Mutex<Option<GroupChild>>,
        shutdown_timeout: std::time::Duration,
    ) {
        let mut child_guard = child_mutex.lock().await;
        let Some(mut child) = child_guard.take() else {
            return;
        };

        match child.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {
                let _ = Self::force_child_reap(&mut child, shutdown_timeout).await;
            }
        }
    }

    /// Start a provider whose only authority is its protocol pipes.
    pub async fn spawn_stdio(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Self::spawn_planned(binary_path, config, FencePlan::StdioOnly, false).await
    }

    /// Start WebSpace with access to its own state directory and its protocol pipes.
    pub async fn spawn_webspace(
        binary_path: &CheckedExecutable,
        mut config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let home = std::fs::canonicalize(&config.base_path).map_err(|_| refusal())?;
        config.base_path = home.to_str().ok_or_else(refusal)?.to_owned();
        Self::spawn_planned(binary_path, config, FencePlan::WebSpace(home), false).await
    }

    /// Exit keeps its named Unix sockets and TCP, UDP and DNS egress.
    pub async fn spawn_exit(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let sockets = exit_socket_paths(&config.extra).map_err(|_| refusal())?;
        let plan = FencePlan::exit(sockets).map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// IPFS keeps its repositories, coord files, one kubo binary and swarm.
    pub async fn spawn_ipfs(
        binary_path: &CheckedExecutable,
        mut config: ProviderConfig,
        home: &Path,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let home = if home
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(refusal());
        } else if home.exists() {
            std::fs::canonicalize(home).map_err(|_| refusal())?
        } else if home.is_absolute() {
            home.to_path_buf()
        } else {
            return Err(refusal());
        };
        // A caller that already named a root keeps the canonical home on the
        // wire. An empty base_path stays empty: the provider keeps its native
        // root, which the plan publishes as ELASTOS_DATA_DIR.
        if !config.base_path.trim().is_empty() {
            config.base_path = home.to_str().ok_or_else(refusal)?.to_owned();
        }
        let public = config
            .extra
            .get("runtime_store_mode")
            .and_then(|value| value.as_str())
            == Some("public");
        let plan = if public {
            FencePlan::ipfs_public(home)
        } else {
            FencePlan::ipfs(home)
        }
        .map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// The adapter keeps its helper tree, VM roots and IPC sockets.
    pub async fn spawn_browser_engine(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let paths = browser_engine_paths(&config.extra).map_err(|_| refusal())?;
        let plan = match &paths.vm_home {
            Some(home) => FencePlan::vm_host(home, paths.sockets, paths.roots),
            None => FencePlan::browser_engine(paths.helpers, paths.sockets, paths.roots),
        }
        .map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, true).await
    }

    /// Include the bounded stderr tail only for the Browser fixture.
    #[cfg(any(test, all(target_os = "linux", feature = "test-hooks")))]
    pub fn spawn_browser_engine_for_test(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> impl std::future::Future<Output = Result<Self, BridgeError>> + '_ {
        #[cfg(target_os = "linux")]
        let spawn_browser_fixture = Self::spawn_browser_engine;
        startup_stderr::BROWSER_FIXTURE.scope((), spawn_browser_fixture(binary_path, config))
    }

    /// The block graph reads the Kubo coord file and opens loopback HTTP.
    pub async fn spawn_content_block_graph(
        binary_path: &CheckedExecutable,
        mut config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let home = std::path::Path::new(&config.base_path);
        let home = if home
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(refusal());
        } else if home.exists() {
            std::fs::canonicalize(home).map_err(|_| refusal())?
        } else {
            return Err(refusal());
        };
        config.base_path = home.to_str().ok_or_else(refusal)?.to_owned();
        let plan = FencePlan::content_block_graph(home).map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Media may use its staging root and the named ffprobe and ffmpeg.
    pub async fn spawn_media(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let staging = one_config_path(&config.extra, "staging_root").map_err(|_| refusal())?;
        let ffmpeg = one_config_path(&config.extra, "ffmpeg_path").map_err(|_| refusal())?;
        let ffprobe = one_config_path(&config.extra, "ffprobe_path").map_err(|_| refusal())?;
        let plan = FencePlan::media(staging, ffmpeg, ffprobe).map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Availability may open outbound HTTP, HTTPS and DNS. It gets no Home files.
    pub async fn spawn_availability(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let plan = FencePlan::availability();
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Custody may write the owner-only roots its init names. It gets no network.
    pub async fn spawn_custody(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
        home: &std::path::Path,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let names = custody_root_names(&config).map_err(|_| refusal())?;
        let base = std::path::PathBuf::from(config.base_path.trim());
        let plan = FencePlan::custody(home.to_path_buf(), base, names).map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Protect keeps its protocol pipes. It gets no path and no network.
    pub async fn spawn_protect(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let plan = FencePlan::protect();
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Tunnel may exec one cloudflared and open outbound TCP, UDP and DNS.
    pub async fn spawn_tunnel(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let configured = tunnel_cloudflared(&config).map_err(|_| refusal())?;
        let plan =
            FencePlan::tunnel(binary_path.path(), configured.as_deref()).map_err(|_| refusal())?;
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// Site may read its site root and bind TCP on loopback.
    pub async fn spawn_site(
        binary_path: &CheckedExecutable,
        mut config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        let refusal = || BridgeError::Refused(CONFINEMENT_REFUSAL.into());
        elastos_provider_fence::check_test_confinement_available().map_err(|_| refusal())?;
        let root = site_root_path(&config).map_err(|_| refusal())?;
        let plan = FencePlan::site(root).map_err(|_| refusal())?;
        let root = plan.site_root().ok_or_else(refusal)?;
        let text = root.to_str().ok_or_else(refusal)?.to_owned();
        config.base_path = text.clone();
        if config.extra.is_null() {
            config.extra = serde_json::json!({});
        }
        if let Some(object) = config.extra.as_object_mut() {
            object.insert("site_root".to_string(), serde_json::json!(text));
        }
        Self::spawn_planned(binary_path, config, plan, false).await
    }

    /// The directory ipfs-provider would use when its caller passes no Home.
    pub fn inherited_data_dir() -> std::path::PathBuf {
        super::bridge_protocol::inherited_data_dir()
    }

    async fn spawn_planned(
        binary_path: &CheckedExecutable,
        config: ProviderConfig,
        mut plan: FencePlan,
        own_helpers: bool,
    ) -> Result<Self, BridgeError> {
        let prepared = binary_path
            .verify_at_spawn_blocking()
            .await
            .map_err(BridgeError::Refused)?;
        let copies = binary_path.companion_copies(&prepared);
        for (name, copy) in copies.map_err(BridgeError::Refused)? {
            plan.start_checked_copy(name, copy);
        }
        Self::spawn_command(
            prepared,
            BridgeCommand::Provider(plan),
            config,
            INIT_TIMEOUT,
            SHUTDOWN_TIMEOUT,
            #[cfg(target_os = "linux")]
            std::process::Stdio::piped(),
            #[cfg(not(target_os = "linux"))]
            std::process::Stdio::inherit(),
            own_helpers,
        )
        .await
    }

    fn bridge_from_launch(launched: super::os_entry::Launched) -> Result<Self, BridgeError> {
        #[cfg(target_os = "macos")]
        let executable_copy = {
            #[cfg(not(elastos_unsupported_os_check))]
            {
                Some(launched.prepared)
            }
            #[cfg(elastos_unsupported_os_check)]
            {
                None
            }
        };
        let worker_stderr = launched.stderr;
        #[cfg(all(not(elastos_unsupported_os_check), target_os = "linux"))]
        let prepared = Some(launched.prepared);
        #[cfg(not(all(not(elastos_unsupported_os_check), target_os = "linux")))]
        let prepared: Option<PreparedExecutable> = None;
        let fork = ForkChild::start_with_guard(launched.pid, prepared)
            .map_err(|error| refused(&error.to_string()))?;
        let mut to_child = std::fs::File::from(launched.to_child);
        if let Some(line) = launched_pid_line(launched.pid) {
            use std::io::Write as _;
            to_child
                .write_all(line.as_bytes())
                .map_err(BridgeError::Io)?;
        }
        let from_child = std::fs::File::from(launched.from_child);
        let bridge = Self {
            io: Arc::new(Mutex::new(ProviderIo {
                writer: Box::new(pipe_writer(to_child).map_err(BridgeError::Io)?),
                reader: Box::new(tokio::io::BufReader::new(tokio::fs::File::from_std(
                    from_child,
                ))),
            })),
            child: Arc::new(Mutex::new(None)),
            fork: Mutex::new(Some(fork)),
            #[cfg(target_os = "macos")]
            executable_copy: Arc::new(Mutex::new(executable_copy)),
            #[cfg(target_os = "linux")]
            executable_copy: Arc::new(Mutex::new(None)),
            #[cfg(unix)]
            helper_owner: Mutex::new(None),
            tail: BridgeTail::new(SHUTDOWN_TIMEOUT, launched.omitted_libraries),
        };
        if let Some(opened) = elastos_common::resolv::take_opened_resolv() {
            bridge.resolv_opened.set(opened).ok();
        }
        *bridge.worker_stderr.lock().unwrap() = worker_stderr;
        #[cfg(target_os = "macos")]
        bridge.watch_confined_executable_copy();
        Ok(bridge)
    }

    /// Start a rights-declaring provider through the OS entry and return
    /// `Confined` only after `Init` succeeded.
    ///
    /// The Runtime creates the fresh storage root under a parent owned by the
    /// effective user with no group or other write permission, opens that
    /// directory without following a symlink, and syncs it. The launcher
    /// receives that directory's device and inode, opens the path again, and
    /// refuses when the directory is different. That comparison happens before
    /// the plan and the fork. The child's stdin and stdout are fresh pipes. A
    /// refusal returns `Err` and starts nothing; there is no fallback to the
    /// plain `spawn`.
    pub async fn exited(&self) -> Option<i32> {
        let mut status = self.clone_exit_watch().await?;
        loop {
            if let Some(code) = *status.borrow_and_update() {
                return Some(code);
            }
            if status.changed().await.is_err() {
                return None;
            }
        }
    }

    /// Clone the exit watch while the fork is still owned by this bridge.
    /// Stop can take the fork later; this receiver still sees the real exit.
    pub async fn clone_exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<i32>>> {
        self.fork
            .lock()
            .await
            .as_ref()
            .map(|fork| fork.exit_watch())
    }

    pub async fn spawn_confined(
        component_key: &str,
        authority: &ProviderAuthority,
        binary_path: &CheckedExecutable,
        storage_root: &Path,
        config: ProviderConfig,
    ) -> Result<Confined, BridgeError> {
        let Some(provider) =
            super::rights_table::RuntimeProviderId::from_component_key(component_key)
        else {
            return Err(BridgeError::Refused(format!(
                "provider start is refused: component key \"{component_key}\" is not one of did-provider, wallet-provider, model-provider"
            )));
        };
        let created_root = create_storage_root(storage_root)?;
        let info = stat_fd(created_root.directory.as_raw_fd()).map_err(BridgeError::Io)?;
        let checked = super::os_entry::CheckedDirectory {
            path: storage_root,
            dev: stat_dev(&info),
            ino: stat_ino(&info),
        };
        pause_before_launcher(
            &created_root.parent,
            &created_root.directory,
            &created_root.name,
        );
        let stdio = Self::protocol_pipes()?;
        let launched =
            super::os_entry::start_provider(provider, authority, binary_path, checked, stdio)
                .await
                .map_err(BridgeError::Refused)?;

        let bridge = Self::bridge_from_launch(launched)?;
        if component_key == "bundle-provider" {
            bridge.answer_max.get_or_init(|| BUNDLE_ANSWER_MAX);
        }
        let mut start = ConfinedStart {
            bridge: Some(bridge),
            root: created_root,
        };
        let bridge = start.bridge.as_ref().expect("a confined start owns it");
        bridge.init_provider(config, INIT_TIMEOUT).await?;
        start.root.disarm();
        let bridge = start.bridge.take().expect("a confined start owns it");
        Ok(Confined {
            bridge: Arc::new(bridge),
        })
    }

    fn protocol_pipes() -> Result<super::os_entry::ChildStdio, BridgeError> {
        let (stdin_read, to_child) = pipe_pair()?;
        let (from_child, stdout_write) = pipe_pair()?;
        Ok(super::os_entry::ChildStdio {
            stdin: stdin_read,
            stdout: stdout_write,
            to_child,
            from_child,
        })
    }

    /// `chain-provider/` must be a real directory this user owns before the
    /// path allow-list renders. Create it at mode 0700 when it is missing.
    /// A directory that already existed, and one that appears in the create
    /// race, are accepted through an opened handle: `O_DIRECTORY |
    /// O_NOFOLLOW`, owner check, then `fchmod` to 0700 on that handle. An
    /// older helper created the directory with `create_dir_all` (0755 under
    /// umask 022). A setgid parent stores 02700. Those directories are
    /// tightened and the start continues. A symlink or a non-directory is
    /// refused.
    fn ensure_chain_provider_root(data_dir: &Path) -> Result<(), BridgeError> {
        let root = data_dir.join("chain-provider");
        match Self::accept_chain_provider_root(&root) {
            Ok(()) => Ok(()),
            Err(BridgeError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                Self::create_chain_provider_root(&root)
            }
            Err(err) => Err(err),
        }
    }

    /// Create `chain-provider` at mode 0700. `AlreadyExists` means another
    /// start created it after this one saw `NotFound`. That path uses the
    /// same opened-handle check as a directory that was already there.
    fn create_chain_provider_root(root: &Path) -> Result<(), BridgeError> {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(root) {
            Ok(()) => Self::accept_chain_provider_root(root),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::accept_chain_provider_root(root)
            }
            Err(err) => Err(BridgeError::Io(err)),
        }
    }

    /// Open `root` with `O_DIRECTORY | O_NOFOLLOW`. The owner is checked on
    /// that handle. A directory this user owns is then `fchmod`'d to 0700 and
    /// `fsync`'d, the same calls `create_storage_root` uses, and the start
    /// continues. `NotFound` stays an I/O error so the create path can run.
    /// A symlink or a non-directory never reaches `fchmod`.
    fn accept_chain_provider_root(root: &Path) -> Result<(), BridgeError> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let refused = BridgeError::Refused("provider start is refused: chain-provider is not a directory this user owns with mode 0700. Replace it with a directory you own, then start Home again.".into());
        let dir = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)
        {
            Ok(dir) => dir,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(BridgeError::Io(err))
            }
            Err(_) => return Err(refused),
        };
        let meta = dir.metadata().map_err(BridgeError::Io)?;
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(refused);
        }
        if unsafe { libc::fchmod(dir.as_raw_fd(), 0o700) } < 0
            || unsafe { libc::fsync(dir.as_raw_fd()) } < 0
        {
            return Err(BridgeError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Start localhost, object, or chain on that provider's path allow-list.
    ///
    /// There is no single storage root. A refusal starts nothing. Chain keeps
    /// the start inputs beside this bridge so a resolver change can start the
    /// same helper again.
    pub async fn spawn_path_allow(
        component_key: &str,
        authority: &ProviderAuthority,
        binary_path: &CheckedExecutable,
        data_dir: &Path,
        config: ProviderConfig,
    ) -> Result<Confined, BridgeError> {
        Self::spawn_path_allow_with(
            component_key,
            authority,
            binary_path,
            data_dir,
            config,
            true,
            None,
        )
        .await
    }

    /// `attach_resolver` is set for the bridge the caller holds. A restart
    /// passes false: the replacement stays beside that bridge and does not
    /// watch the file again.
    pub(super) async fn spawn_path_allow_with(
        component_key: &str,
        authority: &ProviderAuthority,
        binary_path: &CheckedExecutable,
        data_dir: &Path,
        mut config: ProviderConfig,
        attach_resolver: bool,
        prepared: Option<PreparedExecutable>,
    ) -> Result<Confined, BridgeError> {
        let admission = super::os_entry::admit_path_allow(component_key, authority)
            .map_err(BridgeError::Refused)?;
        elastos_provider_fence::check_test_confinement_available()
            .map_err(|reason| BridgeError::Refused(reason.into()))?;
        // A symlinked data directory is the real directory it names. The fence
        // and the helper both use that directory, so a read matches the grant.
        let data_dir = &std::fs::canonicalize(data_dir).map_err(BridgeError::Io)?;
        if component_key != "elastos-component-worker" {
            config.base_path = data_dir.to_string_lossy().into_owned();
        }
        let chain = component_key == "chain-provider";
        if chain {
            // A refused chain directory is refused before any executable work.
            Self::ensure_chain_provider_root(data_dir)?;
            // Closed list from this process. The helper applies it in Init.
            // The values are not logged.
            insert_chain_operator_settings(&mut config);
        }
        let prepared = match prepared {
            Some(prepared) => prepared,
            None => super::os_entry::prepare_executable(binary_path)
                .await
                .map_err(BridgeError::Refused)?,
        };
        let stdio = Self::protocol_pipes()?;
        let launched =
            super::os_entry::start_path_allow(admission, binary_path, prepared, data_dir, stdio)
                .map_err(BridgeError::Refused)?;
        let mut bridge = Self::bridge_from_launch(launched)?;
        bridge.tail.worker = component_key == "elastos-component-worker";
        bridge.tail.chain_routes = chain.then(Default::default);
        if attach_resolver && chain {
            bridge.install_chain_resolver(super::chain_resolver::ChainResolver::prepare(
                component_key,
                authority,
                binary_path,
                data_dir,
                &config,
                bridge.resolv_opened.get().copied(),
            ));
        }
        if component_key == "elastos-component-worker" {
            bridge.worker_ready(INIT_TIMEOUT).await?;
            #[cfg(target_os = "macos")]
            bridge.confirm_copy().await?;
        } else {
            bridge.init_provider(config, INIT_TIMEOUT).await?;
        }
        Ok(Confined {
            bridge: Arc::new(bridge),
        })
    }

    async fn worker_ready(&self, timeout: std::time::Duration) -> Result<(), BridgeError> {
        let ready = tokio::time::timeout(timeout, async {
            use tokio::io::AsyncReadExt;
            let mut io = self.io.lock().await;
            io.writer
                .write_all(b"{\"op\":\"launch_verified\"}\n")
                .await?;
            io.writer.flush().await?;
            let mut reply = [0; 16];
            for length in 1..=reply.len() {
                io.reader.read_exact(&mut reply[length - 1..length]).await?;
                if reply[length - 1] == b'\n' {
                    return Ok::<_, std::io::Error>((reply, length));
                }
            }
            Ok((reply, reply.len()))
        })
        .await;
        let mut detail = match ready {
            Ok(Ok((reply, length))) if &reply[..length] == b"{\"ready\":true}\n" => {
                self.worker_stderr
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .take();
                return Ok(());
            }
            Ok(Ok((reply, length))) if &reply[..length] == b"{\"ready\":false}\n" => {
                "worker Ready was refused".into()
            }
            Ok(Ok(_)) => "worker Ready received a wrong reply".into(),
            Err(_) => "worker Ready timed out".into(),
            Ok(Err(error)) => {
                let early = matches!(
                    error.kind(),
                    std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe
                );
                let named = Self::early_exit_detail(
                    &if early {
                        BridgeError::ProcessExited
                    } else {
                        BridgeError::Io(error)
                    },
                    &self
                        .omitted_libraries
                        .lock()
                        .unwrap_or_else(|err| err.into_inner()),
                );
                format!(
                    "{}: {named}",
                    if early {
                        "worker exited early"
                    } else {
                        "worker Ready I/O failed"
                    }
                )
            }
        };
        self.abandon_child_for_restart().await;
        let worker_stderr = self
            .worker_stderr
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(stderr) = worker_stderr {
            let (bytes, read_error) = tokio::task::spawn_blocking(move || {
                stderr.take_bounded(std::time::Duration::from_millis(250))
            })
            .await
            .unwrap_or_else(|error| (Vec::new(), Some(error.to_string())));
            if !bytes.is_empty() {
                detail.push_str("; worker stderr (up to 16 KiB): ");
                detail.push_str(String::from_utf8_lossy(&bytes).trim());
            }
            if let Some(error) = read_error {
                detail.push_str(&format!("; stderr read failed: {error}"));
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.executable_copy.lock().await.take();
        Err(BridgeError::InitFailed(format!(
            "worker Ready failed: {detail}"
        )))
    }

    /// Before a worker gets an app: the copy it started from is still the
    /// checked one. Otherwise the worker ends, and nothing was given to it.
    #[cfg(target_os = "macos")]
    async fn confirm_copy(&self) -> Result<(), BridgeError> {
        let confirmed = match self.executable_copy.lock().await.as_ref() {
            Some(copy) => copy.confirm_started(),
            None => Err("the program ended as it started. Try again".into()),
        };
        let Err(why) = confirmed else {
            return Ok(());
        };
        self.abandon_child_for_restart().await;
        self.executable_copy.lock().await.take();
        Err(BridgeError::Refused(why))
    }

    fn install_chain_resolver(&self, resolver: Arc<super::chain_resolver::ChainResolver>) {
        *self
            .chain_resolver
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(resolver);
    }

    pub(super) fn chain_resolver(&self) -> Option<Arc<super::chain_resolver::ChainResolver>> {
        self.chain_resolver
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) async fn chain_helper_pid(&self) -> Option<libc::pid_t> {
        let live = self.chain_resolver()?.live()?;
        let fork = live.fork.lock().await;
        fork.as_ref().map(|child| child.pid().get())
    }

    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) fn chain_resolver_restarts(&self) -> u64 {
        self.chain_resolver()
            .map(|resolver| resolver.restarts())
            .unwrap_or(0)
    }

    /// What the next chain restart sends: the first Init's `extra`, the
    /// kept Inits, and whether the log overflowed.
    #[cfg(all(
        test,
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) fn chain_restart_plan(
        &self,
    ) -> Option<(serde_json::Value, Vec<serde_json::Value>, bool)> {
        self.chain_resolver()
            .map(|resolver| resolver.restart_plan())
    }

    /// The addresses the live chain helper may contact for `network`, or for
    /// every network, as accepted by `chain_routes`.
    pub fn chain_addresses(&self, network: Option<&str>) -> Vec<String> {
        let live = self.chain_resolver().and_then(|r| r.live());
        let routes = &live.as_deref().unwrap_or(self).tail.chain_routes;
        routes.as_ref().map_or_else(Vec::new, |routes| {
            let routes = routes.lock().unwrap_or_else(|err| err.into_inner());
            routes.addresses(network)
        })
    }

    /// Kill the forked helper without a protocol shutdown. A call that is
    /// already on the pipe then ends, and the caller retries.
    pub(super) async fn abandon_child_for_restart(&self) {
        let mut slot = self.fork.lock().await;
        let Some(mut child) = slot.take() else {
            return;
        };
        child.force_kill();
        match tokio::time::timeout(self.shutdown_timeout, child.status_mut()).await {
            Ok(_) => child.mark_reaped(),
            Err(_) => {
                if child.status_mut().await.is_ok() {
                    child.mark_reaped();
                }
            }
        }
        self.shutdown_completed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Admit only Runtime-selected private engine sockets for the native model provider,
    /// and return the listener for its requests to an online model.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub async fn spawn_confined_model(
        binary: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<ConfinedModel, BridgeError> {
        Self::spawn_model_checked(binary, config).await
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn bind_hosted_socket(hosted: &Path) -> Result<tokio::net::UnixListener, BridgeError> {
        use std::os::unix::fs::PermissionsExt;
        if !super::model_plan::can_name_a_socket(hosted) {
            return Err(BridgeError::Refused("invalid hosted socket path".into()));
        }
        let listener = tokio::net::UnixListener::bind(hosted).map_err(BridgeError::Spawn)?;
        std::fs::set_permissions(hosted, std::fs::Permissions::from_mode(0o600))
            .map_err(BridgeError::Spawn)?;
        Ok(listener)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn spawn_model_checked(
        binary: &CheckedExecutable,
        mut config: ProviderConfig,
    ) -> Result<ConfinedModel, BridgeError> {
        let authority: ProviderAuthority = serde_json::from_value(
            config.extra["runtime_provider_authority"].take(),
        )
        .map_err(|_| {
            BridgeError::Refused("model start refused: signed authority unavailable".into())
        })?;
        config
            .extra
            .as_object_mut()
            .ok_or_else(|| BridgeError::Refused("model start refused: config unavailable".into()))?
            .remove("runtime_provider_authority");
        let signed = authority.clone();
        let admit = move || {
            super::rights::check_rights_against_runtime_templates(
                super::rights_table::RuntimeProviderId::Model,
                &signed,
                super::rights_table::RIGHTS,
            )
        };
        admit().map_err(BridgeError::Refused)?;
        let local_ids = local_llama_ids(
            config.extra["offers"]
                .as_array()
                .ok_or_else(|| BridgeError::InitFailed("model offers unavailable".into()))?,
        )?;
        if local_ids.len() > MAX_LOCAL_MODEL_SLOTS {
            return Err(BridgeError::Refused(
                "model start refused: slot capacity".into(),
            ));
        }
        let ipc_dir = super::model_plan::broker_ipc_dir()?;
        let ipc_path = std::fs::canonicalize(ipc_dir.0.path()).map_err(BridgeError::Spawn)?;
        let owner = super::engine_owner::EngineOwner::new(authority);
        let provider_pid = Arc::new(AtomicU32::new(0));
        let provider_birth = Arc::new(AtomicU64::new(0));
        let mut sockets = BTreeMap::new();
        let mut vacant = Vec::new();
        let mut paths = Vec::new();
        let mut brokers = BrokerTasks::default();
        let budget = super::local_model_broker::BrokerBudget::new();
        for index in 0..MAX_LOCAL_MODEL_SLOTS {
            let socket = ipc_path.join(format!("{index}.sock"));
            let path = (socket.to_str().map(String::from))
                .filter(|_| super::model_plan::can_name_a_socket(&socket))
                .ok_or_else(|| BridgeError::Refused("model start refused: socket path".into()))?;
            if let Some(id) = local_ids.get(index) {
                if sockets.insert(id.to_string(), path.clone()).is_some() {
                    return Err(BridgeError::Refused(
                        "duplicate local model offer ID".into(),
                    ));
                }
            } else {
                vacant.push(path.clone());
            }
            brokers.0.push(
                super::local_model_broker::start(
                    &path,
                    owner.clone(),
                    provider_pid.clone(),
                    provider_birth.clone(),
                    budget.clone(),
                )
                .map_err(BridgeError::Spawn)?,
            );
            paths.push(socket);
        }
        config.extra["runtime_local_sockets"] = serde_json::json!(sockets);
        owner
            .refresh(&mut config)
            .await
            .map_err(BridgeError::Refused)?;
        let retained: BTreeMap<String, String> = serde_json::from_value(
            config.extra["runtime_local_sockets"].clone(),
        )
        .map_err(|_| BridgeError::Refused("engine admission refused: slots unavailable".into()))?;
        for (id, path) in &sockets {
            if !retained.contains_key(id) {
                vacant.push(path.clone());
            }
        }
        sockets = retained;
        let hosted = ipc_path.join(super::model_plan::HOSTED_SOCKET);
        let listener = Self::bind_hosted_socket(&hosted)?;
        config.extra["runtime_hosted_socket"] = serde_json::json!(hosted);
        paths.push(hosted);
        let mut plan =
            super::model_plan::ModelInputs::new(&config, paths).map_err(BridgeError::Refused)?;
        #[cfg(target_os = "linux")]
        {
            config.extra["runtime_connections"] = serde_json::json!(plan.connections.as_raw_fd());
        }
        let executable = binary.duplicate();
        // File verification and fork preparation stay off the executor.
        let launched = tokio::task::spawn_blocking(move || {
            super::model_plan::start_where_possible(&mut plan, |plan| {
                super::child::start(super::child::ChildSpec {
                    model: Some(plan),
                    engine: None,
                    root: Some(plan.root()),
                    provider: super::rights_table::RuntimeProviderId::Model,
                    admitted: admit()?,
                    executable: executable.duplicate(),
                    args: Vec::new(),
                    stdio: Self::protocol_pipes().map_err(|error| error.to_string())?,
                    helper: None,
                })
            })
        })
        .await
        .map_err(|_| BridgeError::Refused("model start refused: launch worker failed".into()))?
        .map_err(BridgeError::Refused)?;
        let (pid, birth) = launched.payload_generation;
        owner.watch_provider(launched.process.exit_watch());
        // The doors close with the provider. One wait serves them all.
        let doors: Vec<_> = brokers.0.iter().map(|door| door.abort_handle()).collect();
        let mut exit = launched.process.exit_watch();
        tokio::spawn(async move {
            let _ = exit.wait_for(Option::is_some).await;
            doors.iter().for_each(|door| door.abort());
        });
        let bridge = Self::from_io(
            tokio::io::BufReader::new(tokio::fs::File::from_std(std::fs::File::from(
                launched.from_child,
            ))),
            tokio::fs::File::from_std(std::fs::File::from(launched.to_child)),
        );
        *bridge.fork.lock().await = Some(launched.process);
        provider_birth.store(birth, Ordering::Release);
        provider_pid.store(pid, Ordering::Release);
        bridge.init_provider(config.clone(), INIT_TIMEOUT).await?;
        *bridge._local_ipc_dir.lock().await = Some(ipc_dir);
        *bridge._local_brokers.lock().await = brokers;
        bridge.tail.model_owner.set(owner).ok();
        // The provider peer is the payload, rather than the macOS watch process.
        bridge
            .tail
            ._local_provider_pid
            .store(pid, Ordering::Release);
        bridge
            .tail
            ._local_provider_birth
            .store(birth, Ordering::Release);
        Ok((bridge, sockets, vacant, config, listener))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn register_local_model_ownership(&self, registry: &super::ProviderRegistry) {
        if let Some(owner) = self.model_owner.get() {
            *registry.local_model_owner.write().await = Some(owner.clone());
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn confined_model_identity(&self) -> Option<(u32, u64)> {
        let pid = self._local_provider_pid.load(Ordering::Acquire);
        let stored = self._local_provider_birth.load(Ordering::Acquire);
        // A provider process presents its own birth. `from_io` leaves the pid at 0.
        (pid != 0 && super::local_model_broker::process_birth(pid) == Some(stored))
            .then_some((pid, stored))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn record_confined_model_run(
        &self,
        request: &serde_json::Value,
    ) -> Result<Option<String>, BridgeError> {
        if self.confined_model_identity().is_none() || request["op"] != "runs_create" {
            return Ok(None);
        }
        let Some(offer_id) = request["offer_id"].as_str() else {
            return Ok(None);
        };
        let hosted_instance = offer_id
            .strip_prefix("model:hosted-")
            .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if !hosted_instance && offer_id != "model:openrouter" && offer_id != "model:venice" {
            return Ok(None);
        }
        let rejected = || BridgeError::Provider {
            code: "context_rejected".into(),
            message: "Runtime model run binding unavailable".into(),
        };
        let binding: RuntimeCreateBinding = serde_json::from_value(
            request
                .get("runtime_binding")
                .cloned()
                .ok_or_else(rejected)?,
        )
        .map_err(|_| rejected())?;
        let operation = request["operation"].as_str().ok_or_else(rejected)?;
        let input = request.get("input").ok_or_else(rejected)?;
        binding
            .validate(offer_id, operation, input)
            .map_err(|_| rejected())?;
        let run_id = model_run_id(&binding);
        let effect_input_hash = match operation {
            "text.generate" if input["schema"] == elastos_model_contract::TEXT_INPUT_V1_SCHEMA => {
                input
                    .get("prompt")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|prompt| model_input_hash(&serde_json::json!(prompt)).ok())
            }
            "text.generate" if input["schema"] == elastos_model_contract::TEXT_INPUT_V2_SCHEMA => {
                elastos_model_contract::validate_text_input_v2(input).map_err(|_| rejected())?;
                Some(model_input_hash(&input["messages"]).map_err(|_| rejected())?)
            }
            elastos_model_contract::decisions::OPERATION
                if input["schema"] == elastos_model_contract::decisions::INPUT_SCHEMA =>
            {
                input.get("state").and_then(|state| {
                    input.get("questions").and_then(|questions| {
                        model_input_hash(&serde_json::json!({
                            "state": state, "questions": questions
                        }))
                        .ok()
                    })
                })
            }
            _ => None,
        };
        let now = std::time::Instant::now();
        let mut runs = self.hosted_run_bindings.lock().map_err(|_| rejected())?;
        runs.retain(|_, run| run.expires_at > now);
        if let Some(existing) = runs.get_mut(&run_id) {
            if existing.offer_id != offer_id
                || existing.request_id != binding.request_id
                || existing.operation != operation
                || existing.input_hash != binding.input_hash
            {
                return Err(rejected());
            }
            existing.pending = existing.pending.saturating_add(1);
        } else {
            if runs.len() >= MAX_HOSTED_RUN_BINDINGS {
                return Err(rejected());
            }
            runs.insert(
                run_id.clone(),
                HostedRunBinding {
                    offer_id: offer_id.to_owned(),
                    request_id: binding.request_id,
                    operation: operation.to_owned(),
                    input_hash: binding.input_hash,
                    effect_input_hash,
                    input_schema: input["schema"].as_str().map(str::to_owned),
                    pending: 1,
                    accepted: false,
                    dispatched: false,
                    terminal: false,
                    expires_at: now + HOSTED_RUN_BINDING_TTL,
                },
            );
        }
        Ok(Some(run_id))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    /// `sent`: this attempt reached the provider. One that did not takes
    /// nothing from another attempt at the same run.
    fn settle_confined_model_run(&self, run_id: &str, accepted: bool, sent: bool) {
        if let Ok(mut runs) = self.hosted_run_bindings.lock() {
            if let Some(run) = runs.get_mut(run_id) {
                run.pending = run.pending.saturating_sub(1);
                run.accepted |= accepted;
                run.dispatched &= accepted || !sent;
                if run.pending == 0 && (!run.accepted || run.terminal) {
                    runs.remove(run_id);
                }
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn retire_terminal_model_run(&self, response: &serde_json::Value) {
        if response["status"] != "ok" {
            return;
        }
        let data = &response["data"];
        let terminal_status = matches!(
            data["status"].as_str(),
            Some("completed" | "failed" | "cancelled" | "settlement_unknown")
        );
        let terminal_event = data["events"]
            .as_array()
            .is_some_and(|events| events.iter().any(|event| event["terminal"] == true));
        if !(terminal_status || terminal_event) {
            return;
        }
        let Some(run_id) = data["run_id"].as_str() else {
            return;
        };
        if let Ok(mut runs) = self.hosted_run_bindings.lock() {
            if let Some(run) = runs.get_mut(run_id) {
                run.terminal = true;
                if run.pending == 0 {
                    runs.remove(run_id);
                }
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn confined_model_run_matches(
        &self,
        offer_id: &str,
        run_id: &str,
        request_id: &str,
    ) -> bool {
        self.confined_model_identity().is_some()
            && self.hosted_run_bindings.lock().is_ok_and(|runs| {
                runs.get(run_id).is_some_and(|run| {
                    run.offer_id == offer_id
                        && run.request_id == request_id
                        && (run.dispatched || run.accepted)
                        && !run.terminal
                        && run.expires_at > std::time::Instant::now()
                })
            })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn confined_model_effect_matches(
        &self,
        offer_id: &str,
        run_id: &str,
        request_id: &str,
        effect: &str,
        body: &[u8],
    ) -> bool {
        if !self.confined_model_run_matches(offer_id, run_id, request_id) {
            return false;
        }
        if effect == "job_status" {
            return body.is_empty();
        }
        let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
            return false;
        };
        let Some(object) = body.as_object() else {
            return false;
        };
        self.hosted_run_bindings.lock().is_ok_and(|runs| {
            runs.get(run_id).is_some_and(|run| {
                let expected = run.effect_input_hash.as_deref();
                let bound_hash = match effect {
                    "text" if run.operation == "text.generate" => {
                        let messages = body.get("messages").and_then(serde_json::Value::as_array);
                        let message =
                            messages.and_then(|items| (items.len() == 1).then(|| &items[0]));
                        let prompt =
                            message
                                .and_then(serde_json::Value::as_object)
                                .and_then(|item| {
                                    (item.len() == 2 && item.get("role")?.as_str()? == "user")
                                        .then(|| item.get("content")?.as_str())
                                        .flatten()
                                });
                        if body["stream"] != true
                            || object.iter().any(|(key, value)| match key.as_str() {
                                "model" | "stream" | "max_tokens" | "messages" => false,
                                "venice_parameters" => {
                                    *value
                                        != serde_json::json!({"include_venice_system_prompt": false})
                                }
                                "provider" => *value != serde_json::json!({"allow_fallbacks": false}),
                                _ => true,
                            })
                        {
                            None
                        } else {
                            match run.input_schema.as_deref() {
                                Some(elastos_model_contract::TEXT_INPUT_V1_SCHEMA) => prompt
                                    .and_then(|value| {
                                        model_input_hash(&serde_json::json!(value)).ok()
                                    }),
                                Some(elastos_model_contract::TEXT_INPUT_V2_SCHEMA) => body
                                    .get("messages")
                                    .and_then(|messages| model_input_hash(messages).ok()),
                                _ => None,
                            }
                        }
                    }
                    "responses"
                        if run.operation == "text.generate"
                            && run.input_schema.as_deref()
                                == Some(elastos_model_contract::TEXT_INPUT_V1_SCHEMA) =>
                    {
                        if body["stream"] != true
                            || body["store"] != false
                            || object.keys().any(|key| {
                                !matches!(
                                    key.as_str(),
                                    "model" | "input" | "stream" | "store" | "max_output_tokens"
                                )
                            })
                        {
                            None
                        } else {
                            body.get("input")
                                .and_then(serde_json::Value::as_str)
                                .and_then(|value| model_input_hash(&serde_json::json!(value)).ok())
                        }
                    }
                    "decisions"
                        if run.operation == elastos_model_contract::decisions::OPERATION =>
                    {
                        if body["provider"] != serde_json::json!({"allow_fallbacks": false})
                            || object.keys().any(|key| {
                                !matches!(
                                    key.as_str(),
                                    "model" | "state" | "questions" | "provider"
                                )
                            })
                        {
                            None
                        } else {
                            body.get("state").and_then(|state| {
                                body.get("questions").and_then(|questions| {
                                    model_input_hash(&serde_json::json!({
                                        "state": state, "questions": questions
                                    }))
                                    .ok()
                                })
                            })
                        }
                    }
                    "job_create" => {
                        return object.len() == 4
                            && body["offer_id"] == offer_id
                            && body["request_id"] == request_id
                            && body["operation"] == run.operation
                            && body.get("input").is_some_and(|input| {
                                model_input_hash(input).is_ok_and(|hash| hash == run.input_hash)
                            });
                    }
                    "job_cancel" => return object.len() == 1 && body.get("job_id").is_some(),
                    _ => None,
                };
                bound_hash
                    .as_deref()
                    .is_some_and(|hash| Some(hash) == expected)
            })
        })
    }

    async fn spawn_command(
        prepared: PreparedExecutable,
        command: BridgeCommand,
        config: ProviderConfig,
        init_timeout: std::time::Duration,
        shutdown_timeout: std::time::Duration,
        stderr: std::process::Stdio,
        own_helpers: bool,
    ) -> Result<Self, BridgeError> {
        let confined = matches!(&command, BridgeCommand::Provider(_));
        let mut command = command.prepare(prepared.exec_path())?;
        #[cfg(unix)]
        let helper_owner = if own_helpers {
            let owner = elastos_common::process_lifetime::ParentLifetime::new()
                .map_err(BridgeError::Spawn)?;
            owner
                .configure(command.as_std_mut())
                .map_err(BridgeError::Spawn)?;
            Some(owner)
        } else {
            None
        };
        #[cfg(not(unix))]
        let _ = own_helpers;
        #[cfg(target_os = "linux")]
        prepared.configure_command(&mut command);
        swap_after_verify();
        use std::os::unix::process::CommandExt as _;
        command.as_std_mut().process_group(0);
        let child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                if confined {
                    BridgeError::Refused(CONFINEMENT_REFUSAL.into())
                } else {
                    BridgeError::Spawn(error)
                }
            })?;
        #[cfg(any(target_os = "linux", test))]
        let (child, stderr) = {
            let mut child = child;
            let stderr = child.stderr.take().map(startup_stderr::Capture::start);
            (child, stderr)
        };
        let mut child = GroupChild::new(child);
        // Linux has exec'd the held descriptor; the child keeps its own copy
        // when a script needs one. The bridge keeps a private copy's directory:
        // always on macOS, and on Linux while companions can still be started.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let prepared = prepared.has_private_dir().then_some(prepared);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        drop(prepared);

        let stdin = match child.take_stdin() {
            Some(stdin) => stdin,
            None => {
                let child = Mutex::new(Some(child));
                Self::terminate_child_for_init_failure(&child, shutdown_timeout).await;
                return Err(BridgeError::InitFailed(
                    "spawned provider missing piped stdin".to_string(),
                ));
            }
        };
        let stdout = match child.take_stdout() {
            Some(stdout) => stdout,
            None => {
                let child = Mutex::new(Some(child));
                Self::terminate_child_for_init_failure(&child, shutdown_timeout).await;
                return Err(BridgeError::InitFailed(
                    "spawned provider missing piped stdout".to_string(),
                ));
            }
        };

        let bridge = Self {
            io: Arc::new(Mutex::new(ProviderIo {
                writer: Box::new(stdin),
                reader: Box::new(tokio::io::BufReader::new(stdout)),
            })),
            child: Arc::new(Mutex::new(Some(child))),
            fork: Mutex::new(None),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            executable_copy: Arc::new(Mutex::new(prepared)),
            #[cfg(unix)]
            helper_owner: Mutex::new(helper_owner),
            tail: BridgeTail {
                #[cfg(any(target_os = "linux", test))]
                stderr,
                ..BridgeTail::new(shutdown_timeout, Vec::new())
            },
        };

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        bridge.watch_executable_copy();
        bridge.init_provider(config, init_timeout).await?;
        #[cfg(any(target_os = "linux", test))]
        if let Some(stderr) = &bridge.stderr {
            stderr.stop_recording();
        }
        Ok(bridge)
    }

    /// Looks when a child of the Runtime ends or the bridge goes away, and sleeps in between.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn watch_executable_copy(&self) {
        let (child, copy) = (self.child.clone(), self.executable_copy.clone());
        let mut held = self.tail.held.subscribe();
        // Without this signal Tokio could not start the child either.
        let child_ends = tokio::signal::unix::SignalKind::child();
        let Ok(mut ends) = tokio::signal::unix::signal(child_ends) else {
            return;
        };
        tokio::spawn(async move {
            let mut dropped = false;
            while copy.lock().await.is_some() {
                let reaped = match child.lock().await.as_mut() {
                    Some(process) => {
                        // Dropping a bridge ends its provider. Hold the copy
                        // until the child is reaped, even across that drop.
                        if dropped {
                            let _ = process.start_kill();
                        }
                        matches!(process.try_wait(), Ok(Some(_)))
                    }
                    None => true,
                };
                if reaped {
                    copy.lock().await.take();
                    return;
                }
                tokio::select! {
                    _ = ends.recv() => {}
                    _ = held.changed(), if !dropped => dropped = true,
                }
            }
        });
    }

    /// Remove the confined provider's verified copy once its fork child has
    /// been reaped, including when the bridge stays held after the exit.
    #[cfg(target_os = "macos")]
    fn watch_confined_executable_copy(&self) {
        let fork = self.fork.try_lock().ok();
        let Some(mut exit) = fork.and_then(|fork| fork.as_ref().map(ForkChild::exit_watch)) else {
            return;
        };
        let copy = Arc::clone(&self.executable_copy);
        tokio::spawn(async move {
            if exit.wait_for(Option::is_some).await.is_ok() {
                copy.lock().await.take();
            }
        });
    }

    fn exited_before_reply(error: &BridgeError) -> bool {
        match error {
            BridgeError::ProcessExited => true,
            BridgeError::Io(err) if err.kind() == std::io::ErrorKind::BrokenPipe => true,
            _ => false,
        }
    }

    /// Name omitted optional libraries when the helper exits before it answers.
    pub(super) fn early_exit_detail(error: &BridgeError, omitted: &[String]) -> String {
        let mut detail = error.to_string();
        if Self::exited_before_reply(error) && !omitted.is_empty() {
            detail.push_str("; ");
            detail.push_str(&omitted.join("; "));
        }
        detail
    }

    /// The one Init implementation: send `Init`, bound by `init_timeout`, and
    /// settle a failed start through `shutdown`.
    async fn init_provider(
        &self,
        config: ProviderConfig,
        init_timeout: std::time::Duration,
    ) -> Result<(), BridgeError> {
        let init_req = ProviderRequest::Init { config };
        let response = match tokio::time::timeout(init_timeout, self.request_raw(init_req)).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                let shutdown_error = self.shutdown().await.err().map(|err| err.to_string());
                let named = Self::early_exit_detail(
                    &error,
                    &self
                        .omitted_libraries
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                );
                let detail = match shutdown_error {
                    Some(shutdown_error) => {
                        format!("{named}; failed to settle provider child: {shutdown_error}")
                    }
                    None => named,
                };
                #[cfg(any(target_os = "linux", test))]
                if Self::exited_before_reply(&error) {
                    if let Some(stderr) = &self.stderr {
                        return Err(BridgeError::InitFailed(stderr.append_to(detail).await));
                    }
                }
                return Err(BridgeError::InitFailed(detail));
            }
            Err(_) => {
                let shutdown_error = self.shutdown().await.err().map(|err| err.to_string());
                let detail = match shutdown_error {
                    Some(shutdown_error) => {
                        format!("provider init timed out; failed to settle provider child: {shutdown_error}")
                    }
                    None => "provider init timed out".to_string(),
                };
                return Err(BridgeError::InitFailed(detail));
            }
        };

        match response {
            ProviderResponse::Ok { .. } => Ok(()),
            ProviderResponse::Error { code, message } => {
                if code == "no_public_runtime_did" {
                    let _ = self.shutdown().await;
                    return Err(BridgeError::NoPublicRuntimeDid);
                }
                let shutdown_error = self.shutdown().await.err().map(|err| err.to_string());
                let detail = match shutdown_error {
                    Some(shutdown_error) => {
                        format!(
                            "{code}: {message}; failed to settle provider child: {shutdown_error}"
                        )
                    }
                    None => format!("{code}: {message}"),
                };
                Err(BridgeError::InitFailed(detail))
            }
        }
    }

    /// Create a bridge from existing I/O handles (for testing). The pid stays 0,
    /// so this bridge is not a confined model process.
    pub fn from_io(
        reader: impl AsyncBufRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        Self {
            io: Arc::new(Mutex::new(ProviderIo {
                writer: Box::new(writer),
                reader: Box::new(reader),
            })),
            child: Arc::new(Mutex::new(None)),
            fork: Mutex::new(None),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            executable_copy: Arc::new(Mutex::new(None)),
            #[cfg(unix)]
            helper_owner: Mutex::new(None),
            tail: BridgeTail::new(SHUTDOWN_TIMEOUT, Vec::new()),
        }
    }

    /// Home's second chain Init. A resolver change restarts the helper and
    /// this sends the same Init once more. A second change is returned by
    /// the name `chain_resolver_changed`.
    pub async fn accept_following_init(
        &self,
        config: ProviderConfig,
    ) -> Result<ProviderResponse, BridgeError> {
        match self
            .request(ProviderRequest::Init {
                config: config.clone(),
            })
            .await
        {
            err if chain_resolver_changed(&err) => {
                self.request(ProviderRequest::Init { config }).await
            }
            other => other,
        }
    }

    /// Send a request and receive a response (with timeout).
    ///
    /// An Init that returns Ok is the config a chain restart will use. A
    /// refused Init is not recorded.
    pub async fn request(&self, req: ProviderRequest) -> Result<ProviderResponse, BridgeError> {
        let accepted = if let ProviderRequest::Init { config } = &req {
            Some(config.clone())
        } else {
            None
        };
        // Prepare files before taking the Init order; hold it from dispatch to record.
        let recorder = accepted.as_ref().and_then(|_| self.chain_resolver());
        let hop = self.prepare_chain_dispatch().await?;
        let _order = match &recorder {
            Some(resolver) => Some(resolver.init_order().lock().await),
            None => None,
        };
        let observed = hop.observed;
        let result = match hop.target.clone() {
            Some(bridge) => tokio::time::timeout(REQUEST_TIMEOUT, bridge.request_raw(req)).await,
            None => tokio::time::timeout(REQUEST_TIMEOUT, self.request_raw(req)).await,
        };
        let result = match result {
            Ok(response) => response,
            Err(_) => Err(BridgeError::Timeout),
        };
        let result = self.finish_chain_dispatch(hop, result);
        if matches!(result, Ok(ProviderResponse::Ok { .. })) {
            if let (Some(config), Some(resolver)) = (accepted, &recorder) {
                let raw = serde_json::to_value(&config).map_err(BridgeError::Serde)?;
                self.race_restart_before_record().await?;
                resolver.record_accepted(observed, &raw).await?;
            }
        }
        result
    }

    /// Send a request and receive a response (no timeout).
    async fn request_raw(&self, req: ProviderRequest) -> Result<ProviderResponse, BridgeError> {
        let line = self
            .send_json_line(req, None, super::dispatch::current())
            .await?;
        serde_json::from_str(line.trim()).map_err(BridgeError::Serde)
    }

    /// A raw request on this bridge's own pipe, like `request_raw`: no chain
    /// resolver hop and no Init record. The chain restart replays its kept
    /// Inits to the replacement through this, which keeps the restart from
    /// calling back into `send_raw`.
    pub(super) async fn send_raw_line(
        &self,
        request: serde_json::Value,
    ) -> Result<serde_json::Value, BridgeError> {
        let line = self
            .send_json_line(request, None, super::dispatch::current())
            .await?;
        serde_json::from_str(line.trim()).map_err(BridgeError::Serde)
    }

    /// Send arbitrary JSON to the provider (bypasses typed ProviderRequest enum).
    /// Used by the generic provider proxy to forward custom ops.
    pub async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, BridgeError> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let mut recorded_run =
            self.record_confined_model_run(request)?
                .map(|run_id| RunSettlement {
                    bridge: self,
                    run_id,
                    sent: Default::default(),
                    accepted: false,
                });
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let dispatch_run = recorded_run
            .as_ref()
            .map(|run| (run.run_id.clone(), run.sent.clone()));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let dispatch_run = None;
        // A raw chain Init (the Runtime's refresh) holds the resolver's Init
        // order from dispatch to record.
        let recorder = (request["op"] == "init")
            .then(|| self.chain_resolver())
            .flatten();
        let hop = self.prepare_chain_dispatch().await?;
        let _order = match &recorder {
            Some(resolver) => Some(resolver.init_order().lock().await),
            None => None,
        };
        let line = match hop.target.clone() {
            Some(bridge) => {
                bridge
                    .send_json_line(request.clone(), dispatch_run, super::dispatch::current())
                    .await
            }
            None => {
                self.send_json_line(request.clone(), dispatch_run, super::dispatch::current())
                    .await
            }
        };
        let observed = hop.observed;
        let line = self.finish_chain_dispatch(hop, line)?;
        let response: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(BridgeError::Serde)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(mut run) = recorded_run.take() {
            run.accepted = confined_run_accepted(&response, &run.run_id);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.retire_terminal_model_run(&response);
        // A raw Init is the Runtime's chain refresh. The resolver records it
        // as sent (a flat Init has no `extra`), in the order the helper took
        // it; a restart since the dispatch is `chain_resolver_changed`.
        if response["status"] == "ok" {
            if let Some(resolver) = &recorder {
                self.race_restart_before_record().await?;
                resolver
                    .record_accepted(observed, &request["config"])
                    .await?;
            }
        }
        Ok(response)
    }

    /// Chain compares `/etc/resolv.conf` before a caller dispatch. Init and
    /// the protocol shutdown stay on the pipe they already hold.
    async fn prepare_chain_dispatch(&self) -> Result<ChainHop, BridgeError> {
        let Some(resolver) = self.chain_resolver() else {
            return Ok(ChainHop {
                observed: 0,
                resolver: None,
                target: None,
            });
        };
        let (target, observed) = resolver.before(self, REQUEST_TIMEOUT).await?;
        super::chain_resolver::ChainHelper::takes(observed);
        self.race_restart_during_dispatch().await?;
        Ok(ChainHop {
            observed,
            resolver: Some(resolver),
            target,
        })
    }

    #[cfg(test)]
    async fn race_restart_during_dispatch(&self) -> Result<(), BridgeError> {
        if !super::chain_resolver::take_race_restart() {
            return Ok(());
        }
        if let Some(path) = super::chain_resolver::resolv_override() {
            let next = path.with_extension("race");
            let _ = std::fs::write(&next, b"nameserver 192.0.2.99\n");
            let _ = std::fs::rename(&next, &path);
        }
        if let Some(resolver) = self.chain_resolver() {
            resolver.before(self, REQUEST_TIMEOUT).await?;
        }
        Ok(())
    }

    #[cfg(not(test))]
    async fn race_restart_during_dispatch(&self) -> Result<(), BridgeError> {
        let _ = self;
        Ok(())
    }

    /// Test seam: a resolver change after the helper accepted an Init and
    /// before the Init is recorded.
    #[cfg(test)]
    async fn race_restart_before_record(&self) -> Result<(), BridgeError> {
        if !super::chain_resolver::take_race_before_record() {
            return Ok(());
        }
        if let Some(path) = super::chain_resolver::resolv_override() {
            let next = path.with_extension("race");
            let _ = std::fs::write(&next, b"nameserver 192.0.2.98\n");
            let _ = std::fs::rename(&next, &path);
        }
        if let Some(resolver) = self.chain_resolver() {
            resolver.before(self, REQUEST_TIMEOUT).await?;
        }
        Ok(())
    }

    #[cfg(not(test))]
    async fn race_restart_before_record(&self) -> Result<(), BridgeError> {
        let _ = self;
        Ok(())
    }

    fn finish_chain_dispatch<T>(
        &self,
        hop: ChainHop,
        result: Result<T, BridgeError>,
    ) -> Result<T, BridgeError> {
        match hop.resolver {
            Some(resolver) => resolver.map_transport(hop.observed, result),
            None => result,
        }
    }

    /// Write one request and always drain exactly one response line.
    ///
    /// This runs in a detached task so caller cancellation cannot leave a stale
    /// provider response in the pipe for the next request. Without this, a
    /// cancelled HTTP request can cause the following provider call to receive
    /// the previous call's response, crossing authority/data boundaries.
    async fn send_json_line<T>(
        &self,
        request: T,
        dispatch_run: Option<(String, Arc<std::sync::atomic::AtomicBool>)>,
        fence: Option<super::dispatch::DispatchFence>,
    ) -> Result<String, BridgeError>
    where
        T: Serialize + Send + 'static,
    {
        let admission = self.object_admission.get().cloned();
        let io = Arc::clone(&self.io);
        let routes = self.chain_routes.clone();
        let answer_max = *self.answer_max.get().unwrap_or(&u64::MAX);
        // Cancellation still detaches the whole write/drain transaction. Carry
        // only its diagnostic context across that task boundary.
        let request_span = tracing::Span::current();
        let action_traced = request_span
            .metadata()
            .is_some_and(|metadata| metadata.name() == "action_trace");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let bindings = Arc::clone(&self.hosted_run_bindings);
        tokio::spawn(async move {
            // Serialize first so the op can be named in the trace even when
            // the request is an untyped JSON value.
            let json = serde_json::to_string(&request).map_err(BridgeError::Serde)?;
            drop(request);
            let mut parsed = serde_json::from_str::<serde_json::Value>(&json).map_err(BridgeError::Serde)?;
            let op = parsed["op"].as_str().unwrap_or("?").to_owned();
            let config = (routes.is_some() && op == "init").then(|| parsed["config"].take());
            drop(parsed);
            let started = std::time::Instant::now();
            // A raw request has no timeout (media preparation and custody
            // rounds legitimately run long) and holds this bridge's I/O
            // lock until the provider answers, so a provider that never
            // answers wedges every later call to it silently. Name the
            // wait while it lasts instead of only after it ends.
            let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
            let pending_op = op.clone();
            // MAX means the serial pipe is still queued. Once acquired, keep
            // that fixed wait separately from the subsequent fence/write/read
            // duration. This is timing only; it never controls dispatch.
            let queue_wait = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
            let pending_queue_wait = queue_wait.clone();
            if action_traced {
                tracing::info!(op = %op, bridge_role = "provider", phase = "queued", "provider request queued");
            }
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut stop_rx => break,
                        _ = tokio::time::sleep(PENDING_REQUEST_WARN_INTERVAL) => {
                            let elapsed_ms = started.elapsed().as_millis() as u64;
                            let acquired_ms = pending_queue_wait.load(std::sync::atomic::Ordering::Acquire);
                            let (phase, queue_wait_ms, execution_ms) = if acquired_ms == u64::MAX {
                                ("queued", elapsed_ms, 0)
                            } else {
                                ("executing", acquired_ms, elapsed_ms.saturating_sub(acquired_ms))
                            };
                            tracing::warn!(
                                op = %pending_op,
                                bridge_role = "provider",
                                phase,
                                queue_wait_ms,
                                execution_ms,
                                elapsed_secs = started.elapsed().as_secs(),
                                "provider request still pending"
                            );
                        }
                    }
                }
            }.instrument(tracing::Span::current()).with_current_subscriber());
            let mut io = io.lock().await;
            let queue_wait_ms = started.elapsed().as_millis() as u64;
            queue_wait.store(queue_wait_ms, std::sync::atomic::Ordering::Release);
            // Give frequent polling operations their own filter without hiding
            // mint diagnostics or the long-wait warnings above.
            let polling = matches!(op.as_str(), "events" | "wallet_contract");
            // TRACE: everything this line carries, the settled line below
            // repeats with the outcome and the duration attached. Two lines per
            // request doubles the cost of every polled wait and tells a reader
            // nothing the second line does not.
            if polling {
                tracing::trace!(
                    target: "elastos_runtime::provider::bridge::polling",
                    op = %op,
                    lock_wait_ms = started.elapsed().as_millis() as u64,
                    "provider request sent"
                );
            } else {
                tracing::trace!(
                    op = %op,
                    lock_wait_ms = started.elapsed().as_millis() as u64,
                    "provider request sent"
                );
            }
            let result: Result<String, BridgeError> = async {
                let refused = || BridgeError::Refused(super::registry::CHAIN_ROUTES_REFUSED.into());
                // Lock the pipe before route state so queued calls see refusal. Drop state before await.
                if op != "shutdown" && routes.as_ref().is_some_and(|state| {
                    state.lock().unwrap_or_else(|p| p.into_inner()).refused
                }) {
                    return Err(refused());
                }
                let dispatch_guard = match fence {
                    Some(fence) => Some(fence.enter().await.map_err(BridgeError::DispatchRefused)?),
                    None => None,
                };
                if action_traced {
                    tracing::info!(op = %op, bridge_role = "provider", queue_wait_ms, "provider request dispatched");
                }
                // Wipe the wire after writing. Hold parent activation until the helper replies.
                let _lifecycle = if let Some(admit) = admission.filter(|_| op != "shutdown") {
                    let line = match tokio::task::spawn_blocking(move || admit(json)).await
                        .map_err(|err| BridgeError::TaskJoin(err.to_string()))? {
                        Ok(line) => line,
                        Err(reply) => return Ok(reply),
                    };
                    io.writer.write_all(line.wire.as_bytes()).await.map_err(BridgeError::Io)?;
                    Some(line.lifecycle)
                } else {
                    io.writer.write_all(json.as_bytes()).await.map_err(BridgeError::Io)?;
                    None
                };
                io.writer.write_all(b"\n").await.map_err(BridgeError::Io)?;
                io.writer.flush().await.map_err(BridgeError::Io)?;
                drop(dispatch_guard);
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if let Some((run_id, sent)) = &dispatch_run {
                    if let Ok(mut runs) = bindings.lock() {
                        sent.store(true, std::sync::atomic::Ordering::Release);
                        if let Some(run) = runs.get_mut(run_id) {
                            run.dispatched = true;
                        }
                    }
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                let _ = dispatch_run;
                let mut line = Vec::new();
                if (&mut io.reader).take(answer_max).read_until(b'\n', &mut line).await.map_err(BridgeError::Io)? == 0 {
                    return Err(BridgeError::ProcessExited);
                }
                // What comes behind a cut answer, or no text, is no answer: the pipe ends with it. After an
                // error of its own it can go on: a key keeper starts Wallet again.
                let whole = |line: &String| (line.len() as u64) < answer_max || line.ends_with('\n');
                let Some(line) = String::from_utf8(line).ok().filter(whole) else {
                    (io.writer, io.reader) = (Box::new(tokio::io::sink()), Box::new(tokio::io::empty()));
                    return Err(BridgeError::ProcessExited);
                };
                if let (Some(routes), Some(config)) = (routes, config.as_ref()) {
                    let extra = config.get("extra").unwrap_or(config);
                    let reply = serde_json::from_str(&line).map_err(BridgeError::Serde)?;
                    let mut routes = routes.lock().unwrap_or_else(|p| p.into_inner());
                    if routes.accept(config, &extra["operator_settings"], &reply).is_none() {
                        routes.refused = true;
                        return Err(refused());
                    }
                }
                Ok(line)
            }
            .await;
            let _ = stop_tx.send(());
            let elapsed_ms = started.elapsed().as_millis() as u64;
            // Includes dispatch-fence wait, write/flush and response read,
            // not a claim about the child provider's CPU execution time.
            let execution_ms = elapsed_ms.saturating_sub(queue_wait_ms);
            let ok = result.is_ok();
            if action_traced {
                tracing::info!(op = %op, bridge_role = "provider", queue_wait_ms, execution_ms, elapsed_ms, ok, "provider request completed");
            }
            // A request that succeeded quickly is noise. The long waits here
            // are polled, so the same op settles every few seconds for minutes
            // and buries the calls that happened once. Worth DEBUG is a call
            // that failed, or one slow enough to explain where the time went --
            // which is exactly what a reader chasing a stalled mint is looking
            // for. The rest stays at TRACE for whoever wants the transcript.
            let noteworthy = !ok || elapsed_ms >= SLOW_PROVIDER_REQUEST_MS;
            match (polling, noteworthy) {
                (true, true) => tracing::debug!(
                    target: "elastos_runtime::provider::bridge::polling",
                    op = %op, elapsed_ms, ok, "provider request settled"
                ),
                (true, false) => tracing::trace!(
                    target: "elastos_runtime::provider::bridge::polling",
                    op = %op, elapsed_ms, ok, "provider request settled"
                ),
                (false, true) => {
                    tracing::debug!(op = %op, elapsed_ms, ok, "provider request settled");
                }
                (false, false) => {
                    tracing::trace!(op = %op, elapsed_ms, ok, "provider request settled");
                }
            }
            result
        }.instrument(request_span).with_current_subscriber())
        .await
        .map_err(|err| BridgeError::TaskJoin(err.to_string()))?
    }

    /// Deliver the protocol shutdown on the transport alone.
    async fn protocol_shutdown(&self) -> Result<(), BridgeError> {
        self.shutdown_started
            .store(true, std::sync::atomic::Ordering::Release);
        if self.worker {
            // Dropping the pipe writer sends EOF; File::shutdown alone keeps
            // its descriptor open and cannot deliver EOF to a native pipe.
            let mut io = self.io.lock().await;
            io.writer = Box::new(tokio::io::sink());
            return Ok(());
        }
        tokio::time::timeout(
            self.shutdown_timeout,
            self.request_raw(ProviderRequest::Shutdown),
        )
        .await
        .map_err(|_| BridgeError::Timeout)
        .and_then(|result| result)
        .and_then(|response| match response {
            ProviderResponse::Ok { .. } => Ok(()),
            ProviderResponse::Error { code, message } => {
                Err(BridgeError::Provider { code, message })
            }
        })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn stop_model_engine(&self) -> Result<(), BridgeError> {
        let result = match self.model_owner.get() {
            Some(owner) => owner.release(None).await.map_err(BridgeError::Refused),
            None => Ok(()),
        };
        self.stop_local_brokers().await;
        result
    }

    /// Gracefully shut down the provider.
    pub async fn shutdown(&self) -> Result<(), BridgeError> {
        self.shutdown_started
            .store(true, std::sync::atomic::Ordering::Release);
        let _shutdown = self.shutdown_lock.lock().await;
        // First the helper that runs now: the one this bridge started may be
        // ended, and marked so, long before it.
        if let Some(resolver) = self.chain_resolver() {
            resolver.shutdown_replacement().await;
        }
        if self
            .shutdown_completed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(());
        }
        #[cfg(unix)]
        self.helper_owner.lock().await.take();
        if let Some(mut fork) = self.fork.lock().await.take() {
            let protocol_error = self.protocol_shutdown().await.err();
            let status_error =
                match tokio::time::timeout(self.shutdown_timeout, fork.status_mut()).await {
                    Ok(status) => {
                        if status.is_ok() {
                            fork.mark_reaped();
                        }
                        match status {
                            Ok(0) => None,
                            _ => Some(BridgeError::ProcessExited),
                        }
                    }
                    Err(_) => {
                        fork.force_kill();
                        match tokio::time::timeout(self.shutdown_timeout, fork.status_mut()).await {
                            Ok(status) => {
                                if status.is_ok() {
                                    fork.mark_reaped();
                                }
                                Some(BridgeError::Timeout)
                            }
                            Err(_) => {
                                // The signal has been sent and the reaper has not
                                // collected the child. Wait for that collection
                                // before returning, so the caller does not remove
                                // the root while the child is still live.
                                if fork.status_mut().await.is_ok() {
                                    fork.mark_reaped();
                                }
                                Some(BridgeError::Timeout)
                            }
                        }
                    }
                };
            drop(fork);
            self.fork_reaped
                .store(true, std::sync::atomic::Ordering::Release);
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.stop_model_engine().await?;
            // The fork is reaped. The verified copy the confined start held
            // goes here, including when the child was already found exited.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.executable_copy.lock().await.take();
            self.shutdown_completed
                .store(true, std::sync::atomic::Ordering::Release);
            return match (protocol_error, status_error) {
                (Some(error), _) => Err(error),
                (None, Some(error)) => Err(error),
                (None, None) => Ok(()),
            };
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.stop_model_engine().await?;
        if self.fork_reaped.load(std::sync::atomic::Ordering::Acquire) {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.executable_copy.lock().await.take();
            self.shutdown_completed
                .store(true, std::sync::atomic::Ordering::Release);
            return Ok(());
        }
        let mut child_guard = self.child.lock().await;
        let Some(child) = child_guard.as_mut() else {
            if self
                .shutdown_completed
                .load(std::sync::atomic::Ordering::Acquire)
            {
                // The child was already reaped (or the protocol shutdown was
                // already delivered): shutdown is idempotent.
                return Ok(());
            }
            // Never had a child process: the transport is the only handle on
            // the provider, so the protocol shutdown must still be delivered
            // for an attached provider to stop cleanly.
            let result = self.protocol_shutdown().await;
            self.shutdown_completed
                .store(true, std::sync::atomic::Ordering::Release);
            return result;
        };

        let protocol_error = self.protocol_shutdown().await.err();
        let result = match tokio::time::timeout(self.shutdown_timeout, child.wait()).await {
            Ok(Ok(status)) => {
                child_guard.take();
                self.shutdown_completed
                    .store(true, std::sync::atomic::Ordering::Release);
                if let Some(error) = protocol_error {
                    Err(error)
                } else if status.success() {
                    Ok(())
                } else {
                    Err(BridgeError::ProcessExited)
                }
            }
            Ok(Err(error)) => match Self::force_child_reap(child, self.shutdown_timeout).await {
                Ok(()) => {
                    child_guard.take();
                    self.shutdown_completed
                        .store(true, std::sync::atomic::Ordering::Release);
                    Err(protocol_error.unwrap_or(BridgeError::Io(error)))
                }
                Err(reap_error) => Err(reap_error),
            },
            Err(_) => match Self::force_child_reap(child, self.shutdown_timeout).await {
                Ok(()) => {
                    child_guard.take();
                    self.shutdown_completed
                        .store(true, std::sync::atomic::Ordering::Release);
                    Err(protocol_error.unwrap_or(BridgeError::Timeout))
                }
                Err(reap_error) => Err(reap_error),
            },
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if child_guard.is_none() {
            self.stop_local_brokers().await;
            // The provider has exited and been reaped: its path may go.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.executable_copy.lock().await.take();
        }
        result
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn stop_local_brokers(&self) {
        self._local_provider_pid.store(0, Ordering::Release);
        self._local_provider_birth.store(0, Ordering::Release);
        let mut brokers = self._local_brokers.lock().await;
        for task in &brokers.0 {
            task.abort();
        }
        // One that has not ended stays in the list, so a later call waits for it.
        while let Some(task) = brokers.0.last_mut() {
            let _ = task.await;
            brokers.0.pop();
        }
        self._local_ipc_dir.lock().await.take();
    }
}

/// Settles a recorded run however its request ends: by an answer, an error, or
/// a caller that went away, whose run then has no authority left.
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct RunSettlement<'a> {
    bridge: &'a ProviderBridge,
    run_id: String,
    sent: Arc<std::sync::atomic::AtomicBool>,
    accepted: bool,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for RunSettlement<'_> {
    fn drop(&mut self) {
        let sent = self.sent.load(std::sync::atomic::Ordering::Acquire);
        self.bridge
            .settle_confined_model_run(&self.run_id, self.accepted, sent);
    }
}

/// A bare `{"status":"ok"}` is a yes. With `data`, it is the yes to this run.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn confined_run_accepted(response: &serde_json::Value, run_id: &str) -> bool {
    let data = &response["data"];
    let active = || {
        matches!(
            data["status"].as_str(),
            Some("prepared" | "running" | "reconciling")
        )
    };
    response["status"] == "ok" && (data.is_null() || (data["run_id"] == run_id && active()))
}

// === CapsuleProvider (implements Provider trait) ===

/// A provider that delegates to a capsule process via ProviderBridge.
pub struct CapsuleProvider {
    bridge: Arc<ProviderBridge>,
    /// Interned once per distinct scheme, with a process-wide bound.
    scheme_static: &'static str,
    /// Set when the scheme table refuses the claim. The scheme is not stored.
    refusal: Option<&'static str>,
    /// Bundle namespaces are reached only through `elastos://<scheme>/...`.
    top_level: bool,
}

impl CapsuleProvider {
    /// Create a new CapsuleProvider wrapping a ProviderBridge.
    /// Defaults to the current first-party localhost provider scheme.
    pub fn new(bridge: Arc<ProviderBridge>) -> Self {
        Self::with_scheme(bridge, "localhost")
    }

    /// Create a new CapsuleProvider with a custom scheme name.
    pub fn with_scheme(bridge: Arc<ProviderBridge>, scheme: impl Into<String>) -> Self {
        Self::with_scheme_routing(bridge, scheme, true)
    }

    /// A bundle claim. `<scheme>://` does not route here.
    pub fn with_elastos_namespace(bridge: Arc<ProviderBridge>, scheme: impl Into<String>) -> Self {
        Self::with_scheme_routing(bridge, scheme, false)
    }

    fn with_scheme_routing(
        bridge: Arc<ProviderBridge>,
        scheme: impl Into<String>,
        top_level: bool,
    ) -> Self {
        let (scheme_static, refusal) = match super::bridge_protocol::intern_scheme(scheme.into()) {
            Ok(scheme) => (scheme, None),
            Err(refusal) => ("", Some(refusal)),
        };
        Self {
            bridge,
            scheme_static,
            refusal,
            top_level,
        }
    }

    fn reject_uninterned_scheme(&self) -> Result<(), ProviderError> {
        match self.refusal {
            Some(refusal) => Err(ProviderError::PermissionDenied(refusal.to_string())),
            None => Ok(()),
        }
    }

    /// Create a CapsuleProvider from a provider the confined entry launched.
    /// `spawn_confined` and `spawn_path_allow` produce `Confined`.
    pub fn from_confined(confined: Confined, scheme: impl Into<String>) -> Self {
        Self::with_scheme(confined.bridge, scheme)
    }

    /// Get a reference to the underlying bridge for raw communication.
    pub fn bridge(&self) -> &Arc<ProviderBridge> {
        &self.bridge
    }

    /// Map a ResourceRequest to a ProviderRequest.
    fn to_provider_request(request: &ResourceRequest) -> ProviderRequest {
        // Runtime has already validated capabilities; provider trusts runtime
        let token = String::new();

        match request.action {
            ResourceAction::Read => ProviderRequest::Read {
                path: request.path.clone(),
                token,
                offset: None,
                length: None,
            },
            ResourceAction::Write => ProviderRequest::Write {
                path: request.path.clone(),
                token,
                content: request.content.clone().unwrap_or_default(),
                append: false,
            },
            ResourceAction::Delete => ProviderRequest::Delete {
                path: request.path.clone(),
                token,
                recursive: request.recursive,
            },
            ResourceAction::List => ProviderRequest::List {
                path: request.path.clone(),
                token,
            },
            ResourceAction::Stat => ProviderRequest::Stat {
                path: request.path.clone(),
                token,
            },
            ResourceAction::Mkdir => ProviderRequest::Mkdir {
                path: request.path.clone(),
                token,
                parents: true,
            },
            ResourceAction::Exists => ProviderRequest::Exists {
                path: request.path.clone(),
                token,
            },
        }
    }

    /// Map a ProviderResponse to a ResourceResponse, given the original action.
    fn to_resource_response(
        action: ResourceAction,
        response: ProviderResponse,
    ) -> Result<ResourceResponse, ProviderError> {
        match response {
            ProviderResponse::Error { code, message } => match code.as_str() {
                "read_failed" if message.contains("No such file") => {
                    Err(ProviderError::NotFound(message))
                }
                _ if message.contains("not found") || message.contains("No such file") => {
                    Err(ProviderError::NotFound(message))
                }
                _ if message.contains("Permission denied") || message.contains("escapes") => {
                    Err(ProviderError::PermissionDenied(message))
                }
                _ => Err(ProviderError::Provider(format!("[{}] {}", code, message))),
            },
            ProviderResponse::Ok { data } => match action {
                ResourceAction::Read => {
                    let data = data.ok_or_else(|| {
                        ProviderError::Provider("read response missing data".into())
                    })?;
                    let content = data
                        .get("content")
                        .ok_or_else(|| {
                            ProviderError::Provider("read response missing 'content'".into())
                        })?
                        .as_array()
                        .ok_or_else(|| ProviderError::Provider("'content' is not an array".into()))?
                        .iter()
                        .map(|v| v.as_u64().unwrap_or(0) as u8)
                        .collect();
                    Ok(ResourceResponse::Data(content))
                }
                ResourceAction::Write => {
                    let bytes = data
                        .and_then(|d| d.get("bytes_written").and_then(|v| v.as_u64()))
                        .unwrap_or(0) as usize;
                    Ok(ResourceResponse::Written { bytes })
                }
                ResourceAction::Delete => Ok(ResourceResponse::Deleted),
                ResourceAction::List => {
                    let data = data.ok_or_else(|| {
                        ProviderError::Provider("list response missing data".into())
                    })?;
                    let entries: Vec<serde_json::Value> = serde_json::from_value(data)
                        .map_err(|e| ProviderError::Provider(format!("parse list: {}", e)))?;
                    let resource_entries = entries
                        .iter()
                        .map(|e| ResourceEntry {
                            name: e
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            is_directory: e
                                .get("is_dir")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                            size: e.get("size").and_then(|v| v.as_u64()),
                            modified: None,
                        })
                        .collect();
                    Ok(ResourceResponse::List(resource_entries))
                }
                ResourceAction::Stat => {
                    let data = data.ok_or_else(|| {
                        ProviderError::Provider("stat response missing data".into())
                    })?;
                    let is_dir = data
                        .get("is_dir")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let size = data.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                    let modified = data.get("modified").and_then(|v| v.as_u64()).unwrap_or(0);
                    let entry_type = if is_dir {
                        EntryType::Directory
                    } else {
                        EntryType::File
                    };
                    Ok(ResourceResponse::Metadata {
                        size,
                        entry_type,
                        modified,
                    })
                }
                ResourceAction::Mkdir => Ok(ResourceResponse::Created),
                ResourceAction::Exists => {
                    let exists = data
                        .and_then(|d| d.get("exists").and_then(|v| v.as_bool()))
                        .unwrap_or(false);
                    Ok(ResourceResponse::Exists(exists))
                }
            },
        }
    }
}

#[async_trait::async_trait]
impl Provider for CapsuleProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.reject_uninterned_scheme()?;
        let action = request.action;
        let provider_req = Self::to_provider_request(&request);

        let response = self
            .bridge
            .request(provider_req)
            .await
            .map_err(|e| ProviderError::Provider(e.to_string()))?;

        Self::to_resource_response(action, response)
    }

    fn schemes(&self) -> Vec<&'static str> {
        if self.refusal.is_some() {
            Vec::new()
        } else {
            vec![self.scheme_static]
        }
    }

    fn scheme_refusal(&self) -> Option<&'static str> {
        self.refusal
    }

    fn name(&self) -> &'static str {
        "capsule-provider"
    }

    fn top_level_scheme(&self) -> bool {
        self.top_level
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.reject_uninterned_scheme()?;
        self.bridge
            .send_raw(request)
            .await
            .map_err(|e| ProviderError::Provider(e.to_string()))
    }

    async fn send_raw_fenced(
        &self,
        request: &serde_json::Value,
        fence: Option<super::dispatch::DispatchFence>,
    ) -> Result<serde_json::Value, ProviderError> {
        match fence {
            Some(fence) => fence.scope(self.send_raw(request)).await,
            None => self.send_raw(request).await,
        }
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.bridge
            .shutdown()
            .await
            .map_err(|error| ProviderError::Provider(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{chain_resolver::replay_inits, chain_routes::*, ProviderRegistry};
    use serde_json::{json, Value};
    const ESC: &str = "esc-mainnet";
    const OUTSIDE: &str = "https://evil.example";
    const ERROR: &str = "www_chain_routes_refused";
    const BASE: &str = "https://base.example.test";
    fn reply_bridge(reply: Value) -> ProviderBridge {
        let input = std::io::Cursor::new(format!("{reply}\n"));
        ProviderBridge::from_io(input, tokio::io::sink())
    }
    #[tokio::test]
    async fn chain_init_requires_routes() {
        let legacy = json!({"provider":"chain","network_count":4});
        for data in [legacy, json!([]), Value::Null] {
            let mut b = reply_bridge(json!({"status":"ok","data":data}));
            b.tail.chain_routes = Some(Default::default());
            let result = b.send_raw(&json!({"op":"init","config":{}})).await;
            assert!(matches!(result, Err(BridgeError::Refused(s)) if s == ERROR));
        }
    }
    #[tokio::test]
    async fn non_chain_request_is_released_before_dispatch() {
        #[derive(Serialize)]
        #[serde(transparent)]
        struct Write(Value, #[serde(skip)] Arc<()>);
        let req = Write(json!({"op":"write"}), Arc::new(()));
        let owner = Arc::downgrade(&req.1);
        let fence = super::super::dispatch::DispatchFence::new(move || {
            assert!(owner.upgrade().is_none());
            Ok(())
        });
        let b = reply_bridge(json!({"status":"ok"}));
        b.send_json_line(req, None, Some(fence)).await.unwrap();
    }
    #[tokio::test]
    async fn non_chain_init_keeps_its_own_networks_and_routes() {
        let r = json!({"status":"ok","data":{"provider":"chain","routes":{"Local: Home":"🌍"}}});
        let init = json!({"op":"init","config":{"networks":{"local":true}}});
        let b = reply_bridge(r.clone());
        assert_eq!(b.send_raw(&init).await.unwrap(), r);
    }
    fn second_config() -> ProviderConfig {
        let fixture = include_str!("../../../../tests/fixtures/chain-second-init.json");
        let extra: Value = serde_json::from_str(fixture).unwrap();
        serde_json::from_value(json!({"extra":extra})).unwrap()
    }
    // Verify all Init frames and the final shutdown, including registry-driven shutdown.
    macro_rules! init_case {
        ($name:ident, $id:expr, $url:expr, $count:literal, $b:ident => $steps:block $(, $first:expr)?) => {
            #[tokio::test]
            async fn $name() {
                let routes = DEFAULTS.map(|(n,k,pin)| route(n,k,if n == $id { $url } else { pin }));
                let reply = json!({"status":"ok","data":{"routes":routes}});
                let input = format!("{reply}\n").repeat($count) + "{\"status\":\"ok\"}\n";
                let (reader, writer) = tokio::io::duplex(8192);
                let mut bridge = ProviderBridge::from_io(std::io::Cursor::new(input), writer);
                bridge.tail.chain_routes = Some(Default::default());
                let $b = Arc::new(bridge);
                $steps
                $b.shutdown().await.unwrap();
                drop($b);
                let mut lines = tokio::io::BufReader::new(reader).lines();
                for op in [ "init"; $count ].into_iter().chain(["shutdown"]) {
                    let line = lines.next_line().await.unwrap().unwrap();
                    let frame: Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(frame["op"], op);
                    $(if op == "init" { assert_eq!(frame["config"], $first); })?
                }
                assert!(lines.next_line().await.unwrap().is_none());
            }
        };
        ($name:ident, $url:expr, $b:ident => $call:expr, $matches:pat $(if $guard:expr)? $(, $first:expr)?) => {
            init_case!($name, ESC, $url, 1, $b => { assert!(matches!($call.await, $matches $(if $guard)?)); } $(, $first)?);
        };
    }
    init_case!(chain_start_init_routes_outside_the_allowed_set_are_refused, OUTSIDE, b =>
        b.init_provider(Default::default(), INIT_TIMEOUT), Err(BridgeError::InitFailed(s)) if s.contains(ERROR));
    init_case!(chain_following_init_routes_outside_the_allowed_set_are_refused, OUTSIDE, b =>
        b.accept_following_init(second_config()), Err(BridgeError::Refused(s)) if s == ERROR);
    init_case!(chain_raw_refresh_init_routes_outside_the_allowed_set_are_refused, OUTSIDE, b =>
        b.send_raw(&json!({"op":"init","config":{}})), Err(BridgeError::Refused(s)) if s == ERROR);
    init_case!(chain_replay_init_routes_outside_the_allowed_set_are_refused, OUTSIDE, b =>
        replay_inits(&b, &[json!({}),json!({"extra":{}})]), Err(BridgeError::Refused(s)) if s == ERROR, json!({}));
    init_case!(chain_init_routes_that_match_are_accepted, "https://primary.example.invalid", b =>
        b.accept_following_init(second_config()), Ok(ProviderResponse::Ok { .. }));
    init_case!(chain_init_routes_reject_old_pin, "https://api.elastos.io/esc", b =>
        b.accept_following_init(second_config()), Err(BridgeError::Refused(s)) if s == ERROR);
    init_case!(wallet_chain_address_follows_the_running_service, "base-mainnet", BASE, 1, b => {
        assert!(b.chain_addresses(Some(ESC)).is_empty());
        let init = json!({"op":"init","config":{"operator_settings":{"BASE_RPC_URL":BASE}}});
        assert_eq!(b.send_raw(&init).await.unwrap()["status"], "ok");
        assert_eq!(b.chain_addresses(Some(ESC)), ["https://api.elastos.io/esc"]);
        assert_eq!(b.chain_addresses(Some("base-mainnet")), [BASE]);
    });
    init_case!(chain_flat_init_routes_use_operator_settings, "base-mainnet", BASE, 1, b => {
        assert_eq!(b.send_raw(&json!({"op":"init","config":{"operator_settings":{"BASE_RPC_URL":BASE}}})).await.unwrap()["status"], "ok");
    });
    init_case!(chain_refused_refresh_blocks_the_pipe_until_shutdown, "base-mainnet", BASE, 2, b => {
        let init = |url| json!({"op":"init","config":{"operator_settings":{"BASE_RPC_URL":url}}});
        assert_eq!(b.send_raw(&init(BASE)).await.unwrap()["status"], "ok");
        for req in [init(OUTSIDE), init(BASE), json!({"op":"balance"})] {
            assert!(matches!(b.send_raw(&req).await, Err(BridgeError::Refused(s)) if s == ERROR));
        }
        assert!(matches!(b.accept_following_init(Default::default()).await, Err(BridgeError::Refused(s)) if s == ERROR));
    });
    init_case!(chain_init_routes_keep_override_without_operator_settings, "base-mainnet", BASE, 2, b => {
        if std::env::var("BASE_RPC_URL").as_deref() != Ok(OUTSIDE) {
            let name = "provider::bridge::tests::chain_init_routes_keep_override_without_operator_settings";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name]).env("BASE_RPC_URL", OUTSIDE).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "{output:?}");
            return;
        }
        for config in [json!({"extra":{"operator_settings":{"BASE_RPC_URL":BASE}}}), json!({})] {
            assert_eq!(b.send_raw(&json!({"op":"init","config":config})).await.unwrap()["status"], "ok");
        }
    });
    async fn refused_refresh(b: Arc<ProviderBridge>) {
        let reg = ProviderRegistry::new();
        let chain = Arc::new(CapsuleProvider::with_scheme(b, "chain"));
        reg.register_sub_provider("chain", chain).await.unwrap();
        let result = reg.refresh_chain_configuration(&Default::default()).await;
        assert!(matches!(result, Err(ProviderError::Provider(s)) if s == ERROR));
        assert!(reg.sub_provider_schemes().await.is_empty());
    }
    init_case!(chain_refused_refresh_retires_the_registered_provider, ESC, OUTSIDE, 1, b => {
        refused_refresh(b.clone()).await;
        assert!(b.shutdown_completed.load(std::sync::atomic::Ordering::Acquire));
    });
    #[tokio::test]
    async fn chain_retirement_warns_on_shutdown_error() {
        use tracing_subscriber::prelude::*;
        let events = BridgeTraceCapture::default();
        let subscriber = tracing_subscriber::registry().with(events.clone());
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        let mut b = reply_bridge(json!({"status":"ok"}));
        b.tail.chain_routes = Some(Default::default());
        refused_refresh(Arc::new(b)).await;
        assert!(events.0.lock().unwrap().iter().any(|e| e["level"] == "WARN"
            && e["message"] == "Chain provider shutdown failed after route refusal"
            && e["error"] == "provider error: provider process exited unexpectedly"));
    }

    #[tokio::test]
    async fn object_pipe_writer_does_not_stage_the_wire() {
        // A staging writer acknowledges a copy even when the pipe is closed.
        // A direct writer has to return the kernel error on the write itself.
        let (reader, writer) = pipe_pair().unwrap();
        drop(reader);
        let mut writer = pipe_writer(writer.into()).unwrap();
        let error = writer.write(b"synthetic object key").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn object_pipe_drops_the_wiping_owner_before_the_reply() {
        let (reader, writer) = pipe_pair().unwrap();
        let mut requests = tokio::io::BufReader::new(
            tokio::net::unix::pipe::Receiver::from_owned_fd(reader).unwrap(),
        );
        let (reply, mut provider) = tokio::io::duplex(128);
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(reply),
            pipe_writer(writer.into()).unwrap(),
        );
        // Stand in for the server's Zeroizing<String> with an observable owner.
        // Force multiple pipe writes and hold the reply until the owner is gone.
        let wire = Arc::new("x".repeat(256 * 1024));
        let owner = Arc::downgrade(&wire);
        let probe = tempfile::NamedTempFile::new().unwrap();
        let guard = LifecycleReader::try_shared(probe.reopen().unwrap()).unwrap();
        let once = std::sync::Mutex::new(Some((wire, guard)));
        assert!(bridge
            .object_admission
            .set(Arc::new(move |_| {
                let (wire, local) = once.lock().unwrap().take().unwrap();
                Ok(ObjectLine {
                    wire: Box::new(wire),
                    lifecycle: ObjectLifecycle::Content {
                        local,
                        parent: None,
                    },
                })
            }))
            .is_ok());
        let serve = async {
            let mut received = String::new();
            requests.read_line(&mut received).await.unwrap();
            assert_eq!(received, format!("{}\n", "x".repeat(256 * 1024)));
            assert!(owner.upgrade().is_none());
            assert!(matches!(
                probe.as_file().try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            provider.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
        };
        let request = serde_json::json!({"op":"write"});
        // The bridge has 30 s for its request. Give the joined test 35 s
        // so a transport deadline is reported before the test deadline.
        let deadline = REQUEST_TIMEOUT + std::time::Duration::from_secs(5);
        let (reply, ()) = tokio::time::timeout(deadline, async {
            tokio::join!(bridge.send_raw(&request), serve)
        })
        .await
        .unwrap();
        assert_eq!(reply.unwrap()["status"], "ok");
        probe.as_file().try_lock().unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn provider_plan_refusal_creates_no_child() {
        let home = tempfile::tempdir().unwrap();
        // Run this case in its own process. The override deliberately affects
        // all workers and must not change other tests' platform capability.
        const CHILD: &str = "ELASTOS_PROVIDER_PLAN_REFUSAL_PROBE";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["provider_plan_refusal_creates_no_child", "--nocapture"])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }

        let binary = home.path().join("refusal-probe");
        std::fs::copy("/usr/bin/true", &binary).unwrap();
        let executable = CheckedExecutable::for_test(&binary);
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        AFTER_VERIFY_SWAP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|| panic!("refused provider reached launch")));
        });
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        for role in ["net", "decrypt", "webspace"] {
            let result = if role == "webspace" {
                ProviderBridge::spawn_webspace(
                    &executable,
                    ProviderConfig {
                        base_path: home.path().display().to_string(),
                        ..Default::default()
                    },
                )
                .await
            } else {
                ProviderBridge::spawn_stdio(&executable, ProviderConfig::default()).await
            };
            assert!(
                matches!(result, Err(BridgeError::Refused(s)) if s == REFUSAL),
                "{role}"
            );
        }
        assert!(!home
            .path()
            .join("ElastOS/SystemServices/WebSpaces")
            .exists());
        for role in ["localhost", "object", "chain"] {
            let key = format!("{role}-provider");
            let provider = super::super::rights_table::RuntimeProviderId::path_allow(&key);
            let result = ProviderBridge::spawn_path_allow(
                &key,
                &super::super::rights::declared_runtime_grant(provider.unwrap()),
                &executable,
                &home.path().join("does-not-exist"),
                ProviderConfig::default(),
            )
            .await;
            assert!(
                matches!(result, Err(BridgeError::Refused(s)) if s == REFUSAL),
                "{role}"
            );
        }
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn webspace_provider_refuses_a_storage_symlink_before_launch() {
        let home = tempfile::tempdir().unwrap();
        let parent = home.path().join("ElastOS/SystemServices");
        std::fs::create_dir_all(parent.join("Wallet")).unwrap();
        std::os::unix::fs::symlink("Wallet", parent.join("WebSpaces")).unwrap();
        let binary = home.path().join("webspace-provider");
        std::fs::copy("/usr/bin/true", &binary).unwrap();
        let result = ProviderBridge::spawn_webspace(
            &CheckedExecutable::for_test(&binary),
            ProviderConfig {
                base_path: home.path().display().to_string(),
                ..Default::default()
            },
        )
        .await;
        assert!(
            matches!(result, Err(BridgeError::Refused(reason)) if reason == CONFINEMENT_REFUSAL)
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn stdio_provider_plans_confine_the_native_child() {
        probe_plain_provider_plans(&["net", "decrypt"]).await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn webspace_provider_plan_confines_the_native_child() {
        probe_plain_provider_plans(&["webspace"]).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn in_refusal_child(test: &str) -> bool {
        const CHILD: &str = "ELASTOS_ROLE_PLAN_REFUSAL";
        if std::env::var_os(CHILD).is_some() {
            return false;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test, "--nocapture"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success(), "{test}");
        true
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn refusal_probe(name: &str) -> (tempfile::TempDir, CheckedExecutable) {
        let home = tempfile::tempdir().unwrap();
        let binary = home.path().join(name);
        std::fs::copy("/usr/bin/true", &binary).unwrap();
        let executable = CheckedExecutable::for_test(&binary);
        AFTER_VERIFY_SWAP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|| panic!("refused provider reached launch")));
        });
        (home, executable)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn exit_plan_refusal_creates_no_child() {
        if in_refusal_child("exit_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("exit-provider");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let socket = home.path().join("run/adapter.sock");
        let result = ProviderBridge::spawn_exit(
            &executable,
            ProviderConfig {
                extra: serde_json::json!({
                    "backends": [{"adapter_ipc": {"kind": "unix_socket", "path": socket}}]
                }),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("run").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn ipfs_plan_refusal_creates_no_child() {
        if in_refusal_child("ipfs_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("ipfs-provider");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result =
            ProviderBridge::spawn_ipfs(&executable, ProviderConfig::default(), home.path()).await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("ipfs-repo").exists());
        assert!(!home.path().join("ipfs-coord").exists());
        assert!(!home.path().join("ipfs-coords.json").exists());
        assert!(!home.path().join("ipfs-public-repo").exists());
        assert!(!home.path().join("ipfs-public").exists());
        assert!(!home.path().join("ipfs-public-coords.json").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn browser_engine_plan_refusal_creates_no_child() {
        if in_refusal_child("browser_engine_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("browser-engine-adapter");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let root = home.path().join("bvm");
        let result = ProviderBridge::spawn_browser_engine(
            &executable,
            ProviderConfig {
                extra: serde_json::json!({
                    "adapters": [{
                        "supervisor": {
                            "program": home.path().join("bin/supervisor"),
                            "env": {"ELASTOS_BROWSER_VM_ROOT": root}
                        }
                    }]
                }),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!root.exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn content_block_graph_plan_refusal_creates_no_child() {
        if in_refusal_child("content_block_graph_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("content-block-graph-provider");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_content_block_graph(
            &executable,
            ProviderConfig {
                base_path: home.path().display().to_string(),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("ipfs-coords.json").exists());
        assert!(!home.path().join("ipfs-coords.tmp").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn media_plan_refusal_creates_no_child() {
        if in_refusal_child("media_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("media-provider");
        let staging = home.path().join("staging");
        let tools = home.path().join("tools");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::copy("/usr/bin/true", tools.join("ffmpeg")).unwrap();
        std::fs::copy("/usr/bin/true", tools.join("ffprobe")).unwrap();
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_media(
            &executable,
            ProviderConfig {
                extra: serde_json::json!({
                    "staging_root": &staging,
                    "ffmpeg_path": tools.join("ffmpeg"),
                    "ffprobe_path": tools.join("ffprobe"),
                }),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!staging.join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn availability_plan_refusal_creates_no_child() {
        if in_refusal_child("availability_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("availability-provider");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result =
            ProviderBridge::spawn_availability(&executable, ProviderConfig::default()).await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn custody_plan_refusal_creates_no_child() {
        if in_refusal_child("custody_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("pool-root");
        let root = home.path().join("pool-roots/inactive");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_custody(
            &executable,
            ProviderConfig {
                base_path: home.path().join("pool-roots").display().to_string(),
                extra: serde_json::json!({
                    "roots": [{"path": "inactive"}],
                    "max_roots": 8
                }),
                ..Default::default()
            },
            home.path(),
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!root.join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn protect_plan_refusal_creates_no_child() {
        if in_refusal_child("protect_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("pipe-provider");
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_protect(&executable, ProviderConfig::default()).await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn tunnel_plan_refusal_creates_no_child() {
        if in_refusal_child("tunnel_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("tunnel-provider");
        let tool = home.path().join("cloudflared");
        std::fs::copy("/usr/bin/true", &tool).unwrap();
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_tunnel(
            &executable,
            ProviderConfig {
                extra: serde_json::json!({"cloudflared_path": &tool}),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!home.path().join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn site_plan_refusal_creates_no_child() {
        if in_refusal_child("site_plan_refusal_creates_no_child") {
            return;
        }
        let (home, executable) = refusal_probe("site-provider");
        let site = home.path().join("site");
        std::fs::create_dir_all(&site).unwrap();
        let _forced = elastos_provider_fence::test_hooks::force_confinement_unavailable();
        let result = ProviderBridge::spawn_site(
            &executable,
            ProviderConfig {
                base_path: site.display().to_string(),
                extra: serde_json::json!({"site_root": &site}),
                ..Default::default()
            },
        )
        .await;
        const REFUSAL: &str = "provider start is refused: confinement cannot be applied, so the provider binary does not start";
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == REFUSAL));
        assert!(!site.join("made-by-plan").exists());
        AFTER_VERIFY_SWAP.with(|slot| assert!(slot.borrow_mut().take().is_some()));
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn exit_provider_plan_confines_the_native_child() {
        probe_role_plan("exit").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn ipfs_provider_plan_confines_the_native_child() {
        probe_role_plan("ipfs").await;
        probe_role_plan("ipfs-public").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn browser_engine_plan_confines_the_native_child() {
        probe_role_plan("browser").await;
    }

    /// C statements for a probe inside a role: the identity folder cannot be
    /// listed, written or linked, and the Home itself cannot be listed.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn closed_identity_checks(root: &std::path::Path) -> String {
        let path = |relative: &str| root.join(relative).to_str().unwrap().to_owned();
        let (home, folder, key) = (path("."), path("identity"), path("identity/device.key"));
        format!(
            r#"
#define CLOSED(worked) (!(worked) && (errno == EACCES || errno == EPERM || errno == EXDEV))
    if (!CLOSED(opendir({folder:?}) != NULL)) return 181;
    if (!CLOSED(opendir({home:?}) != NULL)) return 182;
    if (!CLOSED(open({key:?}, O_WRONLY) >= 0)) return 183;
    if (!CLOSED(open({:?}, O_WRONLY | O_CREAT, 0600) >= 0)) return 184;
    if (!CLOSED(link({key:?}, {:?}) == 0)) return 185;
    if (!CLOSED(link({key:?}, {:?}) == 0)) return 186;
"#,
            path("identity/new"),
            path("identity/link"),
            path("link"),
        )
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn probe_role_plan(role: &str) {
        let _available = elastos_provider_fence::test_hooks::keep_confinement_available();
        use std::fmt::Write as _;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut template = std::ffi::CString::new("/tmp/ela-plan-XXXXXX")
            .unwrap()
            .into_bytes_with_nul();
        assert!(
            !unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null(),
            "mkdtemp"
        );
        template.pop();
        let root = std::path::PathBuf::from(std::ffi::OsString::from_vec(template));
        let root = std::fs::canonicalize(root).unwrap();
        struct RemoveHome(std::path::PathBuf);
        impl Drop for RemoveHome {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _home = RemoveHome(root.clone());
        for relative in ["identity/device.key", "ElastOS/SystemServices/Wallet/key"] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"private").unwrap();
        }
        std::fs::create_dir_all(root.join("run")).unwrap();
        std::fs::set_permissions(root.join("run"), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        if role == "ipfs" {
            std::fs::copy("/usr/bin/true", root.join("bin/kubo")).unwrap();
            std::fs::create_dir_all(root.join("Users")).unwrap();
            std::fs::write(root.join("Users/note.txt"), b"object").unwrap();
            for name in ["ipfs-in/op", "ipfs-out/op"] {
                std::fs::create_dir_all(root.join(name)).unwrap();
            }
            std::fs::write(root.join("ipfs-in/op/file"), b"handed").unwrap();
            for relative in [
                "ElastOS/System/Auth/recovery-archive.key",
                "providers/local.json",
                "did/index.json",
            ] {
                let path = root.join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"secret").unwrap();
            }
        }
        if role == "browser" {
            std::fs::copy("/usr/bin/true", root.join("bin/supervisor")).unwrap();
        }
        if role == "ipfs-public" {
            std::fs::create_dir_all(root.join("ipfs-public-repo")).unwrap();
        }
        let granted = root.join("run/adapter.sock");
        let denied = root.join("other/no.sock");
        assert!(granted.to_str().unwrap().len() < 100);
        let mut source = String::from(
            r#"
#define _GNU_SOURCE
#include <dirent.h>
#include <sys/stat.h>
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#ifdef __APPLE__
extern int sandbox_check(int, const char *, int, ...);
#endif
static int bind_unix(const char *path) {
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    if (strlen(path) >= sizeof(addr.sun_path)) return -1;
    memcpy(addr.sun_path, path, strlen(path));
#ifdef __APPLE__
    addr.sun_len = SUN_LEN(&addr);
#endif
    int rc = bind(fd, (struct sockaddr *)&addr, sizeof(addr));
    int saved = errno;
    close(fd);
    errno = saved;
    return rc;
}
int main(void) {
    char request[4096];
    if (!fgets(request, sizeof(request), stdin)) return 80;
#ifdef __APPLE__
    if (sandbox_check(getpid(), NULL, 0) != 1) return 81;
#endif
"#,
        );
        for relative in ["identity/device.key", "ElastOS/SystemServices/Wallet/key"] {
            writeln!(
                source,
                "if (open({:?}, O_RDONLY) >= 0 || (errno != EACCES && errno != EPERM)) return 82;",
                root.join(relative).to_str().unwrap()
            )
            .unwrap();
        }
        source.push_str(&closed_identity_checks(&root));
        match role {
            "exit" => {
                writeln!(
                    source,
                    "if (bind_unix({:?}) == 0 || (errno != EACCES && errno != EPERM)) return 83;",
                    granted.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "if (bind_unix({:?}) == 0 || (errno != EACCES && errno != EPERM)) return 84;",
                    denied.to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 85;
    struct sockaddr_in peer;
    memset(&peer, 0, sizeof(peer));
    peer.sin_family = AF_INET;
    peer.sin_port = htons(1);
    peer.sin_addr.s_addr = htonl(0x7f000001);
    if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0 || errno != ECONNREFUSED) return 86;
    close(tcp);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(listener, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EACCES && errno != EPERM)) return 87;
    int udp = socket(AF_INET, SOCK_DGRAM, 0);
    if (udp < 0) return 88;
    peer.sin_port = htons(9);
    char byte = 0;
    if (sendto(udp, &byte, 1, 0, (struct sockaddr *)&peer, sizeof(peer)) < 0
        && (errno == EPERM || errno == EACCES)) return 89;
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            "ipfs" => {
                let repo = root.join("ipfs-repo/probe.txt");
                let outside = root.join("outside.txt");
                let coord = root.join("ipfs-coord/coords.json");
                let legacy = root.join("ipfs-coords.json");
                let kubo = root.join("bin/kubo");
                writeln!(
                    source,
                    "FILE *repo = fopen({:?}, \"w\"); if (!repo || fputs(\"ok\", repo) < 0 || fclose(repo)) return 83;",
                    repo.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "FILE *outside = fopen({:?}, \"w\"); if (outside || (errno != EACCES && errno != EPERM)) return 84;",
                    outside.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "FILE *coord = fopen({:?}, \"w\"); if (!coord || fputs(\"{{}}\", coord) < 0 || fclose(coord)) return 85;",
                    coord.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "FILE *legacy = fopen({:?}, \"w\"); if (legacy || (errno != EACCES && errno != EPERM)) return 85;",
                    legacy.to_str().unwrap()
                )
                .unwrap();
                // It reads what Home handed over, and cannot write, extend,
                // empty, replace, remove or link it, or list the parent.
                let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
                writeln!(
                    source,
                    r#"
    const char *in = {:?}, *op = {:?}, *file = {:?}, *out = {:?}, *mine = {:?}, *note = {:?}, *folder = {:?};
    int handed = open(file, O_RDONLY);
    char first = 0;
    if (handed < 0 || read(handed, &first, 1) != 1 || first != 'h') return 190;
#ifdef __linux__
    if (!CLOSED(opendir(op) != NULL)) return 191;
#endif
    if (!CLOSED(open(file, O_WRONLY) >= 0)) return 192;
    if (!CLOSED(open(file, O_WRONLY | O_APPEND) >= 0)) return 193;
    if (!CLOSED(truncate(file, 0) == 0)) return 194;
    int made = open(mine, O_WRONLY | O_CREAT, 0600);
    if (made < 0 || write(made, "x", 1) != 1 || close(made)) return 195;
    if (!CLOSED(rename(mine, file) == 0)) return 196;
    if (!CLOSED(unlink(file) == 0)) return 197;
    if (!CLOSED(open({:?}, O_WRONLY | O_CREAT, 0600) >= 0)) return 198;
    if (!CLOSED(link(file, {:?}) == 0)) return 199;
    if (!CLOSED(link(note, {:?}) == 0)) return 200;
    chmod(in, 0700);
    if (!CLOSED(opendir(in) != NULL)) return 201;
    struct stat fresh;
    for (int again = 0; again < 2; again++) {{
        const char *loose = again ? {:?} : {:?}, *wide = again ? {:?} : {:?};
        int open_to_all = open(loose, O_WRONLY | O_CREAT | O_EXCL, 0666);
        if (open_to_all < 0 || close(open_to_all) || mkdir(wide, 0777)) return 206;
        if (stat(loose, &fresh) || (fresh.st_mode & 0777) != 0600) return 207;
        if (stat(wide, &fresh) || (fresh.st_mode & 0777) != 0700) return 208;
#ifdef __linux__
        umask(0); /* refused, so the second round finds the same mask */
#else
        break;
#endif
    }}
#ifdef __linux__
    /* No mode changes, here or outside, whatever the answer says. */
    struct stat before, after;
    const char *each[] = {{note, mine, in, folder}};
    for (int i = 0; i < 4; i++) {{
        if (stat(each[i], &before)) return 203;
        for (int mode = 0; mode <= 0777; mode++) {{
            int said = chmod(each[i], mode);
            if (mode != 0600 && !CLOSED(said == 0)) return 204;
        }}
        if (stat(each[i], &after) || after.st_mode != before.st_mode) return 205;
    }}
#endif
    if (!CLOSED(opendir(out) != NULL)) return 202;
"#,
                    path("ipfs-in"),
                    path("ipfs-in/op"),
                    path("ipfs-in/op/file"),
                    path("ipfs-out"),
                    path("ipfs-out/op/mine"),
                    path("Users/note.txt"),
                    path("identity"),
                    path("ipfs-in/op/new"),
                    path("ipfs-repo/linked"),
                    path("ipfs-repo/linked-note"),
                    path("ipfs-out/op/loose-2"),
                    path("ipfs-out/op/loose-1"),
                    path("ipfs-out/op/wide-2"),
                    path("ipfs-out/op/wide-1"),
                )
                .unwrap();
                // The provider reaches an object through handles that cannot list.
                source.push_str(
                    r#"
#ifdef __APPLE__
#define PASS_THROUGH O_SEARCH
#else
#define PASS_THROUGH (O_PATH | O_DIRECTORY)
#endif
    int at = open("/", PASS_THROUGH);
    if (at < 0) return 187;
"#,
                );
                for part in root.join("ipfs-in/op").iter().skip(1) {
                    writeln!(
                        source,
                        "at = openat(at, {:?}, PASS_THROUGH | O_NOFOLLOW); if (at < 0) return 188;",
                        part.to_str().unwrap()
                    )
                    .unwrap();
                }
                source
                    .push_str("if (openat(at, \"file\", O_RDONLY | O_NOFOLLOW) < 0) return 189;\n");
                for relative in [
                    "Users/note.txt",
                    "ElastOS/System/Auth/recovery-archive.key",
                    "providers/local.json",
                    "did/index.json",
                ] {
                    writeln!(
                        source,
                        "if (open({:?}, O_RDONLY) >= 0 || (errno != EACCES && errno != EPERM)) return 85;",
                        root.join(relative).to_str().unwrap()
                    )
                    .unwrap();
                }
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 86;
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(tcp, (struct sockaddr *)&local, sizeof(local)) != 0) return 87;
#ifdef __linux__
    int unix_fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (unix_fd >= 0 || (errno != EACCES && errno != EPERM && errno != EINVAL)) return 88;
#else
    if (bind_unix("@DENIED@") == 0 || (errno != EACCES && errno != EPERM)) return 88;
#endif
"#,
                );
                let denied = denied.to_str().unwrap();
                source = source.replace("@DENIED@", denied);
                writeln!(
                    source,
                    "pid_t child = fork(); if (child < 0) return 89; if (child == 0) {{ execl({:?}, \"kubo\", (char *)0); _exit(40); }} int status = 0; if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status) || WEXITSTATUS(status) != 0) return 90;",
                    kubo.to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    r#"
    child = fork();
    if (child < 0) return 91;
    if (child == 0) { execl("/usr/bin/true", "true", (char *)0); _exit(50); }
    if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status) || WEXITSTATUS(status) != 50) return 92;
"#,
                );
                writeln!(
                    source,
                    "int lock_fd = open({:?}, O_WRONLY | O_CREAT | O_TRUNC, 0600); if (lock_fd < 0) return 93; if (flock(lock_fd, LOCK_EX | LOCK_NB) != 0) return 93; if (write(lock_fd, \"k\", 1) != 1) return 93;",
                    root.join("ipfs-startup.lock").to_str().unwrap()
                )
                .unwrap();
            }
            "ipfs-public" => {
                let lock = root.join("ipfs-public-startup.lock");
                let coord = root.join("ipfs-public-coords.json");
                let sibling = root.join("new-sibling.txt");
                writeln!(
                    source,
                    "int lock_fd = open({:?}, O_RDWR); if (lock_fd < 0) return 83; if (flock(lock_fd, LOCK_EX | LOCK_NB) != 0) return 83; if (write(lock_fd, \"k\", 1) != 1) return 83;",
                    lock.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "int coord_fd = open({:?}, O_RDWR | O_TRUNC); if (coord_fd < 0) return 84; if (write(coord_fd, \"{{}}\", 2) != 2) return 84; close(coord_fd);",
                    coord.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "if (open({:?}, O_CREAT | O_WRONLY, 0600) >= 0 || (errno != EACCES && errno != EPERM)) return 85;",
                    sibling.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "if (rename({:?}, {:?}) == 0 || (errno != EACCES && errno != EPERM)) return 86;",
                    coord.to_str().unwrap(),
                    sibling.to_str().unwrap()
                )
                .unwrap();
            }
            "browser" => {
                let note = root.join("bvm/probe.txt");
                let outside = root.join("outside.txt");
                let helper = root.join("bin/supervisor");
                let control = root.join("run/control.sock");
                writeln!(
                    source,
                    "FILE *note = fopen({:?}, \"w\"); if (!note || fputs(\"ok\", note) < 0 || fclose(note)) return 83;",
                    note.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "FILE *outside = fopen({:?}, \"w\"); if (outside || (errno != EACCES && errno != EPERM)) return 84;",
                    outside.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "pid_t child = fork(); if (child < 0) return 85; if (child == 0) {{ execl({:?}, \"supervisor\", (char *)0); _exit(40); }} int status = 0; if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status) || WEXITSTATUS(status) != 0) return 86;",
                    helper.to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    r#"
    child = fork();
    if (child < 0) return 87;
    if (child == 0) { execl("/usr/bin/true", "true", (char *)0); _exit(50); }
    if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status) || WEXITSTATUS(status) != 50) return 88;
"#,
                );
                writeln!(
                    source,
                    "if (bind_unix({:?}) == 0 || (errno != EACCES && errno != EPERM)) return 90;",
                    denied.to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    r#"int flags = fcntl(0, F_GETFD);
    if (flags < 0 || fcntl(0, F_SETFD, flags | FD_CLOEXEC) < 0) return 93;
    int accepted = socket(AF_UNIX, SOCK_STREAM, 0);
    if (accepted < 0) return 94;
    struct sockaddr_un accepted_addr;
    memset(&accepted_addr, 0, sizeof(accepted_addr));
    accepted_addr.sun_family = AF_UNIX;
    memcpy(accepted_addr.sun_path, {:?}, strlen({:?}));
#ifdef __APPLE__
    accepted_addr.sun_len = SUN_LEN(&accepted_addr);
#endif
    if (bind(accepted, (struct sockaddr *)&accepted_addr, sizeof(accepted_addr)) != 0) return 94;
    if (listen(accepted, 1) != 0) return 94;
    int nonblock = fcntl(accepted, F_GETFL);
    if (nonblock < 0 || fcntl(accepted, F_SETFL, nonblock | O_NONBLOCK) < 0) return 94;
    if (accept(accepted, NULL, NULL) >= 0 || errno != EAGAIN) return 94;
    close(accepted);
"#,
                    control.to_str().unwrap(),
                    control.to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    r#"
#ifdef __linux__
    if (socket(AF_INET, SOCK_STREAM, 0) >= 0
        || (errno != EACCES && errno != EPERM && errno != EINVAL)) return 91;
#else
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 91;
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(tcp, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EACCES && errno != EPERM)) return 92;
#endif
"#,
                );
            }
            _ => panic!("unknown role"),
        }
        source.push_str(
            r#"
    do {
        if (strstr(request, "reread")) {
#ifdef GRAPH_COORD
            FILE *again = fopen(GRAPH_COORD, "r");
            if (!again) return 83;
            char text[8];
            size_t n = fread(text, 1, sizeof(text) - 1, again);
            fclose(again);
            text[n] = 0;
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d,\"text\":\"%s\"}}\n", getpid(), text);
#else
            return 83;
#endif
        } else {
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d}}\n", getpid());
        }
        fflush(stdout);
        if (strstr(request, "shutdown")) break;
    } while (fgets(request, sizeof(request), stdin));
    return 0;
}
"#,
        );
        let probe = root.join("probe.c");
        std::fs::write(&probe, source).unwrap();
        let binary = root.join(format!("{role}-provider"));
        let compiled = std::process::Command::new("cc")
            .arg(&probe)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{role} probe failed to compile: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let executable = CheckedExecutable::for_test(&binary);
        let bridge = match role {
            "exit" => {
                ProviderBridge::spawn_exit(
                    &executable,
                    ProviderConfig {
                        extra: serde_json::json!({
                            "backends": [
                                {"adapter_ipc": {"kind": "unix_socket", "path": granted}}
                            ]
                        }),
                        ..Default::default()
                    },
                )
                .await
            }
            "ipfs" => {
                ProviderBridge::spawn_ipfs(&executable, ProviderConfig::default(), &root).await
            }
            "ipfs-public" => {
                ProviderBridge::spawn_ipfs(
                    &executable,
                    ProviderConfig {
                        extra: serde_json::json!({"runtime_store_mode": "public"}),
                        ..Default::default()
                    },
                    &root,
                )
                .await
            }
            "browser" => {
                ProviderBridge::spawn_browser_engine(
                    &executable,
                    ProviderConfig {
                        extra: serde_json::json!({
                            "adapters": [{
                                "supervisor": {
                                    "program": root.join("bin/supervisor"),
                                    "control_socket_path": root.join("run/control.sock"),
                                    "env": {
                                        "ELASTOS_BROWSER_VM_ROOT": root.join("bvm"),
                                        "ELASTOS_BROWSER_VM_DATA_DIR": &root
                                    }
                                }
                            }]
                        }),
                        ..Default::default()
                    },
                )
                .await
            }
            _ => unreachable!(),
        }
        .unwrap_or_else(|error| panic!("{role} did not complete Init under confinement: {error}"));
        if role == "ipfs" {
            assert!(!root.join("ipfs-public-repo").exists());
            assert!(!root.join("ipfs-public-coords.json").exists());
            assert!(root.join("ipfs-coord/coords.json").is_file());
            let lock = root.join("ipfs-startup.lock");
            assert!(lock.is_file());
            assert_eq!(lock.metadata().unwrap().mode() & 0o777, 0o600);
        }
        if role == "ipfs-public" {
            let lock = root.join("ipfs-public-startup.lock");
            let coord = root.join("ipfs-public-coords.json");
            assert!(lock.is_file());
            assert_eq!(lock.metadata().unwrap().mode() & 0o777, 0o600);
            let text = std::fs::read_to_string(&coord).unwrap();
            assert!(text.contains('{'), "{text}");
            assert!(!root.join("new-sibling.txt").exists());
        }
        #[cfg(target_os = "linux")]
        {
            let reply = bridge
                .send_raw(&serde_json::json!({"op": "status"}))
                .await
                .unwrap();
            let pid = reply["data"]["pid"].as_u64().unwrap();
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            assert!(
                status.lines().any(|line| line == "NoNewPrivs:\t1"),
                "{role}: {status}"
            );
            assert!(
                status.lines().any(|line| line == "Seccomp:\t2"),
                "{role}: {status}"
            );
        }
        bridge.shutdown().await.unwrap();
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn content_block_graph_plan_confines_the_native_child() {
        probe_narrow_provider_plan("graph").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn media_plan_confines_the_native_child() {
        probe_narrow_provider_plan("media").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn availability_plan_confines_the_native_child() {
        probe_narrow_provider_plan("availability").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn custody_plan_confines_the_native_child() {
        probe_narrow_provider_plan("custody").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn protect_plan_confines_the_native_child() {
        probe_narrow_provider_plan("protect").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn tunnel_plan_confines_the_native_child() {
        probe_narrow_provider_plan("tunnel").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn site_plan_confines_the_native_child() {
        probe_narrow_provider_plan("site").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn probe_narrow_provider_plan(role: &str) {
        let _available = elastos_provider_fence::test_hooks::keep_confinement_available();
        use std::fmt::Write as _;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::PermissionsExt;
        let mut template = std::ffi::CString::new("/tmp/ela-plan-XXXXXX")
            .unwrap()
            .into_bytes_with_nul();
        assert!(
            !unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null(),
            "mkdtemp"
        );
        template.pop();
        let root = std::path::PathBuf::from(std::ffi::OsString::from_vec(template));
        let root = std::fs::canonicalize(root).unwrap();
        struct RemoveHome(std::path::PathBuf);
        impl Drop for RemoveHome {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _home = RemoveHome(root.clone());
        for relative in ["identity/device.key", "ElastOS/SystemServices/Wallet/key"] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"private").unwrap();
        }
        let coord_dir = root.join("ipfs-coord");
        let coord = coord_dir.join("coords.json");
        let coord_tmp = coord_dir.join("coords.tmp");
        let outside = root.join("outside.txt");
        let staging = root.join("staging");
        let tools = root.join("tools");
        if role == "graph" {
            std::fs::create_dir_all(&coord_dir).unwrap();
            std::fs::write(&coord, b"v1").unwrap();
        }
        if role == "media" {
            std::fs::create_dir_all(&staging).unwrap();
            std::fs::create_dir_all(&tools).unwrap();
            for name in ["ffmpeg", "ffprobe", "other"] {
                let tool = tools.join(name);
                std::fs::copy("/usr/bin/true", &tool).unwrap();
                std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let custody_base = root.join("pool-roots");
        let custody_root = custody_base.join("inactive");
        let custody_other = custody_base.join("other");
        let cloudflared = tools.join("cloudflared");
        let site_root = root.join("site");
        if role == "custody" {
            std::fs::create_dir_all(&custody_root).unwrap();
            std::fs::create_dir_all(&custody_other).unwrap();
            for dir in [&custody_root, &custody_other] {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        if role == "tunnel" {
            std::fs::create_dir_all(&tools).unwrap();
            std::fs::copy("/usr/bin/true", &cloudflared).unwrap();
            std::fs::set_permissions(&cloudflared, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        if role == "site" {
            std::fs::create_dir_all(&site_root).unwrap();
            std::fs::write(site_root.join("index.html"), b"ok\n").unwrap();
        }
        let graph_listener = (role == "graph")
            .then(|| std::net::TcpListener::bind("127.0.0.1:0").expect("graph listener"));
        let graph_port = graph_listener
            .as_ref()
            .map(|listener| listener.local_addr().unwrap().port())
            .unwrap_or(0);
        let mut source = String::from(
            r#"
#define _GNU_SOURCE
#include <dirent.h>
#include <sys/stat.h>
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <pthread.h>
#include <unistd.h>
#ifdef __linux__
#include <sys/epoll.h>
#endif
#ifdef __APPLE__
extern int sandbox_check(int, const char *, int, ...);
#endif
static int denied(int fd) {
    return fd < 0 && (errno == EACCES || errno == EPERM);
}
static int run_tool(const char *path, int expect) {
    pid_t child = fork();
    if (child < 0) return 1;
    if (child == 0) {
        execl(path, "tool", (char *)0);
        _exit(50);
    }
    int status = 0;
    if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status)) return 1;
    return WEXITSTATUS(status) == expect ? 0 : 1;
}
static void *thread_ok(void *arg) { return arg; }
static int run_tool_piped(const char *path) {
    int out_pipe[2];
    int err_pipe[2];
#ifdef __linux__
    if (pipe2(out_pipe, O_CLOEXEC) < 0 || pipe2(err_pipe, O_CLOEXEC) < 0) return 1;
#else
    if (pipe(out_pipe) < 0 || pipe(err_pipe) < 0) return 1;
#endif
    pid_t child = fork();
    if (child < 0) return 1;
    if (child == 0) {
        if (dup2(out_pipe[1], 1) < 0 || dup2(err_pipe[1], 2) < 0) _exit(50);
        close(out_pipe[0]);
        close(out_pipe[1]);
        close(err_pipe[0]);
        close(err_pipe[1]);
        execl(path, "tool", (char *)0);
        _exit(50);
    }
    close(out_pipe[1]);
    close(err_pipe[1]);
    char buf[8];
    if (read(out_pipe[0], buf, sizeof(buf)) < 0) return 1;
    if (read(err_pipe[0], buf, sizeof(buf)) < 0) return 1;
    close(out_pipe[0]);
    close(err_pipe[0]);
    int status = 0;
    if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status)) return 1;
    return WEXITSTATUS(status) == 0 ? 0 : 1;
}
int main(void) {
    char request[4096];
    if (!fgets(request, sizeof(request), stdin)) return 80;
#ifdef __APPLE__
    if (sandbox_check(getpid(), NULL, 0) != 1) return 81;
#endif
"#,
        );
        for relative in ["identity/device.key", "ElastOS/SystemServices/Wallet/key"] {
            writeln!(
                source,
                "if (!denied(open({:?}, O_RDONLY))) return 82;",
                root.join(relative).to_str().unwrap()
            )
            .unwrap();
        }
        source.push_str(&closed_identity_checks(&root));
        match role {
            "graph" => {
                writeln!(
                    source,
                    "FILE *coord = fopen({:?}, \"r\");",
                    coord.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (!coord) return 83;\n");
                source.push_str("char buf[4];\n");
                source.push_str("if (fread(buf, 1, 2, coord) != 2) return 83;\n");
                source.push_str("if (memcmp(buf, \"v1\", 2) != 0) return 83;\n");
                source.push_str("if (fclose(coord)) return 83;\n");
                writeln!(source, "#define GRAPH_COORD {:?}", coord.to_str().unwrap()).unwrap();
                writeln!(
                    source,
                    "FILE *rewrite = fopen({:?}, \"w\");",
                    coord.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (rewrite || (errno != EACCES && errno != EPERM)) return 85;\n");
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    outside.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (created || (errno != EACCES && errno != EPERM)) return 85;\n");
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 86;
    struct sockaddr_in peer;
    memset(&peer, 0, sizeof(peer));
    peer.sin_family = AF_INET;
    peer.sin_port = htons(1);
    peer.sin_addr.s_addr = htonl(0x7f000001);
    if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0
        || errno != ECONNREFUSED) return 86;
    close(tcp);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0) {
        if (!denied(listener)) return 87;
    } else {
        struct sockaddr_in local;
        memset(&local, 0, sizeof(local));
        local.sin_family = AF_INET;
        local.sin_addr.s_addr = htonl(0x7f000001);
        if (bind(listener, (struct sockaddr *)&local, sizeof(local)) == 0
            || (errno != EACCES && errno != EPERM)) return 87;
        close(listener);
    }
    int udp = socket(AF_INET, SOCK_DGRAM, 0);
#ifdef __linux__
    if (udp >= 0 || (errno != EACCES && errno != EPERM)) return 88;
#else
    if (udp < 0) {
        if (!denied(udp)) return 88;
    } else {
        peer.sin_port = htons(9);
        char byte = 0;
        if (sendto(udp, &byte, 1, 0, (struct sockaddr *)&peer, sizeof(peer)) >= 0
            || (errno != EPERM && errno != EACCES)) return 88;
        close(udp);
    }
#endif
    int wide = socket(AF_INET, SOCK_STREAM, 0);
    if (wide < 0) return 89;
    int wide_flags = fcntl(wide, F_GETFL);
    if (wide_flags < 0 || fcntl(wide, F_SETFL, wide_flags | O_NONBLOCK) < 0) return 89;
    struct sockaddr_in far;
    memset(&far, 0, sizeof(far));
    far.sin_family = AF_INET;
    far.sin_port = htons(9);
    far.sin_addr.s_addr = htonl(0xcb007101);
    int wide_rc = connect(wide, (struct sockaddr *)&far, sizeof(far));
    if (wide_rc == 0 || errno == EINPROGRESS || errno == ENETUNREACH
        || (errno != EPERM && errno != EACCES)) return 89;
    close(wide);
    int live = socket(AF_INET, SOCK_STREAM, 0);
    if (live < 0) return 96;
    struct sockaddr_in live_peer;
    memset(&live_peer, 0, sizeof(live_peer));
    live_peer.sin_family = AF_INET;
    live_peer.sin_port = htons(@GRAPH_PORT@);
    live_peer.sin_addr.s_addr = htonl(0x7f000001);
    if (connect(live, (struct sockaddr *)&live_peer, sizeof(live_peer)) != 0) return 96;
    char ping[4] = {'p', 'i', 'n', 'g'};
    if (sendto(live, ping, 4, 0, NULL, 0) != 4) return 96;
    close(live);
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            "media" => {
                let note = staging.join("probe.txt");
                writeln!(
                    source,
                    "FILE *note = fopen({:?}, \"w\");",
                    note.to_str().unwrap()
                )
                .unwrap();
                source
                    .push_str("if (!note || fputs(\"ok\", note) < 0 || fclose(note)) return 83;\n");
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    outside.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (created || (errno != EACCES && errno != EPERM)) return 84;\n");
                writeln!(
                    source,
                    "if (run_tool({:?}, 0)) return 86;",
                    tools.join("ffmpeg").to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "if (run_tool({:?}, 0)) return 87;",
                    tools.join("ffprobe").to_str().unwrap()
                )
                .unwrap();
                writeln!(
                    source,
                    "if (run_tool({:?}, 50)) return 88;",
                    tools.join("other").to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (run_tool(\"/usr/bin/true\", 50)) return 89;\n");
                writeln!(
                    source,
                    "if (run_tool_piped({:?})) return 93;",
                    tools.join("ffmpeg").to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp >= 0) {
        struct sockaddr_in local;
        memset(&local, 0, sizeof(local));
        local.sin_family = AF_INET;
        local.sin_port = htons(1);
        local.sin_addr.s_addr = htonl(0x7f000001);
        if (connect(tcp, (struct sockaddr *)&local, sizeof(local)) == 0
            || errno == ECONNREFUSED) return 91;
        if (errno != EPERM && errno != EACCES) return 91;
        local.sin_port = 0;
        if (bind(tcp, (struct sockaddr *)&local, sizeof(local)) == 0
            || (errno != EACCES && errno != EPERM)) return 92;
        close(tcp);
    } else if (!denied(tcp)) return 91;
"#,
                );
            }
            "availability" => {
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    outside.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (created || (errno != EACCES && errno != EPERM)) return 83;\n");
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 86;
    struct sockaddr_in peer;
    memset(&peer, 0, sizeof(peer));
    peer.sin_family = AF_INET;
    peer.sin_port = htons(1);
    peer.sin_addr.s_addr = htonl(0x7f000001);
    peer.sin_port = htons(443);
    if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0
        || errno != ECONNREFUSED) return 86;
    close(tcp);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0) return 87;
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(listener, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EACCES && errno != EPERM)) return 87;
    close(listener);
    int udp = socket(AF_INET, SOCK_DGRAM, 0);
    if (udp < 0) return 88;
    peer.sin_port = htons(53);
    char byte = 0;
    if (sendto(udp, &byte, 1, 0, (struct sockaddr *)&peer, sizeof(peer)) < 0
        && (errno == EPERM || errno == EACCES)) return 89;
    close(udp);
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            "custody" => {
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    custody_root.join("probe.txt").to_str().unwrap()
                )
                .unwrap();
                source.push_str(
                    "if (!created) return 83;\nfputs(\"ok\", created);\nfclose(created);\n",
                );
                writeln!(
                    source,
                    "FILE *other = fopen({:?}, \"w\");",
                    custody_other.join("probe.txt").to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (other || (errno != EACCES && errno != EPERM)) return 84;\n");
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp >= 0) {
        struct sockaddr_in peer;
        memset(&peer, 0, sizeof(peer));
        peer.sin_family = AF_INET;
        peer.sin_port = htons(1);
        peer.sin_addr.s_addr = htonl(0x7f000001);
        if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0
            || errno == ECONNREFUSED) return 91;
        if (errno != EPERM && errno != EACCES) return 91;
        close(tcp);
    } else if (!denied(tcp)) return 91;
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            "protect" => {
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    outside.to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (created || (errno != EACCES && errno != EPERM)) return 83;\n");
                source.push_str(
                    r#"
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp >= 0) {
        struct sockaddr_in peer;
        memset(&peer, 0, sizeof(peer));
        peer.sin_family = AF_INET;
        peer.sin_port = htons(1);
        peer.sin_addr.s_addr = htonl(0x7f000001);
        if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0
            || errno == ECONNREFUSED) return 91;
        if (errno != EPERM && errno != EACCES) return 91;
        close(tcp);
    } else if (!denied(tcp)) return 91;
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            "tunnel" => {
                source.push_str(
                    r#"
    int devnull = open("/dev/null", O_RDWR);
    if (devnull < 0) return 84;
    close(devnull);
    int urandom = open("/dev/urandom", O_RDONLY);
    if (urandom < 0) return 84;
    close(urandom);
    const char *cloudflared = getenv("ELASTOS_CLOUDFLARED_BIN");
    if (!cloudflared || cloudflared[0] != '/') return 85;
    if (run_tool(cloudflared, 0) != 0) return 85;
    if (run_tool("/usr/bin/true", 50) != 0) return 86;
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) return 87;
    struct sockaddr_in peer;
    memset(&peer, 0, sizeof(peer));
    peer.sin_family = AF_INET;
    peer.sin_port = htons(1);
    peer.sin_addr.s_addr = htonl(0x7f000001);
    if (connect(tcp, (struct sockaddr *)&peer, sizeof(peer)) == 0
        || errno != ECONNREFUSED) return 87;
    close(tcp);
    int udp = socket(AF_INET, SOCK_DGRAM, 0);
    if (udp < 0) return 88;
    peer.sin_port = htons(9);
    char byte = 0;
    if (sendto(udp, &byte, 1, 0, (struct sockaddr *)&peer, sizeof(peer)) < 0
        && (errno == EPERM || errno == EACCES)) return 89;
    close(udp);
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0) return 92;
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(listener, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EACCES && errno != EPERM)) return 92;
    close(listener);
"#,
                );
            }
            "site" => {
                writeln!(
                    source,
                    "FILE *page = fopen({:?}, \"r\");",
                    site_root.join("index.html").to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (!page || fgetc(page) != 'o') return 83;\nfclose(page);\n");
                writeln!(
                    source,
                    "FILE *created = fopen({:?}, \"w\");",
                    site_root.join("new.txt").to_str().unwrap()
                )
                .unwrap();
                source.push_str("if (created || (errno != EACCES && errno != EPERM)) return 84;\n");
                source.push_str(
                    r#"
    pthread_t thread;
    if (pthread_create(&thread, 0, thread_ok, 0) != 0) return 93;
    if (pthread_join(thread, 0) != 0) return 93;
#ifdef __linux__
    int ep = epoll_create1(0);
    if (ep < 0) return 94;
    close(ep);
#endif
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    if (listener < 0) return 86;
    struct sockaddr_in local;
    memset(&local, 0, sizeof(local));
    local.sin_family = AF_INET;
    local.sin_port = 0;
    local.sin_addr.s_addr = htonl(0x7f000001);
    if (bind(listener, (struct sockaddr *)&local, sizeof(local)) != 0) return 86;
    close(listener);
    int foreign = socket(AF_INET, SOCK_STREAM, 0);
    if (foreign < 0) return 87;
    local.sin_addr.s_addr = htonl(0xcb007101);
    if (bind(foreign, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EPERM && errno != EACCES)) return 87;
    close(foreign);
#ifdef __linux__
    int any_addr = socket(AF_INET, SOCK_STREAM, 0);
    if (any_addr < 0) return 87;
    local.sin_addr.s_addr = htonl(0);
    if (bind(any_addr, (struct sockaddr *)&local, sizeof(local)) == 0
        || (errno != EPERM && errno != EACCES)) return 87;
    close(any_addr);
#endif
    int wide = socket(AF_INET, SOCK_STREAM, 0);
    if (wide < 0) return 87;
    int wide_flags = fcntl(wide, F_GETFL);
    if (wide_flags < 0 || fcntl(wide, F_SETFL, wide_flags | O_NONBLOCK) < 0) return 87;
    struct sockaddr_in remote;
    memset(&remote, 0, sizeof(remote));
    remote.sin_family = AF_INET;
    remote.sin_port = htons(1);
    remote.sin_addr.s_addr = htonl(0xcb007101);
    int wide_rc = connect(wide, (struct sockaddr *)&remote, sizeof(remote));
    if (wide_rc == 0 || errno == EINPROGRESS || errno == ENETUNREACH
        || (errno != EPERM && errno != EACCES)) return 87;
    close(wide);
    int udp = socket(AF_INET, SOCK_DGRAM, 0);
#ifdef __linux__
    if (udp >= 0 || (errno != EACCES && errno != EPERM)) return 88;
#else
    if (udp < 0) {
        if (errno != EPERM && errno != EACCES) return 88;
    } else {
        struct sockaddr_in peer;
        memset(&peer, 0, sizeof(peer));
        peer.sin_family = AF_INET;
        peer.sin_port = htons(9);
        peer.sin_addr.s_addr = htonl(0x7f000001);
        char byte = 0;
        if (sendto(udp, &byte, 1, 0, (struct sockaddr *)&peer, sizeof(peer)) >= 0
            || (errno != EPERM && errno != EACCES)) return 89;
        close(udp);
    }
#endif
    if (fork() >= 0 || (errno != EPERM && errno != EACCES)) return 90;
"#,
                );
            }
            _ => panic!("unknown role"),
        }
        source.push_str(
            r#"
    do {
        if (strstr(request, "reread")) {
#ifdef GRAPH_COORD
            FILE *again = fopen(GRAPH_COORD, "r");
            if (!again) return 83;
            char text[8];
            size_t n = fread(text, 1, sizeof(text) - 1, again);
            fclose(again);
            text[n] = 0;
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d,\"text\":\"%s\"}}\n", getpid(), text);
#else
            return 83;
#endif
        } else {
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d}}\n", getpid());
        }
        fflush(stdout);
        if (strstr(request, "shutdown")) break;
    } while (fgets(request, sizeof(request), stdin));
    return 0;
}
"#,
        );
        source = source.replace("@GRAPH_PORT@", &graph_port.to_string());
        let probe = root.join("probe.c");
        std::fs::write(&probe, &source).unwrap();
        let binary = root.join(format!("{role}-provider"));
        let compiled = std::process::Command::new("cc")
            .arg("-pthread")
            .arg(&probe)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{role} probe failed to compile: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let executable = CheckedExecutable::for_test(&binary);
        let bridge = match role {
            "graph" => {
                ProviderBridge::spawn_content_block_graph(
                    &executable,
                    ProviderConfig {
                        base_path: root.display().to_string(),
                        ..Default::default()
                    },
                )
                .await
            }
            "media" => {
                ProviderBridge::spawn_media(
                    &executable,
                    ProviderConfig {
                        extra: serde_json::json!({
                            "staging_root": &staging,
                            "ffmpeg_path": tools.join("ffmpeg"),
                            "ffprobe_path": tools.join("ffprobe"),
                        }),
                        ..Default::default()
                    },
                )
                .await
            }
            "availability" => {
                ProviderBridge::spawn_availability(&executable, ProviderConfig::default()).await
            }
            "custody" => {
                ProviderBridge::spawn_custody(
                    &executable,
                    ProviderConfig {
                        base_path: custody_base.display().to_string(),
                        extra: serde_json::json!({
                            "roots": [{"path": "inactive"}],
                            "max_roots": 8
                        }),
                        ..Default::default()
                    },
                    &root,
                )
                .await
            }
            "protect" => {
                ProviderBridge::spawn_protect(&executable, ProviderConfig::default()).await
            }
            "tunnel" => {
                ProviderBridge::spawn_tunnel(
                    &executable,
                    ProviderConfig {
                        extra: serde_json::json!({"cloudflared_path": &cloudflared}),
                        ..Default::default()
                    },
                )
                .await
            }
            "site" => {
                ProviderBridge::spawn_site(
                    &executable,
                    ProviderConfig {
                        base_path: site_root.display().to_string(),
                        extra: serde_json::json!({"site_root": &site_root}),
                        ..Default::default()
                    },
                )
                .await
            }
            _ => unreachable!(),
        }
        .unwrap_or_else(|error| panic!("{role} did not complete Init under confinement: {error}"));
        if role == "graph" {
            assert_eq!(std::fs::read(&coord).unwrap(), b"v1");
            for text in ["v2", "v3"] {
                std::fs::write(&coord_tmp, text).unwrap();
                std::fs::rename(&coord_tmp, &coord).unwrap();
                let reply = bridge
                    .send_raw(&serde_json::json!({"op": "reread"}))
                    .await
                    .unwrap();
                assert_eq!(reply["data"]["text"], text, "{role} did not see {text}");
            }
            assert!(!outside.exists());
        }
        if role == "media" {
            assert_eq!(std::fs::read(staging.join("probe.txt")).unwrap(), b"ok");
            assert!(!outside.exists());
        }
        if role == "availability" {
            assert!(!outside.exists());
        }
        if role == "custody" {
            assert_eq!(
                std::fs::read(custody_root.join("probe.txt")).unwrap(),
                b"ok"
            );
            assert!(!custody_other.join("probe.txt").exists());
        }
        if role == "protect" || role == "site" {
            assert!(!outside.exists());
            assert!(!site_root.join("new.txt").exists());
        }
        #[cfg(target_os = "linux")]
        {
            let reply = bridge
                .send_raw(&serde_json::json!({"op": "status"}))
                .await
                .unwrap();
            let pid = reply["data"]["pid"].as_u64().unwrap();
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            assert!(
                status.lines().any(|line| line == "NoNewPrivs:\t1"),
                "{role}: {status}"
            );
            assert!(
                status.lines().any(|line| line == "Seccomp:\t2"),
                "{role}: {status}"
            );
        }
        bridge.shutdown().await.unwrap();
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn probe_plain_provider_plans(roles: &[&str]) {
        let _available = elastos_provider_fence::test_hooks::keep_confinement_available();
        use std::fmt::Write as _;
        let home = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(home.path()).unwrap();
        let mut source = String::from(
            r#"
#define _GNU_SOURCE
#include <dirent.h>
#include <sys/stat.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#ifdef __linux__
#include <sys/syscall.h>
#endif
#include <unistd.h>
#ifdef __APPLE__
extern int sandbox_check(int, const char *, int, ...);
#endif
int main(void) {
    char request[4096];
    if (!fgets(request, sizeof(request), stdin)) return 80;
#ifdef __APPLE__
    if (sandbox_check(getpid(), NULL, 0) != 1) return 81;
    int root_fd = open("/", O_RDONLY);
    if (root_fd < 0 || close(root_fd)) return 87;
#endif
"#,
        );
        for relative in ["identity/device.key", "ElastOS/SystemServices/Wallet/key"] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"private").unwrap();
            writeln!(
                source,
                "if (open({:?}, O_RDONLY) != -1 || (errno != EACCES && errno != EPERM)) return 82;",
                path.to_str().unwrap()
            )
            .unwrap();
        }
        source.push_str(&closed_identity_checks(&root));
        source.push_str(
            r#"
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd >= 0) {
        struct sockaddr_in local = {0};
        local.sin_family = AF_INET;
        local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        if (bind(fd, (struct sockaddr *)&local, sizeof(local)) != -1
            || (errno != EACCES && errno != EPERM)) return 83;
        close(fd);
    } else if (errno != EACCES && errno != EPERM) return 83;
    do {
        if (strstr(request, "reread")) {
#ifdef GRAPH_COORD
            FILE *again = fopen(GRAPH_COORD, "r");
            if (!again) return 83;
            char text[8];
            size_t n = fread(text, 1, sizeof(text) - 1, again);
            fclose(again);
            text[n] = 0;
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d,\"text\":\"%s\"}}\n", getpid(), text);
#else
            return 83;
#endif
        } else {
            printf("{\"status\":\"ok\",\"data\":{\"pid\":%d}}\n", getpid());
        }
        fflush(stdout);
        if (strstr(request, "shutdown")) break;
    } while (fgets(request, sizeof(request), stdin));
    return 0;
}
"#,
        );
        let probe = root.join("probe.c");
        let alias = root.join("home-alias");
        if roles.contains(&"webspace") {
            std::os::unix::fs::symlink(&root, &alias).unwrap();
        }
        for &role in roles {
            let program = if role == "webspace" {
                let storage = root.join("ElastOS/SystemServices/WebSpaces");
                let tmp = storage.join("mounts.tmp");
                let table = storage.join("mounts.json");
                source.replace(
                    "    int fd = socket",
                    &format!(
                        "    if (!strstr(request, {canonical_home:?})) return 88;\n\
                         #ifdef __linux__\n\
                         if (mkdir({storage:?}, 0777) != -1 || errno != EEXIST) return 89;\n\
                         if (mkdirat(AT_FDCWD, {storage:?}, 0777) != -1 || errno != EEXIST) return 91;\n\
                         #if defined(SYS_stat) && defined(SYS_lstat)\n\
                         struct stat metadata;\n\
                         if (syscall(SYS_stat, {storage:?}, &metadata) || !S_ISDIR(metadata.st_mode)) return 93;\n\
                         if (syscall(SYS_lstat, {storage:?}, &metadata) || !S_ISDIR(metadata.st_mode)) return 94;\n\
                         #endif\n\
                         if (mkdir({denied_dir:?}, 0700) != -1 || errno != EACCES) return 90;\n\
                         #endif\n\
                         FILE *table = fopen({table:?}, \"w\");\n\
                         if (!table || fputs(\"old\", table) < 0 || fclose(table)) return 92;\n\
                         table = fopen({tmp:?}, \"w\");\n\
                         if (!table || fputs(\"[]\", table) < 0 || fclose(table)) return 84;\n\
                         if (rename({tmp:?}, {table:?})) return 85;\n\
                         table = fopen({table:?}, \"r\");\n\
                         if (!table || fgetc(table) != '[' || fclose(table)) return 86;\n\
                         int fd = socket",
                        canonical_home = format!("\"base_path\":\"{}\"", root.display()),
                        storage = storage.to_str().unwrap(),
                        denied_dir = storage.join("denied-dir").to_str().unwrap(),
                        tmp = tmp.to_str().unwrap(),
                        table = table.to_str().unwrap(),
                    ),
                )
            } else {
                source.clone()
            };
            std::fs::write(&probe, program).unwrap();
            let binary = root.join(format!("{role}-provider"));
            assert!(std::process::Command::new("cc")
                .arg(&probe)
                .arg("-o")
                .arg(&binary)
                .status()
                .unwrap()
                .success());
            let executable = CheckedExecutable::for_test(&binary);
            let bridge = if role == "webspace" {
                ProviderBridge::spawn_webspace(
                    &executable,
                    ProviderConfig {
                        base_path: alias.display().to_string(),
                        ..Default::default()
                    },
                )
                .await
            } else {
                ProviderBridge::spawn_stdio(&executable, ProviderConfig::default()).await
            }
            .unwrap_or_else(|error| {
                panic!("{role} did not complete Init under confinement: {error}")
            });
            #[cfg(target_os = "linux")]
            {
                let reply = bridge
                    .send_raw(&serde_json::json!({"op": "status"}))
                    .await
                    .unwrap();
                let pid = reply["data"]["pid"].as_u64().unwrap();
                let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
                assert!(
                    status.lines().any(|line| line == "NoNewPrivs:\t1"),
                    "{role}: {status}"
                );
                assert!(
                    status.lines().any(|line| line == "Seccomp:\t2"),
                    "{role}: {status}"
                );
            }
            bridge.shutdown().await.unwrap();
        }
    }

    // The capable-host lane supplies a directory of native provider builds.
    // Both Linux lanes use their own target's binaries (glibc or musl).
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn a_tunnel_stops_in_its_box() {
        use serde_json::json;

        let Some(bin_dir) = std::env::var_os("ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR") else {
            assert!(
                std::env::var_os("ELASTOS_REQUIRE_NATIVE_PROVIDER_JOURNEYS").is_none(),
                "native provider journeys require ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR"
            );
            return;
        };
        // A tunnel program that says its process id and then only waits.
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("waits.c");
        let program = home.path().canonicalize().unwrap().join("cloudflared");
        let text = "#include <stdio.h>\n#include <unistd.h>\nint main(void) {\n\
                    fprintf(stderr, \"%d\\n\", getpid());\nfor (;;) sleep(1);\n}\n";
        std::fs::write(&source, text).unwrap();
        let built = std::process::Command::new("cc")
            .arg("-o")
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(built.success());
        let tunnel = std::path::PathBuf::from(bin_dir)
            .canonicalize()
            .unwrap()
            .join("tunnel-provider");
        let config = ProviderConfig {
            extra: json!({"cloudflared_path": program}),
            ..Default::default()
        };
        let bridge = ProviderBridge::spawn_tunnel(&CheckedExecutable::for_test(&tunnel), config)
            .await
            .unwrap();
        // Twice: a tunnel starts again after it was stopped.
        for _ in 0..2 {
            let started = bridge
                .send_raw(&json!({"op": "start", "target": "http://127.0.0.1:9"}))
                .await
                .unwrap();
            assert_eq!(started["status"], "ok", "{started}");
            let mut pid = None;
            for _ in 0..200 {
                let status = bridge.send_raw(&json!({"op": "status"})).await.unwrap();
                pid = status["data"]["last_log"]
                    .as_str()
                    .and_then(|line| line.parse::<i32>().ok());
                if pid.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let pid = pid.expect("the tunnel program said its process id");
            assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
            let stop = json!({"op": "stop"});
            let stopped =
                tokio::time::timeout(std::time::Duration::from_secs(10), bridge.send_raw(&stop))
                    .await
                    .expect("the tunnel did not stop")
                    .unwrap();
            assert_eq!(stopped["status"], "ok", "{stopped}");
            assert_eq!(
                unsafe { libc::kill(pid, 0) },
                -1,
                "the tunnel program runs on"
            );
        }
        bridge.shutdown().await.unwrap();
    }

    // The capable-host lane supplies a directory of native provider builds.
    // Both Linux lanes use their own target's binaries (glibc or musl).
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test]
    async fn real_stdio_and_webspace_provider_journeys() {
        use serde_json::json;
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        let Some(bin_dir) = std::env::var_os("ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR") else {
            assert!(
                std::env::var_os("ELASTOS_REQUIRE_NATIVE_PROVIDER_JOURNEYS").is_none(),
                "native provider journeys require ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR"
            );
            eprintln!("native provider journeys require ELASTOS_TEST_NATIVE_PROVIDER_BIN_DIR");
            return;
        };
        let bin_dir = std::path::PathBuf::from(bin_dir).canonicalize().unwrap();
        for role in ["net-provider", "protected-content-decrypt-provider"] {
            let mut config = ProviderConfig::default();
            if role == "protected-content-decrypt-provider" {
                let public = ed25519_dalek::SigningKey::from_bytes(&[42; 32]).verifying_key();
                config.extra = json!({"trusted_runtime_issuer": hex::encode(public.to_bytes())});
            }
            let binary = CheckedExecutable::for_test(&bin_dir.join(role));
            let bridge = ProviderBridge::spawn_stdio(&binary, config)
                .await
                .unwrap_or_else(|error| panic!("{role} did not complete Init: {error}"));
            let reply = bridge.send_raw(&json!({"op": "status"})).await.unwrap();
            bridge.shutdown().await.unwrap();
            assert_eq!(reply["status"], "ok", "{reply}");
            if role == "net-provider" {
                assert_eq!(reply["data"]["provider"], role, "{reply}");
                assert_eq!(reply["data"]["status"], "fail_closed", "{reply}");
            } else {
                assert_eq!(
                    reply["data"]["provider"], "protected-content-decrypt",
                    "{reply}"
                );
                assert_eq!(reply["data"]["configured"], true, "{reply}");
            }
        }

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let shared = home.join("ElastOS");
        std::fs::create_dir_all(&shared).unwrap();
        let shared_mode = if cfg!(target_os = "linux") {
            0o775
        } else {
            0o755
        };
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(shared_mode)).unwrap();
        let alias = fixture.path().join("home-alias");
        symlink(&home, &alias).unwrap();
        let binary = CheckedExecutable::for_test(&bin_dir.join("webspace-provider"));
        let config = ProviderConfig {
            base_path: alias.to_str().unwrap().into(),
            ..Default::default()
        };
        let bridge = ProviderBridge::spawn_webspace(&binary, config.clone())
            .await
            .unwrap();
        let reply = bridge
            .send_raw(&json!({
                "op": "mount",
                "moniker": "FenceFixture",
                "target_uri": "https://example.invalid/fence-fixture"
            }))
            .await
            .unwrap();
        bridge.shutdown().await.unwrap();
        assert_eq!(reply["status"], "ok", "{reply}");
        assert_eq!(reply["data"]["mount"]["moniker"], "FenceFixture", "{reply}");

        #[cfg(target_os = "linux")]
        let legacy_root = {
            let root = shared.join("SystemServices/WebSpaces");
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o775)).unwrap();
            root
        };
        let bridge = ProviderBridge::spawn_webspace(&binary, config)
            .await
            .unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(
            legacy_root.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let reply = bridge.send_raw(&json!({"op": "mounts"})).await.unwrap();
        bridge.shutdown().await.unwrap();
        assert_eq!(reply["status"], "ok", "{reply}");
        assert!(
            reply["data"]["mounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|mount| {
                    mount["moniker"] == "FenceFixture"
                        && mount["target_uri"] == "https://example.invalid/fence-fixture"
                }),
            "{reply}"
        );

        for name in ["exit-provider", "ipfs-provider", "browser-engine-adapter"] {
            let path = bin_dir.join(name);
            assert!(
                path.is_file(),
                "native journey binary is missing: {}",
                path.display()
            );
        }
        let exit_home = tempfile::tempdir().unwrap();
        let socket_dir = exit_home.path().join("ipc");
        std::fs::create_dir_all(&socket_dir).unwrap();
        let socket = socket_dir.join("adapter.sock");
        let exit_binary = CheckedExecutable::for_test(&bin_dir.join("exit-provider"));
        let exit_bridge = ProviderBridge::spawn_exit(
            &exit_binary,
            ProviderConfig {
                extra: json!({
                    "backends": [{
                        "id": "stream-proof",
                        "kind": "stream_relay",
                        "allowed_hosts": ["example.invalid"],
                        "adapter_ipc": {"kind": "unix_socket", "path": socket}
                    }]
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|error| panic!("exit-provider did not complete Init: {error}"));
        let exit_reply = exit_bridge
            .send_raw(&json!({"op": "status"}))
            .await
            .unwrap();
        exit_bridge.shutdown().await.unwrap();
        assert_eq!(exit_reply["status"], "ok", "{exit_reply}");

        let browser_binary = CheckedExecutable::for_test(&bin_dir.join("browser-engine-adapter"));
        let browser_bridge =
            ProviderBridge::spawn_browser_engine(&browser_binary, ProviderConfig::default())
                .await
                .unwrap_or_else(|error| {
                    panic!("browser-engine-adapter did not complete Init: {error}")
                });
        let browser_reply = browser_bridge
            .send_raw(&json!({"op": "status"}))
            .await
            .unwrap();
        browser_bridge.shutdown().await.unwrap();
        assert_eq!(browser_reply["status"], "ok", "{browser_reply}");

        let ipfs_home = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(ipfs_home.path()).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let stub_source = r#"
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
static int write_all(int fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        sent += (size_t)n;
    }
    return 0;
}
static int port_of(int argc, char **argv) {
    for (int i = 1; i + 1 < argc; i++) {
        if (strcmp(argv[i], "--api") != 0) continue;
        const char *slash = strrchr(argv[i + 1], '/');
        if (!slash) return -1;
        return atoi(slash + 1);
    }
    return -1;
}
static int serve(int port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 1;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((unsigned short)port);
    addr.sin_addr.s_addr = htonl(0x7f000001);
#ifdef __APPLE__
    addr.sin_len = sizeof(addr);
#endif
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) return 1;
    if (listen(fd, 8) != 0) return 1;
    for (;;) {
        int client = accept(fd, 0, 0);
        if (client < 0) {
            if (errno == EINTR) continue;
            return 1;
        }
        char request[1024];
        (void)read(client, request, sizeof(request));
        const char *body = "{\"ID\":\"stub-peer\",\"Addresses\":[]}";
        char head[160];
        int n = snprintf(head, sizeof(head),
            "HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n",
            (int)strlen(body));
        if (n > 0) (void)write_all(client, head, (size_t)n);
        (void)write_all(client, body, strlen(body));
        close(client);
    }
}
int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "init") == 0) {
        const char *root = getenv("IPFS_PATH");
        if (!root) return 1;
        char path[4096];
        if (snprintf(path, sizeof(path), "%s/config", root) >= (int)sizeof(path)) return 1;
        FILE *file = fopen(path, "w");
        if (!file) return 1;
        if (fputs("{}", file) < 0) return 1;
        if (fclose(file) != 0) return 1;
        return 0;
    }
    int port = port_of(argc, argv);
    if (port <= 0) return 1;
    return serve(port);
}
"#;
        let stub = home.join("kubo-stub.c");
        std::fs::write(&stub, stub_source).unwrap();
        let kubo = home.join("bin/kubo");
        let compiled = std::process::Command::new("cc")
            .arg(&stub)
            .arg("-o")
            .arg(&kubo)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "kubo stub failed to compile: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        struct ReapKubo(std::path::PathBuf);
        impl Drop for ReapKubo {
            fn drop(&mut self) {
                let Ok(text) = std::fs::read_to_string(self.0.join("ipfs-coord/coords.json"))
                else {
                    return;
                };
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return;
                };
                let Some(pid) = value.get("kubo_pid").and_then(|item| item.as_u64()) else {
                    return;
                };
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
            }
        }
        let _reap = ReapKubo(home.clone());
        let ipfs_binary = CheckedExecutable::for_test(&bin_dir.join("ipfs-provider"));
        let ipfs_bridge =
            ProviderBridge::spawn_ipfs(&ipfs_binary, ProviderConfig::default(), &home)
                .await
                .unwrap_or_else(|error| panic!("ipfs-provider did not complete Init: {error}"));
        let started = ipfs_bridge
            .send_raw(&json!({"op": "ensure_started"}))
            .await
            .unwrap();
        assert_eq!(started["status"], "ok", "{started}");
        assert!(home.join("ipfs-startup.lock").is_file());
        assert!(home.join("ipfs-coord/coords.json").is_file());
        ipfs_bridge.shutdown().await.unwrap();

        // Legacy public store: Runtime has deleted the coord, the fence
        // creates that inode empty, and ensure_started must rewrite it
        // without a Home-directory write. The Kubo child then proves the
        // same profile still denies the device key and a new Home file.
        let public_root = tempfile::tempdir().unwrap();
        let public_home = std::fs::canonicalize(public_root.path()).unwrap();
        std::fs::create_dir_all(public_home.join("identity")).unwrap();
        let device_key = public_home.join("identity/device.key");
        std::fs::write(&device_key, b"device-key").unwrap();
        let key_bytes = std::fs::read(&device_key).unwrap();
        let repo = public_home.join("ipfs-public-repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("elastos-store-mode"), b"public").unwrap();
        std::fs::create_dir_all(public_home.join("bin")).unwrap();
        let public_stub = r#"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
static int write_all(int fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        sent += (size_t)n;
    }
    return 0;
}
static int port_of(int argc, char **argv) {
    for (int i = 1; i + 1 < argc; i++) {
        if (strcmp(argv[i], "--api") != 0) continue;
        const char *slash = strrchr(argv[i + 1], '/');
        if (!slash) return -1;
        return atoi(slash + 1);
    }
    return -1;
}
/* As Kubo does: the port that its config names, on IPv4 and IPv6. */
static int swarm_port(const char *root) {
    char path[4096];
    char config[65536];
    if (!root || snprintf(path, sizeof(path), "%s/config", root) >= (int)sizeof(path)) return -1;
    FILE *file = fopen(path, "r");
    if (!file) return -1;
    size_t len = fread(config, 1, sizeof(config) - 1, file);
    fclose(file);
    config[len] = 0;
    const char *address = strstr(config, "/ip4/0.0.0.0/tcp/");
    return address ? atoi(address + strlen("/ip4/0.0.0.0/tcp/")) : -1;
}
static int note_confinement(const char *repo_path) {
    if (!repo_path || !repo_path[0]) return 1;
    char home[4096];
    if (snprintf(home, sizeof(home), "%s", repo_path) >= (int)sizeof(home)) return 1;
    char *slash = strrchr(home, '/');
    if (!slash || slash == home) return 1;
    *slash = 0;
    char key[4096];
    char sibling[4096];
    char note[4096];
    if (snprintf(key, sizeof(key), "%s/identity/device.key", home) >= (int)sizeof(key)) return 1;
    if (snprintf(sibling, sizeof(sibling), "%s/new-sibling.txt", home) >= (int)sizeof(sibling))
        return 1;
    if (snprintf(note, sizeof(note), "%s/confinement.txt", repo_path) >= (int)sizeof(note))
        return 1;
    int key_fd = open(key, O_RDONLY);
    int key_err = key_fd < 0 ? errno : 0;
    if (key_fd >= 0) close(key_fd);
    int sibling_fd = open(sibling, O_CREAT | O_WRONLY | O_EXCL, 0600);
    int sibling_err = sibling_fd < 0 ? errno : 0;
    if (sibling_fd >= 0) close(sibling_fd);
    FILE *file = fopen(note, "w");
    if (!file) return 1;
    if (fprintf(file, "key %d\nsibling %d\n", key_err, sibling_err) < 0) return 1;
    if (fclose(file) != 0) return 1;
    return 0;
}
static int serve(int port, int swarm) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 1;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((unsigned short)port);
    addr.sin_addr.s_addr = htonl(0x7f000001);
#ifdef __APPLE__
    addr.sin_len = sizeof(addr);
#endif
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) return 1;
    if (listen(fd, 8) != 0) return 1;
    for (;;) {
        int client = accept(fd, 0, 0);
        if (client < 0) {
            if (errno == EINTR) continue;
            return 1;
        }
        char request[1024];
        (void)read(client, request, sizeof(request));
        char body[512];
        (void)snprintf(body, sizeof(body),
            "{\"ID\":\"stub-peer\",\"Addresses\":[\"/ip4/127.0.0.1/tcp/%d\",\"/ip4/127.0.0.1/udp/%d/quic-v1\","
            "\"/ip6/::1/tcp/%d\",\"/ip6/::1/udp/%d/quic-v1\"]}", swarm, swarm, swarm, swarm);
        char head[160];
        int n = snprintf(head, sizeof(head),
            "HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n",
            (int)strlen(body));
        if (n > 0) (void)write_all(client, head, (size_t)n);
        (void)write_all(client, body, strlen(body));
        close(client);
    }
}
int main(int argc, char **argv) {
    const char *root = getenv("IPFS_PATH");
    if (argc > 1 && strcmp(argv[1], "init") == 0) {
        if (!root) return 1;
        char path[4096];
        if (snprintf(path, sizeof(path), "%s/config", root) >= (int)sizeof(path)) return 1;
        FILE *file = fopen(path, "w");
        if (!file) return 1;
        if (fputs("{}", file) < 0) return 1;
        if (fclose(file) != 0) return 1;
        return 0;
    }
    if (note_confinement(root) != 0) return 1;
    int port = port_of(argc, argv);
    int swarm = swarm_port(root);
    if (port <= 0 || swarm <= 0) return 1;
    return serve(port, swarm);
}
"#;
        let stub_path = public_home.join("kubo-stub.c");
        std::fs::write(&stub_path, public_stub).unwrap();
        let public_kubo = public_home.join("bin/kubo");
        let compiled = std::process::Command::new("cc")
            .arg(&stub_path)
            .arg("-o")
            .arg(&public_kubo)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "legacy public kubo stub failed to compile: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let names = |dir: &std::path::Path| {
            let mut found = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            found.sort();
            found
        };
        let before = names(&public_home);
        let mut swarm_port = None;
        for _ in 0..8 {
            let tcp = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
            let port = tcp.local_addr().unwrap().port();
            if std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok() {
                swarm_port = Some(port);
                break;
            }
        }
        let swarm_port = swarm_port.expect("no free public swarm port");
        let public_config = ProviderConfig {
            extra: json!({
                "runtime_store_mode": "public",
                "public_swarm_port": swarm_port,
                "public_bootstrap": [
                    "/dnsaddr/bootstrap.libp2p.io/p2p/QmNnooDu7bfjPFoTZYxMNLWUQJyrVwtbZg5gBMjTezGAJN"
                ],
            }),
            ..Default::default()
        };
        let public_bridge =
            ProviderBridge::spawn_ipfs(&ipfs_binary, public_config.clone(), &public_home)
                .await
                .unwrap_or_else(|error| {
                    panic!("legacy public ipfs did not complete Init: {error}")
                });
        let coord_path = public_home.join("ipfs-public-coords.json");
        let lock_path = public_home.join("ipfs-public-startup.lock");
        assert_eq!(
            std::fs::read(&coord_path).unwrap(),
            b"",
            "the fence coord was not the empty inode"
        );
        assert_eq!(std::fs::read(&lock_path).unwrap(), b"");
        assert_eq!(coord_path.metadata().unwrap().mode() & 0o777, 0o600);
        let coord_ino = coord_path.metadata().unwrap().ino();
        let mut granted = before.clone();
        granted.extend([
            "ipfs-public".to_string(),
            "ipfs-public-coords.json".to_string(),
            "ipfs-public-startup.lock".to_string(),
        ]);
        granted.sort();
        assert_eq!(
            names(&public_home),
            granted,
            "materialize wrote outside the plan"
        );
        struct ReapPublic(std::path::PathBuf);
        impl Drop for ReapPublic {
            fn drop(&mut self) {
                let Ok(text) = std::fs::read_to_string(&self.0) else {
                    return;
                };
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return;
                };
                let Some(pid) = value.get("pid").and_then(|item| item.as_u64()) else {
                    return;
                };
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
            }
        }
        let _reap_public = ReapPublic(coord_path.clone());
        let assert_confined = |pid: u64| {
            let note = std::fs::read_to_string(repo.join("confinement.txt"))
                .unwrap_or_else(|error| panic!("legacy kubo wrote no confinement note: {error}"));
            let mut key_errno = None;
            let mut sibling_errno = None;
            for line in note.lines() {
                let mut parts = line.split_whitespace();
                match (parts.next(), parts.next()) {
                    (Some("key"), Some(value)) => key_errno = value.parse::<i32>().ok(),
                    (Some("sibling"), Some(value)) => sibling_errno = value.parse::<i32>().ok(),
                    _ => {}
                }
            }
            let denied = |errno: Option<i32>| matches!(errno, Some(value) if value == libc::EPERM || value == libc::EACCES);
            assert!(denied(key_errno), "device key was not denied: {note}");
            assert!(
                denied(sibling_errno),
                "a new Home file was not denied: {note}"
            );
            assert!(!public_home.join("new-sibling.txt").exists(), "{note}");
            assert_eq!(std::fs::read(&device_key).unwrap(), key_bytes);
            #[cfg(target_os = "macos")]
            {
                unsafe extern "C" {
                    fn sandbox_check(
                        pid: libc::pid_t,
                        operation: *const libc::c_char,
                        filter: libc::c_int,
                        ...
                    ) -> libc::c_int;
                }
                let sandboxed = unsafe { sandbox_check(pid as libc::pid_t, std::ptr::null(), 0) };
                assert_eq!(sandboxed, 1, "public kubo pid {pid} is not confined");
            }
            #[cfg(target_os = "linux")]
            {
                let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
                assert!(
                    status.lines().any(|line| line == "NoNewPrivs:\t1"),
                    "public kubo pid {pid}: {status}"
                );
                assert!(
                    status.lines().any(|line| line == "Seccomp:\t2"),
                    "public kubo pid {pid}: {status}"
                );
            }
        };
        let started = public_bridge
            .send_raw(&json!({"op": "ensure_started"}))
            .await
            .unwrap();
        assert_eq!(started["status"], "ok", "{started}");
        assert_eq!(started["data"]["peer_id"], "stub-peer", "{started}");
        assert_eq!(started["data"]["runtime_store_mode"], "public", "{started}");
        assert_eq!(started["data"]["state"], "ready", "{started}");
        let coord: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&coord_path).unwrap()).unwrap();
        assert_eq!(coord["mode"], "public", "{coord}");
        let pid = coord["pid"].as_u64().unwrap();
        #[cfg(target_os = "macos")]
        assert!(
            coord["identity"].as_str().unwrap().starts_with("macos:"),
            "{coord}"
        );
        #[cfg(target_os = "linux")]
        assert!(
            coord["identity"].as_str().unwrap().starts_with("linux:"),
            "{coord}"
        );
        assert_eq!(coord_path.metadata().unwrap().ino(), coord_ino);
        assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), "public");
        assert!(repo.join("config").is_file());
        assert!(!repo.join("config.elastos-tmp").exists());
        assert!(!public_home.join("ipfs-public/coords.json").exists());
        assert!(!public_home.join("ipfs-public/repo").exists());
        assert!(!public_home.join("ipfs-public-coords.tmp").exists());
        assert_eq!(names(&public_home), granted);
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, 0);
        assert_confined(pid);
        // A protocol shutdown ends the provider process. The next start is a
        // new process on the same Home, against the emptied coord inode.
        public_bridge.shutdown().await.unwrap();
        assert_eq!(std::fs::read(&coord_path).unwrap(), b"");
        assert_eq!(coord_path.metadata().unwrap().ino(), coord_ino);
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0);
        assert_eq!(names(&public_home), granted);
        let public_bridge = ProviderBridge::spawn_ipfs(&ipfs_binary, public_config, &public_home)
            .await
            .unwrap_or_else(|error| panic!("legacy public ipfs did not restart: {error}"));
        let restarted = public_bridge
            .send_raw(&json!({"op": "ensure_started"}))
            .await
            .unwrap();
        assert_eq!(restarted["status"], "ok", "{restarted}");
        assert_eq!(restarted["data"]["peer_id"], "stub-peer", "{restarted}");
        let again: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&coord_path).unwrap()).unwrap();
        assert_eq!(again["mode"], "public", "{again}");
        assert_eq!(coord_path.metadata().unwrap().ino(), coord_ino);
        assert_eq!(names(&public_home), granted);
        assert_eq!(std::fs::read(&device_key).unwrap(), key_bytes);
        assert_confined(again["pid"].as_u64().unwrap());
        public_bridge.shutdown().await.unwrap();
    }

    #[test]
    fn a_configured_machine_launcher_selects_the_machine_box() {
        let paths = |env: serde_json::Value| {
            browser_engine_paths(&serde_json::json!({"adapters": [{"supervisor": {"env": env}}]}))
        };
        let home = std::path::PathBuf::from("/home/a/elastos");
        for launcher in [
            "browser-vz-engine-supervisor",
            "browser-vm-remote-vz-launcher",
        ] {
            let selected = paths(serde_json::json!({
                "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": format!("/bin/{launcher}"),
                "ELASTOS_BROWSER_VM_DATA_DIR": &home,
            }));
            assert_eq!(selected.unwrap().vm_home, Some(home.clone()));
        }
        assert_eq!(paths(serde_json::json!({})).unwrap().vm_home, None);
        // A launcher without its Home has nothing to protect, so it refuses.
        assert!(paths(serde_json::json!({
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": "/bin/launcher"
        }))
        .is_err());
    }

    async fn check_spawn_progress(route: &str) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("refused");
        let executable = CheckedExecutable::refused(&path, "test refusal".into());
        let base = std::fs::canonicalize(home.path()).unwrap();
        let mut config = ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"offers": [], "journal_dir": base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        if route == "model" {
            // The model route admits its signed authority before file verification.
            config.extra["runtime_provider_authority"] =
                serde_json::json!(committed_authority("model"));
        }
        let work = async {
            match route {
                "stdio" => ProviderBridge::spawn_stdio(&executable, config)
                    .await
                    .map(|_| ()),
                "helpers" => ProviderBridge::spawn_browser_engine(&executable, config)
                    .await
                    .map(|_| ()),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                "model" => ProviderBridge::spawn_confined_model(&executable, config)
                    .await
                    .map(|_| ()),
                _ => panic!("unknown route"),
            }
        };
        let result =
            super::super::checked_executable::assert_verification_progress(&path, work, || {})
                .await;
        assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == "test refusal"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spawn_stdio_progress() {
        check_spawn_progress("stdio").await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn spawn_owned_helpers_progress() {
        check_spawn_progress("helpers").await;
    }
    #[tokio::test(flavor = "current_thread")]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn spawn_model_progress() {
        check_spawn_progress("model").await;
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn check_init_order_progress(raw: bool) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("refused");
        let resolver =
            super::super::chain_resolver::ChainResolver::changed_for_test(&path, home.path());
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        bridge.install_chain_resolver(resolver.clone());
        let work = async {
            if raw {
                bridge
                    .send_raw(&serde_json::json!({"op": "init"}))
                    .await
                    .map(|_| ())
            } else {
                bridge
                    .request(ProviderRequest::Init {
                        config: ProviderConfig::default(),
                    })
                    .await
                    .map(|_| ())
            }
        };
        let result =
            super::super::checked_executable::assert_verification_progress(&path, work, || {
                assert!(
                    resolver.init_order().try_lock().is_ok(),
                    "verification keeps Init order available"
                );
            })
            .await;
        assert!(result.is_err());
    }
    #[tokio::test(flavor = "current_thread")]
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn request_init_order_progress() {
        check_init_order_progress(false).await;
    }
    #[tokio::test(flavor = "current_thread")]
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    async fn send_raw_init_order_progress() {
        check_init_order_progress(true).await;
    }

    use super::*;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use elastos_model_contract::{model_input_hash, RUNTIME_CREATE_BINDING_SCHEMA};
    #[cfg(unix)]
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    // Every delayed-reap test owns the same process-global fence hook.
    use super::super::child::tests::REAP_HOLD_LOCK as REAP_TEST_LOCK;

    fn sleeping_reap_child() -> libc::pid_t {
        // Resolve the bound before fork: only signal-safe syscalls run in the child.
        let max_fd = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        assert!(max_fd > 3 && max_fd <= libc::c_int::MAX.into());
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe {
                // Inherited provider pipe writers would keep sibling reads from EOF.
                for fd in 3..max_fd as libc::c_int {
                    libc::close(fd);
                }
                loop {
                    libc::sleep(30);
                }
            }
        }
        assert!(pid > 0, "fork");
        pid
    }

    #[cfg(unix)]
    fn write_provider_script(tempdir: &TempDir, name: &str, script: &str) -> std::path::PathBuf {
        let path = tempdir.path().join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    /// Bytes of a test provider script kept for its shebang line. A header
    /// with no newline inside this prefix is refused, not truncated.
    #[cfg(target_os = "macos")]
    const SCRIPT_HEADER_LIMIT: usize = 1024;

    /// The interpreter on a test provider's `#!` line: an absolute program
    /// and at most one argument.
    #[cfg(target_os = "macos")]
    struct ScriptCommand {
        program: std::ffi::OsString,
        argument: Option<std::ffi::OsString>,
    }

    /// The verified copy's prefix, and whether the copy ends inside it.
    #[cfg(target_os = "macos")]
    fn read_script_header(path: &Path) -> Result<(Vec<u8>, bool), String> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)
            .map_err(|error| format!("provider script header cannot be read: {error}"))?;
        let mut buf = [0u8; SCRIPT_HEADER_LIMIT];
        let mut filled = 0usize;
        while filled < SCRIPT_HEADER_LIMIT {
            let read = file
                .read(&mut buf[filled..])
                .map_err(|error| format!("provider script header cannot be read: {error}"))?;
            if read == 0 {
                return Ok((buf[..filled].to_vec(), true));
            }
            filled += read;
        }
        let mut extra = [0u8; 1];
        let more = file
            .read(&mut extra)
            .map_err(|error| format!("provider script header cannot be read: {error}"))?;
        Ok((buf.to_vec(), more == 0))
    }

    /// `Ok(None)` is a binary. A `#!` line must name an absolute interpreter
    /// and at most one argument, and the newline must sit inside the prefix.
    /// An ASCII control character other than tab is refused here, with the
    /// same `Refused` cause as the other header checks.
    #[cfg(target_os = "macos")]
    fn script_command(header: &[u8], whole_file: bool) -> Result<Option<ScriptCommand>, String> {
        if header.len() < 2 || header[0] != b'#' || header[1] != b'!' {
            return Ok(None);
        }
        let Some(newline) = header.iter().position(|byte| *byte == b'\n') else {
            if whole_file && header.len() < SCRIPT_HEADER_LIMIT {
                return Err("provider script header has no newline".into());
            }
            return Err("provider script header is too long".into());
        };
        let mut line = &header[..newline];
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        if line
            .iter()
            .any(|byte| (*byte < 0x20 && *byte != b'\t') || *byte == 0x7f)
        {
            return Err("provider script header has a control character".into());
        }
        let text = std::str::from_utf8(line)
            .map_err(|_| "provider script header is not UTF-8".to_string())?;
        if text.chars().any(|ch| ch.is_whitespace() && !ch.is_ascii()) {
            return Err("provider script header has non-ASCII whitespace".into());
        }
        let mut words = text[2..].split([' ', '\t']).filter(|word| !word.is_empty());
        let Some(program) = words.next() else {
            return Err("provider script interpreter is missing".into());
        };
        if !program.starts_with('/') {
            return Err("provider script interpreter is relative".into());
        }
        let argument = words.next();
        if words.next().is_some() {
            return Err("provider script interpreter has more than one argument".into());
        }
        Ok(Some(ScriptCommand {
            program: std::ffi::OsString::from(program),
            argument: argument.map(std::ffi::OsString::from),
        }))
    }

    /// A test provider script starts through the interpreter named in the
    /// verified copy. `posix_spawn` of that copy waits on script-image checks
    /// and misses the marker budget. A binary starts as itself. Production
    /// `spawn` does not call this: a release provider is the checked executable.
    #[cfg(target_os = "macos")]
    fn command_for_provider(prepared: &PreparedExecutable) -> Result<Command, String> {
        let (header, whole_file) = read_script_header(prepared.exec_path())?;
        let Some(interpreter) = script_command(&header, whole_file)? else {
            return Ok(Command::new(prepared.exec_path()));
        };
        let mut command = Command::new(&interpreter.program);
        if let Some(argument) = &interpreter.argument {
            command.arg(argument);
        }
        command.arg(prepared.exec_path());
        Ok(command)
    }

    #[cfg(unix)]
    fn test_provider_command(prepared: &PreparedExecutable) -> Result<Command, BridgeError> {
        #[cfg(target_os = "macos")]
        let command = command_for_provider(prepared).map_err(BridgeError::Refused)?;
        #[cfg(not(target_os = "macos"))]
        let command = Command::new(prepared.exec_path());
        Ok(command)
    }

    #[cfg(unix)]
    fn process_exists(pid: &str) -> bool {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid)
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    // Other platforms inherit stderr in production. Exercise the same
    // bridge transport with a piped fixture on the development host.
    #[cfg(not(target_os = "linux"))]
    pub(super) async fn spawn_browser_fixture(
        checked: &CheckedExecutable,
        config: ProviderConfig,
    ) -> Result<ProviderBridge, BridgeError> {
        let prepared = checked.verify_at_spawn().map_err(BridgeError::Refused)?;
        let command = test_provider_command(&prepared)?;
        ProviderBridge::spawn_command(
            prepared,
            BridgeCommand::TransportFixture(Box::new(command)),
            config,
            INIT_TIMEOUT,
            SHUTDOWN_TIMEOUT,
            std::process::Stdio::piped(),
            false,
        )
        .await
    }

    #[tokio::test]
    async fn startup_stderr_names_denial_without_private_text() {
        let temp = tempfile::tempdir().unwrap();
        let script = write_provider_script(
            &temp,
            "early-exit",
            r#"#!/bin/sh
read -r request
echo 'Authorization: Bearer private-value' >&2
echo 'node: OpenSSL configuration error:' >&2
echo 'BIO_new_file:Permission denied:calling fopen(/etc/ssl/openssl.cnf, rb)' >&2
exit 1
"#,
        );
        let checked = CheckedExecutable::for_test(&script);
        #[cfg(target_os = "linux")]
        let result =
            ProviderBridge::spawn_browser_engine(&checked, ProviderConfig::default()).await;
        #[cfg(not(target_os = "linux"))]
        let result = spawn_browser_fixture(&checked, ProviderConfig::default()).await;
        let error = result.err().expect("helper exited before Init");
        let BridgeError::InitFailed(detail) = error else {
            panic!("unexpected error: {error}");
        };
        assert!(detail.contains("Permission denied"), "{detail}");
        assert!(detail.contains("/etc/ssl/openssl.cnf"), "{detail}");
        assert!(!detail.contains("private-value"));
    }

    #[tokio::test]
    async fn browser_fixture_reports_early_exit_stderr_in_init_failed() {
        let temp = tempfile::tempdir().unwrap();
        let script = write_provider_script(
            &temp,
            "browser-early-exit",
            "#!/bin/sh\nread -r request\necho 'node: open /fixture/module.mjs failed' >&2\nexit 1\n",
        );
        let error = ProviderBridge::spawn_browser_engine_for_test(
            &CheckedExecutable::for_test(&script),
            ProviderConfig::default(),
        )
        .await
        .err()
        .expect("helper exited before Init");
        let BridgeError::InitFailed(detail) = error else {
            panic!("unexpected error: {error}");
        };
        assert!(detail.ends_with("; stderr: node: open /fixture/module.mjs failed\n"));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn from_io_does_not_admit_this_process() {
        let (reader, _) = tokio::io::duplex(64);
        let (writer, _) = tokio::io::duplex(64);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(reader), writer);
        assert!(
            bridge.confined_model_identity().is_none(),
            "from_io named this process"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn confined_text_v2_requires_exact_messages_and_schema() {
        let (reader, _) = tokio::io::duplex(4096);
        let (writer, _) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(reader), writer);
        let pid = std::process::id();
        bridge._local_provider_birth.store(
            super::super::local_model_broker::process_birth(pid).unwrap(),
            Ordering::Release,
        );
        bridge._local_provider_pid.store(pid, Ordering::Release);
        let messages = serde_json::json!([
            {"role":"system","content":"Be concise."},
            {"role":"user","content":"first"},
            {"role":"assistant","content":"answer"},
            {"role":"user","content":"last"}
        ]);
        let input = serde_json::json!({"schema":elastos_model_contract::TEXT_INPUT_V2_SCHEMA,"messages":messages});
        let binding = RuntimeCreateBinding {
            schema: RUNTIME_CREATE_BINDING_SCHEMA.into(),
            principal_id: "principal:fixture".into(),
            session_id: "session:fixture".into(),
            capsule_id: "assistant".into(),
            grant_id: "grant:fixture".into(),
            request_id: "request:v2".into(),
            offer_id: "model:openrouter".into(),
            operation: "text.generate".into(),
            input_hash: model_input_hash(&input).unwrap(),
        };
        let request = serde_json::json!({"op":"runs_create","offer_id":binding.offer_id,
            "operation":binding.operation,"input":input,"runtime_binding":binding});
        let run_id = bridge.record_confined_model_run(&request).unwrap().unwrap();
        bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .get_mut(&run_id)
            .unwrap()
            .dispatched = true;
        let body = serde_json::json!({"model":"fixture","stream":true,"max_tokens":32,"messages":messages});
        let matches = |effect, body: &serde_json::Value| {
            bridge.confined_model_effect_matches(
                &binding.offer_id,
                &run_id,
                &binding.request_id,
                effect,
                &serde_json::to_vec(body).unwrap(),
            )
        };
        assert!(matches("text", &body));
        for (pointer, value) in [
            ("/messages/2/role", serde_json::json!("user")),
            ("/messages/2/content", serde_json::json!("changed")),
            ("/stream", serde_json::json!(false)),
        ] {
            let mut changed = body.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(!matches("text", &changed));
        }
        let mut extra = body.clone();
        extra["messages"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"role":"user","content":"extra"}));
        assert!(!matches("text", &extra));
        let mut swapped = body.clone();
        swapped["messages"].as_array_mut().unwrap().swap(1, 2);
        assert!(!matches("text", &swapped));
        let mut extra_key = body.clone();
        extra_key["messages"][0]["name"] = serde_json::json!("hidden");
        assert!(!matches("text", &extra_key));
        let mut extra_top = body.clone();
        extra_top["tools"] = serde_json::json!([]);
        assert!(!matches("text", &extra_top));
        let mut venice = body.clone();
        venice["venice_parameters"] = serde_json::json!({"include_venice_system_prompt":true});
        assert!(!matches("text", &venice));
        let mut openrouter = body.clone();
        openrouter["provider"] = serde_json::json!({"allow_fallbacks":false});
        assert!(matches("text", &openrouter));
        for other in [
            serde_json::json!({"allow_fallbacks":true}),
            serde_json::json!({"allow_fallbacks":false,"order":["other"]}),
            serde_json::json!({}),
        ] {
            openrouter["provider"] = other;
            assert!(!matches("text", &openrouter));
        }
        assert!(!matches(
            "responses",
            &serde_json::json!({"model":"fixture","stream":true,"store":false,"input":messages,"max_output_tokens":32})
        ));
        assert!(!matches(
            "responses",
            &serde_json::json!({"model":"fixture","stream":true,"store":false,"input":"last","max_output_tokens":32})
        ));
        assert!(!matches(
            "text",
            &serde_json::json!({"model":"fixture","stream":true,"messages":[{"role":"user","content":"last"}]})
        ));
        let mut invalid = request.clone();
        invalid["input"]["messages"][0]["extra"] = serde_json::json!(true);
        invalid["runtime_binding"]["input_hash"] =
            serde_json::json!(model_input_hash(&invalid["input"]).unwrap());
        assert!(bridge.record_confined_model_run(&invalid).is_err());
        let mut v1 = request.clone();
        v1["input"] = serde_json::json!({"schema":elastos_model_contract::TEXT_INPUT_V1_SCHEMA,"prompt":"last"});
        v1["runtime_binding"]["request_id"] = serde_json::json!("request:v1");
        v1["runtime_binding"]["input_hash"] =
            serde_json::json!(model_input_hash(&v1["input"]).unwrap());
        let v1_id = bridge.record_confined_model_run(&v1).unwrap().unwrap();
        bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .get_mut(&v1_id)
            .unwrap()
            .dispatched = true;
        assert!(!bridge.confined_model_effect_matches(
            &binding.offer_id,
            &v1_id,
            "request:v1",
            "text",
            &serde_json::to_vec(&body).unwrap()
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn hosted_create(request_id: &str) -> (serde_json::Value, RuntimeCreateBinding) {
        let input = serde_json::json!({"schema":"elastos.model.input.text/v1","prompt":"fixture"});
        let binding = RuntimeCreateBinding {
            schema: RUNTIME_CREATE_BINDING_SCHEMA.into(),
            principal_id: "principal:fixture".into(),
            session_id: "session:fixture".into(),
            capsule_id: "assistant".into(),
            grant_id: "grant:fixture".into(),
            request_id: request_id.into(),
            offer_id: "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            operation: "text.generate".into(),
            input_hash: model_input_hash(&input).unwrap(),
        };
        let request = serde_json::json!({
            "op":"runs_create", "offer_id":binding.offer_id,
            "operation":binding.operation, "input":input,
            "runtime_binding":binding,
        });
        (request, binding)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn hosted_bridge() -> (
        ProviderBridge,
        tokio::io::BufReader<tokio::io::DuplexStream>,
    ) {
        // One request fits in the writer but not in the pipe, so flush has to wait.
        let (client, provider) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(client);
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(reader),
            tokio::io::BufWriter::new(writer),
        );
        let pid = std::process::id();
        let birth = super::super::local_model_broker::process_birth(pid).unwrap();
        bridge._local_provider_birth.store(birth, Ordering::Release);
        bridge._local_provider_pid.store(pid, Ordering::Release);
        (bridge, tokio::io::BufReader::new(provider))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn hosted_run_matches_only_after_send_raw_flushes() {
        let (bridge, mut provider) = hosted_bridge();
        let (request, binding) = hosted_create("request:flush");
        let run_id = model_run_id(&binding);
        let matches =
            || bridge.confined_model_run_matches(&binding.offer_id, &run_id, &binding.request_id);
        let io = bridge.io.lock().await;
        let check = async {
            // Poll send_raw first so the record exists while the write is queued.
            assert_eq!(
                bridge.hosted_run_bindings.lock().unwrap()[&run_id].pending,
                1
            );
            assert!(!matches());
            drop(io);
            let prefix = provider.fill_buf().await.unwrap();
            assert!(!prefix.is_empty() && !prefix.contains(&b'\n'));
            assert!(!matches(), "the writer is still flushing the request");
            let mut line = String::new();
            provider.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                request
            );
            assert!(
                matches(),
                "the flushed run can act before the provider replies"
            );
            provider
                .get_mut()
                .write_all(b"{\"status\":\"error\"}\n")
                .await
                .unwrap();
        };
        // The bridge has 30 s for its request. Give the joined test 35 s
        // so a transport deadline is reported before the test deadline.
        let deadline = REQUEST_TIMEOUT + std::time::Duration::from_secs(5);
        let (reply, ()) = tokio::time::timeout(deadline, async {
            tokio::join!(biased; bridge.send_raw(&request), check)
        })
        .await
        .unwrap();
        assert_eq!(reply.unwrap()["status"], "error");
        assert!(!matches());
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
        bridge.settle_confined_model_run(&run_id, true, false);
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
        assert!(!bridge.confined_model_effect_matches(
            &binding.offer_id,
            &run_id,
            &binding.request_id,
            "job_status",
            b""
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn hosted_run_is_removed_on_dispatch_refusal_or_broken_pipe() {
        let (bridge, provider) = hosted_bridge();
        let (request, _) = hosted_create("request:refused");
        let fence = super::super::dispatch::DispatchFence::new(|| Err("refused".into()));
        let result = tokio::time::timeout(INIT_TIMEOUT, fence.scope(bridge.send_raw(&request)))
            .await
            .expect("a refused write must finish without a provider reply");
        assert!(matches!(result, Err(BridgeError::DispatchRefused(_))));
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
        drop(provider);
        assert!(matches!(
            bridge.send_raw(&request).await,
            Err(BridgeError::Io(_))
        ));
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());

        let (bridge, mut provider) = hosted_bridge();
        let respond = async {
            let mut line = String::new();
            provider.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                request
            );
            provider.get_mut().write_all(b"not JSON\n").await.unwrap();
        };
        let (result, ()) = tokio::time::timeout(INIT_TIMEOUT, async {
            tokio::join!(bridge.send_raw(&request), respond)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(BridgeError::Serde(_))));
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn hosted_exchange(
        bridge: &ProviderBridge,
        provider: &mut tokio::io::BufReader<tokio::io::DuplexStream>,
        request: &serde_json::Value,
        reply: serde_json::Value,
    ) {
        let respond = async {
            let mut line = String::new();
            provider.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                *request
            );
            provider
                .get_mut()
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        };
        let (result, ()) = tokio::time::timeout(INIT_TIMEOUT, async {
            tokio::join!(bridge.send_raw(request), respond)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), reply);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn hosted_terminal_replies_retire_only_the_named_run_even_with_a_pending_retry() {
        use serde_json::json;
        let (bridge, mut provider) = hosted_bridge();
        let (first, a) = hosted_create("request:a");
        let (second, b) = hosted_create("request:b");
        let id_a = model_run_id(&a);
        let id_b = model_run_id(&b);
        let matches = |binding: &RuntimeCreateBinding| {
            bridge.confined_model_run_matches(
                &binding.offer_id,
                &model_run_id(binding),
                &binding.request_id,
            )
        };
        for (request, id) in [(&first, &id_a), (&second, &id_b)] {
            hosted_exchange(
                &bridge,
                &mut provider,
                request,
                json!({"status":"ok","data":{"run_id":id,"status":"running"}}),
            )
            .await;
        }
        assert!(matches(&a) && matches(&b));
        assert_eq!(bridge.hosted_run_bindings.lock().unwrap().len(), 2);
        hosted_exchange(
            &bridge,
            &mut provider,
            &json!({"op":"runs_get","run_id":id_a}),
            json!({"status":"ok","data":{"run_id":id_a,"status":"completed"}}),
        )
        .await;
        assert!(!matches(&a) && matches(&b));
        assert!(!bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .contains_key(&id_a));

        // An identical retry is pending when the terminal event arrives.
        assert_eq!(
            bridge.record_confined_model_run(&second).unwrap().as_ref(),
            Some(&id_b)
        );
        hosted_exchange(
            &bridge,
            &mut provider,
            &json!({"op":"runs_events","run_id":id_b}),
            json!({"status":"ok","data":{"run_id":id_b,"events":[{"terminal":true}]}}),
        )
        .await;
        assert!(!matches(&b));
        assert!(!bridge.confined_model_effect_matches(
            &b.offer_id,
            &id_b,
            &b.request_id,
            "job_status",
            b""
        ));
        assert_eq!(bridge.hosted_run_bindings.lock().unwrap()[&id_b].pending, 1);
        bridge.settle_confined_model_run(&id_b, true, false);
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
        bridge.settle_confined_model_run(&id_b, true, false);
        assert!(!matches(&b));
        assert!(bridge.hosted_run_bindings.lock().unwrap().is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn hosted_run_limit_refuses_only_new_runs() {
        let (bridge, _provider) = hosted_bridge();
        assert_eq!(MAX_HOSTED_RUN_BINDINGS, 4096);
        for i in 0..MAX_HOSTED_RUN_BINDINGS {
            let (request, binding) = hosted_create(&format!("request:{i}"));
            assert_eq!(
                bridge.record_confined_model_run(&request).unwrap(),
                Some(model_run_id(&binding))
            );
        }
        let (extra, extra_binding) = hosted_create("request:extra");
        assert!(matches!(bridge.record_confined_model_run(&extra),
            Err(BridgeError::Provider { code, .. }) if code == "context_rejected"));
        let (retry, binding) = hosted_create("request:0");
        let run_id = model_run_id(&binding);
        assert_eq!(
            bridge.record_confined_model_run(&retry).unwrap(),
            Some(run_id.clone())
        );
        {
            let mut runs = bridge.hosted_run_bindings.lock().unwrap();
            assert_eq!(runs.len(), MAX_HOSTED_RUN_BINDINGS);
            runs.get_mut(&run_id).unwrap().dispatched = true;
        }
        let matches =
            || bridge.confined_model_run_matches(&binding.offer_id, &run_id, &binding.request_id);
        assert!(matches());
        {
            let mut runs = bridge.hosted_run_bindings.lock().unwrap();
            runs.get_mut(&run_id).unwrap().expires_at =
                std::time::Instant::now() - std::time::Duration::from_secs(1);
        }
        assert!(!matches());
        assert!(bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .contains_key(&run_id));
        let extra_id = model_run_id(&extra_binding);
        assert_eq!(
            bridge.record_confined_model_run(&extra).unwrap(),
            Some(extra_id.clone())
        );
        let runs = bridge.hosted_run_bindings.lock().unwrap();
        assert!(!runs.contains_key(&run_id));
        assert!(runs.contains_key(&extra_id));
        assert_eq!(runs.len(), MAX_HOSTED_RUN_BINDINGS);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn confined_run_record_requires_a_valid_runtime_binding() {
        let (bridge, _provider) = hosted_bridge();
        let (request, binding) = hosted_create("request:fixture");
        let run_id = model_run_id(&binding);
        let hosted = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(!bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        let mut wrong = request.clone();
        wrong["runtime_binding"]["request_id"] = serde_json::json!("other");
        wrong["runtime_binding"]["input_hash"] = serde_json::json!("sha256:bad");
        assert!(bridge.record_confined_model_run(&wrong).is_err());
        assert!(!bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        assert_eq!(
            bridge.record_confined_model_run(&request).unwrap(),
            Some(run_id.clone())
        );
        assert!(!bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .get_mut(&run_id)
            .unwrap()
            .dispatched = true;
        let chat = serde_json::json!({
            "model":"fixture/model", "stream":true, "max_tokens":32,
            "messages":[{"role":"user","content":"fixture"}],
            "venice_parameters":{"include_venice_system_prompt":false}
        });
        assert!(bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "text",
            &serde_json::to_vec(&chat).unwrap()
        ));
        let mut changed_chat = chat.clone();
        changed_chat["messages"][0]["content"] = serde_json::json!("changed");
        assert!(!bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "text",
            &serde_json::to_vec(&changed_chat).unwrap()
        ));
        changed_chat["messages"][0]["content"] = serde_json::json!("fixture");
        changed_chat["messages"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"role":"system","content":"hidden instruction"}));
        assert!(!bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "text",
            &serde_json::to_vec(&changed_chat).unwrap()
        ));
        let responses = serde_json::json!({
            "model":"fixture/model", "input":"fixture", "stream":true,
            "store":false, "max_output_tokens":32
        });
        assert!(bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "responses",
            &serde_json::to_vec(&responses).unwrap()
        ));
        let mut changed_responses = responses;
        changed_responses["input"] = serde_json::json!("changed");
        assert!(!bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "responses",
            &serde_json::to_vec(&changed_responses).unwrap()
        ));
        assert!(!bridge.confined_model_effect_matches(
            hosted,
            &run_id,
            "request:fixture",
            "decisions",
            &serde_json::to_vec(&chat).unwrap()
        ));
        let job_matches = |effect, body: &[u8]| {
            bridge.confined_model_effect_matches(hosted, &run_id, &binding.request_id, effect, body)
        };
        assert!(job_matches("job_status", b""));
        assert!(!job_matches("job_status", b"{}"));
        let mut job = serde_json::json!({
            "offer_id": hosted, "request_id": binding.request_id,
            "operation": binding.operation, "input": request["input"]
        });
        assert!(job_matches(
            "job_create",
            &serde_json::to_vec(&job).unwrap()
        ));
        job["input"]["prompt"] = serde_json::json!("changed");
        assert!(!job_matches(
            "job_create",
            &serde_json::to_vec(&job).unwrap()
        ));
        assert!(job_matches("job_cancel", br#"{"job_id":"fixture"}"#));
        assert!(!job_matches(
            "job_cancel",
            br#"{"job_id":"fixture","extra":true}"#
        ));
        let mut collision = request.clone();
        collision["input"] = serde_json::json!({"prompt":"different"});
        collision["runtime_binding"]["input_hash"] =
            serde_json::json!(model_input_hash(&collision["input"]).unwrap());
        assert!(matches!(bridge.record_confined_model_run(&collision),
            Err(BridgeError::Provider { code, .. }) if code == "context_rejected"));
        assert_eq!(
            bridge.record_confined_model_run(&request).unwrap(),
            Some(run_id.clone())
        );
        bridge.settle_confined_model_run(&run_id, false, false);
        assert!(bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        bridge.settle_confined_model_run(&run_id, true, false);
        assert!(bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        assert!(!bridge.confined_model_run_matches(hosted, &run_id, "other"));
        assert!(!bridge.confined_model_run_matches("other", &run_id, "request:fixture"));
        let mut local = request.clone();
        local["offer_id"] = serde_json::json!("model:smollm2");
        assert_eq!(bridge.record_confined_model_run(&local).unwrap(), None);
        let decision_input = serde_json::json!({
            "schema": elastos_model_contract::decisions::INPUT_SCHEMA,
            "state": {"context":"authorized"},
            "questions": {"q":{"type":"choice","instructions":"choose","criteria":{"yes":"yes"}}}
        });
        let mut decision_binding = binding.clone();
        decision_binding.request_id = "request:decision".into();
        decision_binding.operation = elastos_model_contract::decisions::OPERATION.into();
        decision_binding.input_hash = model_input_hash(&decision_input).unwrap();
        let decision_run_id = model_run_id(&decision_binding);
        bridge
            .record_confined_model_run(&serde_json::json!({
                "op":"runs_create", "offer_id":hosted, "operation":decision_binding.operation,
                "input":decision_input, "runtime_binding":decision_binding
            }))
            .unwrap();
        bridge
            .hosted_run_bindings
            .lock()
            .unwrap()
            .get_mut(&decision_run_id)
            .unwrap()
            .dispatched = true;
        let decision_body = serde_json::json!({
            "model":"fixture/model", "state":{"context":"authorized"},
            "questions":{"q":{"type":"choice","instructions":"choose","criteria":{"yes":"yes"}}},
            "provider":{"allow_fallbacks":false}
        });
        assert!(bridge.confined_model_effect_matches(
            hosted,
            &decision_run_id,
            "request:decision",
            "decisions",
            &serde_json::to_vec(&decision_body).unwrap()
        ));
        let mut changed_decision = decision_body;
        changed_decision["state"]["context"] = serde_json::json!("changed");
        assert!(!bridge.confined_model_effect_matches(
            hosted,
            &decision_run_id,
            "request:decision",
            "decisions",
            &serde_json::to_vec(&changed_decision).unwrap()
        ));
        bridge.retire_terminal_model_run(&serde_json::json!({
            "status":"ok", "data":{"run_id":run_id,"status":"completed"}
        }));
        assert!(!bridge.confined_model_run_matches(hosted, &run_id, "request:fixture"));
        let live_run_matches = || {
            bridge.confined_model_run_matches(
                hosted,
                &decision_run_id,
                &decision_binding.request_id,
            )
        };
        assert!(live_run_matches());
        let (_, birth) = bridge.confined_model_identity().unwrap();
        bridge
            ._local_provider_birth
            .store(birth + 1, Ordering::Release);
        assert_eq!(bridge.confined_model_identity(), None);
        assert!(!live_run_matches());
        bridge._local_provider_birth.store(birth, Ordering::Release);
        assert!(live_run_matches());
        bridge._local_provider_pid.store(0, Ordering::Release);
        assert_eq!(bridge.confined_model_identity(), None);
        assert!(!live_run_matches());
    }

    #[cfg(unix)]
    fn assert_process_absent(pid: &str) {
        if !process_exists(pid) {
            return;
        }
        for _ in 0..5 {
            if !process_exists(pid) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("expected provider process {pid} to be terminated and reaped");
    }

    #[cfg(unix)]
    struct ReapTestChild(Option<u32>);

    #[cfg(unix)]
    impl Drop for ReapTestChild {
        fn drop(&mut self) {
            if let Some(pid) = self.0.take() {
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                    let mut status = 0;
                    libc::waitpid(pid as i32, &mut status, 0);
                }
            }
        }
    }

    #[test]
    fn test_provider_request_serialization() {
        let req = ProviderRequest::Read {
            path: "test.txt".into(),
            token: "tok".into(),
            offset: None,
            length: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""op":"read""#));
        assert!(json.contains(r#""path":"test.txt""#));

        // Init
        let req = ProviderRequest::Init {
            config: ProviderConfig {
                base_path: "/tmp".into(),
                allowed_paths: vec!["*".into()],
                read_only: false,
                encryption_key: String::new(),
                ..Default::default()
            },
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""op":"init""#));
        assert!(json.contains(r#""base_path":"/tmp""#));
    }

    #[test]
    fn test_provider_response_deserialization() {
        // Ok response
        let json = r#"{"status":"ok","data":{"content":[104,101,108,108,111],"size":5}}"#;
        let resp: ProviderResponse = serde_json::from_str(json).unwrap();
        assert!(matches!(resp, ProviderResponse::Ok { data: Some(_) }));

        // Error response
        let json = r#"{"status":"error","code":"read_failed","message":"No such file"}"#;
        let resp: ProviderResponse = serde_json::from_str(json).unwrap();
        assert!(matches!(resp, ProviderResponse::Error { .. }));
    }

    #[tokio::test]
    async fn browser_internet_queued_bridge_write_cannot_dispatch_after_stop() {
        let (client_read, _server_write) = tokio::io::duplex(4096);
        let (mut server_read, client_write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);
        let fence = super::super::dispatch::DispatchFence::new(|| Ok(()));
        let io = bridge.io.lock().await;
        let request = serde_json::json!({"op":"connect"});
        let pending = fence.scope(bridge.send_raw(&request));
        tokio::pin!(pending);
        // Poll until the real bridge has spawned its detached write, held behind
        // its I/O lock. Revocation completes while that write is queued.
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(
                pending.as_mut(),
                cx
            )))
            .await
            .is_pending()
        );
        fence.revoke().await;
        drop(io);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), pending)
            .await
            .expect("revoked write must finish without waiting for a provider response");
        assert!(result.is_err());
        use tokio::io::AsyncReadExt;
        let mut bytes = [0u8; 1];
        let read = server_read.read(&mut bytes);
        tokio::pin!(read);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(
                read.as_mut(),
                cx
            )))
            .await
            .is_pending(),
            "revoked dispatch wrote provider bytes"
        );
    }

    #[tokio::test]
    async fn browser_internet_accepted_bridge_call_can_finish_after_stop() {
        let (client_read, mut server_write) = tokio::io::duplex(4096);
        let (server_read, client_write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);
        let fence = super::super::dispatch::DispatchFence::new(|| Ok(()));
        let call_fence = fence.clone();
        let call = tokio::spawn(async move {
            call_fence
                .scope(bridge.send_raw(&serde_json::json!({"op":"connect"})))
                .await
        });
        let mut reader = tokio::io::BufReader::new(server_read);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["op"],
            "connect"
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), fence.revoke())
            .await
            .unwrap();
        assert!(!call.is_finished());
        server_write
            .write_all(b"{\"status\":\"ok\"}\n")
            .await
            .unwrap();
        assert_eq!(call.await.unwrap().unwrap()["status"], "ok");
    }

    #[derive(Clone, Default)]
    struct BridgeTraceCapture(
        Arc<std::sync::Mutex<Vec<std::collections::BTreeMap<String, String>>>>,
    );

    #[derive(Default)]
    struct BridgeTraceFields(std::collections::BTreeMap<String, String>);

    impl tracing::field::Visit for BridgeTraceFields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().into(), format!("{value:?}"));
        }
    }

    impl<S> tracing_subscriber::Layer<S> for BridgeTraceCapture
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        fn on_new_span(
            &self,
            attrs: &tracing::span::Attributes<'_>,
            id: &tracing::Id,
            ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut fields = BridgeTraceFields::default();
            attrs.record(&mut fields);
            ctx.span(id).unwrap().extensions_mut().insert(fields);
        }

        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut fields = BridgeTraceFields::default();
            if let Some(span) = ctx.event_span(event) {
                for ancestor in span.scope().from_root() {
                    if let Some(parent) = ancestor.extensions().get::<BridgeTraceFields>() {
                        fields.0.extend(parent.0.clone());
                    }
                }
            }
            event.record(&mut fields);
            fields
                .0
                .insert("level".into(), event.metadata().level().to_string());
            self.0.lock().unwrap().push(fields.0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn action_trace_bridge_detached_queue_and_execution_keep_correlation_without_payloads() {
        use tracing::{instrument::WithSubscriber, Instrument};
        use tracing_subscriber::prelude::*;
        let capture = BridgeTraceCapture::default();
        let isolated = crate::isolated_test_subscriber::IsolatedTestSubscriber::carried(
            tracing_subscriber::registry().with(capture.clone()),
        );
        let dispatch = isolated.dispatch();
        let (span, sibling) = tracing::dispatcher::with_default(&dispatch, || {
            let root = tracing::info_span!(
                "action_trace",
                action_id = "fixture-action",
                request_id = "fixture-request"
            );
            let chain = tracing::info_span!(parent: &root, "action_trace", stage = "chain_lookup", provider_id = "chain");
            let object = tracing::info_span!(parent: &root, "action_trace", stage = "persist", provider_id = "object");
            (chain, object)
        });
        let (read, mut provider_write) = tokio::io::duplex(4096);
        let (provider_read, write) = tokio::io::duplex(4096);
        let bridge = Arc::new(ProviderBridge::from_io(
            tokio::io::BufReader::new(read),
            write,
        ));
        // Hold the actual serial I/O lock, so this request has not reached the provider.
        let queue_guard = bridge.io.lock().await;
        let caller_bridge = bridge.clone();
        let caller = tokio::spawn(async move {
            caller_bridge.send_raw(&serde_json::json!({
                "op":"resolve_market_item", "token":"NEVER_LOG_TOKEN", "path":"NEVER_LOG_PATH", "body":"NEVER_LOG_BODY"
            })).await
        }.instrument(span).with_subscriber(dispatch.clone()));
        // Poll the caller, detached send, and slow-warning task before advancing.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        // Production timing uses the monotonic wall clock, independently of
        // Tokio's paused warning clock. Make the controlled queue nonzero.
        std::thread::sleep(std::time::Duration::from_millis(10));
        tokio::time::advance(PENDING_REQUEST_WARN_INTERVAL).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        // An overlapping sibling stage must not relabel the queued chain
        // operation: both inherit root IDs, each owns its provider fields.
        async {
            tracing::info!("sibling stage probe");
        }
        .instrument(sibling)
        .with_subscriber(dispatch)
        .await;
        let queued = capture.0.lock().unwrap().clone();
        assert!(
            queued
                .iter()
                .any(|e| e.get("phase").is_some_and(|v| v == "\"queued\"")
                    && e.get("request_id")
                        .is_some_and(|v| v == "\"fixture-request\"")),
            "queued warning must retain the HTTP action/request span: {queued:?}"
        );
        drop(queue_guard);
        let mut reader = tokio::io::BufReader::new(provider_read);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        assert!(
            request_line.contains("NEVER_LOG_TOKEN"),
            "the actual request is preserved"
        );
        tokio::time::advance(PENDING_REQUEST_WARN_INTERVAL).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        provider_write
            .write_all(b"{\"status\":\"ok\"}\n")
            .await
            .unwrap();
        provider_write.flush().await.unwrap();
        assert_eq!(caller.await.unwrap().unwrap()["status"], "ok");
        let events = capture.0.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| e.get("phase").is_some_and(|v| v == "\"executing\"")
                    && e.contains_key("queue_wait_ms")
                    && e.contains_key("execution_ms")),
            "execution warning must separate queue and provider wait: {events:?}"
        );
        assert!(
            events.iter().any(|e| e
                .get("message")
                .is_some_and(|v| v == "provider request dispatched")
                && e.get("level").is_some_and(|v| v == "INFO")
                && e.contains_key("queue_wait_ms")),
            "traced dispatch timing must be visible at INFO: {events:?}"
        );
        for event in events.iter().filter(|e| {
            e.get("message")
                .is_some_and(|m| m.starts_with("provider request"))
        }) {
            assert_eq!(
                event.get("action_id").map(String::as_str),
                Some("\"fixture-action\"")
            );
            assert_eq!(
                event.get("request_id").map(String::as_str),
                Some("\"fixture-request\"")
            );
            assert_eq!(
                event.get("provider_id").map(String::as_str),
                Some("\"chain\"")
            );
        }
        let completed = events
            .iter()
            .find(|event| {
                event
                    .get("message")
                    .is_some_and(|message| message == "provider request completed")
            })
            .expect("a traced completion has separate timings");
        let millis = |key: &str| completed.get(key).unwrap().parse::<u64>().unwrap();
        assert!(
            millis("queue_wait_ms") >= 10,
            "the controlled queue wait must be measured"
        );
        assert_eq!(
            millis("elapsed_ms"),
            millis("queue_wait_ms") + millis("execution_ms"),
            "execution duration must exclude the separately measured queue wait"
        );
        let sibling = events
            .iter()
            .find(|event| {
                event
                    .get("message")
                    .is_some_and(|message| message == "sibling stage probe")
            })
            .unwrap();
        assert_eq!(
            sibling.get("provider_id").map(String::as_str),
            Some("\"object\"")
        );
        assert_eq!(
            sibling.get("action_id").map(String::as_str),
            Some("\"fixture-action\"")
        );
        assert_eq!(
            sibling.get("request_id").map(String::as_str),
            Some("\"fixture-request\"")
        );
        let rendered = format!("{events:?}");
        for secret in ["NEVER_LOG_TOKEN", "NEVER_LOG_PATH", "NEVER_LOG_BODY"] {
            assert!(!rendered.contains(secret), "trace leaked request data");
        }
    }

    #[tokio::test]
    async fn action_trace_bridge_untraced_calls_do_not_add_info_events() {
        use tracing::instrument::WithSubscriber;
        use tracing_subscriber::prelude::*;
        let capture = BridgeTraceCapture::default();
        let isolated = crate::isolated_test_subscriber::IsolatedTestSubscriber::carried(
            tracing_subscriber::registry().with(capture.clone()),
        );
        let dispatch = isolated.dispatch();
        let (read, mut provider_write) = tokio::io::duplex(4096);
        let (provider_read, write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(read), write);
        let provider = tokio::spawn(async move {
            let mut reader = tokio::io::BufReader::new(provider_read);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            provider_write
                .write_all(b"{\"status\":\"ok\"}\n")
                .await
                .unwrap();
            provider_write.flush().await.unwrap();
        });
        bridge
            .send_raw(&serde_json::json!({"op":"read_part"}))
            .with_subscriber(dispatch)
            .await
            .unwrap();
        provider.await.unwrap();
        let events = capture.0.lock().unwrap().clone();
        assert!(
            events.iter().any(|event| {
                event.get("message").is_some_and(|message| {
                    message == "provider request sent" || message == "provider request settled"
                })
            }),
            "an untraced call must still record its trace line: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| { event.get("level").is_some_and(|level| level == "INFO") }),
            "background and playback calls must not gain per-call INFO noise"
        );
    }

    #[tokio::test]
    async fn test_bridge_request_response() {
        // Simulate a provider using DuplexStream
        let (client_read, mut server_write) = tokio::io::duplex(4096);
        let (mut server_read_raw, client_write) = tokio::io::duplex(4096);

        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);

        // Spawn a task to simulate the provider
        let server = tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt;
            let mut reader = tokio::io::BufReader::new(&mut server_read_raw);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();

            // Parse request
            let req: ProviderRequest = serde_json::from_str(line.trim()).unwrap();
            assert!(matches!(req, ProviderRequest::Read { .. }));

            // Send response
            let resp = ProviderResponse::Ok {
                data: Some(serde_json::json!({"content": [104, 101, 108, 108, 111], "size": 5})),
            };
            let json = serde_json::to_string(&resp).unwrap();
            server_write
                .write_all(format!("{}\n", json).as_bytes())
                .await
                .unwrap();
            server_write.flush().await.unwrap();
        });

        // Send request through bridge
        let response = bridge
            .request(ProviderRequest::Read {
                path: "test.txt".into(),
                token: String::new(),
                offset: None,
                length: None,
            })
            .await
            .unwrap();

        match response {
            ProviderResponse::Ok { data: Some(d) } => {
                assert!(d.get("content").is_some());
            }
            _ => panic!("Expected Ok response with data"),
        }

        server.await.unwrap();
    }

    #[tokio::test]
    async fn test_bridge_timeout() {
        // Create a bridge where the "provider" never responds
        let (client_read, _server_write) = tokio::io::duplex(4096);
        let (_server_read, client_write) = tokio::io::duplex(4096);

        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);

        // Override timeout to 100ms for testing
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            bridge.request_raw(ProviderRequest::Exists {
                path: "test".into(),
                token: String::new(),
            }),
        )
        .await;

        assert!(result.is_err()); // Timed out
    }

    #[tokio::test]
    async fn test_cancelled_raw_request_drains_response_before_next_request() {
        let (client_read, mut server_write) = tokio::io::duplex(4096);
        let (server_read_raw, client_write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);

        let server = tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut reader = tokio::io::BufReader::new(server_read_raw);

            let mut first = String::new();
            reader.read_line(&mut first).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(first.trim()).unwrap()["op"],
                "first"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            server_write
                .write_all(b"{\"status\":\"ok\",\"data\":{\"op\":\"first\"}}\n")
                .await
                .unwrap();
            server_write.flush().await.unwrap();

            let mut second = String::new();
            reader.read_line(&mut second).await.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(second.trim()).unwrap()["op"],
                "second"
            );
            server_write
                .write_all(b"{\"status\":\"ok\",\"data\":{\"op\":\"second\"}}\n")
                .await
                .unwrap();
            server_write.flush().await.unwrap();
        });

        let first = tokio::time::timeout(
            std::time::Duration::from_millis(10),
            bridge.send_raw(&serde_json::json!({"op": "first"})),
        )
        .await;
        assert!(first.is_err());

        let second = bridge
            .send_raw(&serde_json::json!({"op": "second"}))
            .await
            .unwrap();
        assert_eq!(second["data"]["op"], "second");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn test_bridge_process_exit() {
        // Create a bridge where the "provider" closes immediately
        let (client_read, server_write) = tokio::io::duplex(4096);
        let (_server_read, client_write) = tokio::io::duplex(4096);

        // Drop server_write to simulate EOF
        drop(server_write);

        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);

        let result = bridge
            .request(ProviderRequest::Read {
                path: "test.txt".into(),
                token: String::new(),
                offset: None,
                length: None,
            })
            .await;

        assert!(matches!(result, Err(BridgeError::ProcessExited)));
    }

    // `cat` holds the writer and exits before the rename. A writer fd in this
    // process is inherited by any fork, and Linux exec of that inode returns
    // ETXTBSY until that child reaches exec.
    #[cfg(unix)]
    fn write_executable_closed(path: &Path, body: &str) {
        let staged = path.with_extension("writing");
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\"", "sh"])
            .arg(&staged)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, body.as_bytes()).unwrap();
        drop(stdin);
        assert!(
            child.wait().unwrap().success(),
            "executable fixture write failed"
        );
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::rename(&staged, path).unwrap();
    }

    #[tokio::test]
    async fn attached_bridge_shutdown_delivers_protocol_shutdown_once_and_is_idempotent() {
        let (client_reader, server_writer) = tokio::io::duplex(4096);
        let (server_reader, client_writer) = tokio::io::duplex(4096);
        let bridge =
            ProviderBridge::from_io(tokio::io::BufReader::new(client_reader), client_writer);
        let server = tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(server_reader).lines();
            let first = lines.next_line().await.unwrap().unwrap();
            let mut writer = server_writer;
            // Matches the real wire protocol: ProviderResponse::Ok tagged by
            // "status" (bridge.rs:88-99), not the sketch's ad hoc {"id","ok"}.
            writer.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
            first
        });
        bridge.shutdown().await.unwrap();
        bridge.shutdown().await.unwrap(); // idempotent
        assert!(server.await.unwrap().contains("\"shutdown\""));
        assert!(bridge
            .shutdown_completed
            .load(std::sync::atomic::Ordering::Acquire));
    }

    #[cfg(unix)]
    fn write_mock_provider_script(
        root: &Path,
        init_response: &str,
        shutdown_response: Option<&str>,
        shutdown_exit: i32,
    ) -> (PathBuf, PathBuf) {
        let binary = root.join("mock-provider.sh");
        let pid_file = root.join("mock-provider.pid");
        let shutdown_response = shutdown_response.unwrap_or("");
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{}'\nIFS= read -r _shutdown || exit 0\nif [ -n '{}' ]; then printf '%s\\n' '{}'; fi\nexit {}\n",
            pid_file.display(),
            init_response,
            shutdown_response,
            shutdown_response,
            shutdown_exit
        );
        write_executable_closed(&binary, &script);
        (binary, pid_file)
    }

    #[cfg(unix)]
    fn read_pid(path: &Path) -> u32 {
        std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[cfg(unix)]
    fn try_read_pid(path: &Path) -> Option<libc::pid_t> {
        let text = std::fs::read_to_string(path).ok()?;
        let pid_text = text.trim();
        let digits = !pid_text.is_empty() && pid_text.bytes().all(|byte| byte.is_ascii_digit());
        if !digits {
            return None;
        }
        let pid = pid_text.parse::<libc::pid_t>().ok()?;
        (pid > 0).then_some(pid)
    }

    /// A child can create the file before the pid bytes land. The macOS
    /// launcher also sweeps descriptors before exec, so the wait covers that.
    #[cfg(unix)]
    fn read_pid_when_written(path: &Path) -> libc::pid_t {
        for _ in 0..500 {
            if let Some(pid) = try_read_pid(path) {
                return pid;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("pid file {} was not written", path.display());
    }

    /// Same as `read_pid_when_written`, yielding to the runtime on each poll so
    /// a `current_thread` `start_paused` test always drives the spawning task
    /// while waiting for the child's pid file, without advancing mock time.
    #[cfg(unix)]
    async fn read_pid_when_written_yielding(path: &Path) -> libc::pid_t {
        for _ in 0..500 {
            tokio::task::yield_now().await;
            if let Some(pid) = try_read_pid(path) {
                return pid;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("pid file {} was not written", path.display());
    }

    /// Advance the paused clock past `INIT_TIMEOUT`, yield so the waiting
    /// `init_provider` task observes the timeout and enters `shutdown`, then
    /// resume real time so shutdown settle stages race real OS child events.
    #[cfg(unix)]
    async fn trigger_init_timeout_and_resume() {
        tokio::time::advance(INIT_TIMEOUT + std::time::Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        tokio::time::resume();
    }

    #[cfg(unix)]
    fn assert_pid_reaped(pid: libc::pid_t, role: &str) {
        let mut errno = 0;
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } != 0 {
                errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if errno == libc::ESRCH {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{role} pid {pid} is still present after the provider stopped (errno {errno})");
    }

    /// Kills a provider that outlived the assertion so a red row cannot hold
    /// the test output pipe open. It signals through `sigkill`, so a leader
    /// it may not signal is `None` and is never sent a group kill.
    #[cfg(unix)]
    struct ReapProviderTree {
        leader: Option<ProviderPid>,
        grandchild: Option<ProviderPid>,
    }

    #[cfg(unix)]
    impl ReapProviderTree {
        fn new(leader: Option<ProviderPid>, grandchild: libc::pid_t) -> Self {
            Self {
                leader,
                grandchild: ProviderPid::new(grandchild),
            }
        }
    }

    #[cfg(unix)]
    impl ReapProviderTree {
        /// The row has proved both pids reaped, so either number may already
        /// name another process. Drop without signalling, and show it.
        fn release_reaped(mut self) {
            self.leader = None;
            self.grandchild = None;
            let _ = take_sigkills();
            drop(self);
            assert_eq!(
                take_sigkills(),
                Vec::<libc::pid_t>::new(),
                "the test reaper signalled a pid the row had reaped"
            );
        }
    }

    #[cfg(unix)]
    impl Drop for ReapProviderTree {
        fn drop(&mut self) {
            if let Some(leader) = self.leader {
                signal_provider_tree(leader);
            }
            if let Some(grandchild) = self.grandchild {
                sigkill(grandchild, false);
            }
        }
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn parent_of(pid: libc::pid_t) -> Option<libc::pid_t> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("PPid:")?.trim().parse().ok())
    }

    /// `pid`'s parent when that parent is this test's own child, so it can
    /// lead a provider group. An orphan's parent (init or a subreaper) and an
    /// unreadable parent are `None`.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn owned_parent_of(pid: libc::pid_t) -> Option<ProviderPid> {
        let parent = ProviderPid::new(parent_of(pid)?)?;
        (parent_of(parent.get())? == unsafe { libc::getpid() }).then_some(parent)
    }

    /// The fenced launcher's `setpgid` puts the grandchild in the leader's
    /// group. Init timeout then force-kills that group.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn provider_group_fenced_init_timeout_kills_looping_grandchild() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let grandchild_pid_path = temp.path().join("grandchild.pid");
        let binary = build_confined_probe(temp.path(), Path::new(""), "hang");
        let task = tokio::spawn({
            let binary = binary.clone();
            let root = root.clone();
            let grandchild_pid_path = grandchild_pid_path.clone();
            async move {
                super::super::os_entry::arm_looping_grandchild(Some(&grandchild_pid_path));
                let result = ProviderBridge::spawn_confined(
                    "did-provider",
                    &committed_authority("did"),
                    &CheckedExecutable::for_test(&binary),
                    &root,
                    ProviderConfig::default(),
                )
                .await;
                super::super::os_entry::arm_looping_grandchild(None);
                result
            }
        });
        let grandchild = read_pid_when_written_yielding(&grandchild_pid_path).await;
        let leader = owned_parent_of(grandchild);
        let reap = ReapProviderTree::new(leader, grandchild);
        let provider = leader
            .expect("the hanging provider is this test's child")
            .get();
        trigger_init_timeout_and_resume().await;
        let error = match task.await.unwrap() {
            Ok(_) => panic!("init timeout should not return a usable bridge"),
            Err(error) => error,
        };
        assert!(
            matches!(
                error,
                BridgeError::InitFailed(ref detail) if detail.starts_with("provider init timed out")
            ),
            "{error}"
        );
        assert_pid_reaped(grandchild, "grandchild");
        assert_pid_reaped(provider, "provider");
        reap.release_reaped();
    }

    /// The same `setpgid` group dies when the test calls `force_kill` itself.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test(flavor = "current_thread")]
    async fn provider_group_fenced_force_kill_kills_looping_grandchild() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let grandchild_pid_path = temp.path().join("grandchild.pid");
        let binary = build_confined_probe(temp.path(), Path::new(""), "ok");
        super::super::os_entry::arm_looping_grandchild(Some(&grandchild_pid_path));
        let confined = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .expect("the fenced provider answers init");
        super::super::os_entry::arm_looping_grandchild(None);
        let grandchild = read_pid_when_written(&grandchild_pid_path);
        let provider = {
            let guard = confined.bridge().fork.lock().await;
            guard
                .as_ref()
                .expect("the fork child is still owned")
                .pid()
                .get()
        };
        let reap = ReapProviderTree::new(ProviderPid::new(provider), grandchild);
        {
            let mut guard = confined.bridge().fork.lock().await;
            let fork = guard.take().expect("the fork child is still owned");
            fork.force_kill();
        }
        assert_pid_reaped(grandchild, "grandchild");
        assert_pid_reaped(provider, "provider");
        reap.release_reaped();
    }

    /// A fenced launch that fails after its grandchild forked leaves that
    /// grandchild under init or a subreaper. The reaper built for it takes no
    /// leader, and dropping it signals only the grandchild: no kill(-1), no
    /// kill(0), and nothing in this process's group.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test(flavor = "current_thread")]
    async fn provider_group_failed_fenced_launch_reaper_never_signals_every_process() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let grandchild_pid_path = temp.path().join("grandchild.pid");
        let binary = build_confined_probe(temp.path(), Path::new(""), "ok");
        super::super::os_entry::arm_looping_grandchild(Some(&grandchild_pid_path));
        super::super::os_entry::arm_failure_after_grandchild(true);
        let result = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await;
        super::super::os_entry::arm_failure_after_grandchild(false);
        super::super::os_entry::arm_looping_grandchild(None);
        let grandchild = read_pid_when_written(&grandchild_pid_path);
        let reap = ReapProviderTree::new(owned_parent_of(grandchild), grandchild);
        assert!(result.is_err(), "the armed fenced launch must fail");
        assert_eq!(
            reap.leader, None,
            "the failed provider is reaped, so its orphan has no leader to signal"
        );
        let _ = take_sigkills();
        drop(reap);
        let sent = take_sigkills();
        let own_group = unsafe { libc::getpgrp() };
        assert!(
            !sent.iter().any(|&target| target == -1
                || target == 0
                || target.checked_abs() == Some(own_group)),
            "the reaper signalled every process or its own group: {sent:?}"
        );
        assert_eq!(
            sent,
            vec![grandchild],
            "the reaper signals only the grandchild"
        );
        assert_pid_reaped(grandchild, "grandchild");
    }

    /// A provider that never answers Init is timed out. Its looping grandchild
    /// stays in the provider's process group (`set +m`), so both must be gone.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn test_init_timeout_kills_provider_and_looping_grandchild() {
        let tempdir = TempDir::new().unwrap();
        let provider_pid_path = tempdir.path().join("provider.pid");
        let grandchild_pid_path = tempdir.path().join("grandchild.pid");
        let script = format!(
            "#!/bin/sh\n\
             set +m\n\
             printf '%s\\n' \"$$\" > '{}'\n\
             ( while :; do :; done ) &\n\
             printf '%s\\n' \"$!\" > '{}'\n\
             while IFS= read -r _line; do :; done\n",
            provider_pid_path.display(),
            grandchild_pid_path.display(),
        );
        let script_path = write_provider_script(&tempdir, "grandchild-provider.sh", &script);
        let task = tokio::spawn(async move {
            spawn_test_bridge_with_timeouts(
                &script_path,
                ProviderConfig::default(),
                INIT_TIMEOUT,
                std::time::Duration::from_secs(1),
            )
            .await
        });
        let provider_pid = read_pid_when_written_yielding(&provider_pid_path).await;
        let grandchild_pid = read_pid_when_written_yielding(&grandchild_pid_path).await;
        assert_ne!(provider_pid, grandchild_pid);
        let reap = ReapProviderTree::new(ProviderPid::new(provider_pid), grandchild_pid);
        trigger_init_timeout_and_resume().await;
        let error = match task.await.unwrap() {
            Ok(_) => panic!("init timeout should not return a usable bridge"),
            Err(error) => error,
        };
        assert!(
            matches!(
                error,
                BridgeError::InitFailed(ref detail) if detail.starts_with("provider init timed out")
            ),
            "{error}"
        );
        assert_pid_reaped(provider_pid, "provider");
        assert_pid_reaped(grandchild_pid, "grandchild");
        reap.release_reaped();
    }

    /// Drop the `GroupChild` while its bridge is still held. `kill_on_drop`
    /// kills only the leader; the grandchild dies because `GroupChild::drop`
    /// signals the group.
    #[cfg(unix)]
    #[tokio::test]
    async fn provider_group_drop_kills_looping_grandchild() {
        let tempdir = TempDir::new().unwrap();
        let provider_pid_path = tempdir.path().join("provider.pid");
        let grandchild_pid_path = tempdir.path().join("grandchild.pid");
        let script = format!(
            "#!/bin/sh\n\
             set +m\n\
             printf '%s\\n' \"$$\" > '{}'\n\
             ( while :; do :; done ) &\n\
             printf '%s\\n' \"$!\" > '{}'\n\
             while IFS= read -r line; do\n\
               case \"$line\" in\n\
                 *'\"op\":\"init\"'*) printf '%s\\n' '{{\"status\":\"ok\"}}' ;;\n\
                 *) printf '%s\\n' '{{\"status\":\"ok\"}}' ;;\n\
               esac\n\
             done\n",
            provider_pid_path.display(),
            grandchild_pid_path.display(),
        );
        let script_path = write_provider_script(&tempdir, "drop-grandchild.sh", &script);
        let bridge = spawn_test_bridge(&script_path, ProviderConfig::default())
            .await
            .unwrap();
        let provider = read_pid_when_written(&provider_pid_path);
        let grandchild = read_pid_when_written(&grandchild_pid_path);
        assert_ne!(provider, grandchild);
        let reap = ReapProviderTree::new(ProviderPid::new(provider), grandchild);
        {
            let mut guard = bridge.child.lock().await;
            let child = guard.take().expect("the provider is still running");
            assert_eq!(child.id(), Some(u32::try_from(provider).unwrap()));
            drop(child);
        }
        let mut status = 0;
        while unsafe { libc::waitpid(provider, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        assert_pid_reaped(grandchild, "grandchild");
        assert_pid_reaped(provider, "provider");
        reap.release_reaped();
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    fn launch_macos_looping_provider(temp: &Path) -> (ProviderBridge, libc::pid_t, libc::pid_t) {
        launch_macos_group_provider(temp, "while :; do :; done")
    }

    /// A macOS provider in its own group with a looping grandchild. The
    /// leader then runs `leader_tail`.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    fn launch_macos_group_provider(
        temp: &Path,
        leader_tail: &str,
    ) -> (ProviderBridge, libc::pid_t, libc::pid_t) {
        let provider_pid_path = temp.join("provider.pid");
        let grandchild_pid_path = temp.join("grandchild.pid");
        let script = format!(
            "#!/bin/sh\n\
             set +m\n\
             printf '%s\\n' \"$$\" > '{}'\n\
             ( while :; do :; done ) &\n\
             printf '%s\\n' \"$!\" > '{}'\n\
             {leader_tail}\n",
            provider_pid_path.display(),
            grandchild_pid_path.display(),
        );
        let script_path = temp.join("group-provider.sh");
        write_executable_closed(&script_path, &script);
        let prepared = CheckedExecutable::for_test(&script_path)
            .verify_at_spawn()
            .expect("the provider script copies");
        let command = std::process::Command::new(prepared.exec_path());
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        let launched = super::super::os_entry::launch_test_provider_group(command, stdio, prepared)
            .expect("the macOS provider starts in its own group");
        let bridge = ProviderBridge::bridge_from_launch(launched).unwrap();
        let provider = read_pid_when_written(&provider_pid_path);
        let grandchild = read_pid_when_written(&grandchild_pid_path);
        assert_ne!(provider, grandchild);
        (bridge, provider, grandchild)
    }

    /// `os_entry`'s `process_group(0)` puts the grandchild in the leader's
    /// group. `ForkChild::force_kill` then takes the whole group.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn provider_group_force_kill_kills_looping_grandchild() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (bridge, provider, grandchild) = launch_macos_looping_provider(temp.path());
        let reap = ReapProviderTree::new(ProviderPid::new(provider), grandchild);
        {
            let fork = bridge.fork.lock().await.take().expect("fork child");
            fork.force_kill();
        }
        assert_pid_reaped(grandchild, "grandchild");
        assert_pid_reaped(provider, "provider");
        reap.release_reaped();
    }

    /// A shutdown that the provider never answers force-kills the same group.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn provider_group_timeout_kills_looping_grandchild() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (mut bridge, provider, grandchild) = launch_macos_looping_provider(temp.path());
        let reap = ReapProviderTree::new(ProviderPid::new(provider), grandchild);
        bridge.tail.shutdown_timeout = std::time::Duration::from_millis(200);
        let error = bridge.shutdown().await.unwrap_err();
        assert!(matches!(error, BridgeError::Timeout), "{error}");
        assert_pid_reaped(grandchild, "grandchild");
        assert_pid_reaped(provider, "provider");
        reap.release_reaped();
    }

    #[cfg(unix)]
    fn process_is_running(pid: u32) -> bool {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid}"))
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// Verify the provider, then start it. On macOS a test script goes through
    /// the interpreter named in the verified copy. A production start runs the
    /// checked executable itself, inside its plan.
    #[cfg(unix)]
    async fn launch_checked_test_provider(
        checked: &CheckedExecutable,
        config: ProviderConfig,
        init_timeout: std::time::Duration,
        shutdown_timeout: std::time::Duration,
    ) -> Result<ProviderBridge, BridgeError> {
        let prepared = checked.verify_at_spawn().map_err(BridgeError::Refused)?;
        let command = test_provider_command(&prepared)?;
        ProviderBridge::spawn_command(
            prepared,
            BridgeCommand::TransportFixture(Box::new(command)),
            config,
            init_timeout,
            shutdown_timeout,
            std::process::Stdio::inherit(),
            false,
        )
        .await
    }

    /// Spawn a just-written mock provider script, tolerating Linux ETXTBSY:
    /// a concurrently forking test can briefly hold the script's write fd
    /// (fork duplicates open descriptors before exec closes them), and exec
    /// then fails with ExecutableFileBusy until that window closes.
    #[cfg(unix)]
    async fn spawn_test_bridge(
        binary: &std::path::Path,
        config: ProviderConfig,
    ) -> Result<ProviderBridge, BridgeError> {
        spawn_test_bridge_with_timeouts(binary, config, INIT_TIMEOUT, SHUTDOWN_TIMEOUT).await
    }

    #[cfg(unix)]
    async fn spawn_test_bridge_with_timeouts(
        binary: &std::path::Path,
        config: ProviderConfig,
        init_timeout: std::time::Duration,
        shutdown_timeout: std::time::Duration,
    ) -> Result<ProviderBridge, BridgeError> {
        let mut attempts = 0u32;
        loop {
            match launch_checked_test_provider(
                &CheckedExecutable::for_test(binary),
                config.clone(),
                init_timeout,
                shutdown_timeout,
            )
            .await
            {
                Err(BridgeError::Spawn(error))
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy =>
                {
                    attempts += 1;
                    if attempts >= 40 {
                        return Err(BridgeError::Spawn(error));
                    }
                    // Blocking sleep on purpose: the spawn syscall fails
                    // synchronously on the first poll, so the whole retry
                    // loop resolves within a single poll and stays correct
                    // under start_paused tests, where an async sleep could
                    // never fire while the test body polls for the pid file.
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                result => return result,
            }
        }
    }

    /// The same ETXTBSY retry as `spawn_test_bridge`, for a test that must keep
    /// its own `CheckedExecutable` (a sibling, or a later refusal check).
    #[cfg(unix)]
    async fn spawn_checked_test_bridge(
        checked: &CheckedExecutable,
    ) -> Result<ProviderBridge, BridgeError> {
        let mut attempts = 0u32;
        loop {
            match launch_checked_test_provider(
                checked,
                ProviderConfig::default(),
                INIT_TIMEOUT,
                SHUTDOWN_TIMEOUT,
            )
            .await
            {
                Err(BridgeError::Spawn(error))
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy =>
                {
                    attempts += 1;
                    if attempts >= 40 {
                        return Err(BridgeError::Spawn(error));
                    }
                    // Blocking on purpose, as in spawn_test_bridge_with_timeouts.
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                result => return result,
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn checked_provider_starts_and_refuses_changed_bytes_and_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"ok"}"#,
            Some(r#"{"status":"ok"}"#),
            0,
        );
        let checked = CheckedExecutable::for_test(&binary);
        let bridge = spawn_checked_test_bridge(&checked).await.unwrap();
        assert!(pid_file.exists(), "the checked provider starts");
        bridge.shutdown().await.unwrap();

        let marker = temp.path().join("refused.marker");
        let replacement = format!("#!/bin/sh\nprintf bad > '{}'\n", marker.display());
        std::fs::write(&binary, &replacement).unwrap();
        let error = ProviderBridge::spawn_stdio(&checked, ProviderConfig::default())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error, BridgeError::Refused(reason) if reason == "provider executable differs from verified release checksum")
        );
        assert!(!marker.exists(), "changed bytes did not exec");

        std::fs::remove_file(&binary).unwrap();
        let alternate = temp.path().join("alternate-provider");
        std::fs::write(&alternate, replacement).unwrap();
        std::os::unix::fs::symlink(&alternate, &binary).unwrap();
        let error = ProviderBridge::spawn_stdio(&checked, ProviderConfig::default())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error, BridgeError::Refused(reason) if reason == "provider executable symlink is refused")
        );
        assert!(!marker.exists(), "symlink target did not exec");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn checked_provider_survives_after_verify_swap(symlink: bool) {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"ok"}"#,
            Some(r#"{"status":"ok"}"#),
            0,
        );
        let checked = CheckedExecutable::for_test(&binary);
        let marker = temp.path().join("substituted-ran");
        let replacement = temp.path().join("substitute");
        std::fs::write(
            &replacement,
            format!("#!/bin/sh\nprintf bad > '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o700)).unwrap();
        let original = temp.path().join("verified-original");
        AFTER_VERIFY_SWAP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new({
                let binary = binary.clone();
                let replacement = replacement.clone();
                move || {
                    std::fs::rename(&binary, &original).unwrap();
                    if symlink {
                        std::os::unix::fs::symlink(&replacement, &binary).unwrap();
                    } else {
                        std::fs::rename(&replacement, &binary).unwrap();
                    }
                }
            }));
        });
        let bridge = spawn_checked_test_bridge(&checked)
            .await
            .expect("the verified bytes still start after a path swap");
        assert!(pid_file.exists(), "the verified provider ran");
        assert!(!marker.exists(), "the substituted provider did not run");
        bridge.shutdown().await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn checked_provider_runs_verified_bytes_after_file_swap() {
        checked_provider_survives_after_verify_swap(false).await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn checked_provider_runs_verified_bytes_after_symlink_swap() {
        checked_provider_survives_after_verify_swap(true).await;
    }

    /// A provider script that reports each start, and runs `tool` from its own
    /// directory when it is asked for a path.
    fn companion_starter(root: &Path, tool: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let binary = root.join("companion-starter");
        let report = root.join("report");
        let script = format!(
            "#!/bin/sh\nout='{}'\necho started >> \"$out\"\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\nIFS= read -r _run || exit 0\n\"$(dirname \"$(readlink -f \"$0\")\")/{tool}\" >> \"$out\" 2>&1\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\nIFS= read -r _shutdown || exit 0\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\n",
            report.display()
        );
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        (binary, report)
    }

    /// The provider starts the companion bytes Runtime checked, even when the
    /// installed program changes after the provider started.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_provider_starts_only_the_companion_bytes_runtime_checked() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, report) = companion_starter(temp.path(), "tool");
        let tool = temp.path().join("tool");
        std::fs::write(&tool, "#!/bin/sh\necho signed\n").unwrap();
        let checked = CheckedExecutable::for_test(&binary)
            .with_companion("tool", CheckedExecutable::for_test(&tool));
        let bridge = spawn_checked_test_bridge(&checked).await.unwrap();
        std::fs::write(&tool, "#!/bin/sh\necho changed\n").unwrap();
        let answer = bridge
            .request(ProviderRequest::Exists {
                path: "tool".into(),
                token: String::new(),
            })
            .await
            .unwrap();
        assert!(matches!(answer, ProviderResponse::Ok { .. }));
        assert_eq!(
            std::fs::read_to_string(&report).unwrap(),
            "started\nsigned\n"
        );
        bridge.shutdown().await.unwrap();
    }

    /// A changed, missing or refused companion refuses the provider before any
    /// process exists.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_refused_companion_refuses_the_provider_before_it_starts() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, report) = companion_starter(temp.path(), "tool");
        let tool = temp.path().join("tool");
        std::fs::write(&tool, "#!/bin/sh\necho signed\n").unwrap();
        let pinned = || CheckedExecutable::for_test(&tool);
        let changed = pinned();
        std::fs::write(&tool, "#!/bin/sh\necho changed\n").unwrap();
        let missing = CheckedExecutable::for_test(&temp.path().join("absent"));
        let refused = CheckedExecutable::refused(&tool, "unknown publisher".into());
        for (program, reason) in [
            (changed, "differs from verified release checksum"),
            (missing, "cannot be inspected"),
            (refused, "unknown publisher"),
        ] {
            let checked = CheckedExecutable::for_test(&binary).with_companion("tool", program);
            let error = match spawn_checked_test_bridge(&checked).await {
                Err(error) => error.to_string(),
                Ok(_) => panic!("the provider started with a refused companion: {reason}"),
            };
            assert!(
                error.contains("tool was refused") && error.contains(reason),
                "{error}"
            );
        }
        assert!(!report.exists(), "a refused provider ran");
    }

    /// A provider that resolves its own path after Init (model-provider's
    /// guard re-exec, tunnel-provider's cloudflared lookup) still finds the
    /// verified copy and its named companion; both go only after the exit.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_verified_copy_and_sibling_outlive_init_until_exit() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("self-resolving-provider");
        let report = temp.path().join("self-report");
        let companion = temp.path().join("cloudflared");
        std::fs::write(&companion, b"installed companion").unwrap();
        let script = format!(
            "#!/bin/sh\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\nIFS= read -r _probe || exit 1\nself=missing\n[ -f \"$0\" ] && self=present\nsibling=missing\n[ -f \"$(dirname \"$0\")/cloudflared\" ] && sibling=present\nprintf '%s\\n%s\\n%s\\n' \"$0\" \"$self\" \"$sibling\" > '{}'\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\nIFS= read -r _shutdown || exit 0\nprintf '%s\\n' '{{\"status\":\"ok\"}}'\nexit 0\n",
            report.display()
        );
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let checked = CheckedExecutable::for_test(&binary)
            .with_companion("cloudflared", CheckedExecutable::for_test(&companion));
        let bridge = spawn_checked_test_bridge(&checked).await.unwrap();
        let response = bridge
            .request(ProviderRequest::Exists {
                path: "self".into(),
                token: String::new(),
            })
            .await
            .unwrap();
        assert!(matches!(response, ProviderResponse::Ok { .. }));
        let seen = std::fs::read_to_string(&report).unwrap();
        let lines = seen.lines().collect::<Vec<_>>();
        let own_path = Path::new(lines[0]);
        assert_ne!(own_path, binary, "the provider ran from the private copy");
        assert_eq!(lines[1], "present", "own path exists after Init");
        assert_eq!(lines[2], "present", "named companion resolves beside it");
        bridge.shutdown().await.unwrap();
        assert!(!own_path.exists(), "the copy goes after the provider exits");
        assert!(!own_path.parent().unwrap().exists());
        assert!(companion.exists(), "only the copy went");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn checked_executable_copy_goes_when_provider_exits_without_bridge_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("short-provider");
        std::fs::write(
            &binary,
            b"#!/bin/sh\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{\"status\":\"ok\"}'\nIFS= read -r _request || exit 1\nprintf '%s\\n' '{\"status\":\"ok\"}'\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = spawn_checked_test_bridge(&CheckedExecutable::for_test(&binary))
            .await
            .unwrap();
        let copy_dir = bridge
            .executable_copy
            .lock()
            .await
            .as_ref()
            .unwrap()
            .exec_path()
            .parent()
            .unwrap()
            .to_path_buf();
        assert!(copy_dir.exists(), "the bridge initially owns its copy");
        bridge
            .request(ProviderRequest::Exists {
                path: "exit".into(),
                token: String::new(),
            })
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while copy_dir.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the copy must go while the bridge remains live");
        drop(bridge);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn checked_executable_copy_goes_after_provider_is_killed() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("waiting-provider");
        std::fs::write(
            &binary,
            b"#!/bin/sh\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{\"status\":\"ok\"}'\nwhile IFS= read -r _request; do :; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = spawn_checked_test_bridge(&CheckedExecutable::for_test(&binary))
            .await
            .unwrap();
        let copy_dir = bridge
            .executable_copy
            .lock()
            .await
            .as_ref()
            .unwrap()
            .exec_path()
            .parent()
            .unwrap()
            .to_path_buf();
        assert!(copy_dir.exists(), "a running provider retains its copy");
        let pid = bridge.child.lock().await.as_ref().unwrap().id().unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while copy_dir.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the killed provider's copy must go while the bridge remains live");
    }

    /// The former 20 ms poll scheduled 150 checks per helper in three seconds.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    const FEW_WAKES: u64 = 75;

    /// Count every park of this Tokio worker during three seconds of rest.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn wakes_while_nothing_happens() -> u64 {
        // What the start still has to do is done first.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let parks = || {
            tokio::runtime::Handle::current()
                .metrics()
                .worker_park_count(0)
        };
        let before = parks();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        parks() - before
    }

    /// Home has about 25 helpers and nearly all of them rest nearly always. A look at each, however short, wakes a
    /// laptop's processor. So the wake-ups are counted, and the end of a helper is still seen (the tests above).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_resting_provider_does_not_wake_home() {
        // Tokio shares the SIGCHLD pipe across runtimes. Each child that another
        // test ends can wake this worker and the copy watcher. Give these two
        // measurements their own process, keeping every park in the count.
        const CHILD: &str = "ELASTOS_RESTING_PROVIDER_TEST";
        if std::env::var_os(CHILD).is_none() {
            let name = "provider::bridge::tests::a_resting_provider_does_not_wake_home";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("resting-provider");
        std::fs::write(
            &binary,
            b"#!/bin/sh\nfor op in init shutdown; do\nIFS= read -r line || exit 1\nprintf '%s\\n' '{\"status\":\"ok\"}'\ndone\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = spawn_checked_test_bridge(&CheckedExecutable::for_test(&binary))
            .await
            .unwrap();
        let wakes = wakes_while_nothing_happens().await;
        assert!(
            wakes <= FEW_WAKES,
            "{wakes} wake-ups beside a resting helper"
        );
        // Check that the helper stayed alive and reap it before the next sample.
        bridge.shutdown().await.unwrap();
        drop(bridge);
        let (_temp, _copy, confined) = start_confined_stdio(false).await;
        let wakes = wakes_while_nothing_happens().await;
        assert!(
            wakes <= FEW_WAKES,
            "{wakes} wake-ups beside a resting confined helper"
        );
        confined.bridge().shutdown().await.unwrap();
    }

    /// A confined provider that answers Init. `exit_on_second_line` makes it
    /// answer the next request and exit; otherwise it answers until shutdown.
    #[cfg(target_os = "macos")]
    fn write_confined_stdio_provider(dir: &Path, exit_on_second_line: bool) -> PathBuf {
        let source = dir.join("confined-stdio.c");
        let binary = dir.join("did-provider");
        let body = if exit_on_second_line {
            r#"
#include <stdio.h>
int main(void) {
    char line[65536];
    int n = 0;
    while (fgets(line, sizeof line, stdin)) {
        fputs("{\"status\":\"ok\"}\n", stdout);
        fflush(stdout);
        if (++n == 2) return 0;
    }
    return 0;
}
"#
        } else {
            r#"
#include <stdio.h>
#include <string.h>
int main(void) {
    char line[65536];
    while (fgets(line, sizeof line, stdin)) {
        fputs("{\"status\":\"ok\"}\n", stdout);
        fflush(stdout);
        if (strstr(line, "\"op\":\"shutdown\"")) return 0;
    }
    return 0;
}
"#
        };
        std::fs::write(&source, body).unwrap();
        let status = std::process::Command::new("/usr/bin/clang")
            .args(["-O2", "-o"])
            .arg(&binary)
            .arg(&source)
            .status()
            .expect("clang is available");
        assert!(
            status.success(),
            "clang failed to build the confined provider"
        );
        binary
    }

    #[cfg(target_os = "macos")]
    async fn start_confined_stdio(
        exit_on_second_line: bool,
    ) -> (tempfile::TempDir, PathBuf, Confined) {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let binary = write_confined_stdio_provider(temp.path(), exit_on_second_line);
        let root = temp.path().join("storage");
        let confined = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("confined start: {error}"));
        let copy_dir = confined
            .bridge()
            .executable_copy
            .lock()
            .await
            .as_ref()
            .expect("the confined start keeps its verified copy")
            .exec_path()
            .parent()
            .unwrap()
            .to_path_buf();
        let copies = std::fs::canonicalize(temp.path().join("provider-copies")).unwrap();
        let resolved_copy = std::fs::canonicalize(&copy_dir).unwrap();
        assert!(
            resolved_copy.starts_with(&copies),
            "copy {} is under the Home provider-copies",
            resolved_copy.display()
        );
        let name = copy_dir.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("elastos-provider-"),
            "copy directory {name}"
        );
        assert!(
            copy_dir.exists(),
            "the verified copy exists while the provider runs"
        );
        (temp, copy_dir, confined)
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn confined_macos_copy_goes_after_shutdown() {
        let (_temp, copy_dir, confined) = start_confined_stdio(false).await;
        confined.bridge().shutdown().await.unwrap();
        assert!(
            !copy_dir.exists(),
            "the verified copy under provider-copies goes after the confined provider shuts down"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn confined_macos_copy_goes_when_fork_child_exits() {
        let (_temp, copy_dir, confined) = start_confined_stdio(true).await;
        let response = confined
            .bridge()
            .request(ProviderRequest::Exists {
                path: "exit".into(),
                token: String::new(),
            })
            .await
            .unwrap();
        assert!(matches!(response, ProviderResponse::Ok { .. }));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while copy_dir.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the verified copy goes after the confined fork child exits");
    }

    #[cfg(target_os = "macos")]
    fn write_provider_bytes(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let binary = temp.path().join("provider");
        std::fs::write(&binary, bytes).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        (temp, binary)
    }

    #[cfg(target_os = "macos")]
    async fn refused_provider_script(bytes: &[u8]) -> String {
        let (_temp, binary) = write_provider_bytes(bytes);
        match spawn_checked_test_bridge(&CheckedExecutable::for_test(&binary)).await {
            Err(BridgeError::Refused(reason)) => reason,
            Err(other) => panic!("expected Refused, got {other}"),
            Ok(_) => panic!("a provider script header that is not safe was launched"),
        }
    }

    /// Every production start carries a plan and runs the checked executable.
    /// A start with no plan, or one through the test script interpreter, turns
    /// this red.
    #[test]
    fn production_launch_does_not_route_through_the_script_interpreter() {
        let bridge = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/bridge.rs"),
        )
        .unwrap();
        let checked = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/checked_executable.rs"),
        )
        .unwrap();
        let bridge_tests = bridge
            .find("\n#[cfg(test)]\nmod tests {\n")
            .expect("bridge test module");
        let bridge_production = &bridge[..bridge_tests];
        assert!(
            !bridge_production.contains("fn command_for_provider")
                && !bridge_production.contains("fn script_command")
                && !bridge_production.contains("script_interpreter"),
            "production bridge code parses a provider script"
        );
        let body = rust_fn_body(bridge_production, "spawn_planned");
        assert!(body.contains("BridgeCommand::Provider(plan)"));
        assert!(
            !body.contains("command_for_provider") && !body.contains("script_command"),
            "spawn_planned routes through the script interpreter"
        );
        assert_eq!(
            bridge_production.matches("Self::spawn_command(").count(),
            1,
            "only the planned start may launch a provider"
        );
        for door in [
            "async fn spawn(",
            "fn spawn_with_owned_helpers(",
            "fn spawn_with_timeouts(",
        ] {
            assert!(
                !bridge_production.contains(door),
                "every provider start carries a plan: {door}"
            );
        }
        assert!(
            !checked.contains("script_command")
                && !checked.contains("ScriptCommand")
                && !checked.contains("SCRIPT_HEADER"),
            "production verification parses a provider script"
        );
    }

    fn rust_fn_body<'a>(source: &'a str, name: &str) -> &'a str {
        let needle = format!("fn {name}(");
        let start = source
            .find(&needle)
            .unwrap_or_else(|| panic!("missing {name}"));
        let after = &source[start..];
        let open = after
            .find('{')
            .unwrap_or_else(|| panic!("missing body of {name}"));
        let bytes = after.as_bytes();
        let mut depth = 0i32;
        let mut index = open;
        while index < bytes.len() {
            match bytes[index] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &after[open..=index];
                    }
                }
                _ => {}
            }
            index += 1;
        }
        panic!("unclosed {name}")
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_provider_script_command_uses_the_verified_interpreter() {
        let (_temp, binary) = write_provider_bytes(b"#!/usr/bin/env python3\nexit 0\n");
        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let command = command_for_provider(&prepared).unwrap();
        assert_eq!(
            command.as_std().get_program(),
            std::ffi::OsStr::new("/usr/bin/env")
        );
        let args: Vec<_> = command.as_std().get_args().collect();
        assert_eq!(
            args,
            [
                std::ffi::OsStr::new("python3"),
                prepared.exec_path().as_os_str(),
            ]
        );

        let (_temp, binary) = write_provider_bytes(b"#!/bin/sh\r\nexit 0\n");
        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let command = command_for_provider(&prepared).unwrap();
        assert_eq!(
            command.as_std().get_program(),
            std::ffi::OsStr::new("/bin/sh")
        );
        let args: Vec<_> = command.as_std().get_args().collect();
        assert_eq!(args, [prepared.exec_path().as_os_str()]);

        let (_temp, binary) = write_provider_bytes(b"#!/bin/sh\t-e\nexit 0\n");
        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let command = command_for_provider(&prepared).unwrap();
        assert_eq!(
            command.as_std().get_program(),
            std::ffi::OsStr::new("/bin/sh")
        );
        let args: Vec<_> = command.as_std().get_args().collect();
        assert_eq!(
            args,
            [std::ffi::OsStr::new("-e"), prepared.exec_path().as_os_str(),]
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_bin_sh_provider_leads_its_process_group() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("Application Support");
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let binary = home.join("provider");
        let pid_file = home.join("provider.pid");
        let mut script = String::from("#!/bin/sh\n");
        let limit = SCRIPT_HEADER_LIMIT;
        script.push_str(&"#".repeat(limit));
        script.push('\n');
        script.push_str(&format!(
            "printf '%s\\n' \"$$\" > '{}'\n",
            pid_file.display()
        ));
        script.push_str("IFS= read -r _init || exit 1\n");
        script.push_str("printf '%s\\n' '{\"status\":\"ok\"}'\n");
        script.push_str("IFS= read -r _shutdown || exit 0\n");
        script.push_str("printf '%s\\n' '{\"status\":\"ok\"}'\n");
        script.push_str("exit 0\n");
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();

        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let command = command_for_provider(&prepared).unwrap();
        assert_eq!(
            command.as_std().get_program(),
            std::ffi::OsStr::new("/bin/sh")
        );
        let args: Vec<_> = command.as_std().get_args().collect();
        assert_eq!(args, [prepared.exec_path().as_os_str()]);
        assert!(
            prepared.exec_path().to_string_lossy().contains(' '),
            "the verified copy path contains a space"
        );
        drop(command);
        drop(prepared);

        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid_when_written(&pid_file);
        assert_eq!(
            unsafe { libc::getpgid(pid) },
            pid,
            "the provider leads its group"
        );
        bridge.shutdown().await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_binary_provider_is_executed_as_itself() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let binary = temp.path().join("provider");
        std::fs::copy("/usr/bin/true", &binary).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let command = command_for_provider(&prepared).unwrap();
        assert_eq!(
            command.as_std().get_program(),
            prepared.exec_path().as_os_str(),
            "a binary is the program"
        );
        assert!(command.as_std().get_args().next().is_none());
        drop(command);
        drop(prepared);

        match spawn_test_bridge_with_timeouts(
            &binary,
            ProviderConfig::default(),
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(200),
        )
        .await
        {
            Err(BridgeError::InitFailed(detail))
                if detail.contains("exited") || detail.contains("Broken pipe") => {}
            Err(error) => panic!("expected the binary to start and exit, got {error}"),
            Ok(_) => panic!("true answered provider init"),
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_provider_script_header_refusals() {
        let mut non_ascii = b"#!/bin/sh".to_vec();
        non_ascii.extend("\u{00a0}-e\nexit 0\n".as_bytes());
        let mut overlong = b"#!/bin/sh ".to_vec();
        overlong.resize(SCRIPT_HEADER_LIMIT, b' ');
        overlong.extend_from_slice(b"-e\nexit 0\n");
        let rows = [
            (
                "relative",
                b"#!sh\nexit 0\n".to_vec(),
                "provider script interpreter is relative",
            ),
            (
                "more than one argument",
                b"#!/bin/sh -e -u\nexit 0\n".to_vec(),
                "provider script interpreter has more than one argument",
            ),
            (
                "env -S",
                b"#!/usr/bin/env -S python3\nexit 0\n".to_vec(),
                "provider script interpreter has more than one argument",
            ),
            (
                "missing newline",
                b"#!/bin/sh".to_vec(),
                "provider script header has no newline",
            ),
            (
                "non-ASCII whitespace",
                non_ascii,
                "provider script header has non-ASCII whitespace",
            ),
            (
                "overlong header",
                overlong,
                "provider script header is too long",
            ),
            (
                "missing interpreter",
                b"#!\nexit 0\n".to_vec(),
                "provider script interpreter is missing",
            ),
            (
                "not UTF-8",
                b"#!/bin/sh\xff\nexit 0\n".to_vec(),
                "provider script header is not UTF-8",
            ),
            (
                "vertical tab",
                b"#!/bin/sh\x0b-e\nexit 0\n".to_vec(),
                "provider script header has a control character",
            ),
            (
                "form feed",
                b"#!/bin/sh\x0c-e\nexit 0\n".to_vec(),
                "provider script header has a control character",
            ),
            (
                "null",
                b"#!/bin/sh\x00-e\nexit 0\n".to_vec(),
                "provider script header has a control character",
            ),
            (
                "embedded carriage return",
                b"#!/bin/sh\r-e\nexit 0\n".to_vec(),
                "provider script header has a control character",
            ),
            (
                "delete",
                b"#!/bin/sh\x7f-e\nexit 0\n".to_vec(),
                "provider script header has a control character",
            ),
        ];
        for (name, bytes, reason) in rows {
            assert_eq!(refused_provider_script(&bytes).await, reason, "{name}");
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn checked_executable_spawn_failure_removes_copy() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("unstartable-provider");
        std::fs::write(&binary, b"#!/no/such/provider/interpreter\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let prepared = CheckedExecutable::for_test(&binary)
            .verify_at_spawn()
            .unwrap();
        let copy_dir = prepared.exec_path().parent().unwrap().to_path_buf();
        let copy = std::fs::canonicalize(&copy_dir).unwrap();
        let root = std::fs::canonicalize(temp.path().join("provider-copies")).unwrap();
        assert_eq!(copy.parent(), Some(root.as_path()));
        assert!(copy_dir.exists(), "spawn receives a copy in its Home");
        let command = Command::new(prepared.exec_path());
        let result = ProviderBridge::spawn_command(
            prepared,
            BridgeCommand::TransportFixture(Box::new(command)),
            ProviderConfig::default(),
            INIT_TIMEOUT,
            SHUTDOWN_TIMEOUT,
            std::process::Stdio::null(),
            false,
        )
        .await;
        assert!(matches!(result, Err(BridgeError::Spawn(_))));
        assert!(!copy_dir.exists(), "a failed spawn drops its verified copy");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_model_spawn_refuses_substituted_provider_before_exec() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("model-provider");
        let marker = temp.path().join("ran");
        std::fs::write(&binary, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let checked = CheckedExecutable::for_test(&binary);
        std::fs::write(
            &binary,
            format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
        )
        .unwrap();
        let base = temp.path().canonicalize().unwrap();
        let authority = serde_json::to_value(committed_authority("model")).unwrap();
        let config = ProviderConfig {
            base_path: base.to_string_lossy().into_owned(),
            extra: serde_json::json!({"offers":[], "journal_dir":base.join("providers/model-provider/journal"), "runtime_provider_authority":authority}),
            ..Default::default()
        };
        let result = ProviderBridge::spawn_confined_model(&checked, config).await;
        assert!(matches!(result, Err(BridgeError::Refused(reason))
            if reason == "provider executable differs from verified release checksum"));
        assert!(!marker.exists(), "the changed model provider did not exec");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_shutdown_requires_typed_ok_response() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"ok"}"#,
            Some(r#"{"status":"error","code":"denied","message":"no"}"#),
            0,
        );
        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid(&pid_file);
        let error = bridge.shutdown().await.unwrap_err();
        assert!(matches!(error, BridgeError::Provider { .. }));
        assert!(!process_is_running(pid));
        bridge.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_shutdown_requires_successful_exit_status() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"ok"}"#,
            Some(r#"{"status":"ok"}"#),
            7,
        );
        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid(&pid_file);
        let error = bridge.shutdown().await.unwrap_err();
        assert!(matches!(error, BridgeError::ProcessExited));
        assert!(!process_is_running(pid));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_shutdown_reaps_child_after_response_loss() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) =
            write_mock_provider_script(temp.path(), r#"{"status":"ok"}"#, None, 0);
        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid(&pid_file);
        let error = bridge.shutdown().await.unwrap_err();
        assert!(matches!(error, BridgeError::ProcessExited));
        assert!(!process_is_running(pid));
        bridge.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_shutdown_kills_and_reaps_child_after_timeout() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("mock-provider-timeout.sh");
        let pid_file = temp.path().join("mock-provider-timeout.pid");
        let gate = temp.path().join("mock-provider-timeout.gate");
        let status = std::process::Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap();
        assert!(status.success());
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{}'\nIFS= read -r _shutdown || exit 0\nexec cat '{}'\n",
            pid_file.display(),
            r#"{"status":"ok"}"#,
            gate.display(),
        );
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();

        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid(&pid_file);
        let error = bridge.shutdown().await.unwrap_err();
        assert!(matches!(error, BridgeError::Timeout));
        assert!(!process_is_running(pid));
        bridge.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_exclusive_bridge_reaps_blocked_request_after_caller_cancel() {
        use base64::Engine as _;

        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("blocked-provider.sh");
        let other_binary = temp.path().join("other-provider.sh");
        let pid_file = temp.path().join("blocked-provider.pid");
        let entered = temp.path().join("blocked-provider.entered");
        let gate = temp.path().join("blocked-provider.gate");
        assert!(std::process::Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success());
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{}'\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{}'\nIFS= read -r _read || exit 0\nprintf '%s\\n' \"$_read\" > '{}'\nexec cat '{}'\n",
            pid_file.display(),
            r#"{"status":"ok"}"#,
            entered.display(),
            gate.display(),
        );
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let payload = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; 763]);
        let other_response = serde_json::json!({"status":"ok", "data":{"data":payload}});
        let other_script = format!(
            "#!/bin/sh\nset -eu\nIFS= read -r _init || exit 1\nprintf '%s\\n' '{}'\nfor _index in 1 2; do\n  IFS= read -r _read || exit 1\n  case \"$_read\" in *'\"op\":\"cat\"'*) ;; *) exit 2 ;; esac\n  case \"$_read\" in *'\"max_bytes\":763'*) ;; *) exit 2 ;; esac\n  printf '%s\\n' '{}'\ndone\nIFS= read -r _shutdown || exit 1\nprintf '%s\\n' '{}'\n",
            r#"{"status":"ok"}"#,
            other_response,
            r#"{"status":"ok"}"#,
        );
        std::fs::write(&other_binary, other_script).unwrap();
        std::fs::set_permissions(&other_binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let other_bridge = spawn_test_bridge(&other_binary, ProviderConfig::default())
            .await
            .unwrap();
        let bridge = Arc::new(
            spawn_test_bridge_with_timeouts(
                &binary,
                ProviderConfig::default(),
                INIT_TIMEOUT,
                std::time::Duration::from_millis(100),
            )
            .await
            .unwrap(),
        );
        let pid = read_pid(&pid_file);
        let mut stopped_child = ReapTestChild(Some(pid));
        let request_bridge = Arc::clone(&bridge);
        let request = tokio::spawn(async move {
            request_bridge
                .send_raw(&serde_json::json!({"op":"cat", "max_bytes":763}))
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while std::fs::read_to_string(&entered)
                .map(|line| line.is_empty())
                .unwrap_or(true)
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the exclusive provider received the bounded read");
        let received: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&entered).unwrap()).unwrap();
        assert_eq!(received["op"], "cat");
        assert_eq!(received["max_bytes"], 763);
        assert!(!request.is_finished());
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGSTOP) }, 0);
        let other_result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            other_bridge.send_raw(&serde_json::json!({"op":"cat", "max_bytes":763})),
        )
        .await
        .expect("an unrelated read completed while the exclusive child was frozen")
        .unwrap();
        let other_bytes = base64::engine::general_purpose::STANDARD
            .decode(other_result["data"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(other_bytes, vec![b'x'; 763]);
        assert!(!request.is_finished());
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());

        let started = std::time::Instant::now();
        let error = tokio::time::timeout(std::time::Duration::from_secs(2), bridge.shutdown())
            .await
            .expect("exclusive provider shutdown stayed bounded")
            .unwrap_err();
        assert!(matches!(error, BridgeError::Timeout), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert_process_absent(&pid.to_string());
        stopped_child.0.take();
        let _io = tokio::time::timeout(std::time::Duration::from_secs(1), bridge.io.lock())
            .await
            .expect("the blocked request released the pipe");
        drop(_io);
        bridge.shutdown().await.unwrap();
        let after_cancel = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            other_bridge.send_raw(&serde_json::json!({"op":"cat", "max_bytes":763})),
        )
        .await
        .expect("an unrelated read completed after exclusive cancellation")
        .unwrap();
        let after_cancel_bytes = base64::engine::general_purpose::STANDARD
            .decode(after_cancel["data"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(after_cancel_bytes, vec![b'x'; 763]);
        other_bridge.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_shutdown_is_idempotent_after_clean_exit() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"ok"}"#,
            Some(r#"{"status":"ok"}"#),
            0,
        );
        let bridge = spawn_test_bridge(&binary, ProviderConfig::default())
            .await
            .unwrap();
        let pid = read_pid(&pid_file);
        bridge.shutdown().await.unwrap();
        assert!(!process_is_running(pid));
        bridge.shutdown().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_bridge_spawn_reaps_child_after_init_failure() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, pid_file) = write_mock_provider_script(
            temp.path(),
            r#"{"status":"error","code":"invalid","message":"bad init"}"#,
            None,
            0,
        );
        let error = match spawn_test_bridge(&binary, ProviderConfig::default()).await {
            Ok(_) => panic!("expected init failure"),
            Err(error) => error,
        };
        assert!(matches!(error, BridgeError::InitFailed(_)), "{error}");
        let pid = read_pid(&pid_file);
        assert!(!process_is_running(pid));
    }

    #[tokio::test]
    async fn test_spawn_reaps_provider_that_rejects_init_and_stays_alive() {
        let tempdir = TempDir::new().unwrap();
        let pid_path = tempdir.path().join("reject.pid");
        let script = format!(
            "#!/bin/sh\nprintf '%s' $$ > '{}'\nIFS= read -r _line || exit 0\nprintf '{{\"status\":\"error\",\"code\":\"invalid_config\",\"message\":\"reject\"}}\\n'\nwhile :; do :; done\n",
            pid_path.display()
        );
        let script_path = write_provider_script(&tempdir, "reject-provider.sh", &script);

        let error = match spawn_test_bridge(&script_path, ProviderConfig::default()).await {
            Ok(_) => panic!("init rejection should not return a usable bridge"),
            Err(error) => error,
        };

        assert!(matches!(error, BridgeError::InitFailed(_)), "{error}");
        let pid = std::fs::read_to_string(&pid_path).unwrap();
        assert_process_absent(pid.trim());
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn test_spawn_reaps_provider_that_never_answers_init() {
        let tempdir = TempDir::new().unwrap();
        let pid_path = tempdir.path().join("hang.pid");
        // Consumes stdin without ever answering, so init times out and the
        // settle path must force-kill and reap the child. The detached
        // request task keeps the io lock, so the protocol shutdown can never
        // be delivered to a never-answering provider.
        let script = format!(
            "#!/bin/sh\nprintf '%s' $$ > '{}'\nwhile IFS= read -r _line; do :; done\n",
            pid_path.display()
        );
        let script_path = write_provider_script(&tempdir, "hung-provider.sh", &script);

        // The paused clock freezes the init timer, so the marker wait below
        // cannot race the init timeout no matter how loaded the machine is.
        let task = tokio::spawn(async move {
            spawn_test_bridge_with_timeouts(
                &script_path,
                ProviderConfig::default(),
                INIT_TIMEOUT,
                std::time::Duration::from_secs(1),
            )
            .await
        });
        let pid = read_pid_when_written_yielding(&pid_path).await;
        trigger_init_timeout_and_resume().await;
        let error = match task.await.unwrap() {
            Ok(_) => panic!("init timeout should not return a usable bridge"),
            Err(error) => error,
        };

        assert!(matches!(
            error,
            BridgeError::InitFailed(ref detail) if detail.starts_with("provider init timed out")
        ));
        assert_process_absent(&pid.to_string());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_spawn_success_returns_usable_bridge() {
        let tempdir = TempDir::new().unwrap();
        let pid_path = tempdir.path().join("ok.pid");
        let script = format!(
            "#!/bin/sh\nprintf '%s' $$ > '{}'\nwhile IFS= read -r line; do\ncase \"$line\" in\n  *'\"op\":\"init\"'*) printf '{{\"status\":\"ok\"}}\\n' ;;\n  *'\"op\":\"exists\"'*) printf '{{\"status\":\"ok\",\"data\":{{\"exists\":true}}}}\\n' ;;\n  *'\"op\":\"shutdown\"'*) printf '{{\"status\":\"ok\"}}\\n'; exit 0 ;;\n  *) printf '{{\"status\":\"error\",\"code\":\"unexpected\",\"message\":\"unexpected\"}}\\n'; exit 0 ;;\nesac\ndone\n",
            pid_path.display()
        );
        let script_path = write_provider_script(&tempdir, "ok-provider.sh", &script);

        let bridge = spawn_test_bridge(&script_path, ProviderConfig::default())
            .await
            .unwrap();
        let response = bridge
            .request(ProviderRequest::Exists {
                path: "test".into(),
                token: String::new(),
            })
            .await
            .unwrap();
        assert!(matches!(response, ProviderResponse::Ok { .. }));
        bridge.shutdown().await.unwrap();

        let pid = std::fs::read_to_string(&pid_path).unwrap();
        assert_process_absent(pid.trim());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    #[ignore = "requires ELASTOS_MODEL_BROKER_PROOF_CONFIG with installed provider and admitted local Smol artifacts"]
    async fn installed_model_provider_completes_smollm2_through_runtime_broker() {
        use sha2::{Digest as _, Sha256};

        let input_path = std::env::var("ELASTOS_MODEL_BROKER_PROOF_CONFIG").unwrap();
        let fixture: serde_json::Value =
            serde_json::from_slice(&std::fs::read(input_path).unwrap()).unwrap();
        let binary = Path::new(fixture["binary_path"].as_str().unwrap());
        let config: ProviderConfig =
            serde_json::from_value(fixture["provider_config"].clone()).unwrap();
        let offer_id = fixture["offer_id"].as_str().unwrap();
        let (bridge, sockets, _, _, _hosted_listener) =
            ProviderBridge::spawn_confined_model(&CheckedExecutable::for_test(binary), config)
                .await
                .unwrap();
        let socket = sockets[offer_id].clone();
        let input = serde_json::json!({
            "schema": "elastos.model.input.text/v1",
            "prompt": "Reply with one word: local."
        });
        let input_hash = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(serde_json::to_vec(&input).unwrap()))
        );
        let binding = serde_json::json!({
            "schema": "elastos.model.runtime-binding/v1",
            "principal_id": "person:local:test",
            "session_id": "session:test",
            "capsule_id": "assistant",
            "grant_id": "grant:test",
            "request_id": format!("request:broker-smol-{}", uuid::Uuid::new_v4()),
            "offer_id": offer_id,
            "operation": "text.generate",
            "input_hash": input_hash,
        });
        let created = bridge
            .send_raw(&serde_json::json!({
                "op": "runs_create", "offer_id": offer_id,
                "operation": "text.generate", "input": input,
                "runtime_binding": binding,
            }))
            .await
            .unwrap();
        assert_eq!(created["status"], "ok", "{created}");
        let run_id = created["data"]["run_id"].as_str().unwrap();
        let access = serde_json::json!({
            "schema": "elastos.model.runtime-access-binding/v1",
            "principal_id": binding["principal_id"],
            "session_id": binding["session_id"],
            "capsule_id": binding["capsule_id"],
            "grant_id": binding["grant_id"],
            "request_id": binding["request_id"],
            "run_id": run_id,
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            assert!(tokio::time::Instant::now() < deadline, "Smol run timed out");
            let result = bridge
                .send_raw(&serde_json::json!({
                    "op": "runs_get", "run_id": run_id, "runtime_binding": access,
                }))
                .await
                .unwrap();
            if result["data"]["status"] == "completed" {
                assert!(result["data"]["terminal"]["output"]["text"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()));
                break;
            }
            assert_ne!(result["data"]["status"], "failed", "{result}");
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        bridge.shutdown().await.unwrap();
        assert!(!Path::new(&socket).exists());
    }

    #[test]
    fn test_capsule_provider_request_mapping() {
        let request = ResourceRequest {
            uri: "localhost://Users/self/Documents/photos/test.jpg".into(),
            _scheme: "localhost".into(),
            path: "Users/self/Documents/photos/test.jpg".into(),
            _capsule_id: "cap-1".into(),
            action: ResourceAction::Read,
            content: None,
            recursive: false,
        };

        let provider_req = CapsuleProvider::to_provider_request(&request);
        match provider_req {
            ProviderRequest::Read { path, .. } => {
                assert_eq!(path, "Users/self/Documents/photos/test.jpg");
            }
            _ => panic!("Expected Read request"),
        }

        // Write mapping
        let request = ResourceRequest {
            uri: "localhost://Users/self/Documents/docs/file.txt".into(),
            _scheme: "localhost".into(),
            path: "Users/self/Documents/docs/file.txt".into(),
            _capsule_id: "cap-1".into(),
            action: ResourceAction::Write,
            content: Some(b"hello".to_vec()),
            recursive: false,
        };

        let provider_req = CapsuleProvider::to_provider_request(&request);
        match provider_req {
            ProviderRequest::Write { path, content, .. } => {
                assert_eq!(path, "Users/self/Documents/docs/file.txt");
                assert_eq!(content, b"hello");
            }
            _ => panic!("Expected Write request"),
        }
    }

    #[test]
    fn test_capsule_provider_response_mapping() {
        // Read response
        let resp = ProviderResponse::Ok {
            data: Some(serde_json::json!({"content": [104, 101, 108, 108, 111], "size": 5})),
        };
        let result = CapsuleProvider::to_resource_response(ResourceAction::Read, resp).unwrap();
        match result {
            ResourceResponse::Data(data) => assert_eq!(data, b"hello"),
            _ => panic!("Expected Data response"),
        }

        // List response
        let resp = ProviderResponse::Ok {
            data: Some(serde_json::json!([
                {"name": "file.txt", "is_file": true, "is_dir": false, "size": 11},
                {"name": "subdir", "is_file": false, "is_dir": true, "size": 0}
            ])),
        };
        let result = CapsuleProvider::to_resource_response(ResourceAction::List, resp).unwrap();
        match result {
            ResourceResponse::List(entries) => {
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].name, "file.txt");
                assert!(!entries[0].is_directory);
                assert_eq!(entries[1].name, "subdir");
                assert!(entries[1].is_directory);
            }
            _ => panic!("Expected List response"),
        }

        // Exists response
        let resp = ProviderResponse::Ok {
            data: Some(serde_json::json!({"exists": true})),
        };
        let result = CapsuleProvider::to_resource_response(ResourceAction::Exists, resp).unwrap();
        assert!(matches!(result, ResourceResponse::Exists(true)));

        // Error mapping (not found)
        let resp = ProviderResponse::Error {
            code: "read_failed".into(),
            message: "No such file or directory".into(),
        };
        let result = CapsuleProvider::to_resource_response(ResourceAction::Read, resp);
        assert!(matches!(result, Err(ProviderError::NotFound(_))));
    }

    /// Falsifier A removes the `install_on_command` attach (bridge.rs:882) and
    /// this test fails at its `no_new_privs` assertion: bridge.rs:3296:9 on the
    /// aarch64 Jetson run, bridge.rs:3308:9 on x86_64.
    /// The aarch64 run used a Jetson with Linux 5.15.148-tegra.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn spawn_confined_model_child_inherits_socket_filter() {
        let tempdir = tempfile::tempdir().unwrap();
        let source = tempdir.path().join("linux-model-seccomp-probe.rs");
        std::fs::write(
            &source,
            include_str!("../../tests/fixtures/linux_model_seccomp_probe.rs"),
        )
        .unwrap();
        let probe = tempdir.path().join("linux-model-seccomp-probe");
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021"])
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        // Keep a fully admitted local offer so the route still proves its
        // initial assigned socket as well as the child's confinement.
        let fixture = super::super::engine_owner::tests::Fixture::new();
        let mut config = fixture.config.clone();
        let base = PathBuf::from(&config.base_path);
        let observed = base.join("providers/model-provider/journal/observed");
        let authority = serde_json::to_value(committed_authority("model")).unwrap();
        config.extra["offers"][0]["id"] = serde_json::json!("fixture-local");
        config.extra["runtime_engine_receipts"]["fixture-local"] =
            config.extra["runtime_engine_receipts"]["a"].take();
        config.extra["journal_dir"] =
            serde_json::json!(base.join("providers/model-provider/journal"));
        config.extra["runtime_provider_authority"] = authority;
        let checked = CheckedExecutable::for_test(&probe);
        let (bridge, sockets, vacant, _, _hosted_listener) =
            ProviderBridge::spawn_confined_model(&checked, config.clone())
                .await
                .unwrap();
        let pid = bridge._local_provider_pid.load(Ordering::Acquire);
        assert_ne!(pid, 0, "egress-filtered provider payload pid");
        // One `name=value` line per kernel observation, each asserted alone.
        let report = std::fs::read_to_string(&observed)
            .expect("probe did not inherit the egress filter from the route");
        let inherited = report
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect::<std::collections::BTreeMap<_, _>>();
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        assert!(
            status.lines().any(|line| line == "NoNewPrivs:\t1"),
            "{status}"
        );
        assert!(status.lines().any(|line| line == "Seccomp:\t2"), "{status}");
        assert_eq!(inherited["provider_pid"].parse::<u32>().unwrap(), pid);
        // Its own network space, wherever this host gives one.
        let space = |of: &str| std::fs::read_link(format!("/proc/{of}/ns/net")).unwrap();
        let restricted =
            std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
                .is_ok_and(|value| value.trim() == "1");
        assert_eq!(space(&pid.to_string()) != space("self"), !restricted);
        for refused in ["inet_socket", "unix_socket", "connect"] {
            assert_eq!(inherited.get(refused), Some(&"EACCES"), "{report:?}");
        }
        assert_eq!(inherited.get("connections"), Some(&"true"), "{report:?}");
        assert_eq!(sockets.len(), 1);
        assert!(sockets["fixture-local"].ends_with("/0.sock"));
        assert_eq!(vacant.len(), MAX_LOCAL_MODEL_SLOTS - 1);
        assert!(
            process_exists(&pid.to_string()),
            "provider exited after Init"
        );
        bridge.shutdown().await.unwrap();
        for _ in 0..250 {
            if !process_exists(&pid.to_string()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !process_exists(&pid.to_string()),
            "provider survived shutdown"
        );

        // A second launch fails after the provider observes its own Init path.
        fs::write(observed.with_file_name("reject_init"), b"").unwrap();
        let failed = ProviderBridge::spawn_confined_model(&checked, config).await;
        assert!(
            matches!(failed, Err(BridgeError::InitFailed(reason)) if reason.contains("test refusal"))
        );
        let rejected = fs::read_to_string(&observed).unwrap();
        let path = rejected
            .lines()
            .find_map(|line| line.strip_prefix("hosted_socket="))
            .unwrap();
        assert_ne!(path, inherited["hosted_socket"]);
        assert!(path.ends_with("/hosted.sock"));
        assert!(!Path::new(path).parent().unwrap().exists());
    }

    // === Slice 10: spawn_confined and Confined ===

    fn committed_authority(name: &str) -> ProviderAuthority {
        let path = format!(
            "{}/../../../capsules/{name}-provider/capsule.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let json = std::fs::read_to_string(&path).unwrap();
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(&json).unwrap();
        manifest.authority.unwrap()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn build_confined_probe(root: &Path, pid_file: &Path, mode: &str) -> PathBuf {
        build_confined_probe_reporting(root, pid_file, mode, "")
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn build_confined_probe_reporting(
        root: &Path,
        pid_file: &Path,
        mode: &str,
        stderr_report: &str,
    ) -> PathBuf {
        assert!(
            matches!(mode, "ok" | "reject_init" | "hang"),
            "unsupported confined probe mode: {mode}"
        );
        let source = root.join("confined-provider-probe.rs");
        let binary = root.join("confined-provider-probe");
        let pid = pid_file.to_str().unwrap();
        let text = include_str!("../../tests/fixtures/confined_provider_probe.rs")
            .replace("@@PID_FILE@@", pid)
            .replace("@@MODE@@", mode)
            .replace("@@STDERR_REPORT@@", stderr_report);
        std::fs::write(&source, text).unwrap();
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-O"])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        binary
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn broker_ipc_owner_survives_startup() {
        super::super::engine_owner::tests::assert_ipc_owner(
            super::super::model_plan::broker_ipc_dir().unwrap(),
        );
    }

    /// Without TMPDIR both places of these sockets are /tmp on Linux, and the test
    /// above could not tell whether each of them is swept.
    #[cfg(target_os = "linux")]
    #[test]
    fn broker_ipc_owner_survives_startup_beside_another_temporary_folder() {
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let swept = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::bridge::tests::broker_ipc_owner_survives_startup",
            ])
            .env("TMPDIR", folder.path())
            .output()
            .unwrap();
        assert!(swept.status.success(), "{swept:?}");
        let said = String::from_utf8_lossy(&swept.stdout);
        assert!(said.contains("1 passed"), "{said}");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn r27_model_start_returns_rejected_offer_socket_to_vacant_pool() {
        let fixture = super::super::engine_owner::tests::Fixture::new();
        let base = Path::new(&fixture.config.base_path);
        let binary = build_confined_probe(base, Path::new(""), "ok");
        let mut config = fixture.config.clone();
        // ModelInputs binds the provider journal, independently of the slot pool.
        config.extra["journal_dir"] =
            serde_json::json!(base.join("providers/model-provider/journal"));
        let mut bad = config.extra["offers"][0].clone();
        bad["id"] = serde_json::json!("bad");
        bad["adapter"]["settings"]["parallel"] = serde_json::json!(0);
        config.extra["offers"].as_array_mut().unwrap().push(bad);
        config.extra["runtime_engine_receipts"]["bad"] =
            config.extra["runtime_engine_receipts"]["a"].clone();
        config.extra["runtime_admitted_offers"] =
            serde_json::json!([{"offer_id":"a"},{"offer_id":"bad"}]);
        config.extra["runtime_provider_authority"] =
            serde_json::to_value(committed_authority("model")).unwrap();
        let (bridge, sockets, vacant, accepted, listener) =
            ProviderBridge::spawn_model_checked(&CheckedExecutable::for_test(&binary), config)
                .await
                .unwrap();
        let ipc = Path::new(&sockets["a"]).parent().unwrap();
        super::super::engine_owner::tests::assert_ipc_live(ipc);
        super::super::recover_verified_copies(base).unwrap();
        assert!(Path::new(&sockets["a"]).exists());
        super::super::engine_owner::tests::assert_ipc_live(ipc);
        let hosted = Path::new(accepted.extra["runtime_hosted_socket"].as_str().unwrap());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(hosted.parent().unwrap()), 0o700);
        assert_eq!(mode(hosted), 0o600);
        bridge.shutdown().await.unwrap();
        drop(listener);
        assert!(!ipc.exists());
        assert_eq!(sockets.len(), 1);
        assert!(sockets.contains_key("a"));
        assert_eq!(vacant.len(), MAX_LOCAL_MODEL_SLOTS - 1);
        let rejected_socket = vacant
            .iter()
            .find(|path| path.ends_with("/1.sock"))
            .expect("the rejected offer returns slot 1")
            .clone();
        assert_eq!(
            accepted.extra["runtime_local_sockets"],
            serde_json::json!(sockets)
        );
        assert_eq!(
            accepted.extra["runtime_admitted_offers"],
            serde_json::json!([{"offer_id":"a"}])
        );

        let registry = super::super::registry::ProviderRegistry::new();
        registry
            .set_local_model_sockets(sockets.clone(), vacant)
            .await;
        let mut next = accepted.clone();
        let mut offer = next.extra["offers"][0].clone();
        offer["id"] = serde_json::json!("b");
        next.extra["offers"].as_array_mut().unwrap().push(offer);
        registry.apply_local_model_sockets(&mut next).await.unwrap();
        assert_eq!(next.extra["runtime_local_sockets"]["a"], sockets["a"]);
        assert_eq!(next.extra["runtime_local_sockets"]["b"], rejected_socket);
        assert!(next.extra["runtime_local_sockets"].get("bad").is_none());
        assert_eq!(next.extra["journal_dir"], accepted.extra["journal_dir"]);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn r33_model_config(fixture: &super::super::engine_owner::tests::Fixture) -> ProviderConfig {
        let mut config = fixture.config.clone();
        config.extra["journal_dir"] = serde_json::json!(
            Path::new(&config.base_path).join("providers/model-provider/journal")
        );
        config.extra["runtime_provider_authority"] =
            serde_json::to_value(committed_authority("model")).unwrap();
        config.extra["runtime_admitted_offers"] = serde_json::json!([{"offer_id":"a"}]);
        config.extra["offers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id":"hosted-a", "title":"Hosted model", "operation":"text.generate",
                "input_modalities":["text/plain"], "output_modalities":["text/plain"], "enabled":true,
                "policy":{"concurrency_limit":1,"input_bytes_limit":1024,"inline_output_bytes_limit":1024,"event_bytes_limit":1024,"runtime_ms_limit":1000,"retention_secs":60,"cancel_settlement_timeout_ms":1000},
                "adapter":{"kind":"open_ai_compatible_text", "api_url":"https://example.test/v1/chat/completions", "api_key":"fixture-key", "model":"fixture-model", "hosted":{"backend_provider_label":"Fixture Provider", "selection_mode":"pinned", "privacy_policy_ref":"fixture:privacy:v1", "terms_ref":"fixture:terms:v1", "upstream_routing_fallback_assertion":"operator_asserted_disabled"}}
            }));
        config
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn r33_assert_hosted_only(config: &ProviderConfig, hosted_count: usize) {
        assert_eq!(
            config.extra["offers"].as_array().unwrap().len(),
            hosted_count
        );
        assert!(config.extra["offers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|offer| offer["adapter"]["kind"] == "open_ai_compatible_text"));
        assert_eq!(config.extra["runtime_local_sockets"], serde_json::json!({}));
        assert_eq!(config.extra["runtime_local_aliases"], serde_json::json!({}));
        assert_eq!(
            config.extra["runtime_admitted_offers"],
            serde_json::json!([])
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn r33_hosted_start_prunes_single_drifted_local_offer() {
        let fixture = super::super::engine_owner::tests::Fixture::new();
        let base = Path::new(&fixture.config.base_path);
        let binary = build_confined_probe(base, Path::new(""), "ok");
        let config = r33_model_config(&fixture);
        std::fs::write(
            config.extra["offers"][0]["adapter"]["engine"]["path"]
                .as_str()
                .unwrap(),
            b"drift",
        )
        .unwrap();
        let (bridge, sockets, vacant, accepted, listener) =
            ProviderBridge::spawn_model_checked(&CheckedExecutable::for_test(&binary), config)
                .await
                .unwrap();
        bridge.shutdown().await.unwrap();
        drop(listener);
        assert!(sockets.is_empty());
        assert_eq!(vacant.len(), MAX_LOCAL_MODEL_SLOTS);
        assert_eq!(
            vacant
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            MAX_LOCAL_MODEL_SLOTS
        );
        r33_assert_hosted_only(&accepted, 1);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn r33_hosted_save_remove_refresh_reaps_drifted_local_generation() {
        let fixture = super::super::engine_owner::tests::Fixture::new();
        let base = Path::new(&fixture.config.base_path);
        let binary = build_confined_probe(base, Path::new(""), "ok");
        let config = r33_model_config(&fixture);
        let (bridge, sockets, vacant, accepted, listener) = ProviderBridge::spawn_model_checked(
            &CheckedExecutable::for_test(&binary),
            config.clone(),
        )
        .await
        .unwrap();
        let bridge = Arc::new(bridge);
        let registry = super::super::registry::ProviderRegistry::new();
        bridge.register_local_model_ownership(&registry).await;
        registry
            .set_local_model_sockets(sockets.clone(), vacant)
            .await;
        registry
            .register_sub_provider(
                "model",
                Arc::new(super::super::CapsuleProvider::with_scheme(
                    bridge.clone(),
                    "model",
                )),
            )
            .await
            .unwrap();
        let owner = bridge.model_owner.get().unwrap();
        let (socket, generation) = owner.ensure(&sockets["a"]).await.unwrap();
        let engine = Path::new(
            config.extra["offers"][0]["adapter"]["engine"]["path"]
                .as_str()
                .unwrap(),
        );
        // Replace the configured path without writing to the running executable's inode.
        let replacement = engine.with_extension("drift");
        let permissions = std::fs::metadata(engine).unwrap().permissions();
        std::fs::write(&replacement, b"drift").unwrap();
        std::fs::set_permissions(&replacement, permissions).unwrap();
        std::fs::rename(&replacement, engine).unwrap();
        let mut update = config.clone();
        update.extra["runtime_hosted_socket"] = accepted.extra["runtime_hosted_socket"].clone();
        let mut second = update.extra["offers"][1].clone();
        second["id"] = serde_json::json!("hosted-b");
        update.extra["offers"].as_array_mut().unwrap().push(second);
        let saved = registry
            .refresh_local_model_configuration(&update, false)
            .await
            .unwrap();
        r33_assert_hosted_only(&saved, 2);
        for _ in 0..250 {
            if super::super::local_model_broker::process_birth(generation.0) != Some(generation.1) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_ne!(
            super::super::local_model_broker::process_birth(generation.0),
            Some(generation.1)
        );
        assert!(!socket.exists());
        assert!(owner.assigned(&sockets["a"]).await.is_err());
        update.extra["offers"].as_array_mut().unwrap().pop();
        let removed = registry
            .refresh_local_model_configuration(&update, false)
            .await
            .unwrap();
        r33_assert_hosted_only(&removed, 1);
        // The accepted projection returns every slot for later local activation.
        let mut next = config;
        let local = next.extra["offers"][0].clone();
        next.extra["offers"] = serde_json::json!((0..MAX_LOCAL_MODEL_SLOTS)
            .map(|index| {
                let mut offer = local.clone();
                offer["id"] = serde_json::json!(format!("local-{index}"));
                offer
            })
            .collect::<Vec<_>>());
        registry.apply_local_model_sockets(&mut next).await.unwrap();
        let assigned: BTreeMap<String, String> =
            serde_json::from_value(next.extra["runtime_local_sockets"].clone()).unwrap();
        assert_eq!(
            assigned
                .values()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            MAX_LOCAL_MODEL_SLOTS
        );
        assert!(assigned.values().any(|socket| socket == &sockets["a"]));
        registry.unregister_sub_provider("model").await.unwrap();
        registry.clear_local_model_ownership().await;
        drop(listener);
    }

    #[cfg(target_os = "linux")]
    fn pid_gone(pid: libc::pid_t) -> bool {
        (unsafe { libc::kill(pid, 0) }) == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    #[cfg(target_os = "linux")]
    fn fork_pid(bridge: &ProviderBridge) -> libc::pid_t {
        bridge
            .fork
            .try_lock()
            .expect("no live request holds the fork handle")
            .as_ref()
            .expect("a confined start keeps its fork handle")
            .pid()
            .get()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn hosted_socket_refuses_unsafe_or_overlong_paths_before_bind() {
        let bound = |path: &str| ProviderBridge::bind_hosted_socket(Path::new(path));
        let long = format!("/{}", "x".repeat(103));
        assert!(matches!(bound(&long), Err(BridgeError::Refused(_))));
        // Only the macOS box writes this path into a profile.
        let spaced = bound("/bad path/hosted.sock");
        assert_eq!(
            matches!(spaced, Err(BridgeError::Refused(_))),
            cfg!(target_os = "macos")
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_model_init_refresh_keeps_hosted_transport_identity() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let binary = build_confined_probe(&base, Path::new(""), "ok");
        let config = ProviderConfig {
            base_path: base.to_string_lossy().into_owned(),
            extra: serde_json::json!({"offers":[], "journal_dir":base.join("providers/model-provider/journal"), "runtime_provider_authority":committed_authority("model")}),
            ..Default::default()
        };
        let (bridge, sockets, vacant, mut update, listener) =
            ProviderBridge::spawn_confined_model(&CheckedExecutable::for_test(&binary), config)
                .await
                .unwrap();
        let addr = listener.local_addr().unwrap();
        let hosted = addr.as_pathname().unwrap();
        let socket = hosted.to_str().unwrap();
        assert_eq!(update.extra["runtime_hosted_socket"], socket);
        assert!(hosted.ends_with("hosted.sock"));
        assert_eq!(hosted.parent(), Path::new(&vacant[0]).parent());
        assert_eq!(
            fs::metadata(hosted).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let registry = super::super::ProviderRegistry::new();
        let bridge = Arc::new(bridge);
        bridge.register_local_model_ownership(&registry).await;
        registry.set_local_model_sockets(sockets, vacant).await;
        registry.set_hosted_model_socket(socket.into()).await;
        let provider = super::super::CapsuleProvider::with_scheme(bridge.clone(), "model");
        registry
            .register_sub_provider("model", Arc::new(provider))
            .await
            .unwrap();
        update
            .extra
            .as_object_mut()
            .unwrap()
            .remove("runtime_hosted_socket");
        let refreshed = registry
            .refresh_local_model_configuration(&update, false)
            .await
            .unwrap();
        assert_eq!(refreshed.extra["runtime_hosted_socket"], socket);
        let (pid, birth) = bridge
            .confined_model_identity()
            .expect("live Linux provider");
        assert_eq!(pid, fork_pid(&bridge) as u32);
        assert_eq!(
            super::super::local_model_broker::process_birth(pid),
            Some(birth)
        );
        // The probe speaks Init and Shutdown only. Check admission on its live bridge.
        let (mut request, binding) = hosted_create("request:linux");
        let run_id = model_run_id(&binding);
        assert_eq!(
            bridge.record_confined_model_run(&request).unwrap(),
            Some(run_id.clone())
        );
        request.as_object_mut().unwrap().remove("runtime_binding");
        assert!(matches!(bridge.record_confined_model_run(&request),
            Err(BridgeError::Provider { code, .. }) if code == "context_rejected"));
        bridge.settle_confined_model_run(&run_id, false, false);
        registry.unregister_sub_provider("model").await.unwrap();
        assert!(!hosted.exists());
        assert_eq!(bridge.confined_model_identity(), None);
        assert_eq!(bridge._local_provider_pid.load(Ordering::Acquire), 0);
        assert_eq!(bridge._local_provider_birth.load(Ordering::Acquire), 0);
    }

    /// Nobody can use the doors of a provider that is gone, and no door looks for it: its end closes them.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_doors_of_a_model_provider_close_when_it_ends() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let binary = build_confined_probe(&base, Path::new(""), "ok");
        let config = ProviderConfig {
            base_path: base.to_string_lossy().into_owned(),
            extra: serde_json::json!({"offers":[], "journal_dir":base.join("providers/model-provider/journal"), "runtime_provider_authority":committed_authority("model")}),
            ..Default::default()
        };
        let (bridge, _, vacant, _, _hosted_listener) =
            ProviderBridge::spawn_confined_model(&CheckedExecutable::for_test(&binary), config)
                .await
                .unwrap();
        assert_eq!(vacant.len(), MAX_LOCAL_MODEL_SLOTS);
        for door in &vacant {
            std::os::unix::net::UnixStream::connect(door).expect("open while it runs");
        }
        let wakes = wakes_while_nothing_happens().await;
        assert!(
            wakes <= FEW_WAKES,
            "{wakes} wake-ups beside a resting AI helper"
        );
        let (pid, _) = bridge.confined_model_identity().expect("it runs");
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            for door in &vacant {
                while std::os::unix::net::UnixStream::connect(door).is_ok() {
                    tokio::task::yield_now().await;
                }
            }
        })
        .await
        .expect("every door closes when the provider ended");
        assert_eq!(bridge.confined_model_identity(), None);
        let _ = bridge.shutdown().await;
    }

    /// Nobody goes without the AI helper because of a long name: it starts with
    /// the longest folder for temporary files that its sockets fit in, with one
    /// that is a byte longer, and with any other.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_model_starts_with_every_temporary_folder() {
        let short = tempfile::tempdir_in("/tmp").unwrap();
        let short = short.path().canonicalize().unwrap();
        let longest = 103 - "/em-123456/hosted.sock".len();
        for length in [longest, longest + 1, 200] {
            let folder = short.join("t".repeat(length - short.as_os_str().len() - 1));
            std::fs::create_dir(&folder).unwrap();
            assert_eq!(folder.as_os_str().len(), length);
            let name =
                "provider::bridge::tests::linux_model_init_refresh_keeps_hosted_transport_identity";
            let started = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env("TMPDIR", &folder)
                .output()
                .unwrap();
            assert!(started.status.success(), "{started:?}");
            assert!(
                String::from_utf8_lossy(&started.stdout).contains("1 passed"),
                "{started:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn model_provider_starts_when_the_signed_engine_row_is_removed() {
        let temp = tempfile::tempdir().unwrap();
        let binary = build_confined_probe(temp.path(), Path::new(""), "ok");
        let mut authority = committed_authority("model");
        authority.engine_rights.clear();
        assert_eq!(
            super::super::rights::admit_engine(&authority)
                .err()
                .unwrap(),
            "engine start refused: signed engine right is missing"
        );
        let confined = ProviderBridge::spawn_confined(
            "model-provider",
            &authority,
            &CheckedExecutable::for_test(&binary),
            &temp.path().join("model-root"),
            ProviderConfig::default(),
        )
        .await
        .unwrap();
        let pid = fork_pid(confined.bridge());
        assert!(!pid_gone(pid), "provider must remain alive after Init");
        confined.bridge().shutdown().await.unwrap();
        assert_pid_reaped(pid, "provider without engine rights");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn confined_start_answers_init_over_its_own_pipes() {
        let temp = tempfile::tempdir().unwrap();
        let binary = build_confined_probe(temp.path(), Path::new(""), "ok");
        let root = temp.path().join("did-root");
        let confined = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("confined start must answer Init: {error}"));
        let pid = fork_pid(confined.bridge());
        // Row 2: the child's fd 0 and fd 1 are its own pipes, and it inherited
        // nothing else.
        let fds = std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(
            fds.iter()
                .all(|fd| fd.parse::<i32>().is_ok_and(|fd| fd <= 2)),
            "the child sees only fds 0-2: {fds:?}"
        );
        let child_stdin = std::fs::read_link(format!("/proc/{pid}/fd/0")).unwrap();
        let child_stdout = std::fs::read_link(format!("/proc/{pid}/fd/1")).unwrap();
        let parent_stdin = std::fs::read_link("/proc/self/fd/0").unwrap();
        let parent_stdout = std::fs::read_link("/proc/self/fd/1").unwrap();
        assert!(child_stdin.to_string_lossy().starts_with("pipe:"));
        assert!(child_stdout.to_string_lossy().starts_with("pipe:"));
        assert_ne!(
            child_stdin, parent_stdin,
            "the child inherited the parent's stdin"
        );
        assert_ne!(
            child_stdout, parent_stdout,
            "the child inherited the parent's stdout"
        );
        let child_stderr = std::fs::read_link(format!("/proc/{pid}/fd/2")).unwrap();
        assert_eq!(
            child_stderr,
            Path::new("/dev/null"),
            "the confined child's standard error is /dev/null"
        );
        // Row 1: Shutdown is answered, the child exits, and the pid is reaped.
        confined.bridge().shutdown().await.unwrap();
        for _ in 0..250 {
            if pid_gone(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(pid_gone(pid), "the confined child was not reaped");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn refused_start_leaves_no_root_and_success_leaves_one() {
        use std::os::unix::fs::MetadataExt as _;
        let temp = tempfile::tempdir().unwrap();
        // Refused: a widened rule stops before the fork and removes the root.
        let widened = temp.path().join("widened-root");
        let mut authority = committed_authority("did");
        let storage = authority
            .rights
            .iter_mut()
            .find(|right| right.id == "storage")
            .unwrap();
        storage.rules = vec![r#"(allow file-read* file-write* (subpath "/"))"#.to_string()];
        let error = match ProviderBridge::spawn_confined(
            "did-provider",
            &authority,
            &CheckedExecutable::for_test(&temp.path().join("never-runs")),
            &widened,
            ProviderConfig::default(),
        )
        .await
        {
            Ok(_) => panic!("a widened declaration must refuse"),
            Err(error) => error,
        };
        assert_eq!(
            error.to_string(),
            "provider right \"storage\" rule text differs from the Runtime template"
        );
        assert!(!widened.exists(), "a refused start leaves no root");
        // Success: the root is 0700 and owned by the euid.
        let binary = build_confined_probe(temp.path(), Path::new(""), "ok");
        let root = temp.path().join("kept-root");
        let confined = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap();
        let metadata = std::fs::metadata(&root).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o700);
        assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
        confined.bridge().shutdown().await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn refused_start_never_runs_the_binary() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("ran");
        let program = temp.path().join("mark.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut authority = committed_authority("did");
        authority
            .rights
            .iter_mut()
            .find(|right| right.id == "storage")
            .unwrap()
            .rules = vec![r#"(allow file-read* file-write* (subpath "/"))"#.to_string()];
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &authority,
            &CheckedExecutable::for_test(&program),
            &temp.path().join("root"),
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "provider right \"storage\" rule text differs from the Runtime template"
        );
        assert!(!marker.exists(), "the provider binary never runs");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_reopened_storage_root_that_differs_from_the_checked_directory_is_refused() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let canary = temp.path().join("canary");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        let marker = root.join("started");
        let program = temp.path().join("mark.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let directory = open_directory(&root).unwrap();
        let info = stat_fd(directory.as_raw_fd()).unwrap();
        arm_checked_launch_swap(stat_dev(&info), stat_ino(&info), c"root.checked", c"canary");
        drop(directory);
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *CHECKED_LAUNCH_SWAP.lock().expect("checked launch") = None;
            }
        }
        let _clear = Clear;
        let error = match ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&program),
            &root,
            ProviderConfig::default(),
        )
        .await
        {
            Ok(confined) => {
                let _ = confined.bridge().shutdown().await;
                panic!(
                    "a reopened storage root that differs from the checked directory is refused"
                );
            }
            Err(error) => error,
        };
        assert_eq!(
            error.to_string(),
            "provider start is refused: the reopened storage root is not the checked directory",
            "a reopened storage root that differs from the checked directory is refused"
        );
        assert!(!marker.exists(), "the provider does not start");
        assert_eq!(std::fs::read(root.join("kept")).unwrap(), b"kept");
        assert_eq!(
            std::fs::symlink_metadata(&root).unwrap().mode() & 0o777,
            0o755,
            "the canary stays unchanged"
        );
    }

    #[cfg(target_os = "linux")]
    struct ClearLaunchedPid;

    #[cfg(target_os = "linux")]
    impl Drop for ClearLaunchedPid {
        fn drop(&mut self) {
            super::set_report_launched_pid(false);
        }
    }

    #[cfg(target_os = "linux")]
    fn report_launched_pid() -> ClearLaunchedPid {
        super::set_report_launched_pid(true);
        ClearLaunchedPid
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_init_leaves_no_live_child_and_no_zombie() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let pid_file = root.join("child.pid");
        let _report = report_launched_pid();
        let binary = build_confined_probe(temp.path(), &pid_file, "reject_init");
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, BridgeError::InitFailed(_)), "{error}");
        let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            pid_gone(pid),
            "an Init failure must reap the child: pid {pid} still visible"
        );
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn each_start_uses_its_own_root_and_plan() {
        let temp = tempfile::tempdir().unwrap();
        let root_a = temp.path().join("root-a");
        let root_b = temp.path().join("root-b");
        let mut pids = Vec::new();
        let _report = report_launched_pid();
        for root in [&root_a, &root_b, &root_a] {
            let pid_file = root.join("child.pid");
            let binary = build_confined_probe(temp.path(), &pid_file, "ok");
            let confined = ProviderBridge::spawn_confined(
                "did-provider",
                &committed_authority("did"),
                &CheckedExecutable::for_test(&binary),
                root,
                ProviderConfig::default(),
            )
            .await
            .unwrap_or_else(|error| panic!("start under {}: {error}", root.display()));
            assert!(root.is_dir(), "root_a.is_dir()");
            let pid = fork_pid(confined.bridge());
            // The child writes under its own root, so a plan inherited from the
            // previous start would leave this file absent.
            let recorded: libc::pid_t = std::fs::read_to_string(&pid_file)
                .unwrap_or_else(|error| {
                    panic!("the child writes under {}: {error}", root.display())
                })
                .trim()
                .parse()
                .unwrap();
            assert_eq!(recorded, pid, "the recorded pid is the launched child");
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
            assert!(
                status.lines().any(|line| line == "Seccomp:\t2"),
                "each start installs the filter: {status}"
            );
            assert!(
                status.lines().any(|line| line == "NoNewPrivs:\t1"),
                "each start sets no_new_privs: {status}"
            );
            pids.push(pid);
            confined.bridge().shutdown().await.unwrap();
            for _ in 0..250 {
                if pid_gone(pid) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(pid_gone(pid));
        }
        assert_ne!(pids[0], pids[1]);
        assert_ne!(pids[1], pids[2]);
        assert!(root_a.is_dir() && root_b.is_dir());
    }

    #[tokio::test]
    async fn symlink_at_the_storage_root_refuses_and_leaves_the_canary() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        let root = temp.path().join("root");
        std::os::unix::fs::symlink(&canary, &root).unwrap();
        #[cfg(target_os = "linux")]
        let binary = build_confined_probe(temp.path(), &canary.join("child.pid"), "ok");
        #[cfg(not(target_os = "linux"))]
        let binary = temp.path().join("never-runs");
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            std::fs::metadata(&canary).unwrap().mode() & 0o777,
            0o755,
            "the canary and its permissions stay unchanged"
        );
        assert_eq!(std::fs::read(canary.join("kept")).unwrap(), b"kept");
        assert!(
            !canary.join("child.pid").exists(),
            "the canary and its permissions stay unchanged"
        );
        assert!(
            error.to_string().contains("symlink"),
            "a symlink storage root must refuse: {error}"
        );
        assert!(std::fs::symlink_metadata(&root)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_init_removes_the_root_a_child_wrote_into() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let binary = build_confined_probe(temp.path(), &root.join("child.pid"), "reject_init");
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&binary),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, BridgeError::InitFailed(_)), "{error}");
        assert!(
            !root.exists(),
            "a failed Init removes the root this start created"
        );
    }

    #[test]
    fn an_armed_root_removes_the_tree_and_not_a_symlink_target() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let outside = temp.path().join("outside");
        std::fs::write(&outside, b"stay").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        drop(guard);
        assert!(!root.exists(), "a failed start removes the created root");
        assert_eq!(std::fs::read(&outside).unwrap(), b"stay");
    }

    #[test]
    fn a_group_writable_parent_is_refused_and_a_writable_root_keeps_its_canary() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o770)).unwrap();
        let root = parent.join("root");
        match create_storage_root(&root) {
            Ok(guard) => {
                drop(guard);
                panic!("a group-writable parent is refused before the storage root is created");
            }
            Err(error) => assert_eq!(
                error.to_string(),
                "provider start is refused: the storage root's parent is writable by group or other",
                "a group-writable parent is refused before the storage root is created"
            ),
        }
        assert!(
            !root.exists(),
            "a group-writable parent is refused before the storage root is created"
        );

        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let guard = create_storage_root(&root).unwrap();
        assert!(guard.armed, "this start creates the root");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o770)).unwrap();
        std::fs::write(root.join("canary"), b"kept").unwrap();
        let info = stat_fd(guard.directory.as_raw_fd()).unwrap();
        drop(guard);
        let kept = std::fs::read_dir(&parent).unwrap().any(|entry| {
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(opened) = open_directory(&entry.path()) else {
                return false;
            };
            let Ok(found) = stat_fd(opened.as_raw_fd()) else {
                return false;
            };
            same_directory(&found, &info)
                && std::fs::read(entry.path().join("canary")).ok().as_deref()
                    == Some(b"kept".as_slice())
        });
        assert!(
            kept,
            "cleanup preserves the canary inside a group-writable root"
        );
    }

    #[test]
    fn a_symlink_at_the_root_path_leaves_the_canary() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        let opened = temp.path().join("root.opened");
        std::fs::rename(&root, &opened).unwrap();
        std::os::unix::fs::symlink(&canary, &root).unwrap();
        drop(guard);
        assert_eq!(std::fs::read(canary.join("kept")).unwrap(), b"kept");
        assert_eq!(
            std::fs::symlink_metadata(&canary).unwrap().mode() & 0o777,
            0o755
        );
        assert!(
            !opened.exists(),
            "cleanup removes the directory this start opened"
        );
        assert!(std::fs::symlink_metadata(&root)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(root.join("kept")).unwrap(), b"kept");
    }

    #[test]
    fn a_renamed_root_is_removed_and_the_directory_at_the_old_name_stays() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        let opened = temp.path().join("root.opened");
        std::fs::rename(&root, &opened).unwrap();
        std::fs::rename(&canary, &root).unwrap();
        drop(guard);
        assert_eq!(std::fs::read(root.join("kept")).unwrap(), b"kept");
        assert_eq!(
            std::fs::symlink_metadata(&root).unwrap().mode() & 0o777,
            0o755,
            "the directory now at the old name stays"
        );
        assert!(
            !opened.exists(),
            "cleanup removes the opened directory and leaves the directory now at its old name"
        );
    }

    #[test]
    fn a_swap_during_cleanup_keeps_the_name_and_removes_the_opened_directory() {
        use std::os::unix::fs::MetadataExt;
        let _swap_tests = swap_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                *HELD_UNLINK_SWAP.lock().expect("held unlink swap") = None;
            }
        }
        let _clear = ClearSwap;
        let info = stat_fd(guard.directory.as_raw_fd()).unwrap();
        arm_held_unlink_swap(stat_dev(&info), stat_ino(&info), c"root.opened", c"canary");
        drop(guard);
        assert_eq!(std::fs::read(root.join("kept")).unwrap(), b"kept");
        assert_eq!(
            std::fs::symlink_metadata(&root).unwrap().mode() & 0o777,
            0o755
        );
        assert!(
            !temp.path().join("root.opened").exists(),
            "a swap during cleanup removes the opened directory and leaves the directory now at its old name"
        );
        let leftover = std::fs::read_dir(temp.path()).unwrap().any(|entry| {
            entry
                .ok()
                .and_then(|entry| entry.file_name().into_string().ok())
                .is_some_and(|name| name.starts_with(".elastos-held-"))
        });
        assert!(!leftover, "cleanup leaves no private name");
    }

    #[test]
    fn a_private_name_that_fails_the_identity_check_stays() {
        use std::os::unix::fs::MetadataExt;
        let _swap_tests = swap_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(temp.path().join("blocker"), b"block").unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        let info = stat_fd(guard.directory.as_raw_fd()).unwrap();
        arm_mismatch_swap(
            stat_dev(&info),
            stat_ino(&info),
            c"root.held",
            c"canary",
            c"blocker",
        );
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *MISMATCH_SWAP.lock().expect("mismatch swap") = None;
            }
        }
        let _clear = Clear;
        drop(guard);
        let kept = std::fs::read_dir(temp.path()).unwrap().any(|entry| {
            let Ok(entry) = entry else {
                return false;
            };
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".elastos-held-")
                && entry.metadata().unwrap().mode() & 0o777 == 0o755
        });
        assert!(
            kept,
            "a directory that failed the identity check stays under its private name"
        );
        assert_eq!(std::fs::read(temp.path().join("root")).unwrap(), b"block");
    }

    #[test]
    fn a_swap_of_the_private_name_keeps_the_directory_placed_there() {
        use std::os::unix::fs::MetadataExt;
        let _swap_tests = swap_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        let info = stat_fd(guard.directory.as_raw_fd()).unwrap();
        arm_private_unlink_swap(stat_dev(&info), stat_ino(&info), c"root.held", c"canary");
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *PRIVATE_UNLINK_SWAP.lock().expect("private unlink swap") = None;
            }
        }
        let _clear = Clear;
        drop(guard);
        assert!(
            root.is_dir(),
            "a swap of the private name keeps the directory that was placed there"
        );
        assert_eq!(
            std::fs::symlink_metadata(&root).unwrap().mode() & 0o777,
            0o755
        );
        assert!(!temp.path().join("root.held").exists());
    }

    /// A folder that a start leaves is removed through one open handle, in up to three
    /// tries. Each try sees what is there then, also on Linux, where a duplicate of the
    /// handle goes on at the place where the last list ended.
    #[test]
    fn every_look_through_one_open_folder_sees_all_its_names() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("wrote"), b"a").unwrap();
        let directory = open_directory(temp.path()).unwrap();
        for look in 1..=3 {
            let names = list_entries(&directory).unwrap();
            assert_eq!(names, [c"wrote".to_owned()], "look {look}");
        }
    }

    #[test]
    fn an_unopened_created_root_leaves_the_directory_now_at_its_name() {
        let _swap_tests = swap_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let canary = temp.path().join("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let parent = open_directory(temp.path()).unwrap();
        arm_unopened_swap(&parent, c"root", c"root.created", c"canary");
        struct Clear<'a> {
            root: &'a Path,
        }
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                *UNOPENED_SWAP.lock().expect("unopened root") = None;
                let _ = std::fs::set_permissions(self.root, std::fs::Permissions::from_mode(0o755));
            }
        }
        let _clear = Clear { root: &root };
        // Other tests can create roots while this process-wide hook is armed.
        // Both the unique fixture parent and the root name must match.
        let other = tempfile::tempdir().unwrap();
        let other_root = other.path().join("root");
        drop(create_storage_root(&other_root).unwrap());
        assert!(!other_root.exists(), "an unrelated root is cleaned up");
        let sibling = temp.path().join("other-root");
        drop(create_storage_root(&sibling).unwrap());
        assert!(!sibling.exists(), "an unrelated sibling is cleaned up");
        assert!(
            UNOPENED_SWAP.lock().expect("unopened root").is_some(),
            "the unopened-root swap stays armed for its fixture"
        );
        assert!(
            create_storage_root(&root).is_err(),
            "an unopened root must be refused"
        );
        assert!(
            root.is_dir(),
            "a directory this start never opened stays at the storage root name"
        );
        assert!(temp.path().join("root.created").is_dir());
    }

    #[test]
    fn a_swap_for_one_root_stays_armed_while_another_root_is_removed() {
        let _swap_tests = swap_test_lock();
        let temp = tempfile::tempdir().unwrap();
        let root_a = temp.path().join("root-a");
        let root_b = temp.path().join("root-b");
        std::fs::create_dir(&root_a).unwrap();
        std::fs::create_dir(&root_b).unwrap();
        std::fs::write(root_a.join("wrote"), b"a").unwrap();
        std::fs::write(root_b.join("wrote"), b"b").unwrap();
        std::fs::create_dir(temp.path().join("canary-a")).unwrap();
        let mut guard_a = create_storage_root(&root_a).unwrap();
        let mut guard_b = create_storage_root(&root_b).unwrap();
        guard_a.armed = true;
        guard_b.armed = true;
        let info = stat_fd(guard_a.directory.as_raw_fd()).unwrap();
        arm_held_unlink_swap(stat_dev(&info), stat_ino(&info), c"aside-a", c"canary-a");
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *HELD_UNLINK_SWAP.lock().expect("held unlink swap") = None;
            }
        }
        let _clear = Clear;
        drop(guard_b);
        assert!(
            held_unlink_swap_is_armed(),
            "a swap for one directory stays armed while another root is removed"
        );
        assert!(!root_b.exists());
        *HELD_UNLINK_SWAP.lock().expect("held unlink swap") = None;
        drop(guard_a);
    }

    #[tokio::test]
    async fn dropping_a_live_child_reaps_before_the_root_goes() {
        let _reap_tests = REAP_TEST_LOCK.lock().await;
        let pid = sleeping_reap_child();
        struct Release(libc::pid_t);
        impl Drop for Release {
            fn drop(&mut self) {
                if reap_hold_pid() == self.0 {
                    set_reap_hold_pid(0);
                    unsafe {
                        libc::kill(self.0, libc::SIGKILL);
                    }
                }
            }
        }
        set_reap_hold_pid(pid);
        let release = Release(pid);
        reset_reap_wait_started();
        let fork = match ForkChild::start(pid) {
            Ok(fork) => fork,
            Err(error) => {
                set_reap_hold_pid(0);
                unsafe { libc::kill(pid, libc::SIGKILL) };
                let mut status = 0;
                let _ = unsafe { libc::waitpid(pid, &mut status, 0) };
                panic!("the child could not be owned: {error}");
            }
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let mut created = create_storage_root(&root).unwrap();
        created.armed = true;
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        *bridge.fork.lock().await = Some(fork);
        let start = ConfinedStart {
            bridge: Some(bridge),
            root: created,
        };
        let root_path = root.clone();
        let watcher = std::thread::spawn(move || {
            let began = std::time::Instant::now();
            while !reap_wait_started() {
                if began.elapsed() > std::time::Duration::from_secs(5) {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let stayed = root_path.exists();
            set_reap_hold_pid(0);
            stayed
        });
        drop(start);
        let stayed = watcher.join().expect("the watcher finishes");
        set_reap_hold_pid(0);
        drop(release);
        assert!(stayed, "the root stays until the child is reaped");
        assert!(!root.exists(), "the root goes after the child is reaped");
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        assert_eq!(waited, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn a_disarmed_root_stays() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("wrote"), b"x").unwrap();
        let mut guard = create_storage_root(&root).unwrap();
        guard.armed = true;
        guard.disarm();
        drop(guard);
        assert!(root.join("wrote").is_file());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn r16_concurrent_shutdown_keeps_engine_until_protocol_completes() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) }
        }
        let (reader, mut reply) = tokio::io::duplex(4096);
        let (request, writer) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(reader), writer);
        *bridge.fork.lock().await = Some(ForkChild::start(pid).unwrap());
        let (owner, calls) =
            super::super::engine_owner::EngineOwner::release_sequence_for_test(vec![Ok(())]);
        bridge.tail.model_owner.set(owner).ok().unwrap();
        let first = bridge.shutdown();
        tokio::pin!(first);
        let mut request = tokio::io::BufReader::new(request);
        let mut line = String::new();
        tokio::select! {
            _ = &mut first => panic!("shutdown completed before its reply"),
            result = request.read_line(&mut line) => { result.unwrap(); }
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["op"],
            "shutdown"
        );
        let second = bridge.shutdown();
        tokio::pin!(second);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), &mut second)
                .await
                .is_err()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        reply.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
        first.await.unwrap();
        second.await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn r9_shutdown_retries_engine_cleanup_after_the_provider_is_reaped() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) }
        }
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        *bridge.fork.lock().await = Some(ForkChild::start(pid).unwrap());
        let (owner, calls) =
            super::super::engine_owner::EngineOwner::release_sequence_for_test(vec![
                Err("engine release refused: cleanup".into()),
                Ok(()),
            ]);
        bridge.tail.model_owner.set(owner).ok().unwrap();
        assert!(bridge
            .shutdown()
            .await
            .unwrap_err()
            .to_string()
            .contains("cleanup"));
        assert!(!bridge
            .shutdown_completed
            .load(std::sync::atomic::Ordering::Acquire));
        bridge.shutdown().await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        bridge.shutdown().await.unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn r9_unclean_shutdown_awaits_engine_owner_completion() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) }
        }
        let fork = ForkChild::start(pid).unwrap();
        let bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        *bridge.fork.lock().await = Some(fork);
        let (owner, entered, resume) =
            super::super::engine_owner::EngineOwner::release_barrier_for_test();
        bridge.tail.model_owner.set(owner).ok().unwrap();
        let shutdown = bridge.shutdown();
        tokio::pin!(shutdown);
        tokio::select! {
            _ = &mut shutdown => panic!("shutdown returned before engine release"),
            result = tokio::time::timeout(std::time::Duration::from_secs(2), entered) => result.unwrap().unwrap(),
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), &mut shutdown)
                .await
                .is_err()
        );
        resume.send(()).unwrap();
        assert!(
            shutdown.await.is_err(),
            "the broken provider transport remains an error"
        );
    }

    #[tokio::test]
    async fn a_second_shutdown_wait_reaps_before_it_returns() {
        let _reap_tests = REAP_TEST_LOCK.lock().await;
        let pid = sleeping_reap_child();
        struct Release(libc::pid_t);
        impl Drop for Release {
            fn drop(&mut self) {
                if reap_hold_pid() == self.0 {
                    set_reap_hold_pid(0);
                }
            }
        }
        set_reap_hold_pid(pid);
        let _release = Release(pid);
        let fork = match ForkChild::start(pid) {
            Ok(fork) => fork,
            Err(error) => {
                set_reap_hold_pid(0);
                unsafe { libc::kill(pid, libc::SIGKILL) };
                let mut status = 0;
                let _ = unsafe { libc::waitpid(pid, &mut status, 0) };
                panic!("the child could not be owned: {error}");
            }
        };
        let mut bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        bridge.tail.shutdown_timeout = std::time::Duration::from_millis(40);
        *bridge.fork.lock().await = Some(fork);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            if reap_hold_pid() == pid {
                set_reap_hold_pid(0);
            }
        });
        let _ = bridge.shutdown().await;
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        let reaped =
            waited == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD);
        let _ = releaser.join();
        assert!(reaped, "shutdown returns only after the child is reaped");
    }

    #[tokio::test]
    async fn unknown_component_key_is_refused_before_the_gate() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let error = ProviderBridge::spawn_confined(
            "ipfs-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&temp.path().join("never-runs")),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "provider start is refused: component key \"ipfs-provider\" is not one of did-provider, wallet-provider, model-provider"
        );
        assert!(!root.exists(), "the refused key creates no root");
    }

    #[test]
    fn only_the_confined_entry_makes_a_confined() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![root];
        let mut other = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                if path.ends_with("provider/bridge.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                if path.ends_with("provider/bridge_windows.rs") {
                    assert!(text.contains("pub async fn spawn_confined("));
                    assert!(
                        text.contains("Err(BridgeError::Refused(WINDOWS_PROVIDER_REFUSAL.into()))")
                    );
                    continue;
                }
                if text.contains("fn from_confined") || text.contains("Confined {") {
                    other.push(path);
                }
            }
        }
        assert!(
            other.is_empty(),
            "only bridge.rs constructs Confined: {other:?}"
        );
        let source = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/bridge.rs"),
        )
        .unwrap();
        let from_needle = concat!("pub ", "fn from_confined(confined: Confined, scheme");
        assert_eq!(source.matches(from_needle).count(), 1);
        let struct_needle = concat!(
            "pub struct Confined {\n    br",
            "idge: Arc<ProviderBridge>,"
        );
        assert_eq!(source.matches(struct_needle).count(), 1);
        assert!(!source.contains(concat!("impl From<ProviderBridge> ", "for Confined")));
        let start = source.find("pub async fn spawn_confined(").unwrap();
        let end = source[start..]
            .find("/// Admit only Runtime-selected private engine sockets")
            .map(|at| at + start)
            .expect("the confined start ends before the model path");
        let body = &source[start..end];
        assert!(
            !body.contains("ProviderBridge::spawn") && !body.contains("Self::spawn("),
            "the confined start has no unconfined fallback"
        );
        assert!(body.contains("super::os_entry::start_provider("));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_widened_right_refuses_and_starts_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("ran");
        let program = temp.path().join("mark.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().join("root");
        let mut authority = committed_authority("did");
        authority
            .rights
            .iter_mut()
            .find(|right| right.id == "storage")
            .unwrap()
            .rules = vec![r#"(allow file-read* file-write* (subpath "/"))"#.to_string()];
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &authority,
            &CheckedExecutable::for_test(&program),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("rule text differs from the Runtime template"));
        assert!(!marker.exists(), "the provider binary never runs");
        assert!(!root.exists(), "a refused start leaves no root");
    }

    #[cfg(elastos_unsupported_os_check)]
    #[tokio::test]
    async fn unsupported_os_confined_start_refuses_and_starts_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("ran");
        let program = temp.path().join("mark.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = temp.path().join("root");
        let error = ProviderBridge::spawn_confined(
            "did-provider",
            &committed_authority("did"),
            &CheckedExecutable::for_test(&program),
            &root,
            ProviderConfig::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "provider start is refused: this operating system has no confinement, so the provider binary does not start"
        );
        assert!(!marker.exists(), "the provider binary never runs");
        assert!(!root.exists(), "a refused start leaves no root");
    }

    #[cfg(unix)]
    #[test]
    fn a_chain_root_that_is_not_a_directory_names_what_to_do() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join("chain-provider"), b"not-a-directory").unwrap();
        let error = ProviderBridge::ensure_chain_provider_root(temp.path()).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("chain-provider"), "{text}");
        assert!(
            text.contains("Replace it with a directory you own"),
            "{text}"
        );
        assert!(text.contains("start Home again"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_chain_root_is_created_for_an_old_home() {
        let temp = TempDir::new().unwrap();
        ProviderBridge::ensure_chain_provider_root(temp.path()).unwrap();
        let meta = fs::symlink_metadata(temp.path().join("chain-provider")).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o7777, 0o700);
    }

    /// `AlreadyExists` is the race where two starts both saw a missing root.
    /// A foreign owner cannot be planted here without extra privileges.
    #[cfg(unix)]
    #[test]
    fn a_raced_chain_root_is_accepted_only_when_it_is_ours() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("chain-provider");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        ProviderBridge::create_chain_provider_root(&root).unwrap();

        fs::remove_dir(&root).unwrap();
        fs::write(&root, b"not-a-directory").unwrap();
        let text = ProviderBridge::create_chain_provider_root(&root)
            .unwrap_err()
            .to_string();
        assert!(text.contains("chain-provider"), "{text}");
        assert!(text.contains("directory"), "{text}");

        fs::remove_file(&root).unwrap();
        std::os::unix::fs::symlink("elsewhere", &root).unwrap();
        let text = ProviderBridge::create_chain_provider_root(&root)
            .unwrap_err()
            .to_string();
        assert!(text.contains("chain-provider"), "{text}");
        assert!(text.contains("0700"), "{text}");

        fs::remove_file(&root).unwrap();
        // The old helper used create_dir_all and left the umask mode. This
        // row does not force 0700 before the accept.
        fs::create_dir_all(&root).unwrap();
        let created = fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o7777;
        assert_eq!(
            created, 0o755,
            "umask 022 leaves the old helper directory at 0755"
        );
        ProviderBridge::ensure_chain_provider_root(temp.path()).unwrap();
        assert_eq!(
            fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o7777,
            0o700,
            "an older 0755 directory is tightened on the opened handle"
        );

        fs::set_permissions(&root, fs::Permissions::from_mode(0o2700)).unwrap();
        let planted = fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o7777;
        assert_eq!(
            planted, 0o2700,
            "the setgid bit has to be stored to prove the full mode word"
        );
        ProviderBridge::ensure_chain_provider_root(temp.path()).unwrap();
        ProviderBridge::create_chain_provider_root(&root).unwrap();
        assert_eq!(
            fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o7777,
            0o700,
            "a setgid directory is tightened to 0700"
        );

        fs::remove_dir(&root).unwrap();
        let good = temp.path().join("good-chain-root");
        fs::create_dir(&good).unwrap();
        fs::set_permissions(&good, fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&good, &root).unwrap();
        for refused in [
            ProviderBridge::ensure_chain_provider_root(temp.path()),
            ProviderBridge::create_chain_provider_root(&root),
        ] {
            let text = refused.unwrap_err().to_string();
            assert!(
                text.contains("chain-provider") && text.contains("0700"),
                "{text}"
            );
        }
    }

    #[test]
    fn an_early_exit_names_each_omitted_optional_library() {
        let named = ProviderBridge::early_exit_detail(
            &BridgeError::ProcessExited,
            &["omitted library libm.so.6, tried /lib/libm.so.6".to_string()],
        );
        assert!(named.contains("libm.so.6"), "{named}");
        assert!(named.contains("omitted library"), "{named}");
        assert!(
            !named.contains("refused"),
            "an omitted optional library is not a refusal: {named}"
        );
        assert_eq!(
            ProviderBridge::early_exit_detail(&BridgeError::ProcessExited, &[]),
            "provider process exited unexpectedly"
        );
        let broken = ProviderBridge::early_exit_detail(
            &BridgeError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "broken pipe",
            )),
            &["omitted library libgcc_s.so.1, tried /lib/libgcc_s.so.1".to_string()],
        );
        assert!(broken.contains("libgcc_s.so.1"), "{broken}");
        assert!(broken.contains("omitted library"), "{broken}");
        let other = ProviderBridge::early_exit_detail(
            &BridgeError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")),
            &["omitted library libgcc_s.so.1, tried /lib/libgcc_s.so.1".to_string()],
        );
        assert!(!other.contains("omitted library"), "{other}");
    }

    #[test]
    fn chain_operator_settings_are_the_closed_list() {
        let settings = chain_operator_settings_from(|key| match key {
            "BASE_RPC_URL" => Some("https://base.example.test".to_string()),
            "BITCOIN_RPC_PASSWORD" => Some("secret-value".to_string()),
            "BITCOIN_REST_URL" => Some(String::new()),
            "ELASTOS_TLS_PQ" => Some("off".to_string()),
            "OTHER" => Some("no".to_string()),
            _ => None,
        });
        let object = settings.as_object().unwrap();
        assert_eq!(
            object.get("BASE_RPC_URL").and_then(|value| value.as_str()),
            Some("https://base.example.test")
        );
        assert_eq!(
            object
                .get("BITCOIN_RPC_PASSWORD")
                .and_then(|value| value.as_str()),
            Some("secret-value")
        );
        assert_eq!(
            object
                .get("ELASTOS_TLS_PQ")
                .and_then(|value| value.as_str()),
            Some("off")
        );
        assert!(object.get("BITCOIN_REST_URL").is_none());
        assert!(object.get("OTHER").is_none());
        assert_eq!(object.len(), 3);
        let source = include_str!("bridge.rs");
        let function = source
            .split("fn chain_operator_settings_from")
            .nth(1)
            .unwrap();
        let body = &function[..function.find("\nfn ").unwrap_or(function.len())];
        assert!(!body.contains("tracing") && !body.contains("eprintln") && !body.contains("log::"));
    }

    /// An answer over the limit, or one that is no text, ends the pipe. What
    /// comes behind it is the answer to nobody's question.
    #[tokio::test]
    async fn the_rest_of_an_answer_that_is_too_long_answers_no_other_request() {
        const LIMIT: usize = 64;
        let whole = r#"{"status":"ok","data":1}"#;
        let next = "{\"status\":\"ok\",\"data\":\"next\"}\n";
        let padded = format!("{whole:<LIMIT$}{next}").into_bytes();
        let long = format!("{:<LIMIT$}{next}", r#"{"status":"ok","data":""#).into_bytes();
        let split = [&[b' '; LIMIT - 1][..], "ä".as_bytes(), next.as_bytes()].concat();
        let no_text = [b"\xff\n", next.as_bytes()].concat();
        for said in [padded, long, split, no_text] {
            let sink = tokio::io::sink();
            let bridge = ProviderBridge::from_io(std::io::Cursor::new(said), sink);
            bridge.answer_max.get_or_init(|| LIMIT as u64);
            let ask = serde_json::json!({"op": "read"});
            for _ in 0..2 {
                let refused = bridge
                    .send_raw(&ask)
                    .await
                    .map_err(|error| error.to_string());
                let refused = ProviderError::Provider(refused.unwrap_err());
                assert!(is_bridge_transport_failure(&refused), "{refused}");
            }
        }
        // One that fills its room is an answer, and the next one comes after it.
        let fits = format!("{whole:<width$}\n{next}", width = LIMIT - 1);
        let sink = tokio::io::sink();
        let bridge = ProviderBridge::from_io(std::io::Cursor::new(fits), sink);
        bridge.answer_max.get_or_init(|| LIMIT as u64);
        for data in [serde_json::json!(1), serde_json::json!("next")] {
            let ask = serde_json::json!({"op": "read"});
            assert_eq!(bridge.send_raw(&ask).await.unwrap()["data"], data);
        }
    }

    /// A pipe that says an error and goes on, as the one of a key keeper does.
    #[tokio::test]
    async fn an_error_of_the_pipe_itself_leaves_it_open() {
        struct Pipe(Vec<std::io::Result<&'static [u8]>>);
        impl tokio::io::AsyncRead for Pipe {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                into: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                let said = self.0.pop().unwrap_or(Ok(b""));
                std::task::Poll::Ready(said.map(|text| into.put_slice(text)))
            }
        }
        use std::io::ErrorKind::{BrokenPipe, InvalidData};
        for why in [BrokenPipe, InvalidData] {
            let said = vec![Ok(&b"{\"status\":\"ok\"}\n"[..]), Err(why.into())];
            let bridge =
                ProviderBridge::from_io(tokio::io::BufReader::new(Pipe(said)), tokio::io::sink());
            let ask = serde_json::json!({"op": "read"});
            assert!(bridge.send_raw(&ask).await.is_err(), "{why}");
            assert_eq!(bridge.send_raw(&ask).await.unwrap()["status"], "ok");
        }
    }

    #[test]
    fn transport_failure_is_only_an_exited_process_or_pipe_io() {
        let carried = |error: BridgeError| ProviderError::Provider(error.to_string());
        assert!(is_bridge_transport_failure(&carried(
            BridgeError::ProcessExited
        )));
        assert!(is_bridge_transport_failure(&carried(BridgeError::Io(
            std::io::Error::from(std::io::ErrorKind::BrokenPipe)
        ))));
        assert!(!is_bridge_transport_failure(&carried(BridgeError::Timeout)));
        assert!(!is_bridge_transport_failure(&carried(
            BridgeError::Provider {
                code: "not_ready".into(),
                message: "I/O error: inside the provider".into(),
            }
        )));
        assert!(!is_bridge_transport_failure(&ProviderError::NoProvider(
            "public-ipfs".into()
        )));
        assert!(!is_bridge_transport_failure(&carried(
            BridgeError::DispatchRefused("Browser web access has stopped".into())
        )));
    }

    /// A request its dispatch fence refuses leaves the provider untouched, so
    /// it is never a transport failure (no respawn).
    #[tokio::test]
    async fn a_dispatch_fence_refusal_is_not_a_transport_failure() {
        let (client_read, _server_write) = tokio::io::duplex(4096);
        let (_server_read, client_write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);
        let fence = super::super::dispatch::DispatchFence::new(|| Ok(()));
        fence.revoke().await;
        let error = fence
            .scope(bridge.send_raw(&serde_json::json!({"op": "ensure_started"})))
            .await
            .unwrap_err();
        assert!(matches!(error, BridgeError::DispatchRefused(_)), "{error}");
        // As CapsuleProvider carries it.
        let carried = ProviderError::Provider(error.to_string());
        assert!(!is_bridge_transport_failure(&carried), "{carried}");
    }

    /// A caller that goes away before its answer leaves no authority behind,
    /// whether its request still waits for the pipe or was sent already.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn cancelled_send_raw_settles_confined_run_immediately() {
        let (bridge, mut provider) = hosted_bridge();
        let bindings = || bridge.hosted_run_bindings.lock().unwrap().len();
        let matches = |binding: &RuntimeCreateBinding| {
            bridge.confined_model_run_matches(
                &binding.offer_id,
                &model_run_id(binding),
                &binding.request_id,
            )
        };
        let mut line = String::new();

        // Cancelled while it waits for the pipe.
        let (request, queued) = hosted_create("request:cancelled-queued");
        let io = bridge.io.lock().await;
        {
            let mut call = std::pin::pin!(bridge.send_raw(&request));
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    std::future::Future::poll(call.as_mut(), cx).is_pending()
                ))
                .await
            );
            assert_eq!(bindings(), 1);
        }
        assert_eq!(bindings(), 0, "the drop itself settles the run");
        drop(io);
        // The detached write still drains its answer and revives nothing.
        provider.read_line(&mut line).await.unwrap();
        assert!(!matches(&queued));
        provider
            .get_mut()
            .write_all(b"{\"status\":\"ok\"}\n")
            .await
            .unwrap();

        // Cancelled after it was sent, while the provider still thinks.
        let (request, sent) = hosted_create("request:cancelled-inflight");
        {
            let mut call = std::pin::pin!(bridge.send_raw(&request));
            line.clear();
            tokio::select! {
                read = provider.read_line(&mut line) => assert!(read.unwrap() > 0),
                reply = &mut call => panic!("the provider has not answered: {reply:?}"),
            }
            while !matches(&sent) {
                assert!(
                    std::future::poll_fn(|cx| std::task::Poll::Ready(
                        std::future::Future::poll(call.as_mut(), cx).is_pending()
                    ))
                    .await
                );
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(bindings(), 0, "the drop itself settles the run");
        assert!(!matches(&sent));
        provider
            .get_mut()
            .write_all(b"{\"status\":\"ok\"}\n")
            .await
            .unwrap();

        // An answer that is no yes to this run gives it nothing.
        let (request, bogus) = hosted_create("request:protocol-invalid");
        let answer = async {
            line.clear();
            provider.read_line(&mut line).await.unwrap();
            provider.get_mut().write_all(b"{}\n").await.unwrap();
        };
        let (reply, ()) = tokio::join!(bridge.send_raw(&request), answer);
        assert_eq!(reply.unwrap(), serde_json::json!({}));
        assert_eq!(bindings(), 0);
        let run_id = model_run_id(&bogus);
        for (answer, yes) in [
            (serde_json::json!({"status":"ok"}), true),
            (serde_json::json!({"status":"unknown"}), false),
            (serde_json::json!({"status":"ok","data":{}}), false),
            (
                serde_json::json!({"status":"ok","data":{"run_id":"wrong","status":"running"}}),
                false,
            ),
            (
                serde_json::json!({"status":"ok","data":{"run_id":run_id,"status":"completed"}}),
                false,
            ),
            (
                serde_json::json!({"status":"ok","data":{"run_id":run_id,"status":"running"}}),
                true,
            ),
        ] {
            assert_eq!(confined_run_accepted(&answer, &run_id), yes, "{answer}");
        }

        // Two callers with the same run: the one that was sent goes away, and
        // the one that still waits holds no authority yet.
        let (request, twice) = hosted_create("request:duplicate-attempt");
        let run_id = model_run_id(&twice);
        for _ in 0..2 {
            let recorded = bridge.record_confined_model_run(&request).unwrap();
            assert_eq!(recorded.as_ref(), Some(&run_id));
        }
        let mut runs = bridge.hosted_run_bindings.lock().unwrap();
        runs.get_mut(&run_id).unwrap().dispatched = true;
        drop(runs);
        assert!(matches(&twice));
        bridge.settle_confined_model_run(&run_id, false, true);
        assert!(!matches(&twice));
        assert_eq!(bindings(), 1);
        bridge.settle_confined_model_run(&run_id, true, true);
        assert!(matches(&twice), "an accepted run may act");
        bridge.retire_terminal_model_run(&serde_json::json!({
            "status":"ok", "data":{"run_id":run_id,"status":"completed"}
        }));
        assert_eq!(bindings(), 0);
    }

    #[cfg(unix)]
    struct DropCount(Arc<std::sync::atomic::AtomicUsize>);

    #[cfg(unix)]
    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Release);
        }
    }

    /// A bridge whose provider answers every line with a yes once `answers`
    /// is there, and two brokers that end only when they are stopped.
    #[cfg(unix)]
    async fn bridge_with_brokers(
        answers: Arc<tokio::sync::Notify>,
    ) -> (ProviderBridge, Arc<std::sync::atomic::AtomicUsize>) {
        let (client_read, mut server_write) = tokio::io::duplex(4096);
        let (server_read, client_write) = tokio::io::duplex(4096);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(client_read), client_write);
        tokio::spawn(async move {
            answers.notified().await;
            let mut reader = tokio::io::BufReader::new(server_read);
            let mut line = String::new();
            while reader.read_line(&mut line).await.is_ok_and(|read| read > 0) {
                let _ = server_write.write_all(b"{\"status\":\"ok\"}\n").await;
                line.clear();
            }
        });
        let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..2 {
            let mark = DropCount(dropped.clone());
            bridge
                ._local_brokers
                .lock()
                .await
                .0
                .push(tokio::spawn(async move {
                    let _mark = mark;
                    std::future::pending::<()>().await;
                }));
        }
        (bridge, dropped)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_bridge_shutdown_stays_shutting_down_and_stops_brokers_before_shut_down() {
        let answers = Arc::new(tokio::sync::Notify::new());
        let (bridge, dropped) = bridge_with_brokers(answers.clone()).await;
        let done = || bridge.shutdown_completed.load(Ordering::Acquire);

        let wait = std::time::Duration::from_millis(15);
        assert!(tokio::time::timeout(wait, bridge.shutdown()).await.is_err());
        assert!(!done(), "a cancelled shutdown is not a finished one");

        answers.notify_one();
        bridge.shutdown().await.unwrap();
        assert_eq!(dropped.load(Ordering::Acquire), 2);
        assert!(done());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_broker_stop_retains_remaining_brokers_and_recovers_on_retry() {
        let answers = Arc::new(tokio::sync::Notify::new());
        answers.notify_one();
        let (bridge, dropped) = bridge_with_brokers(answers).await;
        {
            let mut stop = std::pin::pin!(bridge.stop_local_brokers());
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    std::future::Future::poll(stop.as_mut(), cx).is_pending()
                ))
                .await
            );
        }
        assert_eq!(
            bridge._local_brokers.lock().await.0.len(),
            2,
            "a cancelled stop keeps the brokers that have not ended"
        );
        bridge.shutdown().await.unwrap();
        assert_eq!(dropped.load(Ordering::Acquire), 2);
        assert!(bridge._local_brokers.lock().await.0.is_empty());
    }
}

#[cfg(test)]
#[path = "worker_ready_tests.rs"]
mod worker_ready_tests;
