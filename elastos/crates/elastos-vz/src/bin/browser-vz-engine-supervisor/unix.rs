use std::ffi::{CStr, CString, OsStr};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process;
// On Linux only the linux module runs host programs (crosvm, its backend).
#[cfg(any(target_os = "macos", test))]
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Arc, Once, OnceLock,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use elastos_common::{
    CapsuleManifest, CapsuleRole, CapsuleType, MicroVmConfig, Permissions, ResourceLimits,
    SCHEMA_V1,
};
use elastos_compute::CapsuleHandle;
#[cfg(not(target_os = "linux"))]
use elastos_compute::ComputeProvider;
#[cfg(not(target_os = "linux"))]
use elastos_vz::VzProvider;
use elastos_vz::{VmConfig, VzConfig};
#[cfg(target_os = "macos")]
use elastos_vz::HeldBrowserBoot;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod linux;
use hmac::{Hmac, Mac};
#[cfg(target_os = "linux")]
use linux::CrosvmBrowserProvider as VzProvider;
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tracing_subscriber::{fmt, EnvFilter};

/// Serializes every child fork-through-exec with every lock descriptor close.
/// Keep this section limited to Command::spawn: prepare commands beforehand,
/// and drop commands, owners and lock files after releasing the gate. pre_exec
/// callbacks use only async-signal-safe syscalls and never acquire this mutex.
static SPAWN_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

trait SpawnGated {
    fn spawn_gated(&mut self) -> std::io::Result<process::Child>;
}

impl SpawnGated for process::Command {
    fn spawn_gated(&mut self) -> std::io::Result<process::Child> {
        let _gate = SPAWN_GATE.lock().unwrap_or_else(|error| error.into_inner());
        // Rust's Unix spawn waits on its CLOEXEC error channel until exec or
        // failed-child reaping; its posix_spawn path also completes exec first.
        self.spawn()
    }
}

/// Every local copy of a flock description closes under the spawn gate,
/// including temporary duplicates and files on early-return/error paths.
#[derive(Debug)]
struct LockFile(Option<File>);

impl LockFile {
    #[cfg_attr(test, track_caller)]
    fn new(file: File) -> Self {
        #[cfg(all(test, target_os = "linux"))]
        linux::tests::record_lock_open(&file, std::panic::Location::caller());
        Self(Some(file))
    }

    #[cfg(target_os = "linux")]
    fn try_clone(&self) -> std::io::Result<Self> {
        self.0
            .as_ref()
            .expect("open lock file")
            .try_clone()
            .map(Self::new)
    }
}

impl std::ops::Deref for LockFile {
    type Target = File;

    fn deref(&self) -> &File {
        self.0.as_ref().expect("open lock file")
    }
}

impl AsRawFd for LockFile {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_ref().expect("open lock file").as_raw_fd()
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        let _gate = SPAWN_GATE.lock().unwrap_or_else(|error| error.into_inner());
        #[cfg(all(test, target_os = "linux"))]
        linux::tests::record_lock_drop(self);
        drop(self.0.take());
    }
}

// Chromium allows up to 128 sockets per proxy, and pre-opened idle streams
// count against the slot pool, so the web bridge must not starve page loads.
const WEB_EGRESS_MAX_SESSIONS: usize = 128;
const MEDIA_EGRESS_MAX_SESSIONS: usize = 16;
const OPEN_REQUEST_ENV: &str = "ELASTOS_BROWSER_VM_OPEN_REQUEST";
const VZ_TRANSPORT_AUTHORITY_SCHEMA: &str = "elastos.browser.vz-transport-authority/v1";
const VZ_TRANSPORT_SECRET_SCHEMA: &str = "elastos.browser.vz-transport-secret/v1";
const VZ_LAUNCH_SETTLEMENT_SCHEMA: &str = "elastos.browser.vz-launch-settlement/v1";
const VZ_MEDIA_DIAGNOSTIC_SCHEMA: &str = "elastos.browser.media-diagnostic/v1";
const DEFAULT_CONTROL_PORT: u32 = 19092;
const TURN_PORT_ABSENCE_BUDGET: Duration = Duration::from_secs(3);
const CLEANUP_ATTEMPT_BUDGET: Duration = Duration::from_secs(30);
/// Limit for a host-side startup step that has no configured limit of its own.
const STARTUP_ATTEMPT_BUDGET: Duration = Duration::from_secs(30);
/// A guest step with its own configured limit (transport bootstrap, page
/// open) is observed for that limit plus this margin, so the step's own
/// timeout reports the failure, not the observer (#90: the page open takes
/// 32-33 s on a Jetson SD card).
const STARTUP_STEP_GRACE: Duration = Duration::from_secs(5);
/// The last launch's startup stages with wall-clock times, beside the VM
/// state, replaced by each launch so a slow or failed open can be read after
/// cleanup.
const LAUNCH_TRACE_LOG: &str = "last-launch-trace.log";
const LAUNCH_TRACE_MAX_LINES: usize = 256;
const CLEANUP_RETRY_INTERVAL: Duration = Duration::from_millis(250);
const TURN_PORT_ABSENCE_POLL: Duration = Duration::from_millis(50);
const DEFAULT_PROFILE_DISK_MIB: u64 = 2048;
const UNIX_SOCKET_PATH_BUDGET: usize = 100;
const EGRESS_COPY_BUFFER_BYTES: usize = 256 * 1024;
const MAX_CONTROL_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_CONTROL_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONTROL_HTTP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_GUEST_CONTROL_ERROR_CHARS: usize = 512;
const MAX_SETTLEMENT_MESSAGE_CHARS: usize = 2 * 1024;
const DEFAULT_CONTROL_PROXY_REQUEST_TIMEOUT_MS: u32 = 120_000;
const DEFAULT_PROFILE_FLUSH_TIMEOUT_MS: u32 = 30_000;
const DISPLAY_MODE_BOOT_ARG: &str = "elastos.browser_display_mode";
const DISPLAY_WIDTH_BOOT_ARG: &str = "elastos.browser_width";
const DISPLAY_HEIGHT_BOOT_ARG: &str = "elastos.browser_height";
const PRODUCT_STREAM_WIDTH: u64 = 1920;
const PRODUCT_STREAM_HEIGHT: u64 = 1080;
const DISK_LIFETIME_LOCK_SUFFIX: &str = ".lifetime.lock";
const LEGACY_VZ_CONFIGURATION_KEYS: [&str; 14] = [
    "ELASTOS_BROWSER_VM_ICE_SERVER",
    "ELASTOS_BROWSER_VM_ICE_SERVERS_JSON",
    "ELASTOS_BROWSER_VM_ICE_USERNAME",
    "ELASTOS_BROWSER_VM_ICE_CREDENTIAL",
    "ELASTOS_BROWSER_VM_ICE_TRANSPORT_POLICY",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_HOST_IPV4",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_GUEST_IPV4",
    "ELASTOS_BROWSER_VM_MEDIA_RELAY_PREFIX",
    "ELASTOS_BROWSER_VM_HIBERNATION",
    "ELASTOS_BROWSER_VM_HIBERNATION_DIR",
    "ELASTOS_BROWSER_VM_HIBERNATION_MAX_ENTRIES",
    "ELASTOS_BROWSER_VM_HIBERNATION_MAX_AGE_SECS",
    "ELASTOS_BROWSER_VM_DISABLE_EGRESS_BRIDGE",
    "ELASTOS_BROWSER_VM_RELAY_PORT",
];
const VZ_AUTHORITY_BOOT_ARG_PREFIXES: [&str; 4] = [
    "elastos.browser_vz_transport=",
    "elastos.browser_bootstrap_port=",
    "elastos.browser_relay_port=",
    "elastos.browser_ice_config_hex=",
];

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--host-capabilities") {
        #[cfg(target_os = "linux")]
        let host_reason = linux::host_unavailable_reason();
        #[cfg(not(target_os = "linux"))]
        let host_reason = (!host_supported()).then_some("host_unsupported");
        let entitled = std::env::current_exe()
            .ok()
            .is_some_and(|path| verify_virtualization_entitlement(&path).is_ok());
        println!(
            "{}",
            json!({
                "schema": "elastos.browser.vm-host-capabilities/v1",
                "available": host_reason.is_none() && entitled,
                "reason": host_reason.or_else(|| (!entitled).then_some("preparation_required")),
            })
        );
        return;
    }
    init_tracing();
    if let Err(error) = run().await {
        emit_stderr_line(&error);
        process::exit(1);
    }
}

fn host_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::host_supported()
    }
    #[cfg(not(target_os = "linux"))]
    {
        elastos_vz::is_supported()
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn,vm_console=info"));
    let _ = fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

#[derive(Debug, Clone)]
struct VzLaunchIdentity {
    binding_hash: Value,
    generation: Value,
    page_id: Value,
    vm_id: Value,
    stream_id: Value,
    media_stream_id: Value,
}

impl VzLaunchIdentity {
    fn from_launch(launch: &Value) -> Self {
        Self {
            binding_hash: launch
                .pointer("/transport_authority/binding_hash")
                .cloned()
                .unwrap_or(Value::Null),
            generation: launch
                .get("lifecycle_generation")
                .cloned()
                .unwrap_or(Value::Null),
            page_id: launch.get("page_id").cloned().unwrap_or(Value::Null),
            vm_id: launch.get("vm_id").cloned().unwrap_or(Value::Null),
            stream_id: launch.get("stream_id").cloned().unwrap_or(Value::Null),
            media_stream_id: launch
                .pointer("/transport_authority/media/stream_id")
                .cloned()
                .unwrap_or(Value::Null),
        }
    }
}

fn did_not_act_settlement(identity: &VzLaunchIdentity, message: impl AsRef<str>) -> String {
    serde_json::to_string(&json!({
        "schema": VZ_LAUNCH_SETTLEMENT_SCHEMA,
        "state": "did_not_act",
        "message": bounded_message(message.as_ref()),
        "binding_hash": identity.binding_hash,
        "generation": identity.generation,
        "page_id": identity.page_id,
        "vm_id": identity.vm_id,
        "stream_id": identity.stream_id,
        "media_stream_id": identity.media_stream_id,
        "effects": {
            "session_directory": false,
            "control_socket": false,
            "ordinary_stream_bridge": false,
            "media_stream_bridge": false,
            "turn_process": false,
            "supervisor_child": false,
            "vm": false,
        },
        "absence": {
            "child_absent": true,
            "supervisor_child_absent": true,
            "control_socket_absent": true,
            "route_absent": true,
            "turn_listener_absent": true,
            "turn_relay_ports_absent": true,
            "ordinary_stream_bridge_absent": true,
            "media_stream_bridge_absent": true,
            "session_directory_absent": true,
            "vm_absent": true,
        },
    }))
    .unwrap_or_else(|_| unbound_launch_error("exact did_not_act settlement serialization failed"))
}

fn bounded_message(message: &str) -> String {
    message.chars().take(MAX_SETTLEMENT_MESSAGE_CHARS).collect()
}

fn unbound_launch_error(message: impl AsRef<str>) -> String {
    format!(
        "Browser VZ launch validation failed before exact identity validation: {}",
        bounded_message(message.as_ref())
    )
}

struct VzLaunchOwner {
    identity: VzLaunchIdentity,
    paths: LaunchPaths,
    transport: VzTransportLaunch,
    acquired_paths: AcquiredLaunchPaths,
    session_directory: bool,
    control_socket: bool,
    ordinary_stream_bridge: bool,
    media_stream_bridge: bool,
    turn_process: bool,
    vm: bool,
    control_proxy_spawned: bool,
    vm_start_dispatched: bool,
    vm_absence_proved: bool,
    vm_cleanup: Option<tokio::task::JoinHandle<String>>,
    vm_terminal_observed: bool,
    vm_release: Option<tokio::task::JoinHandle<bool>>,
    vm_release_proved: bool,
    startup: Option<tokio::task::JoinHandle<Result<StartupValue, String>>>,
    startup_indeterminate: bool,
    ordinary_bridge_absence_proved: bool,
    media_bridge_absence_proved: bool,
    control_proxy_absence_proved: bool,
    turn_cleanup: TurnCleanupEvidence,
    turn_ports_may_be_owned: bool,
    provider: Option<Arc<VzProvider>>,
    handle: Option<CapsuleHandle>,
    shutdown: Option<Arc<AtomicBool>>,
    ordinary_bridge: Option<tokio::task::JoinHandle<bool>>,
    media_bridge: Option<tokio::task::JoinHandle<bool>>,
    control_proxy: Option<thread::JoinHandle<bool>>,
    launch_rootfs: Option<PreparedLaunchRootfs>,
    profile_disk: Option<PreparedBrowserProfileDisk>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "One sequential startup task owns one result; keeping CapsuleHandle inline avoids a separate allocation"
)]
enum StartupValue {
    Unit,
    Handle(CapsuleHandle),
    Json(Value),
}

impl StartupValue {
    fn into_handle(self) -> Result<CapsuleHandle, String> {
        match self {
            Self::Handle(handle) => Ok(handle),
            _ => Err("invalid native load result".to_string()),
        }
    }
    fn into_json(self) -> Result<Value, String> {
        match self {
            Self::Json(value) => Ok(value),
            _ => Err("invalid native guest result".to_string()),
        }
    }
}

enum TurnCleanupEvidence {
    NotStarted,
    Owned(LaunchTurn),
    AbsenceProved,
    Indeterminate,
}

impl VzLaunchOwner {
    fn new(identity: VzLaunchIdentity, paths: LaunchPaths, transport: VzTransportLaunch) -> Self {
        Self {
            identity,
            paths,
            transport,
            acquired_paths: AcquiredLaunchPaths::default(),
            session_directory: false,
            control_socket: false,
            ordinary_stream_bridge: false,
            media_stream_bridge: false,
            turn_process: false,
            vm: false,
            control_proxy_spawned: false,
            vm_start_dispatched: false,
            vm_absence_proved: false,
            vm_cleanup: None,
            vm_terminal_observed: false,
            vm_release: None,
            vm_release_proved: false,
            startup: None,
            startup_indeterminate: false,
            ordinary_bridge_absence_proved: false,
            media_bridge_absence_proved: false,
            control_proxy_absence_proved: false,
            turn_cleanup: TurnCleanupEvidence::NotStarted,
            turn_ports_may_be_owned: false,
            provider: None,
            handle: None,
            shutdown: None,
            ordinary_bridge: None,
            media_bridge: None,
            control_proxy: None,
            launch_rootfs: None,
            profile_disk: None,
        }
    }

    #[cfg(test)]
    async fn settle_failure(&mut self, message: impl AsRef<str>) -> String {
        let absence = self.cleanup().await;
        self.settlement_with_absence(message, absence)
    }

    // The caller's request can settle as pending while this exact owner stays
    // alive. A timeout bounds one observation; it never retires a writer.
    async fn finish_cleanup(
        &mut self,
        message: impl AsRef<str>,
        profile_durability: Option<&str>,
    ) -> String {
        let mut last_report = None;
        let mut immediate = self.startup.is_some();
        loop {
            let absence = if immediate {
                immediate = false;
                self.cleanup_until(Instant::now()).await
            } else {
                self.cleanup().await
            };
            let terminal = absence_is_complete(&absence);
            let report = self.settlement_with_absence_and_profile_durability(
                message.as_ref(),
                absence,
                profile_durability,
            );
            if terminal {
                return report;
            }
            if last_report.as_ref() != Some(&report) {
                emit_stderr_line(&report);
                last_report = Some(report);
            }
            tokio::time::sleep(CLEANUP_RETRY_INTERVAL).await;
        }
    }

    #[cfg(test)]
    fn settlement_with_absence(&self, message: impl AsRef<str>, absence: Value) -> String {
        self.settlement_with_absence_and_profile_durability(message, absence, None)
    }

    fn settlement_with_absence_and_profile_durability(
        &self,
        message: impl AsRef<str>,
        absence: Value,
        profile_durability: Option<&str>,
    ) -> String {
        let terminal = absence_is_complete(&absence);
        let mut settlement = json!({
            "schema": VZ_LAUNCH_SETTLEMENT_SCHEMA,
            "state": if terminal {
                "terminal_post_effect_cleanup"
            } else {
                "cleanup_pending"
            },
            "message": bounded_message(message.as_ref()),
            "binding_hash": self.identity.binding_hash,
            "generation": self.identity.generation,
            "page_id": self.identity.page_id,
            "vm_id": self.identity.vm_id,
            "stream_id": self.identity.stream_id,
            "media_stream_id": self.identity.media_stream_id,
            "effects": self.effects(),
            "absence": absence,
        });
        if let Some(durability) = profile_durability {
            settlement["profile_durability"] = json!(durability);
        }
        serde_json::to_string(&settlement).unwrap_or_else(|_| {
            "Browser VZ launch cleanup settlement serialization failed; cleanup remains indeterminate"
                .to_string()
        })
    }

    fn effects(&self) -> Value {
        // Effect booleans are conservative may-have-acted markers. They are
        // set no later than the first point where acquisition may have
        // occurred and never mean cleanup or absence has already been proved.
        json!({
            "session_directory": self.session_directory,
            "control_socket": self.control_socket,
            "ordinary_stream_bridge": self.ordinary_stream_bridge,
            "media_stream_bridge": self.media_stream_bridge,
            "turn_process": self.turn_process,
            "supervisor_child": false,
            "vm": self.vm,
        })
    }

    async fn cleanup(&mut self) -> Value {
        self.cleanup_until(Instant::now() + CLEANUP_ATTEMPT_BUDGET)
            .await
    }

    async fn cleanup_until(&mut self, deadline: Instant) -> Value {
        if let Some(shutdown) = self.shutdown.as_ref() {
            shutdown.store(true, Ordering::Relaxed);
        }
        let startup_complete = self.drain_startup(deadline).await;
        let vm_terminal = startup_complete
            && (self.vm_terminal_observed || self.observe_vm_absence(deadline).await);
        let control_proxy_absent = join_control_proxy_until(
            &mut self.control_proxy,
            &mut self.control_proxy_absence_proved,
            deadline,
        ) || !self.control_proxy_spawned;
        let ordinary_stream_bridge_absent = join_bridge_until(
            &mut self.ordinary_bridge,
            &mut self.ordinary_bridge_absence_proved,
            deadline,
        )
        .await
            || !self.ordinary_stream_bridge;
        let media_stream_bridge_absent = join_bridge_until(
            &mut self.media_bridge,
            &mut self.media_bridge_absence_proved,
            deadline,
        )
        .await
            || !self.media_stream_bridge;
        // A failed reap keeps the Child and every unfinished log reader here.
        // A foreign listener cannot create a cleanup obligation for this owner.
        self.turn_ports_may_be_owned |= matches!(
            self.turn_cleanup,
            TurnCleanupEvidence::Owned(_) | TurnCleanupEvidence::Indeterminate
        );
        let turn_child_absent = match &mut self.turn_cleanup {
            TurnCleanupEvidence::Owned(turn) => turn.terminate_and_reap_until(deadline),
            TurnCleanupEvidence::AbsenceProved => true,
            TurnCleanupEvidence::NotStarted => !self.turn_process,
            TurnCleanupEvidence::Indeterminate => false,
        };
        if turn_child_absent {
            self.turn_cleanup = TurnCleanupEvidence::AbsenceProved;
        }
        let (turn_listener_absent, turn_relay_ports_absent) = if self.turn_ports_may_be_owned {
            wait_for_owned_turn_ports_absent_until(
                &self.transport,
                deadline.min(Instant::now() + TURN_PORT_ABSENCE_BUDGET),
            )
            .await
        } else {
            (true, true)
        };
        let io_children_absent = startup_complete
            && turn_child_absent
            && control_proxy_absent
            && ordinary_stream_bridge_absent
            && media_stream_bridge_absent;
        let vm_absent = self.vm_release_proved
            || (io_children_absent
                && (vm_terminal || self.vm_terminal_observed)
                && self.observe_vm_release(deadline).await);
        let child_absent = io_children_absent && vm_absent;
        let writers_absent =
            vm_absent && child_absent && turn_listener_absent && turn_relay_ports_absent;
        // Keep both disk leases and owned paths until every possible writer is
        // absent. Path retirement can fail too; that keeps the owner pending.
        let path_absence = if writers_absent {
            if let Some(rootfs) = self.launch_rootfs.as_mut() {
                rootfs.remove_overlay();
            }
            remove_owned_launch_paths(&self.paths, &self.acquired_paths)
        } else {
            OwnedPathAbsence {
                control_socket: false,
                socket_directory: false,
                session_directory: false,
            }
        };
        let vm_state_absent = writers_absent
            && self
                .identity
                .vm_id
                .as_str()
                .is_some_and(|vm_id| remove_owned_vm_state(&self.paths, vm_id, true));
        let absence = json!({
            "child_absent": child_absent,
            "supervisor_child_absent": true,
            "control_socket_absent": control_proxy_absent && path_absence.control_socket,
            "route_absent": vm_absent,
            "turn_listener_absent": turn_listener_absent,
            "turn_relay_ports_absent": turn_relay_ports_absent,
            "ordinary_stream_bridge_absent": ordinary_stream_bridge_absent,
            "media_stream_bridge_absent": media_stream_bridge_absent,
            "session_directory_absent": path_absence.socket_directory
                && path_absence.session_directory && vm_state_absent,
            "vm_absent": vm_absent,
        });
        if absence_is_complete(&absence) {
            self.handle.take();
            self.provider.take();
            self.profile_disk.take();
            self.launch_rootfs.take();
        }
        absence
    }

    async fn observe_vm_absence(&mut self, deadline: Instant) -> bool {
        if self.vm_absence_proved {
            return true;
        }
        if !self.vm_start_dispatched {
            // load_with_vm_config only configures the machine. Execution starts
            // solely at the explicit start dispatch below.
            self.vm_absence_proved = true;
            return true;
        }
        if self.vm_cleanup.is_none() {
            let (Some(provider), Some(handle)) = (self.provider.clone(), self.handle.clone())
            else {
                return false;
            };
            let runtime = tokio::runtime::Handle::current();
            // VZ's queue dispatch can block synchronously. Keep this task and
            // its provider/handle even when the bounded observer times out.
            self.vm_cleanup = Some(tokio::task::spawn_blocking(move || {
                runtime.block_on(async move {
                    let state = provider.guest_state_label(&handle).await;
                    if state == "Running" || state == "Paused" {
                        let _ = provider.stop(&handle).await;
                        provider.guest_state_label(&handle).await
                    } else {
                        state
                    }
                })
            }));
        }
        let observation = tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            self.vm_cleanup
                .as_mut()
                .expect("owned VM cleanup observation"),
        )
        .await;
        match observation {
            Ok(result) => {
                self.vm_cleanup.take();
                if let Ok(state) = result {
                    self.vm_terminal_observed |= state == "Stopped" || state == "Error";
                    self.vm_absence_proved = native_vm_absence_proved(&state);
                }
                self.vm_absence_proved
            }
            Err(_) => false,
        }
    }
    async fn observe_vm_release(&mut self, deadline: Instant) -> bool {
        if self.vm_release_proved {
            return true;
        }
        if self.handle.is_none() && !self.vm_start_dispatched {
            self.vm_release_proved = true;
            return true;
        }
        if self.vm_release.is_none() {
            let (Some(provider), Some(handle)) = (self.provider.clone(), self.handle.clone())
            else {
                return false;
            };
            let runtime = tokio::runtime::Handle::current();
            self.vm_release = Some(tokio::task::spawn_blocking(move || {
                runtime.block_on(provider.release_terminal_native_vm(&handle))
            }));
        }
        match tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            self.vm_release
                .as_mut()
                .expect("owned native object retirement"),
        )
        .await
        {
            Ok(result) => {
                self.vm_release.take();
                self.vm_release_proved = matches!(result, Ok(true));
                self.vm_release_proved
            }
            Err(_) => false,
        }
    }

    async fn startup_operation<F>(
        &mut self,
        signals: &ShutdownSignalReporter,
        budget: Duration,
        operation: F,
    ) -> Result<StartupValue, String>
    where
        F: std::future::Future<Output = Result<StartupValue, String>> + Send + 'static,
    {
        if signals.cancellation_requested() {
            return Err("Browser VZ startup cancelled".to_string());
        }
        let runtime = tokio::runtime::Handle::current();
        self.startup = Some(tokio::task::spawn_blocking(move || {
            runtime.block_on(operation)
        }));
        tokio::select! {
            _ = wait_for_shutdown_signal(signals) => Err("Browser VZ startup cancelled".to_string()),
            result = tokio::time::timeout(budget,
                self.startup.as_mut().expect("owned native startup operation")) => match result {
                Ok(Ok(result)) => {
                    self.startup.take();
                    // Adopt the loaded handle before a later cancellation
                    // checkpoint can enter cleanup.
                    if let Ok(StartupValue::Handle(handle)) = &result { self.handle = Some(handle.clone()); }
                    result
                },
                Ok(Err(_)) => {
                    self.startup.take(); self.startup_indeterminate = true;
                    Err("Browser VZ startup operation did not finish safely".to_string())
                }
                Err(_) => Err("Browser VZ startup operation exceeded its observation budget".to_string()),
            }
        }
    }

    async fn drain_startup(&mut self, deadline: Instant) -> bool {
        if self.startup_indeterminate {
            return false;
        }
        let Some(task) = self.startup.as_mut() else {
            return true;
        };
        match tokio::time::timeout(deadline.saturating_duration_since(Instant::now()), task).await {
            Ok(Ok(result)) => {
                self.startup.take();
                if let Ok(StartupValue::Handle(handle)) = result {
                    self.handle = Some(handle);
                }
                true
            }
            Ok(Err(_)) => {
                self.startup.take();
                self.startup_indeterminate = true;
                false
            }
            Err(_) => false,
        }
    }
}

fn absence_is_complete(absence: &Value) -> bool {
    const FIELDS: [&str; 10] = [
        "child_absent",
        "supervisor_child_absent",
        "control_socket_absent",
        "route_absent",
        "turn_listener_absent",
        "turn_relay_ports_absent",
        "ordinary_stream_bridge_absent",
        "media_stream_bridge_absent",
        "session_directory_absent",
        "vm_absent",
    ];
    absence.as_object().is_some_and(|values| {
        values.len() == FIELDS.len()
            && FIELDS
                .iter()
                .all(|field| values.get(*field) == Some(&Value::Bool(true)))
    })
}

fn native_vm_absence_proved(state: &str) -> bool {
    state == "Stopped"
}

fn emit_stderr_line(line: &str) {
    // A broken caller pipe cannot drop a still-live native writer.
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

async fn run() -> Result<(), String> {
    trace_stage("read_request", "");
    let (request, request_from_stdin) = read_open_request().map_err(unbound_launch_error)?;
    let launch = request
        .get("launch_request")
        .ok_or_else(|| unbound_launch_error("Browser VM open request missing launch_request"))?;
    let transport = validate_launch_request(launch, request_from_stdin)?;
    let identity = VzLaunchIdentity::from_launch(launch);
    if !host_supported() {
        return Err(did_not_act_settlement(
            &identity,
            "Browser needs Apple Virtualization on Mac, or the prepared KVM and selected transport on Linux",
        ));
    }
    trace_stage(
        "validated_request",
        format!(
            "stream_id={}",
            launch
                .get("stream_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ),
    );

    let paths =
        LaunchPaths::from_env(launch).map_err(|error| did_not_act_settlement(&identity, error))?;
    trace_stage(
        "resolved_paths",
        format!(
            "kernel={} rootfs={} initramfs={} runtime_stream={}",
            paths.kernel_path.display(),
            paths.rootfs_path.display(),
            paths
                .initramfs_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string()),
            paths.runtime_stream_path.display()
        ),
    );
    let manifest = browser_vm_manifest(paths.memory_mib, paths.vcpu_count);
    let console = if cfg!(target_os = "linux") {
        "ttyS0"
    } else {
        "hvc0"
    };
    let mut boot_args = format!("console={console} reboot=k panic=1 root=/dev/vda rootfstype=ext4 rw init=/opt/elastos/bin/browser-vm-init random.trust_cpu=on");
    if let Ok(override_args) = std::env::var("ELASTOS_BROWSER_VM_BOOT_ARGS") {
        if !override_args.trim().is_empty() {
            boot_args = override_args;
        }
    }
    validate_vz_boot_args(&boot_args).map_err(|error| did_not_act_settlement(&identity, error))?;
    if !boot_args
        .split_whitespace()
        .any(|arg| arg.starts_with("elastos.browser_epoch="))
    {
        let _ = write!(
            &mut boot_args,
            " elastos.browser_epoch={}",
            current_unix_seconds()
        );
    }
    append_browser_display_boot_args(&mut boot_args, launch, &transport)
        .map_err(|error| did_not_act_settlement(&identity, error))?;
    preflight_vz_launch(&paths, &transport, request_from_stdin)
        .map_err(|error| did_not_act_settlement(&identity, error))?;
    let step_timeouts = StartupStepTimeouts::from_env()
        .map_err(|error| did_not_act_settlement(&identity, error))?;
    let signals = install_shutdown_signal_reporter()
        .map_err(|error| did_not_act_settlement(&identity, error))?;
    let mut owner = VzLaunchOwner::new(identity, paths, transport);
    macro_rules! checkpoint {
        () => {
            if signals.cancellation_requested() {
                return Err(owner
                    .finish_cleanup("Browser VZ startup cancelled", None)
                    .await);
            }
        };
    }
    macro_rules! post_effect_try {
        ($expression:expr) => {{
            checkpoint!();
            match $expression {
                Ok(value) => value,
                Err(error) => return Err(owner.finish_cleanup(error.to_string(), None).await),
            }
        }};
    }
    checkpoint!();
    owner.session_directory = true;
    post_effect_try!(create_owned_launch_paths(
        &owner.paths,
        &owner.transport,
        &mut owner.acquired_paths,
    ));
    post_effect_try!(fs::create_dir_all(&owner.paths.state_dir));
    keep_launch_trace(&owner.paths.state_dir);
    post_effect_try!(prepare_socket_path(&owner.paths.control_socket_path));
    owner.profile_disk = Some(post_effect_try!(prepare_browser_profile_disk(&request)));
    append_browser_profile_boot_arg(
        &mut boot_args,
        &owner
            .profile_disk
            .as_ref()
            .expect("Browser VZ profile disk owner")
            .profile_key,
        owner
            .profile_disk
            .as_ref()
            .expect("Browser VZ profile disk owner")
            .initialize,
    );
    trace_stage("prepare_rootfs_start", "");
    owner.launch_rootfs = Some(post_effect_try!(prepare_launch_rootfs(&owner.paths)));
    trace_stage(
        "prepared_rootfs",
        format!(
            "base={} launch={}",
            owner.paths.rootfs_path.display(),
            owner
                .launch_rootfs
                .as_ref()
                .expect("Browser VZ launch rootfs owner")
                .path
                .display()
        ),
    );
    checkpoint!();
    owner.turn_process = true;
    owner.turn_cleanup = TurnCleanupEvidence::Indeterminate;
    match LaunchTurn::start(&owner.paths, &owner.transport) {
        Ok(turn) => {
            owner.turn_cleanup = TurnCleanupEvidence::Owned(turn);
        }
        Err(error) => {
            owner.turn_ports_may_be_owned |= error.spawned;
            owner.turn_cleanup = match error.retained_turn {
                Some(turn) => TurnCleanupEvidence::Owned(turn),
                None if error.child_absent => TurnCleanupEvidence::AbsenceProved,
                None => TurnCleanupEvidence::Indeterminate,
            };
            return Err(owner.finish_cleanup(error.message, None).await);
        }
    }
    trace_stage("provider_init_start", "");
    let boot_kernel_path = owner
        .launch_rootfs
        .as_ref()
        .expect("Browser VZ boot files owner")
        .boot
        .kernel_path
        .clone();
    let boot_initrd_path = owner
        .launch_rootfs
        .as_ref()
        .expect("Browser VZ boot files owner")
        .boot
        .initrd_path
        .clone();
    let provider_config = VzConfig::new()
        .with_kernel_path(&boot_kernel_path)
        .with_state_dir(&owner.paths.state_dir)
        .with_rootfs_cache_dir(&owner.paths.rootfs_cache_dir);
    #[cfg(target_os = "linux")]
    let provider_result = VzProvider::new(provider_config, owner.paths.socket_dir.clone());
    #[cfg(not(target_os = "linux"))]
    let provider_result = VzProvider::new(provider_config);
    owner.provider = Some(Arc::new(post_effect_try!(provider_result)));
    let provider = Arc::clone(owner.provider.as_ref().expect("Browser VZ provider owner"));
    let init_provider = Arc::clone(&provider);
    post_effect_try!(
        owner
            .startup_operation(&signals, STARTUP_ATTEMPT_BUDGET, async move {
                init_provider
                    .init()
                    .await
                    .map(|_| StartupValue::Unit)
                    .map_err(|error| error.to_string())
            })
            .await
    );
    trace_stage("provider_init_done", "");

    let mut vm_config = VmConfig {
        vm_id: post_effect_try!(browser_vm_id(&owner.transport)),
        kernel_path: boot_kernel_path,
        boot_args,
        rootfs_path: owner
            .launch_rootfs
            .as_ref()
            .expect("Browser VZ launch rootfs owner")
            .path
            .clone(),
        rootfs_readonly: false,
        mem_size_mib: owner.paths.memory_mib,
        vcpu_count: owner.paths.vcpu_count,
        http_port: None,
        data_disk_path: None,
        vsock_cid: 3,
        network: None,
        network_disabled: true,
        interactive_stdio: false,
        carrier_socket_path: None,
        initramfs_path: Some(boot_initrd_path),
        held_browser_boot: None,
    };
    vm_config.data_disk_path = Some(
        owner
            .profile_disk
            .as_ref()
            .expect("Browser VZ profile disk owner")
            .path
            .clone(),
    );
    #[cfg(target_os = "macos")]
    post_effect_try!(confirm_macos_boot_before_start(&mut owner, &mut vm_config));

    trace_stage(
        "load_vm_start",
        format!("boot_args={}", vm_config.boot_args),
    );
    checkpoint!();
    owner.vm = true;
    let load_provider = Arc::clone(&provider);
    let loaded = post_effect_try!(
        owner
            .startup_operation(&signals, STARTUP_ATTEMPT_BUDGET, async move {
                load_provider
                    .load_with_vm_config(vm_config, manifest)
                    .await
                    .map(StartupValue::Handle)
                    .map_err(|error| error.to_string())
            })
            .await
    );
    owner.handle = Some(post_effect_try!(loaded.into_handle()));
    let handle = owner.handle.as_ref().expect("Browser VZ VM owner").clone();
    #[cfg(target_os = "linux")]
    {
        let mut locks = vec![post_effect_try!(owner
            .profile_disk
            .as_ref()
            .expect("Browser profile owner")
            ._lock
            .file
            .try_clone())];
        if let Some(lock) = owner
            .launch_rootfs
            .as_ref()
            .and_then(|rootfs| rootfs._lock.as_ref())
        {
            locks.push(post_effect_try!(lock.file.try_clone()));
        }
        post_effect_try!(provider.retain_writer_locks(&handle, locks));
        // Re-read the held boot bytes after TURN startup and before start.
        // A rewrite during that wait refuses the launch.
        post_effect_try!(confirm_linux_boot_before_start(&mut owner));
        // Bind the crosvm boot to the supervisor's held checked boot
        // descriptors before start, so the guest boots the checked bytes.
        let launch = owner
            .launch_rootfs
            .as_ref()
            .expect("Browser VZ boot files owner");
        let boot = &launch.boot;
        let kernel_fd = boot
            .kernel_file
            .as_ref()
            .expect("Browser VZ kernel descriptor owner")
            .as_raw_fd();
        let initrd_fd = boot
            .initrd_file
            .as_ref()
            .expect("Browser VZ initrd descriptor owner")
            .as_raw_fd();
        let seed_fd = boot
            .rootfs_copy_file
            .as_ref()
            .expect("Browser VZ seed descriptor owner")
            .as_raw_fd();
        let overlay_fd = launch
            .overlay_file
            .as_ref()
            .expect("Browser VZ overlay descriptor owner")
            .as_raw_fd();
        post_effect_try!(provider.retain_launch_boot_descriptors(
            &handle,
            linux::LaunchBootDescriptors {
                kernel_fd,
                initrd_fd,
                seed_fd,
                overlay_fd,
            },
        ));
    }
    trace_stage("load_vm_done", "");
    #[cfg(target_os = "macos")]
    post_effect_try!(rewind_macos_boot(&owner));
    trace_stage("start_vm_start", "");
    checkpoint!();
    owner.vm_start_dispatched = true;
    let start_provider = Arc::clone(&provider);
    let start_handle = handle.clone();
    post_effect_try!(
        owner
            .startup_operation(&signals, STARTUP_ATTEMPT_BUDGET, async move {
                start_provider
                    .start(&start_handle)
                    .await
                    .map(|_| StartupValue::Unit)
                    .map_err(|error| error.to_string())
            })
            .await
    );
    trace_stage("start_vm_done", "");

    trace_stage("transport_bootstrap_start", "");
    let bootstrap_provider = Arc::clone(&provider);
    let bootstrap_handle = handle.clone();
    let bootstrap_transport = owner.transport.clone();
    let bootstrap_timeout = step_timeouts.transport_bootstrap;
    let bootstrap = post_effect_try!(
        owner
            .startup_operation(
                &signals,
                startup_step_budget(bootstrap_timeout),
                async move {
                    bootstrap_vz_transport(
                        bootstrap_provider,
                        &bootstrap_handle,
                        &bootstrap_transport,
                        bootstrap_timeout,
                    )
                    .await
                    .map(StartupValue::Json)
                }
            )
            .await
    );
    let guest_transport_receipt = post_effect_try!(bootstrap.into_json());
    trace_stage("transport_bootstrap_done", "");
    let shutdown = Arc::new(AtomicBool::new(false));
    owner.shutdown = Some(Arc::clone(&shutdown));
    trace_stage("spawn_egress_bridge", "");
    let egress_port = owner
        .transport
        .authority
        .pointer("/egress/vsock_port")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .expect("validated Browser VZ egress vsock port");
    checkpoint!();
    owner.ordinary_bridge = Some(spawn_egress_bridge(
        Arc::clone(&provider),
        handle.clone(),
        egress_port,
        owner.paths.runtime_stream_path.clone(),
        Arc::clone(&shutdown),
        WEB_EGRESS_MAX_SESSIONS,
        None,
    ));
    owner.ordinary_stream_bridge = true;
    checkpoint!();
    let media_peers = post_effect_try!(TurnPeerScope::from_transport(&owner.transport));
    owner.media_bridge = Some(spawn_egress_bridge(
        Arc::clone(&provider),
        handle.clone(),
        owner
            .transport
            .authority
            .pointer("/media/vsock_port")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .expect("validated Browser VZ media vsock port"),
        PathBuf::from(
            owner
                .transport
                .authority
                .pointer("/media/runtime_socket_path")
                .and_then(Value::as_str)
                .expect("validated Browser VZ media Runtime socket"),
        ),
        Arc::clone(&shutdown),
        MEDIA_EGRESS_MAX_SESSIONS,
        Some(media_peers),
    ));
    owner.media_stream_bridge = true;
    trace_stage("spawn_control_proxy", "");
    checkpoint!();
    owner.control_socket = true;
    owner.control_proxy = Some(post_effect_try!(spawn_control_proxy(
        Arc::clone(&provider),
        handle.clone(),
        owner.paths.control_port,
        owner.paths.control_socket_path.clone(),
        Arc::clone(&shutdown),
    )));
    owner.control_proxy_spawned = true;

    trace_stage("open_guest_page_start", "");
    let open_provider = Arc::clone(&provider);
    let open_handle = handle.clone();
    let open_request = request.clone();
    let open_paths = owner.paths.clone();
    let page_open_timeout = step_timeouts.page_open;
    let opened = post_effect_try!(
        owner
            .startup_operation(
                &signals,
                startup_step_budget(page_open_timeout),
                async move {
                    open_guest_page(
                        open_provider,
                        &open_handle,
                        &open_request,
                        &open_paths,
                        page_open_timeout,
                    )
                    .await
                    .map(StartupValue::Json)
                }
            )
            .await
    );
    let mut result = post_effect_try!(opened.into_json());
    if result.get("page_id") != owner.transport.authority.get("page_id") {
        return Err(owner
            .finish_cleanup("Browser VZ guest page identity changed", None)
            .await);
    }
    result["vm_id"] = owner
        .transport
        .authority
        .get("vm_id")
        .cloned()
        .expect("validated Browser VZ vm_id");
    result["transport_authority"] = owner.transport.authority.clone();
    result["transport_receipt"] = post_effect_try!(vz_transport_effect_receipt(
        &owner.transport,
        &guest_transport_receipt,
    ));
    apply_engine_relay_policy(&mut result);
    trace_stage("open_guest_page_done", "");

    let readiness = post_effect_try!(serde_json::to_string(&result));
    post_effect_try!(writeln!(std::io::stdout().lock(), "{readiness}"));
    let shutdown_reason = wait_for_shutdown_or_transport_expiry(
        &signals,
        Some(&owner.transport),
        owner.provider.clone(),
        owner.handle.clone(),
    )
    .await;
    emit_stderr_line(&format_shutdown_wait_reason(&shutdown_reason));
    if let ShutdownWaitReason::Signal { sender_pid, .. } = &shutdown_reason {
        emit_stderr_line(&format!(
            "browser-vz-engine-supervisor stage=shutdown_wait_sender sender_pid={sender_pid} comm={}",
            shutdown_signal_sender_comm(*sender_pid)
        ));
    }
    if let ShutdownWaitReason::GuestStopped { state } = &shutdown_reason {
        return Err(owner
            .finish_cleanup(
                format!("Browser VZ guest or framework stopped ({state})"),
                None,
            )
            .await);
    }
    let mut profile_durability = None;
    if let (Some(provider), Some(handle)) = (owner.provider.clone(), owner.handle.clone()) {
        let flush =
            request_guest_profile_disk_flush(provider, &handle, owner.paths.control_port).await;
        emit_stderr_line(&format!(
            "browser-vz-engine-supervisor stage=guest_profile_flush {}",
            format_guest_profile_flush(&flush)
        ));
        if !guest_profile_disk_flush_accepted(&flush) {
            return Err(owner
                .finish_cleanup(
                    "Browser VZ guest shutdown did not flush the profile disk",
                    Some("failed"),
                )
                .await);
        }
        profile_durability = Some("proved");
    }
    let settlement = owner
        .finish_cleanup(
            "Browser VZ guest shutdown completed native cleanup",
            profile_durability,
        )
        .await;
    emit_stderr_line(&settlement);
    Ok(())
}

/// Both host adapters return the Runtime Engine relay contract.
fn apply_engine_relay_policy(result: &mut Value) {
    if let Some(display) = result
        .get_mut("display_session")
        .and_then(Value::as_object_mut)
    {
        display.remove("ice_servers");
        display.insert(
            "ice_connection_policy".to_string(),
            json!("engine_relay_only"),
        );
    }
}

fn browser_vm_id(transport: &VzTransportLaunch) -> Result<String, String> {
    transport
        .authority
        .get("vm_id")
        .and_then(Value::as_str)
        .filter(|vm_id| safe_id(vm_id))
        .map(str::to_string)
        .ok_or_else(|| "Browser VZ transport VM identity is invalid".to_string())
}

/// Each guest startup step's own configured limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StartupStepTimeouts {
    transport_bootstrap: Duration,
    page_open: Duration,
}

impl StartupStepTimeouts {
    fn from_env() -> Result<Self, String> {
        let limit = |name| env_u32(name, 90_000).map(|ms| Duration::from_millis(u64::from(ms)));
        Ok(Self {
            transport_bootstrap: limit("ELASTOS_BROWSER_VM_TRANSPORT_BOOTSTRAP_TIMEOUT_MS")?,
            page_open: limit("ELASTOS_BROWSER_VM_CONTROL_READY_TIMEOUT_MS")?,
        })
    }
}

/// How long the owner observes a guest step that has its own limit.
fn startup_step_budget(own_timeout: Duration) -> Duration {
    own_timeout.saturating_add(STARTUP_STEP_GRACE)
}

/// The owner's startup stages for `last-launch-trace.log`: held in memory
/// until the state root is known, then appended as they happen.
struct LaunchTrace {
    pending: Vec<String>,
    file: Option<File>,
}

static LAUNCH_TRACE: std::sync::Mutex<LaunchTrace> = std::sync::Mutex::new(LaunchTrace {
    pending: Vec::new(),
    file: None,
});

impl LaunchTrace {
    fn record(&mut self, line: String) {
        match self.file.as_mut() {
            Some(file) => {
                let _ = writeln!(file, "{line}");
            }
            None if self.pending.len() < LAUNCH_TRACE_MAX_LINES => self.pending.push(line),
            None => {}
        }
    }

    fn keep(&mut self, state_root: &Path) -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(state_root.join(LAUNCH_TRACE_LOG))?;
        for line in self.pending.drain(..) {
            writeln!(file, "{line}")?;
        }
        self.file = Some(file);
        Ok(())
    }
}

fn keep_launch_trace(state_root: &Path) {
    let kept = LAUNCH_TRACE
        .lock()
        .map_err(|_| "trace lock poisoned".to_string())
        .and_then(|mut trace| trace.keep(state_root).map_err(|error| error.to_string()));
    if let Err(error) = kept {
        emit_stderr_line(&format!(
            "browser-vz-engine-supervisor stage=launch_trace_unavailable error={error}"
        ));
    }
}

fn trace_stage(stage: &str, detail: impl AsRef<str>) {
    // Stage times only: details can name the profile and boot arguments.
    record_stage(stage, detail.as_ref(), "");
}

/// A stage whose kept detail is a byte count (no names or paths).
#[cfg(target_os = "linux")]
fn trace_stage_bytes(stage: &str, bytes: u64) {
    let detail = format!("bytes={bytes}");
    record_stage(stage, &detail, &detail);
}

fn record_stage(stage: &str, detail: &str, kept_detail: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    let started = START.get_or_init(Instant::now);
    let elapsed_us = started.elapsed().as_micros();
    let enabled = std::env::var("ELASTOS_BROWSER_VM_TRACE")
        .map(|value| value != "0")
        .unwrap_or(false);
    if enabled {
        emit_stderr_line(&stage_trace_line(stage, elapsed_us, detail));
    }
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    if let Ok(mut trace) = LAUNCH_TRACE.lock() {
        trace.record(format!(
            "{wall_ms} pid={} {}",
            process::id(),
            stage_trace_line(stage, elapsed_us, kept_detail)
        ));
    }
}

fn stage_trace_line(stage: &str, elapsed_us: u128, detail: &str) -> String {
    let line = format!("browser-vz-engine-supervisor stage={stage} elapsed_us={elapsed_us}");
    if detail.is_empty() {
        line
    } else {
        format!("{line} {detail}")
    }
}

fn read_open_request() -> Result<(Value, bool), String> {
    let mut stdin = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin)
        .map_err(|err| err.to_string())?;
    let (raw, from_stdin) = if stdin.trim().is_empty() {
        (
            std::env::var(OPEN_REQUEST_ENV)
                .map_err(|_| format!("{OPEN_REQUEST_ENV} is required"))?,
            false,
        )
    } else {
        (stdin, true)
    };
    serde_json::from_str(&raw)
        .map(|request| (request, from_stdin))
        .map_err(|err| format!("Browser VM open request is invalid JSON: {err}"))
}

#[derive(Debug, Clone)]
struct VzTransportLaunch {
    authority: Value,
    secret: Value,
}

fn validate_launch_request(
    launch: &Value,
    request_from_stdin: bool,
) -> Result<VzTransportLaunch, String> {
    let transport =
        validate_vz_transport_launch(launch, request_from_stdin).map_err(unbound_launch_error)?;
    let identity = VzLaunchIdentity::from_launch(launch);
    validate_launch_configuration(launch)
        .map_err(|error| did_not_act_settlement(&identity, error))?;
    Ok(transport)
}

fn validate_launch_configuration(launch: &Value) -> Result<(), String> {
    if launch.get("schema").and_then(Value::as_str)
        != Some("elastos.browser.engine.launch-request/v1")
    {
        return Err("unsupported Browser VM launch request schema".to_string());
    }
    if launch.get("engine").and_then(Value::as_str) != Some("chromium_microvm") {
        return Err("Browser VZ launcher accepts only engine=chromium_microvm".to_string());
    }
    let display_mode = launch
        .get("display_mode")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if display_mode != "webrtc_remote_display" {
        return Err("Browser VZ launcher requires display_mode=webrtc_remote_display".to_string());
    }
    if launch.get("guarantee_level").and_then(Value::as_str) != Some("mechanism_microvm") {
        return Err("Browser VZ launcher requires guarantee_level=mechanism_microvm".to_string());
    }
    if launch.get("network_mode").and_then(Value::as_str) != Some("runtime_net_only")
        || launch.get("direct_network").and_then(Value::as_bool) != Some(false)
        || launch.get("wallet_injection").and_then(Value::as_bool) != Some(false)
    {
        return Err(
            "Browser VZ launcher requires runtime_net_only, direct_network=false, wallet_injection=false"
              .to_string(),
        );
    }
    for field in ["adapter", "stream_id"] {
        if !safe_id(
            launch
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ) {
            return Err(format!(
                "Browser VZ launch field {field} must be a safe identifier"
            ));
        }
    }
    let _ = launch_viewport(launch)?;
    let runtime_stream_path = launch
      .get("adapter_ipc")
      .and_then(|value| value.get("runtime_stream_path"))
      .and_then(Value::as_str)
      .ok_or_else(|| {
            "Browser VZ launcher requires adapter_ipc.runtime_stream_path for Runtime-mediated egress".to_string()
        })?;
    validate_absolute_path("adapter_ipc.runtime_stream_path", runtime_stream_path)?;
    Ok(())
}

fn validate_vz_transport_launch(
    launch: &Value,
    request_from_stdin: bool,
) -> Result<VzTransportLaunch, String> {
    let fields = [
        launch.get("page_id"),
        launch.get("vm_id"),
        launch.get("transport_authority"),
        launch.get("transport_secret"),
    ];
    if fields.iter().all(Option::is_none) {
        return Err(
            "Browser VZ launch requires a complete versioned Runtime transport authority"
                .to_string(),
        );
    }
    if fields.iter().any(Option::is_none) {
        return Err("Browser VZ transport launch binding is incomplete".to_string());
    }
    if !request_from_stdin {
        return Err(
            "Browser VZ transport secrets are accepted only through the private stdin launch pipe"
                .to_string(),
        );
    }
    let authority = launch
        .get("transport_authority")
        .cloned()
        .expect("checked Browser VZ authority");
    let secret = launch
        .get("transport_secret")
        .cloned()
        .expect("checked Browser VZ secret");
    validate_vz_transport_authority(&authority, true)?;
    validate_vz_transport_secret(&authority, &secret)?;
    if launch.get("lifecycle_generation") != authority.get("generation")
        || launch.get("page_id") != authority.get("page_id")
        || launch.get("vm_id") != authority.get("vm_id")
        || launch.get("stream_id") != authority.pointer("/egress/stream_id")
        || launch.get("principal_id") != authority.get("principal_id")
        || launch.pointer("/adapter_ipc/runtime_stream_path")
            != authority.pointer("/egress/runtime_socket_path")
    {
        return Err("Browser VZ transport launch identity changed".to_string());
    }
    Ok(VzTransportLaunch { authority, secret })
}

fn validate_vz_transport_authority(authority: &Value, require_live: bool) -> Result<(), String> {
    let object = authority
        .as_object()
        .ok_or_else(|| "Browser VZ transport authority must be an object".to_string())?;
    let keys = [
        "schema",
        "binding_hash",
        "generation",
        "page_id",
        "vm_id",
        "principal_id",
        "egress",
        "media",
        "turn",
        "bootstrap_vsock_port",
        "expires_at_unix_ms",
    ];
    if object.len() != keys.len()
        || keys.iter().any(|key| !object.contains_key(*key))
        || authority.get("schema").and_then(Value::as_str) != Some(VZ_TRANSPORT_AUTHORITY_SCHEMA)
        || !sha256_label_is_safe(authority.get("binding_hash"))
        || !sha256_label_is_safe(authority.get("generation"))
    {
        return Err("Browser VZ transport authority shape is invalid".to_string());
    }
    for field in ["page_id", "vm_id", "principal_id"] {
        let value = authority
            .get(field)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 512 && safe_id(value))
            .ok_or_else(|| format!("Browser VZ transport {field} is invalid"))?;
        let _ = value;
    }
    let egress = validate_vz_transport_stream(authority.get("egress"), false)?;
    let media = validate_vz_transport_stream(authority.get("media"), true)?;
    let bootstrap_port = authority
        .get("bootstrap_vsock_port")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "Browser VZ bootstrap vsock port is invalid".to_string())?;
    if egress.0 == media.0
        || egress.1 == media.1
        || egress.2 == media.2
        || bootstrap_port == egress.2
        || bootstrap_port == media.2
    {
        return Err("Browser VZ transport bindings must be distinct".to_string());
    }
    let expires_at = authority
        .get("expires_at_unix_ms")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or_else(|| "Browser VZ transport expiry is invalid".to_string())?;
    let now = current_unix_millis()?;
    if expires_at > now.saturating_add(24 * 60 * 60 * 1_000) || (require_live && expires_at <= now)
    {
        return Err("Browser VZ transport authority expiry is invalid".to_string());
    }
    validate_vz_turn_authority(authority.get("turn"), expires_at)?;
    let mut unsigned = authority.clone();
    unsigned
        .as_object_mut()
        .expect("validated Browser VZ authority object")
        .remove("binding_hash");
    let expected = sha256_label(&canonical_json_bytes(&unsigned)?);
    if authority.get("binding_hash").and_then(Value::as_str) != Some(expected.as_str())
        || serde_json::to_vec(authority).map_or(true, |bytes| bytes.len() > 32 * 1024)
    {
        return Err("Browser VZ transport authority binding hash mismatch".to_string());
    }
    Ok(())
}

fn validate_vz_transport_secret(authority: &Value, secret: &Value) -> Result<(), String> {
    let object = secret
        .as_object()
        .ok_or_else(|| "Browser VZ transport secret must be an object".to_string())?;
    if object.len() != 4
        || !["schema", "binding_hash", "credential", "auth_secret"]
            .iter()
            .all(|key| object.contains_key(*key))
        || secret.get("schema").and_then(Value::as_str) != Some(VZ_TRANSPORT_SECRET_SCHEMA)
        || secret.get("binding_hash") != authority.get("binding_hash")
    {
        return Err("Browser VZ transport secret binding is invalid".to_string());
    }
    let credential = bounded_transport_secret(secret.get("credential"), "credential")?;
    let auth_secret = bounded_transport_secret(secret.get("auth_secret"), "auth_secret")?;
    if authority
        .pointer("/turn/credential_hash")
        .and_then(Value::as_str)
        != Some(sha256_label(credential.as_bytes()).as_str())
        || authority
            .pointer("/turn/auth_secret_hash")
            .and_then(Value::as_str)
            != Some(sha256_label(auth_secret.as_bytes()).as_str())
    {
        return Err("Browser VZ transport secret hash mismatch".to_string());
    }
    let username = authority
        .pointer("/turn/username")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser VZ TURN username is missing".to_string())?;
    let mut mac = Hmac::<Sha1>::new_from_slice(auth_secret.as_bytes())
        .map_err(|_| "Browser VZ TURN auth secret is invalid".to_string())?;
    mac.update(username.as_bytes());
    let expected = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    if expected != credential {
        return Err("Browser VZ TURN credential mismatch".to_string());
    }
    Ok(())
}

fn validate_vz_transport_stream(
    value: Option<&Value>,
    loopback_target: bool,
) -> Result<(String, String, u32), String> {
    let object = value
        .and_then(Value::as_object)
        .ok_or_else(|| "Browser VZ transport stream must be an object".to_string())?;
    let keys = [
        "schema",
        "stream_id",
        "target",
        "runtime_socket_path",
        "vsock_port",
    ];
    if object.len() != keys.len()
        || keys.iter().any(|key| !object.contains_key(*key))
        || object.get("schema").and_then(Value::as_str)
            != Some("elastos.browser.vz-transport-stream/v1")
    {
        return Err("Browser VZ transport stream shape is invalid".to_string());
    }
    let stream_id = object
        .get("stream_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 512 && safe_id(value))
        .ok_or_else(|| "Browser VZ transport stream_id is invalid".to_string())?;
    let target = object
        .get("target")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser VZ transport target is missing".to_string())?;
    let parsed = url::Url::parse(target)
        .map_err(|err| format!("Browser VZ transport target is invalid: {err}"))?;
    if !matches!(parsed.scheme(), "tcp" | "tls")
        || parsed.port().is_none()
        || parsed.username() != ""
        || parsed.password().is_some()
        || !matches!(parsed.path(), "" | "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Browser VZ transport target is invalid".to_string());
    }
    if loopback_target
        && !parsed
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
    {
        return Err("Browser VZ media target must be loopback".to_string());
    }
    let runtime_path = object
        .get("runtime_socket_path")
        .and_then(Value::as_str)
        .filter(|path| {
            path.starts_with('/') && path.len() <= 103 && !path.contains(['\0', '\r', '\n'])
        })
        .ok_or_else(|| "Browser VZ transport Runtime socket is invalid".to_string())?;
    let port = object
        .get("vsock_port")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "Browser VZ transport vsock port is invalid".to_string())?;
    Ok((
        stream_id.to_string(),
        format!("{}\n{runtime_path}", parsed.as_str()),
        port,
    ))
}

fn validate_vz_turn_authority(
    value: Option<&Value>,
    expires_at_unix_ms: u64,
) -> Result<(), String> {
    let turn = value
        .and_then(Value::as_object)
        .ok_or_else(|| "Browser VZ TURN authority must be an object".to_string())?;
    let keys = [
        "schema",
        "guest_url",
        "guest_host",
        "guest_port",
        "listen_host",
        "listen_port",
        "advertised_host",
        "relay_host",
        "relay_port_min",
        "relay_port_max",
        "protocols",
        "username",
        "credential_hash",
        "auth_secret_hash",
    ];
    if turn.len() != keys.len()
        || keys.iter().any(|key| !turn.contains_key(*key))
        || turn.get("schema").and_then(Value::as_str)
            != Some("elastos.browser.vz-turn-authority/v1")
    {
        return Err("Browser VZ TURN authority shape is invalid".to_string());
    }
    let guest_host = require_loopback_ip(turn.get("guest_host"), "guest_host")?;
    require_loopback_ip(turn.get("listen_host"), "listen_host")?;
    let guest_port = require_json_port(turn.get("guest_port"), "guest_port")?;
    require_json_port(turn.get("listen_port"), "listen_port")?;
    let advertised_host = turn
        .get("advertised_host")
        .and_then(Value::as_str)
        .filter(|host| {
            !host.is_empty()
                && host.len() <= 253
                && !host.contains(['\0', '\r', '\n', '/', '\\', ' ', '\t'])
        })
        .ok_or_else(|| "Browser VZ TURN advertised host is invalid".to_string())?;
    let _ = advertised_host;
    let relay_host = turn
        .get("relay_host")
        .and_then(Value::as_str)
        .and_then(|host| host.parse::<std::net::IpAddr>().ok())
        .filter(|host| !host.is_unspecified() && !host.is_multicast())
        .ok_or_else(|| "Browser VZ TURN relay host is invalid".to_string())?;
    let _ = relay_host;
    let relay_min = require_json_port(turn.get("relay_port_min"), "relay_port_min")?;
    let relay_max = require_json_port(turn.get("relay_port_max"), "relay_port_max")?;
    if relay_min > relay_max
        || u32::from(relay_max) - u32::from(relay_min) + 1 > 64
        || turn.get("guest_url").and_then(Value::as_str)
            != Some(format!("turn:{guest_host}:{guest_port}?transport=tcp").as_str())
        || turn.get("protocols") != Some(&json!(["turn", "tcp"]))
    {
        return Err("Browser VZ TURN endpoint binding is invalid".to_string());
    }
    let username = turn
        .get("username")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= 256 && !value.contains(['\0', '\r', '\n'])
        })
        .ok_or_else(|| "Browser VZ TURN username is invalid".to_string())?;
    let username_expiry = username
        .split_once(':')
        .and_then(|(expiry, suffix)| (!suffix.is_empty()).then_some(expiry))
        .and_then(|expiry| expiry.parse::<u64>().ok())
        .and_then(|expiry| expiry.checked_mul(1_000))
        .ok_or_else(|| "Browser VZ TURN username expiry is invalid".to_string())?;
    if username_expiry != expires_at_unix_ms
        || !sha256_label_is_safe(turn.get("credential_hash"))
        || !sha256_label_is_safe(turn.get("auth_secret_hash"))
    {
        return Err("Browser VZ TURN authority hash or expiry changed".to_string());
    }
    Ok(())
}

fn require_loopback_ip(value: Option<&Value>, field: &str) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .and_then(|text| {
            text.parse::<std::net::IpAddr>()
                .ok()
                .filter(std::net::IpAddr::is_loopback)
                .map(|_| text.to_string())
        })
        .ok_or_else(|| format!("Browser VZ TURN {field} must be loopback"))
}

fn require_json_port(value: Option<&Value>, field: &str) -> Result<u16, String> {
    value
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("Browser VZ TURN {field} is invalid"))
}

fn bounded_transport_secret<'a>(value: Option<&'a Value>, field: &str) -> Result<&'a str, String> {
    value
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= 512 && !value.contains(['\0', '\r', '\n'])
        })
        .ok_or_else(|| format!("Browser VZ transport secret {field} is invalid"))
}

fn sha256_label_is_safe(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|value| {
        value.strip_prefix("sha256:").is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    })
}

fn sha256_label(bytes: &[u8]) -> String {
    format!("sha256:{}", hex_encode(&Sha256::digest(bytes)))
}

fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>, String> {
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Array(values) => Value::Array(values.iter().map(canonical).collect()),
            Value::Object(values) => {
                let mut keys = values.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                let mut sorted = serde_json::Map::new();
                for key in keys {
                    sorted.insert(key.clone(), canonical(&values[key]));
                }
                Value::Object(sorted)
            }
            value => value.clone(),
        }
    }
    serde_json::to_vec(&canonical(value)).map_err(|err| err.to_string())
}

fn current_unix_millis() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())
        .and_then(|duration| {
            u64::try_from(duration.as_millis())
                .map_err(|_| "current Unix time is too large".to_string())
        })
}

fn launch_viewport(launch: &Value) -> Result<Option<(u64, u64)>, String> {
    let Some(viewport) = launch.get("viewport") else {
        return Ok(None);
    };
    let width = viewport
        .get("width")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Browser VZ launch viewport.width must be an integer".to_string())?;
    let height = viewport
        .get("height")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Browser VZ launch viewport.height must be an integer".to_string())?;
    if !(320..=3840).contains(&width) || !(240..=2160).contains(&height) {
        return Err("Browser VZ launch viewport must be within 320x240 and 3840x2160".to_string());
    }
    Ok(Some((width, height)))
}

fn append_browser_display_boot_args(
    boot_args: &mut String,
    launch: &Value,
    transport: &VzTransportLaunch,
) -> Result<(), String> {
    append_browser_display_boot_args_without_legacy_media(boot_args, launch)?;
    let bootstrap_port = transport
        .authority
        .get("bootstrap_vsock_port")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Browser VZ bootstrap port is missing".to_string())?;
    write!(
        boot_args,
        " elastos.browser_vz_transport=vsock_v1 elastos.browser_bootstrap_port={bootstrap_port}"
    )
    .map_err(|err| err.to_string())
}

fn validate_vz_boot_args(boot_args: &str) -> Result<(), String> {
    let mixed = boot_args
        .split_whitespace()
        .filter(|argument| {
            VZ_AUTHORITY_BOOT_ARG_PREFIXES
                .iter()
                .any(|prefix| argument.starts_with(prefix))
        })
        .collect::<Vec<_>>();
    if mixed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Browser VZ launch rejects boot arguments that substitute Runtime transport authority: {}",
            mixed.join(", ")
        ))
    }
}

fn append_browser_display_boot_args_without_legacy_media(
    boot_args: &mut String,
    launch: &Value,
) -> Result<(), String> {
    let display_mode = launch
        .get("display_mode")
        .and_then(Value::as_str)
        .unwrap_or("webrtc_remote_display");
    write!(boot_args, " {DISPLAY_MODE_BOOT_ARG}={display_mode}").map_err(|err| err.to_string())?;
    let _ = launch_viewport(launch)?;
    write!(
        boot_args,
        " {DISPLAY_WIDTH_BOOT_ARG}={PRODUCT_STREAM_WIDTH} {DISPLAY_HEIGHT_BOOT_ARG}={PRODUCT_STREAM_HEIGHT}"
    )
    .map_err(|err| err.to_string())?;
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-'))
}

fn validate_absolute_path(label: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || !value.starts_with('/') {
        return Err(format!("{label} must be an absolute path"));
    }
    if value
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte == b'\0')
    {
        return Err(format!("{label} must not contain whitespace or NUL"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct LaunchPaths {
    verified_rootfs: Option<elastos_common::browser_vm_seed::BrowserVmSeedIdentity>,
    kernel_path: PathBuf,
    rootfs_path: PathBuf,
    initramfs_path: Option<PathBuf>,
    state_dir: PathBuf,
    rootfs_cache_dir: PathBuf,
    session_dir: PathBuf,
    socket_dir: PathBuf,
    control_socket_path: PathBuf,
    runtime_stream_path: PathBuf,
    control_port: u32,
    memory_mib: u32,
    vcpu_count: u8,
}

struct LaunchTurn {
    child: std::process::Child,
    config_path: PathBuf,
    log_threads: Vec<thread::JoinHandle<()>>,
}

struct LaunchTurnStartError {
    message: String,
    child_absent: bool,
    retained_turn: Option<LaunchTurn>,
    spawned: bool,
}

impl From<String> for LaunchTurnStartError {
    fn from(message: String) -> Self {
        Self {
            message,
            child_absent: true,
            retained_turn: None,
            spawned: false,
        }
    }
}

#[derive(Clone)]
struct TurnDiagnosticSink {
    binding_hash: String,
    generation: String,
    page_id: String,
    vm_id: String,
    media_stream_id: String,
    emitted: Arc<std::sync::atomic::AtomicU64>,
}

impl TurnDiagnosticSink {
    fn from_transport(transport: &VzTransportLaunch) -> Result<Self, String> {
        let field = |pointer: &str, label: &str| {
            transport
                .authority
                .pointer(pointer)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty() && value.len() <= 512 && safe_id(value))
                .map(str::to_string)
                .ok_or_else(|| format!("Browser VZ TURN diagnostic {label} is invalid"))
        };
        Ok(Self {
            binding_hash: field("/binding_hash", "binding_hash")?,
            generation: field("/generation", "generation")?,
            page_id: field("/page_id", "page_id")?,
            vm_id: field("/vm_id", "vm_id")?,
            media_stream_id: field("/media/stream_id", "media_stream_id")?,
            emitted: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    fn emit(&self, event: &'static str) {
        let ordinal = self.emitted.fetch_add(1, Ordering::Relaxed);
        if ordinal >= 64 {
            return;
        }
        emit_stderr_line(&format!(
            "{}",
            json!({
                "schema": VZ_MEDIA_DIAGNOSTIC_SCHEMA,
                "event": event,
                "binding_hash": self.binding_hash,
                "generation": self.generation,
                "page_id": self.page_id,
                "vm_id": self.vm_id,
                "media_stream_id": self.media_stream_id,
                "ordinal": ordinal,
            })
        ));
    }
}

fn classify_turn_log_line(line: &str) -> Option<&'static str> {
    if line.len() > 4096 {
        return None;
    }
    let line = line.to_ascii_lowercase();
    if line.contains("unauthorized")
        || line.contains("not authorized")
        || (line.contains(" 401") && line.contains("error"))
    {
        return Some("turn_authentication_failed");
    }
    if line.contains("allocate")
        && (line.contains("success") || line.contains("created allocation"))
    {
        return Some("turn_allocation_succeeded");
    }
    if line.contains("allocate")
        && (line.contains("error") || line.contains("fail") || line.contains("denied"))
    {
        return Some("turn_allocation_failed");
    }
    None
}

fn start_turn_log_reader<R: Read + Send + 'static>(
    reader: R,
    diagnostics: TurnDiagnosticSink,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if let Some(event) = classify_turn_log_line(&line) {
                diagnostics.emit(event);
            }
        }
    })
}

/// Media peers are this TURN server's own relay addresses: the viewer and the
/// guest meet there. Every other peer, including loopback and private ranges,
/// is denied. A loopback relay host needs loopback peers; the guest bridge then
/// limits peer ports to the session relay range.
fn turn_peer_policy(relay_host: &str) -> Result<String, String> {
    let relay: std::net::IpAddr = relay_host
        .parse()
        .map_err(|_| "Browser VZ TURN relay host is invalid".to_string())?;
    Ok(format!(
        "{}allowed-peer-ip={relay}\n\
         denied-peer-ip=0.0.0.0-255.255.255.255\n\
         denied-peer-ip=::-ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff\n",
        if relay.is_loopback() {
            "allow-loopback-peers\n"
        } else {
            ""
        }
    ))
}

impl LaunchTurn {
    fn start(
        paths: &LaunchPaths,
        transport: &VzTransportLaunch,
    ) -> Result<Self, LaunchTurnStartError> {
        let program = env_path("ELASTOS_BROWSER_VM_TURN_PROGRAM")
            .ok_or_else(|| "ELASTOS_BROWSER_VM_TURN_PROGRAM is required".to_string())?;
        let metadata = fs::metadata(&program)
            .map_err(|err| format!("Browser VZ TURN program is unavailable: {err}"))?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err("Browser VZ TURN program must be an executable regular file"
                .to_string()
                .into());
        }
        let turn = transport
            .authority
            .get("turn")
            .and_then(Value::as_object)
            .ok_or_else(|| "Browser VZ TURN authority is missing".to_string())?;
        let secret = transport
            .secret
            .get("auth_secret")
            .and_then(Value::as_str)
            .ok_or_else(|| "Browser VZ TURN private launch secret is missing".to_string())?;
        let diagnostics = TurnDiagnosticSink::from_transport(transport)?;
        let listen_host = turn
            .get("listen_host")
            .and_then(Value::as_str)
            .ok_or_else(|| "Browser VZ TURN listen host is missing".to_string())?;
        let listen_port = require_json_port(turn.get("listen_port"), "listen_port")?;
        let advertised_host = turn
            .get("advertised_host")
            .and_then(Value::as_str)
            .ok_or_else(|| "Browser VZ TURN advertised host is missing".to_string())?;
        let relay_host = turn
            .get("relay_host")
            .and_then(Value::as_str)
            .ok_or_else(|| "Browser VZ TURN relay host is missing".to_string())?;
        let relay_min = require_json_port(turn.get("relay_port_min"), "relay_port_min")?;
        let relay_max = require_json_port(turn.get("relay_port_max"), "relay_port_max")?;
        let expires_at = transport
            .authority
            .get("expires_at_unix_ms")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Browser VZ TURN expiry is missing".to_string())?;
        let remaining_secs = expires_at
            .checked_sub(current_unix_millis()?)
            .map(|millis| millis.div_ceil(1_000))
            .filter(|seconds| *seconds > 0)
            .ok_or_else(|| "Browser VZ TURN authority is expired".to_string())?;
        let listen_addr = std::net::SocketAddr::new(
            listen_host
                .parse()
                .map_err(|_| "Browser VZ TURN listen host is invalid".to_string())?,
            listen_port,
        );
        let config_path = paths.session_dir.join("turnserver.conf");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&config_path)
            .map_err(|err| format!("Browser VZ TURN config creation failed: {err}"))?;
        let realm_suffix = transport
            .authority
            .get("binding_hash")
            .and_then(Value::as_str)
            .and_then(|value| value.strip_prefix("sha256:"))
            .unwrap_or("invalid")
            .chars()
            .take(16)
            .collect::<String>();
        let peer_policy = turn_peer_policy(relay_host)?;
        let config = format!(
            "listening-ip={listen_host}\n\
             relay-ip={relay_host}\n\
             listening-port={listen_port}\n\
             external-ip={advertised_host}/{relay_host}\n\
             min-port={relay_min}\n\
             max-port={relay_max}\n\
             realm=elastos-browser-{realm_suffix}\n\
             fingerprint\n\
             {peer_policy}\
             use-auth-secret\n\
             static-auth-secret={secret}\n\
             no-udp\n\
             no-tls\n\
             no-dtls\n\
             no-tcp-relay\n\
             no-cli\n\
             no-daemon\n\
             verbose\n\
             simple-log\n\
             log-file=stdout\n\
             stale-nonce=120\n\
             max-allocate-lifetime={remaining_secs}\n\
             channel-lifetime={remaining_secs}\n\
             permission-lifetime={remaining_secs}\n"
        );
        file.write_all(config.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|err| format!("Browser VZ TURN config write failed: {err}"))?;
        drop(file);
        let mut command = std::process::Command::new(&program);
        command
            .arg("-c")
            .arg(&config_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        unsafe {
            command.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn_gated()
            .map_err(|err| format!("Browser VZ TURN process failed to start: {err}"))?;
        let mut log_threads = Vec::with_capacity(2);
        if let Some(stdout) = child.stdout.take() {
            log_threads.push(start_turn_log_reader(stdout, diagnostics.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            log_threads.push(start_turn_log_reader(stderr, diagnostics.clone()));
        }
        diagnostics.emit("turn_process_started");
        let mut turn = Self {
            child,
            config_path,
            log_threads,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match turn.child.try_wait() {
                Ok(Some(status)) => {
                    return Err(turn.fail_after_spawn(format!(
                        "Browser VZ TURN process exited before readiness: {status}"
                    )));
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(turn.fail_after_spawn(format!(
                        "Browser VZ TURN process status failed: {error}"
                    )));
                }
            }
            if std::net::TcpStream::connect_timeout(&listen_addr, Duration::from_millis(100))
                .is_ok()
            {
                diagnostics.emit("turn_listener_ready");
                break;
            }
            if Instant::now() >= deadline {
                return Err(turn.fail_after_spawn(
                    "Browser VZ TURN listener did not become ready".to_string(),
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
        if let Err(error) = remove_file_if_present(&turn.config_path) {
            return Err(
                turn.fail_after_spawn(format!("Browser VZ TURN config retirement failed: {error}"))
            );
        }
        Ok(turn)
    }

    fn fail_after_spawn(mut self, message: String) -> LaunchTurnStartError {
        let child_absent = self.terminate_and_reap();
        LaunchTurnStartError {
            message,
            child_absent,
            retained_turn: if child_absent { None } else { Some(self) },
            spawned: true,
        }
    }

    fn terminate_and_reap(&mut self) -> bool {
        self.terminate_and_reap_until(Instant::now() + Duration::from_secs(10))
    }

    fn terminate_and_reap_until(&mut self, deadline: Instant) -> bool {
        // try_wait comes first: a reaped Child's numeric PID/PGID can be reused.
        let child_absent = match self.child.try_wait() {
            Ok(Some(_)) => true,
            Ok(None) => {
                let child_pid = self.child.id() as i32;
                signal_owned_turn_process_group(child_pid, libc::SIGTERM);
                signal_owned_turn_process_group(child_pid, libc::SIGKILL);
                let _ = self.child.kill();
                loop {
                    match self.child.try_wait() {
                        Ok(Some(_)) => break true,
                        Ok(None) if Instant::now() < deadline => {
                            thread::sleep(
                                deadline
                                    .saturating_duration_since(Instant::now())
                                    .min(Duration::from_millis(25)),
                            );
                        }
                        Ok(None) | Err(_) => break false,
                    }
                }
            }
            Err(_) => false,
        };
        let config_absent =
            remove_file_if_present(&self.config_path).is_ok() && !self.config_path.exists();
        let log_threads_reaped = child_absent && self.reap_log_threads();
        child_absent && config_absent && log_threads_reaped
    }

    fn reap_log_threads(&mut self) -> bool {
        // Each reader is retained until it ends. Join failure is still proof
        // that this reader has ended; every other reader must also be joined.
        let mut index = 0;
        while index < self.log_threads.len() {
            if self.log_threads[index].is_finished() {
                let reader = self.log_threads.swap_remove(index);
                let _ = reader.join();
            } else {
                index += 1;
            }
        }
        self.log_threads.is_empty()
    }
}

impl Drop for LaunchTurn {
    fn drop(&mut self) {
        let _ = self.terminate_and_reap();
    }
}

fn remove_file_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

impl LaunchPaths {
    fn from_env(launch: &Value) -> Result<Self, String> {
        let data_dir = browser_data_dir();
        let kernel_path =
            env_path("ELASTOS_BROWSER_VM_KERNEL").unwrap_or_else(|| data_dir.join("bin/vmlinux"));
        let rootfs_path = env_path("ELASTOS_BROWSER_VM_ROOTFS")
            .unwrap_or_else(|| data_dir.join("browser-vm/rootfs.ext4"));
        let initramfs_path = env_path("ELASTOS_BROWSER_VM_INITRAMFS").or_else(|| {
            let default_initrd = data_dir.join("bin/initrd");
            default_initrd.is_file().then_some(default_initrd)
        });
        let state_dir =
            env_path("ELASTOS_BROWSER_VM_STATE_DIR").unwrap_or_else(|| data_dir.join("vz-browser"));
        let rootfs_cache_dir = data_dir.join("rootfs-cache");
        let session_root =
            env_path("ELASTOS_BROWSER_VM_ROOT").unwrap_or_else(|| PathBuf::from("/tmp/evzs"));
        let socket_root = env_path("ELASTOS_BROWSER_VM_SOCKET_ROOT")
            .unwrap_or_else(|| PathBuf::from("/tmp/evzrc"));
        let (session_dir, socket_dir, control_socket_path) =
            bound_vz_launch_paths(&session_root, &socket_root, launch)?;
        let runtime_stream_path = PathBuf::from(
            launch
                .get("adapter_ipc")
                .and_then(|value| value.get("runtime_stream_path"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    "Browser VZ launcher requires adapter_ipc.runtime_stream_path".to_string()
                })?,
        );
        validate_unix_socket_path_budget("control_socket_path", &control_socket_path)?;
        validate_unix_socket_path_budget("adapter_ipc.runtime_stream_path", &runtime_stream_path)?;
        for (label, path) in [
            ("kernel", &kernel_path),
            ("rootfs", &rootfs_path),
            ("adapter_ipc.runtime_stream_path", &runtime_stream_path),
        ] {
            if !path.exists() {
                return Err(format!("{label} does not exist: {}", path.display()));
            }
        }
        validate_runtime_stream_socket_path(&runtime_stream_path)?;
        if let Some(initramfs_path) = initramfs_path.as_ref() {
            if !initramfs_path.exists() {
                return Err(format!(
                    "initramfs does not exist: {}",
                    initramfs_path.display()
                ));
            }
        }
        Ok(Self {
            verified_rootfs: Some(
                serde_json::from_value(
                    launch
                        .get("verified_rootfs")
                        .cloned()
                        .unwrap_or(Value::Null),
                )
                .map_err(|_| {
                    "Browser launch requires Runtime verified_rootfs identity".to_string()
                })?,
            ),
            kernel_path,
            rootfs_path,
            initramfs_path,
            state_dir,
            rootfs_cache_dir,
            session_dir,
            socket_dir,
            control_socket_path,
            runtime_stream_path,
            control_port: env_u32(
                "ELASTOS_BROWSER_VM_CONTROL_BRIDGE_PORT",
                DEFAULT_CONTROL_PORT,
            )?,
            memory_mib: env_u32("ELASTOS_BROWSER_VM_MEMORY_MIB", 2048)?,
            vcpu_count: browser_vm_vcpu_count(
                std::env::var("ELASTOS_BROWSER_VM_VCPUS").ok().as_deref(),
                std::env::consts::OS,
                thread::available_parallelism().map_or(1, |cpus| cpus.get()),
            )?,
        })
    }
}

fn bound_vz_launch_paths(
    session_root: &Path,
    socket_root: &Path,
    launch: &Value,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let binding_digest = launch
        .pointer("/transport_authority/binding_hash")
        .and_then(Value::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| value.len() == 64)
        .ok_or_else(|| "Browser VZ launch binding hash is unavailable".to_string())?;
    let binding_segment = &binding_digest[..32];
    let session_dir = session_root.join(format!("vz-{binding_segment}"));
    let socket_dir = socket_root.join(binding_segment);
    let control_socket_path = socket_dir.join("c.sock");
    validate_unix_socket_path_budget("control_socket_path", &control_socket_path)?;
    Ok((session_dir, socket_dir, control_socket_path))
}

fn preflight_vz_launch(
    paths: &LaunchPaths,
    transport: &VzTransportLaunch,
    request_from_stdin: bool,
) -> Result<(), String> {
    let mixed = LEGACY_VZ_CONFIGURATION_KEYS
        .into_iter()
        .filter(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        .collect::<Vec<_>>();
    if !mixed.is_empty() {
        return Err(format!(
            "Browser VZ launch rejects legacy or mixed transport configuration: {}",
            mixed.join(", ")
        ));
    }
    if !request_from_stdin {
        return Err("Browser VZ transport launch requires the private stdin wrapper".to_string());
    }
    validate_private_stdin_descriptor(libc::STDIN_FILENO)?;
    for (label, artifact) in [
        ("kernel", &paths.kernel_path),
        ("rootfs", &paths.rootfs_path),
    ] {
        let metadata = fs::metadata(artifact)
            .map_err(|err| format!("Browser VZ {label} preflight failed: {err}"))?;
        if !metadata.is_file() {
            return Err(format!(
                "Browser VZ {label} must be a regular file: {}",
                artifact.display()
            ));
        }
    }
    if let Some(initramfs) = paths.initramfs_path.as_ref() {
        if !fs::metadata(initramfs)
            .map_err(|err| format!("Browser VZ initramfs preflight failed: {err}"))?
            .is_file()
        {
            return Err(format!(
                "Browser VZ initramfs must be a regular file: {}",
                initramfs.display()
            ));
        }
    }
    let turn_program = env_path("ELASTOS_BROWSER_VM_TURN_PROGRAM")
        .ok_or_else(|| "ELASTOS_BROWSER_VM_TURN_PROGRAM is required".to_string())?;
    let turn_metadata = fs::metadata(&turn_program)
        .map_err(|err| format!("Browser VZ TURN program preflight failed: {err}"))?;
    if !turn_metadata.is_file() || turn_metadata.permissions().mode() & 0o111 == 0 {
        return Err("Browser VZ TURN program must be an executable regular file".to_string());
    }
    let executable = std::env::current_exe()
        .map_err(|err| format!("Browser VZ supervisor path preflight failed: {err}"))?;
    let executable_metadata = fs::metadata(&executable)
        .map_err(|err| format!("Browser VZ supervisor metadata preflight failed: {err}"))?;
    if !executable_metadata.is_file() || executable_metadata.permissions().mode() & 0o111 == 0 {
        return Err("Browser VZ supervisor must be an executable regular file".to_string());
    }
    verify_virtualization_entitlement(&executable)?;
    validate_owner_only_root_if_present(
        "socket",
        paths
            .socket_dir
            .parent()
            .ok_or_else(|| "Browser VZ socket root is unavailable".to_string())?,
    )?;
    validate_owner_only_root_if_present(
        "session",
        paths
            .session_dir
            .parent()
            .ok_or_else(|| "Browser VZ session root is unavailable".to_string())?,
    )?;
    for (label, owned_path) in [
        ("binding socket directory", &paths.socket_dir),
        ("control socket", &paths.control_socket_path),
        ("session directory", &paths.session_dir),
    ] {
        if owned_path.exists() {
            return Err(format!(
                "Browser VZ {label} already exists for this exact binding: {}",
                owned_path.display()
            ));
        }
    }
    validate_runtime_stream_socket_path(&paths.runtime_stream_path)?;
    validate_runtime_stream_socket_path(&PathBuf::from(
        transport
            .authority
            .pointer("/media/runtime_socket_path")
            .and_then(Value::as_str)
            .expect("validated Browser VZ media Runtime socket"),
    ))?;
    preflight_turn_ports(transport)
}

fn verify_virtualization_entitlement(executable: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let verified = Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(executable)
            .spawn_gated()
            .and_then(|mut child| child.wait())
            .map_err(|err| format!("Browser VZ codesign verification failed: {err}"))?;
        if !verified.success() {
            return Err("Browser VZ supervisor signature verification failed".to_string());
        }
        let entitlements = Command::new("/usr/bin/codesign")
            .args(["-d", "--entitlements", ":-"])
            .arg(executable)
            .stdin(process::Stdio::null())
            .stdout(process::Stdio::piped())
            .stderr(process::Stdio::piped())
            .spawn_gated()
            .and_then(|child| child.wait_with_output())
            .map_err(|err| format!("Browser VZ entitlement inspection failed: {err}"))?;
        let mut text = String::from_utf8_lossy(&entitlements.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&entitlements.stderr));
        if !entitlements.status.success()
            || !text.contains("com.apple.security.virtualization")
            || !text.contains("<true/>")
        {
            return Err(
                "Browser VZ supervisor lacks the signed virtualization entitlement".to_string(),
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = executable;
    }
    Ok(())
}

fn validate_private_stdin_descriptor(fd: RawFd) -> Result<(), String> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(format!(
            "Browser VZ private stdin descriptor metadata failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let stat = unsafe { stat.assume_init() };
    let file_kind = stat.st_mode & libc::S_IFMT;
    #[cfg(target_os = "linux")]
    let anonymous_pipe = (file_kind == libc::S_IFIFO && is_linux_pipefs_descriptor(fd))
        || (file_kind == libc::S_IFSOCK && is_anonymous_unix_stream_socket(fd));
    #[cfg(not(target_os = "linux"))]
    let anonymous_pipe = (file_kind == libc::S_IFIFO && stat.st_nlink == 0)
        || (file_kind == libc::S_IFSOCK
            && stat.st_nlink == 0
            && is_anonymous_unix_stream_socket(fd));
    let owner_only_file = file_kind == libc::S_IFREG && stat.st_mode & 0o077 == 0;
    if stat.st_uid != unsafe { libc::geteuid() } || !(anonymous_pipe || owner_only_file) {
        return Err(
            "Browser VZ private stdin must be an owner-only file or owned anonymous pipe"
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn is_linux_pipefs_descriptor(fd: RawFd) -> bool {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(fd, stat.as_mut_ptr()) } != 0 {
        return false;
    }
    let stat = unsafe { stat.assume_init() };
    stat.f_type == 0x5049_5045 // PIPEFS_MAGIC; f_type's signedness depends on libc.
}

fn is_anonymous_unix_stream_socket(fd: RawFd) -> bool {
    let mut socket_type = 0;
    let mut socket_type_length = std::mem::size_of_val(&socket_type) as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            std::ptr::addr_of_mut!(socket_type).cast(),
            &mut socket_type_length,
        )
    } != 0
        || socket_type != libc::SOCK_STREAM
    {
        return false;
    }

    let mut address = std::mem::MaybeUninit::<libc::sockaddr_un>::zeroed();
    let mut address_length = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    if unsafe { libc::getsockname(fd, address.as_mut_ptr().cast(), &mut address_length) } != 0 {
        return false;
    }
    let address = unsafe { address.assume_init() };
    if address.sun_family as libc::c_int != libc::AF_UNIX {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        address_length as usize == std::mem::offset_of!(libc::sockaddr_un, sun_path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        address.sun_path[0] == 0
    }
}

fn validate_owner_only_root_if_present(label: &str, root: &Path) -> Result<(), String> {
    match fs::symlink_metadata(root) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "Browser VZ {label} root is unavailable: {} ({err})",
            root.display()
        )),
        Ok(_) => require_private_directory(label, root),
    }
}

/// lstat `root` and refuse a symlink, a foreign owner, or group/other bits.
fn require_private_directory(label: &str, root: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(root).map_err(|err| {
        format!(
            "Browser VZ {label} root is unavailable: {} ({err})",
            root.display()
        )
    })?;
    if let Some(error) = private_directory_error(label, &metadata, &root.display().to_string()) {
        return Err(error);
    }
    Ok(())
}

fn private_directory_error(label: &str, metadata: &fs::Metadata, display: &str) -> Option<String> {
    if metadata.file_type().is_symlink() {
        return Some(format!(
            "Browser VZ {label} root must be a real directory, not a symlink: {display}"
        ));
    }
    if !metadata.is_dir() {
        return Some(format!(
            "Browser VZ {label} root must be a real directory: {display}"
        ));
    }
    if metadata.uid() != unsafe { libc::geteuid() } {
        return Some(format!(
            "Browser VZ {label} root must be owned by the current user: {display}"
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Some(format!(
            "Browser VZ {label} root must not grant group or other access: {display}"
        ));
    }
    None
}

fn require_private_fd(label: &str, file: &File, display: &str) -> Result<(), String> {
    let metadata = file
        .metadata()
        .map_err(|err| format!("Browser VZ {label} root metadata failed: {err}"))?;
    if let Some(error) = private_directory_error(label, &metadata, display) {
        return Err(error);
    }
    Ok(())
}

/// Create `root` as mode 0700 when it is absent, then open it with `O_NOFOLLOW`.
///
/// An existing symlink, a directory owned by someone else, or a directory with
/// group or other permission bits is refused. This does not chmod through a
/// symlink.
fn ensure_private_directory(label: &str, root: &Path) -> Result<File, String> {
    match fs::symlink_metadata(root) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => create_private_directory(label, root)?,
        Err(err) => {
            return Err(format!(
                "Browser VZ {label} root is unavailable: {} ({err})",
                root.display()
            ));
        }
    }
    require_private_directory(label, root)?;
    let file = open_nofollow_directory(label, root)?;
    confirm_open_directory(label, root, &file)?;
    require_private_fd(label, &file, &root.display().to_string())?;
    Ok(file)
}

fn create_private_directory(label: &str, root: &Path) -> Result<(), String> {
    if let Some(parent) = root.parent() {
        if !parent.as_os_str().is_empty() && fs::symlink_metadata(parent).is_err() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("Browser VZ {label} root creation failed: {err}"))?;
        }
    }
    let c_path = CString::new(root.as_os_str().as_bytes()).map_err(|err| err.to_string())?;
    if unsafe { libc::mkdir(c_path.as_ptr(), 0o700 as libc::mode_t) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() != ErrorKind::AlreadyExists {
            return Err(format!("Browser VZ {label} root creation failed: {err}"));
        }
    }
    Ok(())
}

fn nofollow_directory_flags() -> i32 {
    #[cfg(target_os = "linux")]
    {
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_DIRECTORY
    }
    #[cfg(not(target_os = "linux"))]
    {
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC
    }
}

fn open_nofollow_directory(label: &str, path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nofollow_directory_flags())
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                format!(
                    "Browser VZ {label} root must be a real directory, not a symlink: {} ({err})",
                    path.display()
                )
            } else {
                format!(
                    "Browser VZ {label} root open failed: {} ({err})",
                    path.display()
                )
            }
        })?;
    let metadata = file.metadata().map_err(|err| err.to_string())?;
    if !metadata.is_dir() {
        return Err(format!(
            "Browser VZ {label} root must be a real directory: {}",
            path.display()
        ));
    }
    Ok(file)
}

fn confirm_open_directory(label: &str, path: &Path, file: &File) -> Result<(), String> {
    let listed = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    let opened = file.metadata().map_err(|err| err.to_string())?;
    if listed.file_type().is_symlink()
        || !listed.is_dir()
        || listed.dev() != opened.dev()
        || listed.ino() != opened.ino()
    {
        return Err(format!(
            "Browser VZ {label} root changed while it was opened: {}",
            path.display()
        ));
    }
    Ok(())
}

fn open_directory_at(dir: &File, name: &OsStr) -> Result<File, String> {
    let c_name = CString::new(name.as_bytes()).map_err(|err| err.to_string())?;
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c_name.as_ptr(), nofollow_directory_flags()) };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP) {
            return Err(format!(
                "Browser VZ session directory must be a real directory, not a symlink ({err})"
            ));
        }
        return Err(format!("Browser VZ session directory open failed: {err}"));
    }
    // SAFETY: `fd` is a new descriptor from `openat`, or we already returned.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata().map_err(|err| err.to_string())?;
    if !metadata.is_dir() {
        return Err("Browser VZ session directory must be a real directory".to_string());
    }
    Ok(file)
}

fn mkdir_at(dir: &File, name: &OsStr) -> Result<(), String> {
    let c_name = CString::new(name.as_bytes()).map_err(|err| err.to_string())?;
    if unsafe { libc::mkdirat(dir.as_raw_fd(), c_name.as_ptr(), 0o700 as libc::mode_t) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// Open the session directory through an `O_NOFOLLOW` handle on its root.
fn open_private_session(session_dir: &Path) -> Result<File, String> {
    let root = session_dir
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| "Browser VZ session root is unavailable".to_string())?;
    let name = session_dir
        .file_name()
        .ok_or_else(|| "Browser VZ session directory name is unavailable".to_string())?;
    require_private_directory("session", root)?;
    let root_fd = open_nofollow_directory("session", root)?;
    confirm_open_directory("session", root, &root_fd)?;
    let session = open_directory_at(&root_fd, name)?;
    require_private_fd("session", &session, &session_dir.display().to_string())?;
    Ok(session)
}

struct TurnPortBindings {
    listen_host: String,
    listen_port: u16,
    relay_host: String,
    relay_min: u16,
    relay_max: u16,
}

fn turn_port_bindings(transport: &VzTransportLaunch) -> Result<TurnPortBindings, String> {
    let turn = transport
        .authority
        .get("turn")
        .ok_or_else(|| "Browser VZ TURN authority is missing".to_string())?;
    let listen_host = turn
        .get("listen_host")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser VZ TURN listen host is missing".to_string())?;
    let relay_host = turn
        .get("relay_host")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser VZ TURN relay host is missing".to_string())?;
    let listen_port = require_json_port(turn.get("listen_port"), "listen_port")?;
    let relay_min = require_json_port(turn.get("relay_port_min"), "relay_port_min")?;
    let relay_max = require_json_port(turn.get("relay_port_max"), "relay_port_max")?;
    Ok(TurnPortBindings {
        listen_host: listen_host.to_string(),
        listen_port,
        relay_host: relay_host.to_string(),
        relay_min,
        relay_max,
    })
}

#[derive(Clone, Copy)]
struct TurnPeerScope {
    relay: std::net::IpAddr,
    ports: (u16, u16),
}

impl TurnPeerScope {
    fn from_transport(transport: &VzTransportLaunch) -> Result<Self, String> {
        let bindings = turn_port_bindings(transport)?;
        Ok(Self {
            relay: bindings
                .relay_host
                .parse()
                .map_err(|_| "Browser VZ TURN relay host is invalid".to_string())?,
            ports: (bindings.relay_min, bindings.relay_max),
        })
    }
}

const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

/// TURN permissions name only an IP, so the guest's TURN stream is checked
/// here: every peer address must be a session relay port, and TCP relays are
/// refused. Frames follow coturn's TCP framing; anything else closes the stream.
struct TurnPeerGuard {
    scope: TurnPeerScope,
    pending: Vec<u8>,
    forwarded: usize,
}

impl TurnPeerGuard {
    fn new(scope: TurnPeerScope) -> Self {
        Self {
            scope,
            pending: Vec::new(),
            forwarded: 0,
        }
    }

    /// Returns the complete, admitted frames; a partial frame waits for more.
    fn admit(&mut self, bytes: &[u8]) -> Result<&[u8], String> {
        self.pending.drain(..self.forwarded);
        self.pending.extend_from_slice(bytes);
        let mut end = 0;
        while let Some(len) = turn_frame_len(&self.pending[end..])? {
            self.check(&self.pending[end..end + len])?;
            end += len;
        }
        self.forwarded = end;
        Ok(&self.pending[..end])
    }

    fn check(&self, frame: &[u8]) -> Result<(), String> {
        if frame[0] & 0xc0 != 0 {
            return Ok(()); // ChannelData uses a channel bound by a checked request.
        }
        let kind = u16::from_be_bytes([frame[0], frame[1]]);
        let method = ((kind & 0x3e00) >> 2) | ((kind & 0x00e0) >> 1) | (kind & 0x000f);
        if matches!(method, 0x000a | 0x000b) {
            return Err("Browser VZ guest TURN TCP relays are not permitted".to_string());
        }
        let mut offset = 20;
        while offset < frame.len() {
            let header = frame
                .get(offset..offset + 4)
                .ok_or_else(|| "Browser VZ guest TURN attribute is malformed".to_string())?;
            let len = usize::from(u16::from_be_bytes([header[2], header[3]]));
            let value = frame
                .get(offset + 4..offset + 4 + len)
                .ok_or_else(|| "Browser VZ guest TURN attribute is malformed".to_string())?;
            if header[..2] == [0x00, 0x12] {
                self.check_peer(value, &frame[4..20])?;
            }
            offset += 4 + len.next_multiple_of(4);
        }
        Ok(())
    }

    fn check_peer(&self, value: &[u8], cookie_and_id: &[u8]) -> Result<(), String> {
        let port = match value.get(2..4) {
            Some(port) => u16::from_be_bytes([port[0] ^ 0x21, port[1] ^ 0x12]),
            None => return Err("Browser VZ guest TURN peer address is malformed".to_string()),
        };
        let ip = match (value[1], value.len()) {
            (0x01, 8) => std::net::IpAddr::from(std::array::from_fn::<u8, 4, _>(|index| {
                value[4 + index] ^ cookie_and_id[index]
            })),
            (0x02, 20) => std::net::IpAddr::from(std::array::from_fn::<u8, 16, _>(|index| {
                value[4 + index] ^ cookie_and_id[index]
            })),
            _ => return Err("Browser VZ guest TURN peer address is malformed".to_string()),
        };
        if ip != self.scope.relay || port < self.scope.ports.0 || port > self.scope.ports.1 {
            return Err(format!(
                "Browser VZ guest TURN peer {ip}:{port} is outside the session relay"
            ));
        }
        Ok(())
    }
}

/// Length of the first complete TURN-over-TCP frame, or None while incomplete.
fn turn_frame_len(bytes: &[u8]) -> Result<Option<usize>, String> {
    if bytes.len() < 4 {
        return Ok(None);
    }
    // coturn reads these prefixes as HTTP before ChannelData; media frames are
    // never this long, so refusing them keeps both parsers on one boundary.
    if matches!(&bytes[..4], b"GET " | b"PUT " | b"POST" | b"DELE") {
        return Err("Browser VZ guest TURN stream is not STUN or ChannelData".to_string());
    }
    let declared = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
    let len = match bytes[0] & 0xc0 {
        // ChannelData is padded to four bytes on TCP.
        0x40 => (4 + declared).next_multiple_of(4),
        0x00 if bytes.len() < 8 => return Ok(None),
        0x00 if bytes[4..8] == STUN_MAGIC_COOKIE && declared % 4 == 0 => 20 + declared,
        _ => return Err("Browser VZ guest TURN stream is not STUN or ChannelData".to_string()),
    };
    Ok((bytes.len() >= len).then_some(len))
}

fn preflight_turn_ports(transport: &VzTransportLaunch) -> Result<(), String> {
    let bindings = turn_port_bindings(transport)?;
    let _listener =
        std::net::TcpListener::bind((bindings.listen_host.as_str(), bindings.listen_port))
            .map_err(|err| format!("Browser VZ TURN listen port is unavailable: {err}"))?;
    // TURN's TCP control listener carries UDP allocations; TCP relays are off.
    let mut relay_udp = Vec::new();
    for port in bindings.relay_min..=bindings.relay_max {
        relay_udp.push(
            std::net::UdpSocket::bind((bindings.relay_host.as_str(), port)).map_err(|err| {
                format!("Browser VZ TURN relay UDP port {port} is unavailable: {err}")
            })?,
        );
    }
    Ok(())
}

fn turn_listener_port_absent(transport: &VzTransportLaunch) -> bool {
    let Ok(bindings) = turn_port_bindings(transport) else {
        return false;
    };
    std::net::TcpListener::bind((bindings.listen_host.as_str(), bindings.listen_port)).is_ok()
}

fn signal_owned_turn_process_group(child_pid: i32, signum: libc::c_int) {
    if child_pid > 1 {
        unsafe {
            libc::killpg(child_pid, signum);
        }
    }
}

#[cfg(test)]
async fn wait_for_owned_turn_ports_absent(transport: &VzTransportLaunch) -> (bool, bool) {
    wait_for_owned_turn_ports_absent_until(transport, Instant::now() + TURN_PORT_ABSENCE_BUDGET)
        .await
}

async fn wait_for_owned_turn_ports_absent_until(
    transport: &VzTransportLaunch,
    deadline: Instant,
) -> (bool, bool) {
    loop {
        let listener = turn_listener_port_absent(transport);
        let relays = turn_relay_ports_absent(transport);
        if listener && relays {
            return (true, true);
        }
        if Instant::now() >= deadline {
            return (listener, relays);
        }
        tokio::time::sleep(
            TURN_PORT_ABSENCE_POLL.min(deadline.saturating_duration_since(Instant::now())),
        )
        .await;
    }
}

fn turn_relay_ports_absent(transport: &VzTransportLaunch) -> bool {
    let Ok(bindings) = turn_port_bindings(transport) else {
        return false;
    };
    let mut udp = Vec::new();
    for port in bindings.relay_min..=bindings.relay_max {
        let Ok(udp_socket) = std::net::UdpSocket::bind((bindings.relay_host.as_str(), port)) else {
            return false;
        };
        udp.push(udp_socket);
    }
    true
}

#[derive(Default)]
struct AcquiredLaunchPaths {
    socket_directory: bool,
    session_directory: bool,
}

fn create_owned_launch_paths(
    paths: &LaunchPaths,
    transport: &VzTransportLaunch,
    acquired: &mut AcquiredLaunchPaths,
) -> Result<(), String> {
    let socket_root = paths
        .socket_dir
        .parent()
        .ok_or_else(|| "Browser VZ socket root is unavailable".to_string())?;
    fs::create_dir_all(socket_root)
        .map_err(|err| format!("Browser VZ socket root creation failed: {err}"))?;
    fs::set_permissions(socket_root, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("Browser VZ socket root permissions failed: {err}"))?;
    let session_root = paths
        .session_dir
        .parent()
        .ok_or_else(|| "Browser VZ session root is unavailable".to_string())?;
    let session_root_fd = ensure_private_directory("session", session_root)?;
    fs::create_dir(&paths.socket_dir)
        .map_err(|err| format!("Browser VZ binding socket directory creation failed: {err}"))?;
    acquired.socket_directory = true;
    fs::set_permissions(&paths.socket_dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("Browser VZ binding socket permissions failed: {err}"))?;
    let session_name = paths
        .session_dir
        .file_name()
        .ok_or_else(|| "Browser VZ session directory name is unavailable".to_string())?;
    mkdir_at(&session_root_fd, session_name)
        .map_err(|err| format!("Browser VZ session directory creation failed: {err}"))?;
    acquired.session_directory = true;
    let session_fd = open_directory_at(&session_root_fd, session_name)?;
    require_private_fd(
        "session",
        &session_fd,
        &paths.session_dir.display().to_string(),
    )?;
    let owner = json!({
        "schema": "elastos.browser.vz-socket-owner/v1",
        "binding_hash": transport.authority["binding_hash"],
        "generation": transport.authority["generation"],
        "page_id": transport.authority["page_id"],
        "vm_id": transport.authority["vm_id"],
        "stream_id": transport.authority["egress"]["stream_id"],
        "media_stream_id": transport.authority["media"]["stream_id"],
    });
    let owner_path = paths.socket_dir.join("owner.json");
    let mut owner_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&owner_path)
        .map_err(|err| format!("Browser VZ socket owner creation failed: {err}"))?;
    serde_json::to_writer(&mut owner_file, &owner).map_err(|err| err.to_string())?;
    owner_file
        .write_all(b"\n")
        .and_then(|_| owner_file.sync_all())
        .map_err(|err| format!("Browser VZ socket owner write failed: {err}"))
}

struct OwnedPathAbsence {
    control_socket: bool,
    socket_directory: bool,
    session_directory: bool,
}

fn remove_owned_launch_paths(
    paths: &LaunchPaths,
    acquired: &AcquiredLaunchPaths,
) -> OwnedPathAbsence {
    let control_socket = if acquired.socket_directory {
        remove_file_if_present(&paths.control_socket_path).is_ok()
            && !paths.control_socket_path.exists()
    } else {
        !paths.control_socket_path.exists()
    };
    let socket_directory = if acquired.socket_directory {
        remove_directory_if_present(&paths.socket_dir).is_ok() && !paths.socket_dir.exists()
    } else {
        !paths.socket_dir.exists()
    };
    let session_directory = if acquired.session_directory {
        remove_directory_if_present(&paths.session_dir).is_ok() && !paths.session_dir.exists()
    } else {
        !paths.session_dir.exists()
    };
    OwnedPathAbsence {
        control_socket,
        socket_directory,
        session_directory,
    }
}

fn remove_owned_vm_state(paths: &LaunchPaths, vm_id: &str, vm_absent: bool) -> bool {
    if !vm_absent || !safe_id(vm_id) {
        return false;
    }
    let vm_state_dir = paths.state_dir.join(vm_id);
    match fs::symlink_metadata(&vm_state_dir) {
        Ok(metadata) if metadata.file_type().is_dir() => {
            remove_directory_if_present(&vm_state_dir).is_ok() && !vm_state_dir.exists()
        }
        Ok(_) => false,
        Err(error) if error.kind() == ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn remove_directory_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[derive(Debug)]
struct LifetimeFileLock {
    _path: PathBuf,
    file: LockFile,
}

#[cfg(not(target_os = "linux"))]
impl Drop for LifetimeFileLock {
    fn drop(&mut self) {
        let _gate = SPAWN_GATE.lock().unwrap_or_else(|error| error.into_inner());
        let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl LifetimeFileLock {
    #[cfg(test)]
    fn acquire_lock_file(path: &Path, resource: &str) -> Result<Self, String> {
        Self::acquire(path, path, resource)
    }

    fn acquire_disk_sidecar(disk_path: &Path, resource: &str) -> Result<Self, String> {
        Self::acquire(&disk_lifetime_lock_path(disk_path), disk_path, resource)
    }

    fn acquire(lock_path: &Path, resource_path: &Path, resource: &str) -> Result<Self, String> {
        let file = open_lifetime_lock(lock_path, true)?;
        match try_lock_exclusive(&file)? {
            true => Ok(Self {
                _path: lock_path.to_path_buf(),
                file,
            }),
            false => Err(resources_in_use_error(resource, resource_path)),
        }
    }
}

fn disk_lifetime_lock_path(disk_path: &Path) -> PathBuf {
    let mut lock_path = disk_path.as_os_str().to_os_string();
    lock_path.push(DISK_LIFETIME_LOCK_SUFFIX);
    PathBuf::from(lock_path)
}

fn open_lifetime_lock(path: &Path, create: bool) -> Result<LockFile, String> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW);
    if create {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        options.create(true).mode(0o600);
    }
    let file = LockFile::new(options.open(path).map_err(|err| err.to_string())?);
    let metadata = file.metadata().map_err(|err| err.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err("Browser lifetime lock requires a regular file with one link".into());
    }
    if create {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| err.to_string())?;
    }
    Ok(file)
}

#[cfg_attr(test, track_caller)]
fn try_lock_exclusive(file: &LockFile) -> Result<bool, String> {
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == ErrorKind::WouldBlock {
        #[cfg(all(test, target_os = "linux"))]
        eprintln!(
            "lock refusal at {} path={:?}\n{}",
            std::panic::Location::caller(),
            fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())),
            linux::tests::slot_lock_holders(file)
        );
        return Ok(false);
    }
    Err(error.to_string())
}

fn resources_in_use_error(resource: &str, path: &Path) -> String {
    json!({
        "schema": "elastos.browser.engine.launch-error/v1",
        "code": "resources_in_use",
        "message": format!("{resource} is already attached to an active Browser VM"),
        "resource": resource,
        "path": path,
    })
    .to_string()
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

/// The Home data root this supervisor serves. Runtime starts its capability
/// probe with a cleared environment and only `ELASTOS_BROWSER_VM_DATA_DIR`, so
/// that variable wins over HOME/XDG resolution (#90, Jetson).
fn browser_data_dir() -> PathBuf {
    data_dir_from(env_path("ELASTOS_BROWSER_VM_DATA_DIR"))
}

fn data_dir_from(selected: Option<PathBuf>) -> PathBuf {
    selected.unwrap_or_else(default_data_dir)
}

fn browser_vm_vcpu_count(
    value: Option<&str>,
    platform: &str,
    host_cpus: usize,
) -> Result<u8, String> {
    match value {
        Some(value) => value
            .parse::<u8>()
            .ok()
            .filter(|count| *count > 0)
            .ok_or_else(|| "ELASTOS_BROWSER_VM_VCPUS must be an integer in 1..255".to_string()),
        None if platform == "linux" => {
            Ok(host_cpus.min(host_cpus.saturating_sub(2).clamp(2, 4)) as u8)
        }
        None => Ok(2),
    }
}

fn env_u32(name: &str, default: u32) -> Result<u32, String> {
    match std::env::var(name) {
        Ok(value) => value
            .parse::<u32>()
            .map_err(|_| format!("{name} must be a positive integer")),
        Err(_) => Ok(default),
    }
}

fn env_u64(name: &str, default: u64) -> Result<u64, String> {
    match std::env::var(name) {
        Ok(value) => value
            .parse::<u64>()
            .map_err(|_| format!("{name} must be a positive integer")),
        Err(_) => Ok(default),
    }
}

fn env_bool(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "YES"),
        Err(_) => default,
    }
}

fn default_data_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("Library/Application Support/elastos");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("elastos");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/elastos");
    }
    PathBuf::from("/var/lib/elastos")
}

fn validate_unix_socket_path_budget(label: &str, path: &Path) -> Result<(), String> {
    let text = path.to_string_lossy();
    if text.len() >= UNIX_SOCKET_PATH_BUDGET {
        return Err(format!(
            "{label} is too long for macOS Unix sockets ({} bytes): {}",
            text.len(),
            path.display()
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct PreparedLaunchRootfs {
    path: PathBuf,
    boot: PreparedBootFiles,
    /// A Linux launch overlay. The name is removed before boot. The flag stays
    /// set until launch end so cleanup can log the open inode's allocated
    /// blocks, then release it before the lease. A free lease beside a named
    /// overlay still marks a crashed launch.
    overlay: bool,
    /// The Linux overlay held open after its qcow2 header was verified; the
    /// crosvm child reopens it through `/proc/self/fd`.
    #[cfg(target_os = "linux")]
    overlay_file: Option<File>,
    /// Dropped last so the overlay and boot copies are unlinked and their
    /// descriptors closed before releasing the flock.
    _lock: Option<LifetimeFileLock>,
}

#[derive(Debug)]
struct PreparedBootFiles {
    rootfs_copy_path: PathBuf,
    kernel_path: PathBuf,
    initrd_path: PathBuf,
    owned: [bool; 3],

    /// Linux holds unnamed read-only copies. macOS holds the same three files,
    /// unlinks their names before TURN starts, and hands VZ `/dev/fd/N` for
    /// the descriptors it rechecks immediately before `initWithURL`. A
    /// directory entry is never the boot input on either system.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    rootfs_copy_file: Option<File>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    kernel_file: Option<File>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    initrd_file: Option<File>,
    /// Digest of the macOS rootfs after the trusted debugfs edit. Measured
    /// while the inode has no name, and only after that same inode matched
    /// the admitted digest while it already had no name.
    #[cfg(target_os = "macos")]
    rootfs_boot_sha256: String,
    #[cfg(target_os = "macos")]
    rootfs_boot_len: u64,
}

impl Drop for PreparedBootFiles {
    fn drop(&mut self) {
        for (path, owned) in [
            (&self.rootfs_copy_path, self.owned[0]),
            (&self.kernel_path, self.owned[1]),
            (&self.initrd_path, self.owned[2]),
        ] {
            if owned {
                let _ = fs::remove_file(path);
            }
        }
    }
}

impl PreparedLaunchRootfs {
    /// Records what the guest wrote into a Linux launch overlay and removes
    /// it while its lease is still held. Launch cleanup calls this before it
    /// removes the session directory; drop does it for any other end.
    fn remove_overlay(&mut self) {
        if !std::mem::take(&mut self.overlay) {
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(file) = self.overlay_file.as_ref() {
            if let Ok(metadata) = file.metadata() {
                trace_stage_bytes(
                    "rootfs_overlay_allocated",
                    metadata.blocks().saturating_mul(512),
                );
            }
        }
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for PreparedLaunchRootfs {
    fn drop(&mut self) {
        self.remove_overlay();
    }
}

fn shared_writable_rootfs_requested() -> bool {
    std::env::var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH")
        .map(|value| value == "0" || value.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

/// Match Runtime's explicit source Home opt-in before accepting the legacy
/// setting. The launch still boots a checked private copy in either mode.
fn source_home_dev_mode(data_dir: &Path) -> bool {
    const MAX_CONFIG: u64 = 64 * 1024;
    let read = || -> Result<bool, String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(data_dir.join("config.toml"))
            .map_err(|error| error.to_string())?;
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        if !metadata.is_file() || metadata.len() > MAX_CONFIG {
            return Ok(false);
        }
        let mut text = String::new();
        file.take(MAX_CONFIG + 1)
            .read_to_string(&mut text)
            .map_err(|error| error.to_string())?;
        if text.len() as u64 > MAX_CONFIG {
            return Ok(false);
        }
        let config: toml::Table = toml::from_str(&text).map_err(|error| error.to_string())?;
        Ok(config.get("dev_mode").and_then(toml::Value::as_bool) == Some(true))
    };
    read().unwrap_or(false)
}

fn require_private_rootfs_setting(data_dir: &Path) -> Result<(), String> {
    if shared_writable_rootfs_requested() && !source_home_dev_mode(data_dir) {
        return Err("Browser shared rootfs boot is refused; use a private launch disk".into());
    }
    Ok(())
}

fn launch_available_bytes(path: &Path) -> Result<u64, String> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let stats = unsafe { stats.assume_init() };
    // f_bavail is u32 on macOS and u64 on Linux; widening through u128 keeps
    // the product exact and gives neither platform a cast to its own type.
    let available = u128::from(stats.f_bavail) * u128::from(stats.f_frsize);
    Ok(u64::try_from(available).unwrap_or(u64::MAX))
}

#[cfg(test)]
fn copy_verified_boot_file(
    source: &Path,
    destination: &Path,
    expected: &str,
    expected_len: u64,
    check: impl Fn(&Path) -> Result<(), String>,
) -> Result<File, String> {
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| "Browser private boot artifact directory is unavailable".to_string())?;
    let name = destination
        .file_name()
        .ok_or_else(|| "Browser private boot artifact name is unavailable".to_string())?;
    let dir = open_nofollow_directory("boot", parent)?;
    confirm_open_directory("boot", parent, &dir)?;
    copy_verified_boot_file_in(
        source,
        &dir,
        name,
        destination,
        expected,
        expected_len,
        check,
    )
}

fn copy_verified_boot_file_in(
    source: &Path,
    destination_dir: &File,
    destination_name: &OsStr,
    destination_path: &Path,
    expected: &str,
    expected_len: u64,
    check: impl Fn(&Path) -> Result<(), String>,
) -> Result<File, String> {
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err("Browser launch requires signed boot artifact digests".into());
    }
    let name = CString::new(destination_name.as_bytes()).map_err(|err| err.to_string())?;
    check(source)?;
    let mut held =
        File::open(source).map_err(|error| format!("Browser boot artifact open: {error}"))?;
    if !held
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Browser boot artifact must be a regular file".into());
    }
    check(source)?;
    let output = create_private_boot_file(destination_dir, &name)?;
    // Make the inode unwritable before the copy and the long boot window.
    // The descriptor opened above stays usable for this copy; a later open
    // sees mode 0400. fchmod is not affected by umask.
    fchmod_fd(&output, 0o400)?;
    #[cfg(target_os = "macos")]
    {
        // The name is removed before the first copied byte. A digest taken
        // while that name existed is not a boot digest.
        finish_macos_unlinked_boot_copy(
            &MacUnlinkedBootCopy {
                source,
                destination_dir,
                destination_name,
                destination_link: &name,
                destination_path,
                expected,
                expected_len,
            },
            &mut held,
            output,
            check,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut output = output;
        let mut created = RemoveBootFile {
            dir: destination_dir,
            name: &name,
            // Linux never creates the directory entry, so there is nothing to unlink.
            armed: cfg!(not(target_os = "linux")),
        };
        let mut digest = Sha256::new();
        copy_bounded(&mut held, &mut output, &mut digest, expected_len)?;
        if format!("{:x}", digest.finalize()) != expected {
            return Err(
                "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
            );
        }
        output.sync_all().map_err(|error| error.to_string())?;
        check(source)?;
        let stored = hash_bounded(&mut output, expected_len)?;
        if stored != expected {
            return Err("Browser private boot artifact differs from signed bytes".into());
        }
        #[cfg(target_os = "linux")]
        {
            confirm_anonymous_boot_file(destination_dir, &name, &output, destination_path)?;
            let readonly = reopen_readonly(&output)?;
            drop(output);
            created.armed = false;
            // The launch keeps this checked description open past the crosvm spawn
            // and re-dups it above the child's fixed 3..6 lock handoff range, so the
            // child's lock dup2 cannot clobber the boot input.
            durable_launch_descriptor(&readonly)
        }
        #[cfg(not(target_os = "linux"))]
        {
            confirm_copied_name(destination_dir, &name, &output, destination_path)?;
            created.armed = false;
            durable_launch_descriptor(&output)
        }
    }
}

/// Arguments for one macOS boot copy. The writable descriptor is not an
/// eighth argument of the copy function.
#[cfg(target_os = "macos")]
struct MacUnlinkedBootCopy<'a> {
    source: &'a Path,
    destination_dir: &'a File,
    destination_name: &'a OsStr,
    destination_link: &'a CStr,
    destination_path: &'a Path,
    expected: &'a str,
    expected_len: u64,
}

#[cfg(target_os = "macos")]
fn macos_boot_copy_reopens_readonly(name: &OsStr) -> bool {
    name == "verified-vmlinux" || name == "verified-initrd"
}

/// Create the inode, seal it, drop its name, then copy. Kernel and initrd
/// are reopened read-only while the empty inode still has a name, because
/// macOS cannot downgrade a descriptor. Their writable descriptor is dropped
/// before the destination hash. The rootfs descriptor stays writable for the
/// guest; its hash also runs only after the name is gone.
#[cfg(target_os = "macos")]
fn finish_macos_unlinked_boot_copy(
    copy: &MacUnlinkedBootCopy<'_>,
    source_file: &mut File,
    mut output: File,
    check: impl Fn(&Path) -> Result<(), String>,
) -> Result<File, String> {
    let mut created = RemoveBootFile {
        dir: copy.destination_dir,
        name: copy.destination_link,
        armed: true,
    };
    let readonly = if macos_boot_copy_reopens_readonly(copy.destination_name) {
        Some(reopen_macos_readonly(copy.destination_path, &output)?)
    } else {
        None
    };
    #[cfg(test)]
    run_pre_unlink_boot_hooks(copy.destination_path);
    let label = copy.destination_name.to_str().ok_or_else(|| {
        "Browser private boot artifact name is unavailable".to_string()
    })?;
    unlink_boot_name(copy.destination_dir, label)?;
    created.armed = false;
    #[cfg(test)]
    run_macos_copy_window_hook(copy.destination_path);
    let mut digest = Sha256::new();
    copy_bounded(source_file, &mut output, &mut digest, copy.expected_len)?;
    if format!("{:x}", digest.finalize()) != copy.expected {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    output
        .sync_all()
        .map_err(|error| error.to_string())?;
    check(copy.source)?;
    if let Some(mut readonly) = readonly {
        drop(output);
        let stored = hash_bounded(&mut readonly, copy.expected_len)?;
        if stored != copy.expected {
            return Err("Browser private boot artifact differs from signed bytes".into());
        }
        readonly.rewind().map_err(|error| error.to_string())?;
        return Ok(readonly);
    }
    let stored = hash_bounded(&mut output, copy.expected_len)?;
    if stored != copy.expected {
        return Err("Browser private boot artifact differs from signed bytes".into());
    }
    durable_launch_descriptor(&output)
}

/// Re-dups a held launch descriptor above the fixed 3..6 handoff range the
/// crosvm child uses for its writer locks, so the child's lock dup2 can never
/// clobber a boot input.
fn durable_launch_descriptor(file: &File) -> Result<File, String> {
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 64) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: `fd` is a new descriptor from F_DUPFD_CLOEXEC, or we returned.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Removes a boot file this copy created when the copy does not succeed.
struct RemoveBootFile<'a> {
    dir: &'a File,
    name: &'a CStr,
    armed: bool,
}

impl Drop for RemoveBootFile<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlink_at(self.dir, self.name);
        }
    }
}

#[cfg(target_os = "linux")]
fn create_private_boot_file(dir: &File, _name: &CStr) -> Result<File, String> {
    // O_TMPFILE | O_EXCL creates an unnamed inode in the supervisor's private
    // session directory and refuses linkat. A same-UID chmod of a directory
    // name cannot reach this inode. An unsupported filesystem fails closed;
    // this path does not fall back to a named file.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c".".as_ptr(),
            libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC | libc::O_EXCL,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(private_boot_open_error(std::io::Error::last_os_error()));
    }
    // SAFETY: `fd` is a new descriptor from `openat`, or we already returned.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
fn private_boot_open_error(err: std::io::Error) -> String {
    let unsupported = matches!(err.raw_os_error(), Some(code) if {
        code == libc::EOPNOTSUPP || code == libc::ENOTSUP
    });
    if unsupported {
        format!(
            "O_TMPFILE is not supported on this filesystem ({err}); refusing to create a named file"
        )
    } else {
        format!("O_TMPFILE open failed ({err}); refusing to create a named file")
    }
}

#[cfg(not(target_os = "linux"))]
fn create_private_boot_file(dir: &File, name: &CStr) -> Result<File, String> {
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o400 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(format!(
            "Browser private boot artifact create: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a new descriptor from `openat`, or we already returned.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn fchmod_raw(fd: RawFd, mode: libc::mode_t) -> Result<(), String> {
    if unsafe { libc::fchmod(fd, mode) } != 0 {
        return Err(format!(
            "protect Browser boot artifact: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn fchmod_fd(file: &File, mode: libc::mode_t) -> Result<(), String> {
    fchmod_raw(file.as_raw_fd(), mode)
}

fn unlink_at(dir: &File, name: &CStr) -> std::io::Result<()> {
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Open the copied inode read-only by its path, then the caller unlinks the
/// path. `/dev/fd` on macOS cannot downgrade an existing descriptor.
#[cfg(target_os = "macos")]
fn reopen_macos_readonly(path: &Path, original: &File) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| format!("Browser boot artifact read-only open: {error}"))?;
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 || (flags & libc::O_ACCMODE) != libc::O_RDONLY {
        return Err("Browser boot artifact must be held read-only".into());
    }
    let opened = file.metadata().map_err(|error| error.to_string())?;
    let original = original.metadata().map_err(|error| error.to_string())?;
    if !opened.is_file()
        || opened.dev() != original.dev()
        || opened.ino() != original.ino()
        || opened.mode() & 0o777 != 0o400
    {
        return Err("Browser boot artifact path does not name the copied file".into());
    }
    durable_launch_descriptor(&file)
}

/// Remove one boot name. `ENOENT` means it is already gone. A name that is
/// still there afterwards is a different directory entry and boot stops.
#[cfg(target_os = "macos")]
fn unlink_boot_name(dir: &File, name: &str) -> Result<(), String> {
    let c_name = CString::new(name).map_err(|error| error.to_string())?;
    match unlink_at(dir, &c_name) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(libc::ENOENT) => {}
        Err(error) => {
            return Err(format!("unlink checked Browser boot artifact: {error}"));
        }
    }
    let mut listed = std::mem::MaybeUninit::<libc::stat>::uninit();
    let listed_rc = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            listed.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if listed_rc == 0 {
        return Err("Browser boot artifact still has a name".into());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::ENOENT) {
        return Err(err.to_string());
    }
    Ok(())
}

/// The inode has no directory entry and mode 0400. A same-user `chmod` of a
/// name cannot reach it. This does not reset the mode: a writable inode is
/// refused rather than recorded.
#[cfg(target_os = "macos")]
fn confirm_unlinked_readonly(file: &File, role: &str) -> Result<(), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 0 || metadata.mode() & 0o777 != 0o400 {
        return Err(format!(
            "Browser {role} boot artifact must be an unlinked read-only file"
        ));
    }
    Ok(())
}

/// Hash `file` only after it is unreachable by name. A mismatch with the
/// admitted digest refuses boot. Success leaves the descriptor at offset 0.
#[cfg(any(target_os = "macos", test))]
fn confirm_private_admitted_bytes(
    file: &mut File,
    expected_sha: &str,
    expected_len: u64,
    role: &str,
) -> Result<(), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 0 || metadata.mode() & 0o777 != 0o400 {
        return Err(format!(
            "Browser {role} boot artifact must be an unlinked read-only file"
        ));
    }
    let stored = hash_bounded(file, expected_len)?;
    if stored != expected_sha {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    file.rewind().map_err(|error| error.to_string())?;
    Ok(())
}

/// Remove the three boot names. The descriptors stay open, with no directory
/// entry a same-UID process can replace. The rootfs name is already gone
/// before debugfs; unlinking it again is `ENOENT`.
#[cfg(target_os = "macos")]
fn unlink_copied_boot_names(dir: &File, boot: &PreparedBootFiles) -> Result<(), String> {
    for name in [
        "verified-rootfs.ext4",
        "verified-vmlinux",
        "verified-initrd",
    ] {
        unlink_boot_name(dir, name)?;
    }
    for file in [
        boot.rootfs_copy_file.as_ref(),
        boot.kernel_file.as_ref(),
        boot.initrd_file.as_ref(),
    ] {
        let file = file.ok_or_else(|| "Browser VZ boot descriptor owner".to_string())?;
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        if !metadata.is_file() || metadata.nlink() != 0 || metadata.mode() & 0o777 != 0o400 {
            return Err("Browser boot artifact must be an unlinked read-only file".into());
        }
    }
    Ok(())
}

fn copy_bounded(
    from: &mut File,
    to: &mut File,
    digest: &mut Sha256,
    expected_len: u64,
) -> Result<(), String> {
    let mut copied = 0u64;
    let mut limited = from.take(expected_len.saturating_add(1));
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = limited
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if copied.saturating_add(count as u64) > expected_len {
            return Err("Browser boot artifact is larger than the signed entry".into());
        }
        digest.update(&buffer[..count]);
        to.write_all(&buffer[..count])
            .map_err(|error| error.to_string())?;
        copied += count as u64;
    }
    if copied != expected_len {
        return Err("Browser boot artifact is smaller than the signed entry".into());
    }
    Ok(())
}

fn hash_bounded(file: &mut File, expected_len: u64) -> Result<String, String> {
    file.rewind().map_err(|error| error.to_string())?;
    let mut digest = Sha256::new();
    let mut checked = 0u64;
    let mut limited = file.take(expected_len.saturating_add(1));
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = limited
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if checked.saturating_add(count as u64) > expected_len {
            return Err("Browser private boot artifact is larger than the signed entry".into());
        }
        digest.update(&buffer[..count]);
        checked += count as u64;
    }
    if checked != expected_len {
        return Err("Browser private boot artifact differs from signed bytes".into());
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn confirm_copied_name(dir: &File, name: &CStr, file: &File, path: &Path) -> Result<(), String> {
    let opened = file.metadata().map_err(|err| err.to_string())?;
    let mut listed = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            listed.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let listed = unsafe { listed.assume_init() };
    let listed_path = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    let kind = listed.st_mode & libc::S_IFMT;
    // st_dev is i32 on macOS and OpenBSD, u32 on some BSDs, and u64 on others.
    // try_from accepts every one of those widths. st_ino is u32 or u64; widen
    // both through u128, the same way the free-space check widens statvfs.
    let listed_dev = u64::try_from(listed.st_dev).map_err(|_| {
        "Browser private boot artifact device id is out of range".to_string()
    })?;
    let listed_ino = u128::from(listed.st_ino);
    if kind != libc::S_IFREG
        || listed_dev != opened.dev()
        || listed_ino != u128::from(opened.ino())
        || listed_path.file_type().is_symlink()
        || listed_path.dev() != opened.dev()
        || u128::from(listed_path.ino()) != u128::from(opened.ino())
    {
        return Err("Browser private boot artifact path does not name the copied file".into());
    }
    Ok(())
}

/// The Linux copy has no directory entry. A later chmod of the session name
/// creates a different inode and cannot change these bytes.
#[cfg(target_os = "linux")]
fn confirm_anonymous_boot_file(
    dir: &File,
    name: &CStr,
    file: &File,
    path: &Path,
) -> Result<(), String> {
    let opened = file.metadata().map_err(|err| err.to_string())?;
    if !opened.is_file() || opened.nlink() != 0 {
        return Err("Browser private boot artifact must stay unnamed".into());
    }
    let mut listed = std::mem::MaybeUninit::<libc::stat>::uninit();
    let listed_rc = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            listed.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if listed_rc == 0 {
        return Err("Browser private boot artifact must stay unnamed".into());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::ENOENT) {
        return Err(err.to_string());
    }
    if fs::symlink_metadata(path).is_ok() {
        return Err("Browser private boot artifact must stay unnamed".into());
    }
    Ok(())
}

/// Re-open the unnamed copy read-only and drop the writable description.
/// The held descriptor stays read-only for the rest of its life.
#[cfg(target_os = "linux")]
fn reopen_readonly(file: &File) -> Result<File, String> {
    let path = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .map_err(|err| err.to_string())?;
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "Browser private boot artifact read-only open: {}",
            std::io::Error::last_os_error()
        ));
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || (flags & libc::O_ACCMODE) != libc::O_RDONLY {
        unsafe { libc::close(fd) };
        return Err("Browser private boot artifact must be held read-only".into());
    }
    // SAFETY: `fd` is a new descriptor from `open`, or we already returned.
    let readonly = unsafe { File::from_raw_fd(fd) };
    let opened = readonly.metadata().map_err(|err| err.to_string())?;
    let original = file.metadata().map_err(|err| err.to_string())?;
    if !opened.is_file()
        || opened.nlink() != 0
        || opened.dev() != original.dev()
        || opened.ino() != original.ino()
        || opened.mode() & 0o777 != 0o400
    {
        return Err("Browser private boot artifact must stay an unnamed read-only copy".into());
    }
    Ok(readonly)
}

/// The copy is already an unnamed mode-0400 read-only descriptor. Another
/// full read of the rootfs cannot see a different inode, so the launch does
/// not hash those bytes again. Kernel and initrd stay small enough to hash.
#[cfg(target_os = "linux")]
fn confirm_sealed_boot_file(file: &File, role: &str) -> Result<(), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.nlink() != 0 {
        return Err(format!(
            "Browser {role} boot artifact still has a writable name"
        ));
    }
    if metadata.mode() & 0o777 != 0o400 {
        return Err(format!("Browser {role} boot artifact is writable"));
    }
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if (flags & libc::O_ACCMODE) != libc::O_RDONLY {
        return Err(format!("Browser {role} boot artifact is held writable"));
    }
    Ok(())
}

/// Hash the held descriptor again. A rewrite after the copy, including one
/// through a descriptor opened before the file became read-only, refuses boot.
#[cfg(target_os = "linux")]
fn confirm_readonly_boot_file(
    file: &File,
    expected: &str,
    expected_len: u64,
    role: &str,
) -> Result<(), String> {
    confirm_sealed_boot_file(file, role)?;
    let mut checked = file.try_clone().map_err(|error| error.to_string())?;
    let stored = hash_bounded(&mut checked, expected_len).map_err(|error| {
        format!("Browser {role} boot artifact changed after Runtime admission: {error}")
    })?;
    if stored != expected {
        return Err(format!(
            "Browser {role} boot artifact changed after Runtime admission; retry Browser open"
        ));
    }
    // The clone shares the open file description, so this puts the held
    // descriptor back at the start for the later crosvm open.
    checked.rewind().map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn confirm_held_boot_bytes(
    boot: &PreparedBootFiles,
    verified: &elastos_common::browser_vm_seed::BrowserVmSeedIdentity,
) -> Result<(), String> {
    // The rootfs copy was hashed once, then sealed O_TMPFILE|O_EXCL|0400 and
    // reopened O_RDONLY. Checking that seal is enough; hashing the rootfs
    // again would read the same inode a second and third time.
    verified
        .sha256
        .as_deref()
        .ok_or_else(|| "Browser launch requires signed rootfs digest".to_string())?;
    let kernel = verified
        .kernel
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed kernel digest".to_string())?;
    let initrd = verified
        .initrd
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed initrd digest".to_string())?;
    confirm_sealed_boot_file(
        boot.rootfs_copy_file
            .as_ref()
            .ok_or_else(|| "Browser VZ seed descriptor owner".to_string())?,
        "rootfs",
    )?;
    confirm_readonly_boot_file(
        boot.kernel_file
            .as_ref()
            .ok_or_else(|| "Browser VZ kernel descriptor owner".to_string())?,
        &kernel.sha256,
        kernel.admitted_len(),
        "kernel",
    )?;
    confirm_readonly_boot_file(
        boot.initrd_file
            .as_ref()
            .ok_or_else(|| "Browser VZ initrd descriptor owner".to_string())?,
        &initrd.sha256,
        initrd.admitted_len(),
        "initrd",
    )
}

#[cfg(target_os = "linux")]
fn confirm_linux_boot_before_start(owner: &mut VzLaunchOwner) -> Result<(), String> {
    let verified = owner
        .paths
        .verified_rootfs
        .clone()
        .ok_or_else(|| "Browser launch requires Runtime verified_rootfs identity".to_string())?;
    let launch = owner
        .launch_rootfs
        .as_mut()
        .ok_or_else(|| "Browser VZ boot files owner".to_string())?;
    confirm_held_boot_bytes(&launch.boot, &verified)?;
    let seed_fd = launch
        .boot
        .rootfs_copy_file
        .as_ref()
        .ok_or_else(|| "Browser VZ seed descriptor owner".to_string())?
        .as_raw_fd();
    let overlay = launch
        .overlay_file
        .as_mut()
        .ok_or_else(|| "Browser VZ overlay descriptor owner".to_string())?;
    linux::confirm_unlinked_overlay(overlay, seed_fd)
}

/// Re-read the unlinked macOS boot descriptors and point VZ at `/dev/fd/N`.
/// VZ opens those URLs inside `load`, so this runs before `load`.
#[cfg(target_os = "macos")]
fn confirm_macos_boot_before_start(
    owner: &mut VzLaunchOwner,
    vm: &mut VmConfig,
) -> Result<(), String> {
    let verified = owner
        .paths
        .verified_rootfs
        .clone()
        .ok_or_else(|| "Browser launch requires Runtime verified_rootfs identity".to_string())?;
    let boot = &mut owner
        .launch_rootfs
        .as_mut()
        .ok_or_else(|| "Browser VZ boot files owner".to_string())?
        .boot;
    confirm_macos_held_boot(boot, &verified)?;
    let kernel = verified
        .kernel
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed kernel digest".to_string())?;
    let initrd = verified
        .initrd
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed initrd digest".to_string())?;
    let kernel_fd = boot
        .kernel_file
        .as_ref()
        .ok_or_else(|| "Browser VZ kernel descriptor owner".to_string())?
        .as_raw_fd();
    let initrd_fd = boot
        .initrd_file
        .as_ref()
        .ok_or_else(|| "Browser VZ initrd descriptor owner".to_string())?
        .as_raw_fd();
    let rootfs_fd = boot
        .rootfs_copy_file
        .as_ref()
        .ok_or_else(|| "Browser VZ rootfs descriptor owner".to_string())?
        .as_raw_fd();
    vm.kernel_path = PathBuf::from(format!("/dev/fd/{kernel_fd}"));
    vm.initramfs_path = Some(PathBuf::from(format!("/dev/fd/{initrd_fd}")));
    vm.rootfs_path = PathBuf::from(format!("/dev/fd/{rootfs_fd}"));
    vm.held_browser_boot = Some(HeldBrowserBoot {
        kernel_fd,
        kernel_len: kernel.admitted_len(),
        kernel_sha256: HeldBrowserBoot::digest_bytes(&kernel.sha256)?,
        initrd_fd,
        initrd_len: initrd.admitted_len(),
        initrd_sha256: HeldBrowserBoot::digest_bytes(&initrd.sha256)?,
        rootfs_fd,
        rootfs_len: boot.rootfs_boot_len,
        rootfs_sha256: HeldBrowserBoot::digest_bytes(&boot.rootfs_boot_sha256)?,
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn confirm_macos_held_boot(
    boot: &mut PreparedBootFiles,
    verified: &elastos_common::browser_vm_seed::BrowserVmSeedIdentity,
) -> Result<(), String> {
    let kernel = verified
        .kernel
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed kernel digest".to_string())?;
    let initrd = verified
        .initrd
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed initrd digest".to_string())?;
    confirm_macos_descriptor(
        boot.kernel_file
            .as_ref()
            .ok_or_else(|| "Browser VZ kernel descriptor owner".to_string())?,
        &kernel.sha256,
        kernel.admitted_len(),
        false,
    )?;
    confirm_macos_descriptor(
        boot.initrd_file
            .as_ref()
            .ok_or_else(|| "Browser VZ initrd descriptor owner".to_string())?,
        &initrd.sha256,
        initrd.admitted_len(),
        false,
    )?;
    let rootfs = boot
        .rootfs_copy_file
        .as_ref()
        .ok_or_else(|| "Browser VZ rootfs descriptor owner".to_string())?;
    confirm_macos_descriptor(rootfs, &boot.rootfs_boot_sha256, boot.rootfs_boot_len, true)
}

/// `guest_writes` is the rootfs: VZ and the guest share that descriptor, so it
/// stays `O_RDWR` while its mode is 0400 and it has no name. Kernel and initrd
/// are read-only descriptors.
#[cfg(target_os = "macos")]
fn confirm_macos_descriptor(
    file: &File,
    expected: &str,
    expected_len: u64,
    guest_writes: bool,
) -> Result<(), String> {
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file()
        || metadata.nlink() != 0
        || metadata.mode() & 0o777 != 0o400
        || metadata.len() != expected_len
    {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let access = flags & libc::O_ACCMODE;
    if guest_writes {
        if access != libc::O_RDWR {
            return Err("Browser rootfs boot artifact must stay writable by the guest".into());
        }
    } else if access != libc::O_RDONLY {
        return Err("Browser boot artifact is held writable".into());
    }
    let mut checked = file.try_clone().map_err(|error| error.to_string())?;
    let stored = hash_bounded(&mut checked, expected_len)?;
    checked.rewind().map_err(|error| error.to_string())?;
    if stored != expected {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    Ok(())
}

/// VZ's URL open shares the descriptor offset and leaves it at the end.
#[cfg(target_os = "macos")]
fn rewind_macos_boot(owner: &VzLaunchOwner) -> Result<(), String> {
    let boot = &owner
        .launch_rootfs
        .as_ref()
        .ok_or_else(|| "Browser VZ boot files owner".to_string())?
        .boot;
    for file in [
        boot.kernel_file.as_ref(),
        boot.initrd_file.as_ref(),
        boot.rootfs_copy_file.as_ref(),
    ] {
        let file = file.ok_or_else(|| "Browser VZ boot descriptor owner".to_string())?;
        file.try_clone()
            .and_then(|mut held| held.rewind())
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn prepare_launch_rootfs(paths: &LaunchPaths) -> Result<PreparedLaunchRootfs, String> {
    prepare_launch_rootfs_with_available(paths, launch_available_bytes)
}

fn prepare_launch_rootfs_with_available(
    paths: &LaunchPaths,
    available_bytes: impl Fn(&Path) -> Result<u64, String>,
) -> Result<PreparedLaunchRootfs, String> {
    require_private_rootfs_setting(&browser_data_dir())?;
    let verified = paths
        .verified_rootfs
        .as_ref()
        .ok_or_else(|| "Browser launch requires Runtime verified_rootfs identity".to_string())?;
    let rootfs_hash = verified
        .sha256
        .as_deref()
        .ok_or_else(|| "Browser launch requires signed rootfs digest".to_string())?;
    let kernel = verified
        .kernel
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed kernel digest".to_string())?;
    let initrd = verified
        .initrd
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed initrd digest".to_string())?;
    let initrd_source = paths
        .initramfs_path
        .as_ref()
        .ok_or_else(|| "Browser launch requires signed initrd path".to_string())?;
    let session = open_private_session(&paths.session_dir)?;
    #[cfg(target_os = "linux")]
    if let Some(session_root) = paths.session_dir.parent() {
        remove_stale_rootfs_overlays(session_root);
    }
    let rootfs_bytes = fs::metadata(&paths.rootfs_path)
        .map_err(|e| e.to_string())?
        .len();
    let boot_bytes = rootfs_bytes
        .saturating_add(
            fs::metadata(&paths.kernel_path)
                .map_err(|e| e.to_string())?
                .len(),
        )
        .saturating_add(
            fs::metadata(initrd_source)
                .map_err(|e| e.to_string())?
                .len(),
        );
    let required_before_floor = boot_bytes.saturating_add(if cfg!(target_os = "linux") {
        rootfs_bytes
    } else {
        0
    });
    if let Some(refusal) =
        rootfs_overlay_space_refusal(required_before_floor, available_bytes(&paths.session_dir)?)
    {
        return Err(refusal);
    }
    // Hold the overlay lease before creating any boot copy so a crash mid-copy
    // leaves an unlocked lease beside partial files that the next launch cleans.
    #[cfg(target_os = "linux")]
    let overlay_lock = {
        if webrtc_send_overlay_requested() {
            return Err(
                "Browser webrtc send overlay edits a rootfs copy; a Linux launch boots an overlay of the read-only seed"
                    .to_string(),
            );
        }
        let overlay = paths.session_dir.join(ROOTFS_OVERLAY_NAME);
        LifetimeFileLock::acquire_disk_sidecar(&overlay, "Browser VM rootfs overlay")?
    };
    let mut boot = PreparedBootFiles {
        rootfs_copy_path: paths.session_dir.join("verified-rootfs.ext4"),
        kernel_path: paths.session_dir.join("verified-vmlinux"),
        initrd_path: paths.session_dir.join("verified-initrd"),
        owned: [false; 3],
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        rootfs_copy_file: None,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        kernel_file: None,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        initrd_file: None,
        #[cfg(target_os = "macos")]
        rootfs_boot_sha256: String::new(),
        #[cfg(target_os = "macos")]
        rootfs_boot_len: 0,
    };
    let rootfs_copy_file = copy_verified_boot_file_in(
        &paths.rootfs_path,
        &session,
        OsStr::new("verified-rootfs.ext4"),
        &boot.rootfs_copy_path,
        rootfs_hash,
        verified.admitted_len(),
        |path| verified.check(path),
    )?;
    #[cfg(target_os = "linux")]
    {
        boot.rootfs_copy_file = Some(rootfs_copy_file);
    }
    #[cfg(target_os = "macos")]
    {
        // The copy removed this name before the first byte. Unlink again so
        // a name that came back is refused. The test hook writes through a
        // descriptor it opened while this inode was still an empty name;
        // the digest check below refuses those bytes. Mode 0400 makes a new
        // open fail, and a chmod needs the name.
        boot.owned[0] = true;
        boot.rootfs_copy_file = Some(rootfs_copy_file);
        #[cfg(test)]
        run_named_boot_rewrite_hook(&boot.rootfs_copy_path);
        unlink_boot_name(&session, "verified-rootfs.ext4")?;
        confirm_unlinked_readonly(
            boot.rootfs_copy_file
                .as_ref()
                .ok_or_else(|| "Browser VZ rootfs descriptor owner".to_string())?,
            "rootfs",
        )?;
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        drop(rootfs_copy_file);
        boot.owned[0] = true;
    }
    let kernel_file = copy_verified_boot_file_in(
        &paths.kernel_path,
        &session,
        OsStr::new("verified-vmlinux"),
        &boot.kernel_path,
        &kernel.sha256,
        kernel.admitted_len(),
        |path| kernel.check(path),
    )?;
    #[cfg(target_os = "linux")]
    {
        boot.kernel_file = Some(kernel_file);
    }
    #[cfg(target_os = "macos")]
    {
        // The copy reopened this inode read-only while it was an empty
        // name, then unlinked that name before the first byte.
        boot.owned[1] = true;
        boot.kernel_file = Some(kernel_file);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        drop(kernel_file);
        boot.owned[1] = true;
    }
    let initrd_file = copy_verified_boot_file_in(
        initrd_source,
        &session,
        OsStr::new("verified-initrd"),
        &boot.initrd_path,
        &initrd.sha256,
        initrd.admitted_len(),
        |path| initrd.check(path),
    )?;
    #[cfg(target_os = "linux")]
    {
        boot.initrd_file = Some(initrd_file);
    }
    #[cfg(target_os = "macos")]
    {
        // The copy reopened this inode read-only while it was an empty
        // name, then unlinked that name before the first byte.
        boot.owned[2] = true;
        boot.initrd_file = Some(initrd_file);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        drop(initrd_file);
        boot.owned[2] = true;
    }
    // Every Linux launch boots an overlay, so no guest can write the seed.
    #[cfg(target_os = "linux")]
    {
        prepare_launch_rootfs_overlay(paths, overlay_lock, boot, &available_bytes)
    }
    #[cfg(target_os = "macos")]
    {
        // The Mac overlay is separately shipped and remains part of that
        // host's closure; Linux consumes the admitted guest's baked service.
        // Re-hash the unnamed rootfs against the admitted digest before
        // debugfs. The boot digest is that image plus the trusted edit,
        // measured while the inode still has no name. A hash of a named
        // file is never stored.
        {
            let rootfs = boot
                .rootfs_copy_file
                .as_mut()
                .ok_or_else(|| "Browser VZ rootfs descriptor owner".to_string())?;
            confirm_private_admitted_bytes(
                rootfs,
                rootfs_hash,
                verified.admitted_len(),
                "rootfs",
            )?;
            overlay_guest_selkies_control_service(
                rootfs,
                &paths.session_dir,
                verified.control_service.as_ref(),
            )?;
        }
        overlay_guest_webrtc_send_diagnostic(&boot.rootfs_copy_path)?;
        let (rootfs_len, rootfs_sha) = {
            let rootfs = boot
                .rootfs_copy_file
                .as_mut()
                .ok_or_else(|| "Browser VZ rootfs descriptor owner".to_string())?;
            // Do not fchmod here. A same-user chmod that landed on this inode
            // must refuse, not be reset and then recorded.
            confirm_unlinked_readonly(rootfs, "rootfs")?;
            let rootfs_len = rootfs.metadata().map_err(|error| error.to_string())?.len();
            let rootfs_sha = hash_bounded(rootfs, rootfs_len)?;
            rootfs.rewind().map_err(|error| error.to_string())?;
            (rootfs_len, rootfs_sha)
        };
        unlink_copied_boot_names(&session, &boot)?;
        boot.owned = [false; 3];
        boot.rootfs_boot_sha256 = rootfs_sha;
        boot.rootfs_boot_len = rootfs_len;
        let launch_rootfs = boot.rootfs_copy_path.clone();
        Ok(PreparedLaunchRootfs {
            path: launch_rootfs,
            boot,
            overlay: false,
            _lock: None,
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let launch_rootfs = boot.rootfs_copy_path.clone();
        overlay_guest_webrtc_send_diagnostic(&launch_rootfs)?;
        Ok(PreparedLaunchRootfs {
            path: launch_rootfs,
            boot,
            overlay: false,
            _lock: None,
        })
    }
}

/// The per-launch qcow2 overlay in the launch's session directory.
#[cfg(target_os = "linux")]
const ROOTFS_OVERLAY_NAME: &str = "rootfs.qcow2";

/// Session boot artifacts owned by the overlay lease on Linux.
#[cfg(target_os = "linux")]
const STALE_SESSION_FILES: [&str; 4] = [
    ROOTFS_OVERLAY_NAME,
    "verified-rootfs.ext4",
    "verified-vmlinux",
    "verified-initrd",
];

/// Free space a launch keeps beyond its overlay's worst case (every block of
/// the seed rewritten): the room the Home keeps for update staging.
const ROOTFS_OVERLAY_FREE_FLOOR: u64 = 4 * 1024 * 1024 * 1024;

/// The refusal when this computer cannot hold a launch overlay's worst case
/// plus the floor.
fn rootfs_overlay_space_refusal(seed_bytes: u64, available: u64) -> Option<String> {
    let required = seed_bytes.saturating_add(ROOTFS_OVERLAY_FREE_FLOOR);
    (available < required).then(|| {
        json!({
            "schema": "elastos.browser.engine.launch-error/v1",
            "code": "launch_refused",
            "message": "Browser cannot open.",
            "refusal": elastos_common::browser_protocol::BrowserLaunchRefusal::InsufficientFreeSpace {
                required_bytes: required,
                available_bytes: available,
            },
        }).to_string()
    })
}

/// Linux boots a per-launch qcow2 overlay backed by a private copy of the
/// signed rootfs. The launch owns the copy and its overlay until VM cleanup.
#[cfg(target_os = "linux")]
fn prepare_launch_rootfs_overlay(
    paths: &LaunchPaths,
    lock: LifetimeFileLock,
    boot: PreparedBootFiles,
    available_bytes: &impl Fn(&Path) -> Result<u64, String>,
) -> Result<PreparedLaunchRootfs, String> {
    let seed_bytes = boot
        .rootfs_copy_file
        .as_ref()
        .ok_or_else(|| "Browser VM rootfs seed descriptor is absent".to_string())?
        .metadata()
        .map_err(|error| format!("Browser VM rootfs seed: {error}"))?
        .len();
    if let Some(refusal) =
        rootfs_overlay_space_refusal(seed_bytes, available_bytes(&paths.session_dir)?)
    {
        return Err(refusal);
    }
    let overlay = paths.session_dir.join(ROOTFS_OVERLAY_NAME);
    let seed_fd = boot
        .rootfs_copy_file
        .as_ref()
        .ok_or("Browser VM rootfs seed descriptor is absent")?
        .as_raw_fd();
    let mut prepared = PreparedLaunchRootfs {
        path: overlay,
        boot,
        overlay: true,
        overlay_file: None,
        _lock: Some(lock),
    };
    let held_overlay = linux::create_rootfs_overlay(&linux::crosvm_binary(), seed_fd, &prepared.path)
        .map_err(|error| format!("failed to prepare the Browser VM rootfs overlay: {error}"))?;
    // Hold the verified overlay open above the child lock handoff range; the
    // crosvm child reopens it read-write through /proc/self/fd at boot.
    // The overlay never had a name. Recheck its header. The rootfs copy is
    // already a sealed read-only descriptor, so only kernel and initrd are
    // hashed again after the create_qcow2 window.
    prepared.overlay_file = Some(durable_launch_descriptor(&held_overlay)?);
    let verified = paths.verified_rootfs.as_ref().ok_or_else(|| {
        "Browser launch requires Runtime verified_rootfs identity".to_string()
    })?;
    confirm_held_boot_bytes(&prepared.boot, verified)?;
    let overlay = prepared
        .overlay_file
        .as_mut()
        .ok_or_else(|| "Browser VZ overlay descriptor owner".to_string())?;
    linux::confirm_unlinked_overlay(overlay, seed_fd)?;
    // `overlay` stays true until launch end. Cleanup logs the open inode's
    // allocated blocks before the descriptor and the lease are dropped.
    Ok(prepared)
}

/// Removes the overlays and boot copies that crashed launches left in other
/// session directories. A live launch holds its overlay's lease from before
/// boot-file copy until after cleanup removes the files.
#[cfg(target_os = "linux")]
fn remove_stale_rootfs_overlays(session_root: &Path) {
    let Ok(entries) = fs::read_dir(session_root) else {
        return;
    };
    for entry in entries.flatten() {
        let is_session = entry.file_name().to_string_lossy().starts_with("vz-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_session {
            continue;
        }
        let session = entry.path();
        let has_stale_file = STALE_SESSION_FILES
            .iter()
            .any(|name| fs::symlink_metadata(session.join(name)).is_ok());
        if !has_stale_file {
            continue;
        }
        let overlay = session.join(ROOTFS_OVERLAY_NAME);
        let Ok(lease) = open_lifetime_lock(&disk_lifetime_lock_path(&overlay), false) else {
            continue;
        };
        if try_lock_exclusive(&lease) == Ok(true) {
            let mut removed_any = false;
            for name in STALE_SESSION_FILES {
                if fs::remove_file(session.join(name)).is_ok() {
                    removed_any = true;
                }
            }
            if removed_any {
                trace_stage(
                    "stale_rootfs_overlay_removed",
                    overlay.display().to_string(),
                );
            }
        }
    }
}

#[cfg(any(target_os = "macos", test))]
const GUEST_SELKIES_CONTROL_SERVICE: &str = "/opt/elastos/bin/browser-selkies-control-service.mjs";
#[cfg(any(target_os = "macos", test))]
fn find_debugfs_bin() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("ELASTOS_DEBUGFS_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "ELASTOS_DEBUGFS_BIN is not a file: {}",
            path.display()
        ));
    }
    for candidate in [
        "/opt/homebrew/opt/e2fsprogs/sbin/debugfs",
        "/usr/local/opt/e2fsprogs/sbin/debugfs",
        "/usr/sbin/debugfs",
        "/sbin/debugfs",
    ] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err("debugfs is required to overlay the guest Browser control service".to_string())
}

#[cfg(any(target_os = "macos", test))]
fn source_home_control_override_allowed(data: &Path) -> bool {
    if !source_home_dev_mode(data) {
        return false;
    }
    // Consumed release state always owns admission, even with dev_mode set.
    match fs::symlink_metadata(data.join("installation")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return false,
    }
    let bytes = match fs::read(data.join("sources.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    let Ok(config) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(sources) = config["sources"].as_array() else {
        return false;
    };
    let selected = config["default_source"]
        .as_str()
        .filter(|name| !name.is_empty());
    let source = match selected {
        Some(name) => sources
            .iter()
            .find(|source| source["name"].as_str() == Some(name)),
        None => sources.first(),
    };
    source.is_none_or(|source| source["install_path"].as_str().is_none_or(str::is_empty))
}

#[cfg(any(target_os = "macos", test))]
fn host_selkies_control_service_path() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE") {
        // Only the installed release's signed script reaches a production
        // launch; the override is a source-home dev escape hatch.
        if !source_home_control_override_allowed(&browser_data_dir()) {
            return Err(
                "ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE requires the source-home dev opt-in; production launches use the installed release script".to_string(),
            );
        }
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE is not a file: {}",
            path.display()
        ));
    }
    let candidate = browser_data_dir().join("scripts/browser-selkies-control-service.mjs");
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err("Browser selkies control service source is missing".to_string())
}

/// Test stand-in for a same-user process that rewrites a named boot copy
/// after that copy's own hash and before the name is removed.
#[cfg(all(test, target_os = "macos"))]
static NAMED_BOOT_REWRITE_HOOK: std::sync::Mutex<Option<fn(&Path)>> =
    std::sync::Mutex::new(None);

/// Test stand-in for a same-user process that rewrites the named control
/// service after the copy's own hash and before the name is removed.
#[cfg(test)]
static CONTROL_SERVICE_UNLINK_HOOK: std::sync::Mutex<Option<fn(&Path)>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "macos"))]
fn set_named_boot_rewrite_hook(hook: Option<fn(&Path)>) {
    *NAMED_BOOT_REWRITE_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = hook;
}

#[cfg(all(test, target_os = "macos"))]
fn set_control_service_unlink_hook(hook: Option<fn(&Path)>) {
    *CONTROL_SERVICE_UNLINK_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = hook;
}

/// Runs after `fchmod` and the read-only reopen, while the inode is still
/// an empty directory entry. The copy has not written a byte.
#[cfg(all(test, target_os = "macos"))]
fn run_pre_unlink_boot_hooks(path: &Path) {
    run_named_boot_rewrite_hook(path);
    let hook = CONTROL_SERVICE_UNLINK_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(hook) = *hook {
        hook(path);
    }
}

/// A same-UID process trying to open the boot copy by name during the
/// byte copy. The name is already gone, so the open fails.
#[cfg(all(test, target_os = "macos"))]
static MACOS_COPY_WINDOW_HOOK: std::sync::Mutex<Option<fn(&Path)>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "macos"))]
fn set_macos_copy_window_hook(hook: Option<fn(&Path)>) {
    *MACOS_COPY_WINDOW_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = hook;
}

#[cfg(all(test, target_os = "macos"))]
fn run_macos_copy_window_hook(path: &Path) {
    let hook = MACOS_COPY_WINDOW_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(hook) = *hook {
        hook(path);
    }
}

#[cfg(all(test, target_os = "macos"))]
fn run_named_boot_rewrite_hook(path: &Path) {
    let hook = NAMED_BOOT_REWRITE_HOOK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(hook) = *hook {
        hook(path);
    }
}

#[cfg(any(target_os = "macos", test))]
fn overlay_guest_selkies_control_service(
    rootfs: &File,
    session_dir: &Path,
    admitted: Option<&elastos_common::browser_vm_seed::BrowserVmBootArtifact>,
) -> Result<(), String> {
    let source = host_selkies_control_service_path()?;
    let admitted =
        admitted.ok_or("Browser launch requires Runtime-admitted control-service digest")?;
    let session = open_private_session(session_dir)?;
    let staging = session_dir.join("verified-control-service.mjs");
    let mut checked = copy_verified_boot_file_in(
        &source,
        &session,
        OsStr::new("verified-control-service.mjs"),
        &staging,
        &admitted.sha256,
        admitted.admitted_len(),
        |path| admitted.check(path),
    )?;
    // Linux never creates this name. A name that does exist is a different
    // inode from the O_TMPFILE copy, so boot stops. macOS unlinks the name
    // and hashes the inode again before debugfs can read it. A digest taken
    // while the name existed is not accepted here.
    #[cfg(test)]
    {
        let hook = CONTROL_SERVICE_UNLINK_HOOK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(hook) = *hook {
            hook(&staging);
        }
    }
    #[cfg(target_os = "linux")]
    if fs::symlink_metadata(&staging).is_ok() {
        return Err("Browser control service copy must stay unnamed".into());
    }
    #[cfg(target_os = "macos")]
    unlink_boot_name(&session, "verified-control-service.mjs")?;
    confirm_private_admitted_bytes(
        &mut checked,
        &admitted.sha256,
        admitted.admitted_len(),
        "control service",
    )?;
    let service_fd = checked.as_raw_fd();
    let rootfs_fd = rootfs.as_raw_fd();
    let debugfs = find_debugfs_bin()?;
    run_debugfs_on_held_rootfs(
        &debugfs,
        &format!("rm {GUEST_SELKIES_CONTROL_SERVICE}"),
        rootfs_fd,
        None,
        "debugfs rm guest Browser control service failed",
    )?;
    run_debugfs_on_held_rootfs(
        &debugfs,
        &format!("write /dev/fd/{service_fd} {GUEST_SELKIES_CONTROL_SERVICE}"),
        rootfs_fd,
        Some(service_fd),
        "debugfs write guest Browser control service failed",
    )?;
    emit_stderr_line(&format!(
        "browser-vz-engine-supervisor stage=guest_control_overlay source={}",
        source.display()
    ));
    Ok(())
}

/// debugfs `-w` opens `/dev/fd/N` by path. macOS applies the inode mode to
/// that open, so mode 0400 is EACCES, and debugfs still exits 0. A boot copy
/// already has no name, so mode 0600 for this writer does not publish a
/// directory entry. Drop puts the previous mode back.
#[cfg(any(target_os = "macos", test))]
struct DebugfsReopenMode {
    fd: RawFd,
    mode: libc::mode_t,
}

#[cfg(any(target_os = "macos", test))]
impl DebugfsReopenMode {
    fn open_for_writer(fd: RawFd) -> Result<Self, String> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
            return Err(format!(
                "debugfs reopen mode: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mode = unsafe { stat.assume_init() }.st_mode & 0o777;
        fchmod_raw(fd, 0o600)?;
        Ok(Self { fd, mode })
    }
}

#[cfg(any(target_os = "macos", test))]
impl Drop for DebugfsReopenMode {
    fn drop(&mut self) {
        let _ = fchmod_raw(self.fd, self.mode);
    }
}

#[cfg(any(target_os = "macos", test))]
fn debugfs_reported_failure(output: &std::process::Output) -> bool {
    if !output.status.success() {
        return true;
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    text.contains("Filesystem not open")
        || text.contains("Permission denied")
        || text.contains("File not found")
        || text.contains("Bad file descriptor")
}

/// debugfs has to see the held rootfs. The image argument is `/dev/fd/N`, and
/// that descriptor is inherited only after CLOEXEC is cleared.
#[cfg(any(target_os = "macos", test))]
fn run_debugfs_on_held_rootfs(
    debugfs: &Path,
    script: &str,
    rootfs_fd: RawFd,
    inherited: Option<RawFd>,
    failure: &str,
) -> Result<(), String> {
    let _reopen = DebugfsReopenMode::open_for_writer(rootfs_fd)?;
    let mut command = Command::new(debugfs);
    command
        .args(["-w", "-R", script, &format!("/dev/fd/{rootfs_fd}")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe fcntl runs after fork.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(rootfs_fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(fd) = inherited {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let output = command
        .spawn_gated()
        .and_then(|child| child.wait_with_output())
        .map_err(|err| format!("{failure}: {err}"))?;
    if debugfs_reported_failure(&output) {
        return Err(format!(
            "{failure}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn webrtc_send_overlay_requested() -> bool {
    std::env::var("ELASTOS_BROWSER_WEBRTC_SEND_OVERLAY")
        .ok()
        .as_deref()
        == Some("1")
}

#[cfg(any(not(target_os = "linux"), test))]
fn overlay_guest_webrtc_send_diagnostic(_rootfs: &Path) -> Result<(), String> {
    if webrtc_send_overlay_requested() {
        return Err("Browser WebRTC overlay requires signed-release admission; environment-selected files are refused".to_string());
    }
    Ok(())
}

fn profile_disk_from_request(request: &Value) -> Result<(String, PathBuf), String> {
    let profile = request
        .get("profile")
        .and_then(Value::as_object)
        .ok_or_else(|| "Browser profile descriptor is required".to_string())?;
    if profile.get("schema").and_then(Value::as_str) != Some("elastos.browser.profile/v1")
        || profile.get("scope").and_then(Value::as_str) != Some("active_principal")
        || profile.get("storage").and_then(Value::as_str) != Some("principal_owned_profile_disk")
        || profile.get("storage_posture").and_then(Value::as_str)
            != Some("principal_owned_reset_scoped_unprotected")
        || profile.get("protected_storage").and_then(Value::as_bool) != Some(false)
        || profile.get("encrypted").and_then(Value::as_bool) != Some(false)
        || profile.get("recoverable").and_then(Value::as_bool) != Some(false)
        || profile.get("recovery").and_then(Value::as_str) != Some("not_recovery_kit_packaged")
        || profile.get("reset").and_then(Value::as_str) != Some("whole_profile")
    {
        return Err("unsupported Browser profile descriptor".to_string());
    }
    if profile.get("public_uri").and_then(Value::as_str)
        != Some("localhost://Users/self/BrowserProfiles/default/profile.ext4")
    {
        return Err("Browser profile public_uri must use the Users/self alias".to_string());
    }
    let uri = profile
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser profile uri is required".to_string())?;
    if !uri.starts_with("localhost://Users/")
        || !uri.ends_with("/BrowserProfiles/default/profile.ext4")
        || uri.contains(['\0', '\r', '\n'])
        || uri.contains("/../")
        || uri.ends_with("/..")
    {
        return Err(
            "Browser profile uri must be under the active principal BrowserProfiles root"
                .to_string(),
        );
    }
    let profile_key = profile
        .get("profile_key")
        .and_then(Value::as_str)
        .ok_or_else(|| "Browser profile_key is required".to_string())?;
    if !elastos_common::is_safe_browser_profile_key(profile_key)
        || !profile_key.starts_with("profile-")
        || profile_key.len() != 72
    {
        return Err("Browser profile_key is unsafe".to_string());
    }
    let disk_path = PathBuf::from(
        profile
            .get("disk_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "Browser profile disk_path is required".to_string())?,
    );
    validate_profile_disk_path(&disk_path)?;
    Ok((profile_key.to_string(), disk_path))
}

#[derive(Debug)]
struct PreparedBrowserProfileDisk {
    profile_key: String,
    path: PathBuf,
    initialize: bool,
    _lock: LifetimeFileLock,
}

fn prepare_browser_profile_disk(request: &Value) -> Result<PreparedBrowserProfileDisk, String> {
    let (profile_key, disk_path) = profile_disk_from_request(request)?;
    if let Some(parent) = disk_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create Browser profile disk root failed: {err}"))?;
    }
    let lock =
        LifetimeFileLock::acquire_disk_sidecar(&disk_path, "principal Browser profile disk")?;
    let initialize = ensure_sparse_profile_disk(&disk_path, &profile_key)?;
    Ok(PreparedBrowserProfileDisk {
        profile_key,
        initialize,
        _lock: lock,
        path: disk_path,
    })
}

fn append_browser_profile_boot_arg(boot_args: &mut String, profile_key: &str, initialize: bool) {
    // This host owns profile arguments, including any caller-supplied override.
    *boot_args = boot_args
        .split_whitespace()
        .filter(|arg| {
            !arg.starts_with("elastos.browser_profile=")
                && !arg.starts_with("elastos.browser_profile_disk=")
                && !arg.starts_with("elastos.browser_profile_initialize=")
        })
        .collect::<Vec<_>>()
        .join(" ");
    *boot_args = format!(
        "{boot_args} elastos.browser_profile={profile_key} elastos.browser_profile_disk=required"
    );
    if initialize {
        boot_args.push_str(" elastos.browser_profile_initialize=new");
    }
}

#[cfg(test)]
fn attach_browser_profile_disk(vm_config: &mut VmConfig, request: &Value) -> Result<(), String> {
    let profile_disk = prepare_browser_profile_disk(request);
    #[cfg(target_os = "linux")]
    let profile_disk = profile_disk.map_err(|error| {
        if let Some(path) = request["profile"]["disk_path"].as_str() {
            if let Ok(lock) = File::open(disk_lifetime_lock_path(Path::new(path))) {
                return format!("{error}\n{}", linux::tests::slot_lock_holders(&lock));
            }
        }
        error
    });
    let profile_disk = profile_disk?;
    vm_config.data_disk_path = Some(profile_disk.path);
    append_browser_profile_boot_arg(
        &mut vm_config.boot_args,
        &profile_disk.profile_key,
        profile_disk.initialize,
    );
    Ok(())
}

fn validate_profile_disk_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| component.as_os_str() == std::ffi::OsStr::new(".."))
        || path.to_string_lossy().contains(['\0', '\r', '\n'])
        || !path.ends_with("BrowserProfiles/default/profile.ext4")
    {
        return Err(
            "Browser profile disk_path must be an absolute active-principal profile disk path"
                .to_string(),
        );
    }
    Ok(())
}

fn ensure_sparse_profile_disk(path: &Path, profile_key: &str) -> Result<bool, String> {
    let marker = format!("ELASTOS_BROWSER_PROFILE_NEW_V1:{profile_key}");
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err("Browser profile disk must be a regular file with one link".to_string());
            }
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|error| format!("inspect Browser profile disk intent failed: {error}"))?;
            let opened = file.metadata().map_err(|error| {
                format!("inspect Browser profile disk metadata failed: {error}")
            })?;
            if !opened.is_file()
                || opened.nlink() != 1
                || opened.dev() != metadata.dev()
                || opened.ino() != metadata.ino()
            {
                return Err("Browser profile disk identity changed during inspection".to_string());
            }
            let mut header = vec![0; marker.len()];
            match file.read_exact(&mut header) {
                // The guest erases the marker and syncs before its only
                // format attempt, and the marker is the only data this owner
                // wrote. Marker intact and nothing else allocated: no guest
                // ever wrote this disk (a launch failed before the profile
                // mount), so the same creation intent is still the only one.
                Ok(()) if header == marker.as_bytes() && profile_disk_unwritten(&opened) => {
                    return Ok(true);
                }
                Ok(()) if header == marker.as_bytes() => {
                    return Err(json!({
                        "schema": "elastos.browser.engine.launch-error/v1",
                        "code": "profile_recovery_required",
                        "message": "Browser profile initialization did not finish. Existing profile state is preserved. Reset profile requires explicit confirmation to clear its saved data.",
                    })
                    .to_string());
                }
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => {}
                Err(error) => {
                    return Err(format!("read Browser profile disk intent failed: {error}"));
                }
            }
            // Other existing bytes, including incomplete creation, never
            // renew intent.
            return Ok(false);
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("inspect Browser profile disk failed: {error}")),
    }
    let size_mib = env_u64(
        "ELASTOS_BROWSER_VM_PROFILE_DISK_MIB",
        DEFAULT_PROFILE_DISK_MIB,
    )?;
    if !(128..=65536).contains(&size_mib) {
        return Err("ELASTOS_BROWSER_VM_PROFILE_DISK_MIB must be 128..65536".to_string());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| {
            format!(
                "create Browser profile disk {} failed: {err}",
                path.display()
            )
        })?;
    file.set_len(size_mib * 1024 * 1024).map_err(|err| {
        format!(
            "resize Browser profile disk {} failed: {err}",
            path.display()
        )
    })?;
    // The guest consumes this marker before its sole authorized format attempt.
    file.write_all(marker.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("initialize Browser profile disk intent failed: {err}"))?;
    Ok(true)
}

/// A sparse profile disk holding only the creation marker has at most a few
/// filesystem blocks allocated; a formatted one has megabytes of metadata.
const UNWRITTEN_PROFILE_DISK_MAX_ALLOCATED: u64 = 1024 * 1024;

fn profile_disk_unwritten(metadata: &fs::Metadata) -> bool {
    metadata.blocks().saturating_mul(512) <= UNWRITTEN_PROFILE_DISK_MAX_ALLOCATED
}

fn browser_vm_manifest(memory_mib: u32, vcpu_count: u8) -> CapsuleManifest {
    CapsuleManifest {
        schema: SCHEMA_V1.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        name: "browser-vm-target".to_string(),
        description: Some("ElastOS Browser VM target".to_string()),
	        author: Some("elastos".to_string()),
	        role: CapsuleRole::App,
	        capsule_type: CapsuleType::MicroVM,
	        runtime_abi: None,
	        bus_contract: None,
	        wit_world_sha256: None,
	        execution: None,
	        projections: Vec::new(),
	        entrypoint: "rootfs.ext4".to_string(),
        requires: Vec::new(),
        provides: None,
        authority: None,
        capabilities: Vec::new(),
        interfaces: Vec::new(),
        resources: ResourceLimits {
            memory_mb: memory_mib,
            cpu_shares: 100,
            gpu: false,
            model_tokens: None,
        },
        permissions: Permissions::default(),
        microvm: Some(MicroVmConfig {
            kernel: None,
            boot_args:
                "console=hvc0 reboot=k panic=1 root=/dev/vda rootfstype=ext4 rw init=/opt/elastos/bin/browser-vm-init random.trust_cpu=on"
                  .to_string(),
            http_port: None,
            vcpu_count: Some(vcpu_count),
            rootfs_cid: None,
            kernel_cid: None,
            rootfs_size: None,
            persistent_storage_mb: None,
        }),
        providers: None,
        icon: None,
        viewer: None,
        window_policy: None,
        model_content: None,
        agent: None,
        asks: Vec::new(),
        signature: None,
    }
}

fn prepare_socket_path(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Err(format!(
            "Browser VZ control socket path already exists for this exact binding: {}",
            path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn current_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn validate_runtime_stream_socket_path(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    if !metadata.file_type().is_socket() {
        return Err(format!(
            "adapter_ipc.runtime_stream_path is not a Unix socket: {}",
            path.display()
        ));
    }
    Ok(())
}

async fn open_guest_page(
    provider: Arc<VzProvider>,
    handle: &CapsuleHandle,
    request: &Value,
    paths: &LaunchPaths,
    ready_timeout: Duration,
) -> Result<Value, String> {
    let control_port = paths.control_port;
    let guest_request = guest_control_open_request(request);
    let deadline = Instant::now() + ready_timeout;
    let mut last_error = String::new();
    let mut result = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err(format!(
                "timed out opening Browser VM guest page via control port {control_port}: {last_error}"
            ));
        }
        let attempt_timeout = remaining.min(Duration::from_secs(1));
        match connect_vsock_with_retry(provider.clone(), handle, control_port, attempt_timeout)
            .await
        {
            Ok(fd) => {
                match http_json_over_fd(fd, "POST", "/pages", Some(&guest_request), Some(remaining))
                {
                    Ok(result) => break Ok(result),
                    Err(error) if is_retryable_guest_control_open_error(&error) => {
                        last_error = error;
                    }
                    Err(error) if is_guest_control_response_timeout(&error) => break Err(error),
                    Err(error) => break Err(error),
                }
            }
            Err(error) => {
                last_error = error;
            }
        }
        tokio::time::sleep(
            Duration::from_millis(500).min(deadline.saturating_duration_since(Instant::now())),
        )
        .await;
    }?;
    result["engine"] = json!("chromium_microvm");
    result["control_socket_path"] = json!(paths.control_socket_path.to_string_lossy().to_string());
    result["isolated_session"] = json!(true);
    result["isolation"] = json!({
        "schema": "elastos.browser.engine.isolation/v1",
        "kind": "per_launch_vm_target",
        "session_dir": paths.session_dir.to_string_lossy().to_string(),
    });
    if let Some(display) = result
        .get_mut("display_session")
        .and_then(Value::as_object_mut)
    {
        display.insert(
            "display_backend".to_string(),
            json!("vm_selkies_gstreamer_webrtc"),
        );
        display.insert("media_transport".to_string(), json!("runtime_relay"));
        normalize_display_media_from_offer(display);
        display.insert("network_mode".to_string(), json!("runtime_net_only"));
        display.insert("direct_network".to_string(), json!(false));
    }
    Ok(result)
}

fn guest_control_open_request(request: &Value) -> Value {
    let mut guest_request = request.clone();
    guest_request["schema"] = json!("elastos.browser.vm-guest.open/v1");
    guest_request["launch_request"]["engine"] = json!("selkies_gstreamer");
    if let Some(launch) = guest_request
        .get_mut("launch_request")
        .and_then(Value::as_object_mut)
    {
        launch.remove("transport_authority");
        launch.remove("transport_secret");
        launch.remove("vm_id");
    }
    guest_request
}

fn normalize_display_media_from_offer(display: &mut serde_json::Map<String, Value>) {
    let video_sdp = display
        .get("initial_offer")
        .and_then(|offer| offer.get("sdp"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let audio_sdp = display
        .get("audio_offer")
        .and_then(|offer| offer.get("sdp"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| video_sdp.clone());
    if let Some(sdp) = video_sdp {
        display.insert(
            "video".to_string(),
            json!(sdp_has_media_kind(&sdp, "video")),
        );
    }
    if let Some(sdp) = audio_sdp {
        display.insert(
            "audio".to_string(),
            json!(sdp_has_media_kind(&sdp, "audio")),
        );
    }
}

fn sdp_has_media_kind(sdp: &str, kind: &str) -> bool {
    let prefix = format!("m={kind} ");
    sdp.lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .any(|line| line.starts_with(&prefix))
}

fn is_retryable_guest_control_open_error(error: &str) -> bool {
    // Only raw connection failures can mean the control service is still starting.
    // A completed HTTP response is a page-open outcome, including HTTP 503.
    let error = error.to_ascii_lowercase();
    error.starts_with("connection reset") || error.starts_with("broken pipe")
}

fn is_guest_control_response_timeout(error: &str) -> bool {
    error.contains("Browser VM control HTTP response timed out")
}

fn guest_profile_disk_flush_accepted(result: &Value) -> bool {
    result.get("ok") == Some(&Value::Bool(true))
        && result.get("profile_disk_flushed") == Some(&Value::Bool(true))
        && result.get("profile_disk_unmounted") == Some(&Value::Bool(true))
        && result.get("leftover_writers_killed") != Some(&Value::Bool(true))
}

fn format_guest_profile_flush(result: &Value) -> String {
    let flushed = result.get("profile_disk_flushed") == Some(&Value::Bool(true));
    let unmounted = result.get("profile_disk_unmounted") == Some(&Value::Bool(true));
    let leftover_killed = result.get("leftover_writers_killed") == Some(&Value::Bool(true));
    let fields = format!(
        "profile_disk_flushed={flushed} profile_disk_unmounted={unmounted} leftover_writers_killed={leftover_killed}"
    );
    if guest_profile_disk_flush_accepted(result) {
        format!("ok=true {fields}")
    } else if let Some(error) = result.get("error").and_then(Value::as_str) {
        format!("ok=false {fields} error={error}")
    } else {
        format!("ok=false {fields}")
    }
}

async fn request_guest_profile_disk_flush(
    provider: Arc<VzProvider>,
    handle: &CapsuleHandle,
    control_port: u32,
) -> Value {
    let timeout = match env_u32(
        "ELASTOS_BROWSER_VM_PROFILE_FLUSH_TIMEOUT_MS",
        DEFAULT_PROFILE_FLUSH_TIMEOUT_MS,
    ) {
        Ok(ms) => Duration::from_millis(ms as u64),
        Err(error) => {
            return json!({
                "ok": false,
                "error": bounded_message(&error),
            });
        }
    };
    match connect_vsock_with_retry(provider, handle, control_port, timeout).await {
        Ok(fd) => match http_json_over_fd(fd, "POST", "/shutdown", None, Some(timeout)) {
            Ok(result) => result,
            Err(error) => json!({
                "ok": false,
                "error": bounded_message(&error),
            }),
        },
        Err(error) => json!({
            "ok": false,
            "error": bounded_message(&error),
        }),
    }
}

async fn connect_vsock_with_retry(
    provider: Arc<VzProvider>,
    handle: &CapsuleHandle,
    port: u32,
    timeout: Duration,
) -> Result<OwnedFd, String> {
    let deadline = Instant::now() + timeout;
    let mut last_error = String::new();
    while Instant::now() < deadline {
        let attempt_timeout = Duration::from_millis(env_u32(
            "ELASTOS_BROWSER_VM_VSOCK_ATTEMPT_TIMEOUT_MS",
            1_000,
        )? as u64)
        .min(deadline.saturating_duration_since(Instant::now()));
        match tokio::time::timeout(attempt_timeout, provider.vsock_connect(handle, port)).await {
            Ok(Ok(fd)) => return Ok(fd),
            Ok(Err(error)) => last_error = error.to_string(),
            Err(_) => {
                last_error = format!(
                    "connect attempt timed out after {} ms",
                    attempt_timeout.as_millis()
                );
            }
        }
        // A stopped VM never answers; end the launch now instead of at the
        // startup observation budget.
        let state = provider.guest_state_label(handle).await;
        if state == "Stopped" || state == "Error" {
            #[cfg(target_os = "linux")]
            if let Some(detail) = provider.exit_detail(handle) {
                last_error = detail;
            }
            return Err(format!(
                "Browser VM guest stopped ({state}) before it answered on vsock port {port}: {last_error}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(format!(
        "timed out connecting to Browser VM guest vsock port {port}: {last_error}"
    ))
}

async fn bootstrap_vz_transport(
    provider: Arc<VzProvider>,
    handle: &CapsuleHandle,
    transport: &VzTransportLaunch,
    timeout: Duration,
) -> Result<Value, String> {
    let port = transport
        .authority
        .get("bootstrap_vsock_port")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| "Browser VZ bootstrap vsock port is missing".to_string())?;
    let fd = connect_vsock_with_retry(provider, handle, port, timeout).await?;
    let mut stream = File::from(fd);
    set_file_read_timeout(&stream, timeout)?;
    set_file_write_timeout(&stream, timeout)?;
    let request = json!({
        "schema": "elastos.browser.vz-transport-bootstrap/v1",
        "authority": transport.authority,
        "secret": transport.secret,
    });
    let mut bytes = serde_json::to_vec(&request).map_err(|err| err.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err("Browser VZ transport bootstrap request is too large".to_string());
    }
    bytes.push(b'\n');
    stream
        .write_all(&bytes)
        .and_then(|_| stream.flush())
        .map_err(|err| format!("Browser VZ transport bootstrap write failed: {err}"))?;
    let receipt = read_vz_transport_bootstrap_receipt(&mut stream)?;
    validate_vz_transport_bootstrap_receipt(&receipt, &transport.authority)?;
    Ok(receipt)
}

fn read_vz_transport_bootstrap_receipt(stream: &mut impl Read) -> Result<Value, String> {
    let mut response = Vec::new();
    // Bootstrap is one bounded JSON line. The peer may keep its write side
    // open until we release the connection after validating that receipt.
    BufReader::new(stream.take(64 * 1024 + 1))
        .read_until(b'\n', &mut response)
        .map_err(|err| format!("Browser VZ transport bootstrap read failed: {err}"))?;
    if response.len() > 64 * 1024 {
        return Err("Browser VZ transport bootstrap receipt is too large".to_string());
    }
    let receipt: Value = serde_json::from_slice(
        response
            .split(|byte| *byte == b'\n')
            .find(|line| !line.is_empty())
            .ok_or_else(|| "Browser VZ transport bootstrap receipt is empty".to_string())?,
    )
    .map_err(|err| format!("Browser VZ transport bootstrap receipt is invalid JSON: {err}"))?;
    Ok(receipt)
}

fn validate_vz_transport_bootstrap_receipt(
    receipt: &Value,
    authority: &Value,
) -> Result<(), String> {
    let object = receipt
        .as_object()
        .ok_or_else(|| "Browser VZ transport bootstrap receipt must be an object".to_string())?;
    let keys = [
        "schema",
        "binding_hash",
        "generation",
        "page_id",
        "vm_id",
        "expires_at_unix_ms",
        "terminal",
        "effects",
    ];
    let effects = receipt
        .get("effects")
        .and_then(Value::as_object)
        .ok_or_else(|| "Browser VZ transport bootstrap effects are missing".to_string())?;
    let effect_keys = [
        "descriptor_validated",
        "authority_owner_only",
        "ice_config_owner_only",
        "loopback_only",
        "interfaces",
        "default_route_absent",
        "direct_network_probe_failed",
    ];
    if object.len() != keys.len()
        || keys.iter().any(|key| !object.contains_key(*key))
        || effects.len() != effect_keys.len()
        || effect_keys.iter().any(|key| !effects.contains_key(*key))
        || receipt.get("schema").and_then(Value::as_str)
            != Some("elastos.browser.vz-transport-bootstrap-receipt/v1")
        || receipt.get("binding_hash") != authority.get("binding_hash")
        || receipt.get("generation") != authority.get("generation")
        || receipt.get("page_id") != authority.get("page_id")
        || receipt.get("vm_id") != authority.get("vm_id")
        || receipt.get("expires_at_unix_ms") != authority.get("expires_at_unix_ms")
        || receipt.get("terminal").and_then(Value::as_bool) != Some(true)
        || effects.get("interfaces") != Some(&json!(["lo"]))
        || effect_keys
            .iter()
            .filter(|key| **key != "interfaces")
            .any(|key| effects.get(*key).and_then(Value::as_bool) != Some(true))
        || value_contains_transport_secret(receipt)
    {
        return Err(
            "Browser VZ guest did not return an exact transport bootstrap receipt".to_string(),
        );
    }
    Ok(())
}

fn vz_transport_effect_receipt(
    transport: &VzTransportLaunch,
    guest_receipt: &Value,
) -> Result<Value, String> {
    validate_vz_transport_bootstrap_receipt(guest_receipt, &transport.authority)?;
    let receipt = json!({
        "schema": "elastos.browser.vz-transport-effect-receipt/v1",
        "binding_hash": transport.authority["binding_hash"],
        "generation": transport.authority["generation"],
        "page_id": transport.authority["page_id"],
        "vm_id": transport.authority["vm_id"],
        "expires_at_unix_ms": transport.authority["expires_at_unix_ms"],
        "terminal": true,
        "effects": {
            "vz_network_devices_zero": true,
            "guest_bootstrap_validated": true,
            "guest_loopback_only": true,
            "guest_interfaces": ["lo"],
            "guest_default_route_absent": true,
            "guest_direct_network_absent": true,
            "ordinary_stream_fixed_target": true,
            "media_stream_fixed_target": true,
            "turn_launch_owned": true,
            "turn_listener_loopback": true,
            "hibernation_disabled": true,
        },
    });
    validate_vz_transport_effect_receipt(&receipt, &transport.authority)?;
    Ok(receipt)
}

fn validate_vz_transport_effect_receipt(receipt: &Value, authority: &Value) -> Result<(), String> {
    let object = receipt
        .as_object()
        .ok_or_else(|| "Browser VZ transport effect receipt must be an object".to_string())?;
    let keys = [
        "schema",
        "binding_hash",
        "generation",
        "page_id",
        "vm_id",
        "expires_at_unix_ms",
        "terminal",
        "effects",
    ];
    let effects = receipt
        .get("effects")
        .and_then(Value::as_object)
        .ok_or_else(|| "Browser VZ transport effect receipt is missing effects".to_string())?;
    let effect_keys = [
        "vz_network_devices_zero",
        "guest_bootstrap_validated",
        "guest_loopback_only",
        "guest_interfaces",
        "guest_default_route_absent",
        "guest_direct_network_absent",
        "ordinary_stream_fixed_target",
        "media_stream_fixed_target",
        "turn_launch_owned",
        "turn_listener_loopback",
        "hibernation_disabled",
    ];
    if object.len() != keys.len()
        || keys.iter().any(|key| !object.contains_key(*key))
        || effects.len() != effect_keys.len()
        || effect_keys.iter().any(|key| !effects.contains_key(*key))
        || receipt.get("schema").and_then(Value::as_str)
            != Some("elastos.browser.vz-transport-effect-receipt/v1")
        || receipt.get("binding_hash") != authority.get("binding_hash")
        || receipt.get("generation") != authority.get("generation")
        || receipt.get("page_id") != authority.get("page_id")
        || receipt.get("vm_id") != authority.get("vm_id")
        || receipt.get("expires_at_unix_ms") != authority.get("expires_at_unix_ms")
        || receipt.get("terminal").and_then(Value::as_bool) != Some(true)
        || effects.get("guest_interfaces") != Some(&json!(["lo"]))
        || effect_keys
            .iter()
            .filter(|key| **key != "guest_interfaces")
            .any(|key| effects.get(*key).and_then(Value::as_bool) != Some(true))
        || value_contains_transport_secret(receipt)
    {
        return Err(
            "Browser VZ supervisor did not produce an exact transport effect receipt".to_string(),
        );
    }
    Ok(())
}

fn value_contains_transport_secret(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(value_contains_transport_secret),
        Value::Object(values) => values.iter().any(|(key, value)| {
            matches!(
                key.as_str(),
                "credential" | "auth_secret" | "transport_secret"
            ) || value_contains_transport_secret(value)
        }),
        _ => false,
    }
}

async fn connect_vsock_once(
    provider: &VzProvider,
    handle: &CapsuleHandle,
    port: u32,
) -> Result<OwnedFd, String> {
    let attempt_timeout = Duration::from_millis(env_u32(
        "ELASTOS_BROWSER_VM_VSOCK_ATTEMPT_TIMEOUT_MS",
        1_000,
    )? as u64);
    match tokio::time::timeout(attempt_timeout, provider.vsock_connect(handle, port)).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err(format!(
            "connect attempt timed out after {} ms",
            attempt_timeout.as_millis()
        )),
    }
}

async fn connect_vsock_until_shutdown(
    provider: Arc<VzProvider>,
    handle: &CapsuleHandle,
    port: u32,
    shutdown: &AtomicBool,
) -> Result<OwnedFd, String> {
    let mut last_error = String::new();
    while !shutdown.load(Ordering::Relaxed) {
        match connect_vsock_once(&provider, handle, port).await {
            Ok(fd) => return Ok(fd),
            Err(error) => {
                last_error = error;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
    Err(format!(
        "shutdown before Browser VM guest vsock port {port} was ready: {last_error}"
    ))
}

fn http_json_over_fd(
    fd: OwnedFd,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Option<Duration>,
) -> Result<Value, String> {
    let mut stream = File::from(fd);
    if let Some(timeout) = timeout {
        set_file_read_timeout(&stream, timeout)?;
        set_file_write_timeout(&stream, timeout)?;
    }
    let body_bytes = body
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|err| err.to_string())?
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: browser-vm-guest\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    )
  .map_err(|err| err.to_string())?;
    if !body_bytes.is_empty() {
        stream
            .write_all(&body_bytes)
            .map_err(|err| err.to_string())?;
    }
    stream.flush().map_err(|err| err.to_string())?;
    let response = read_one_http_response(&mut stream, timeout)?;
    parse_http_json_response(&response)
}

fn parse_http_json_response(response: &[u8]) -> Result<Value, String> {
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "Browser VM guest control returned an invalid HTTP response".to_string())?;
    let (head, body) = response.split_at(split + 4);
    let head_text =
        std::str::from_utf8(head).map_err(|_| "Browser VM guest HTTP head is not UTF-8")?;
    let status_line = head_text.lines().next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "Browser VM guest HTTP status is invalid".to_string())?;
    let parsed = serde_json::from_slice::<Value>(body);
    if !(200..300).contains(&status) {
        let error = parsed
            .as_ref()
            .ok()
            .and_then(|value| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("Browser VM guest control returned an error");
        // Guest log tails and call logs stay behind the private control /logs endpoint.
        return Err(format!(
            "Browser VM guest control HTTP {status}: {}",
            brief_guest_control_error(error)
        ));
    }
    parsed.map_err(|err| format!("Browser VM guest control response is not JSON: {err}"))
}

fn brief_guest_control_error(error: &str) -> String {
    let first_line: String = error
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(MAX_GUEST_CONTROL_ERROR_CHARS)
        .filter(|character| !character.is_control())
        .collect();
    let brief = first_line
        .split_whitespace()
        .map(|word| {
            if word.contains("://") || word.starts_with("turn:") || word.starts_with("turns:") {
                "[redacted URL]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let lower = brief.to_ascii_lowercase();
    if brief.is_empty()
        || [
            "credential",
            "secret",
            "password",
            "authorization",
            "bearer ",
            "home_token",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return "Browser VM guest control returned an error (details in private guest logs)"
            .to_string();
    }
    brief.chars().take(MAX_GUEST_CONTROL_ERROR_CHARS).collect()
}

fn spawn_control_proxy(
    provider: Arc<VzProvider>,
    handle: CapsuleHandle,
    control_port: u32,
    socket_path: PathBuf,
    shutdown: Arc<AtomicBool>,
) -> Result<thread::JoinHandle<bool>, String> {
    let listener = UnixListener::bind(&socket_path).map_err(|err| err.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    Ok(thread::spawn(move || {
        let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
        while !shutdown.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((host_stream, _)) => {
                    if let Err(error) = host_stream.set_nonblocking(false) {
                        emit_stderr_line(&format!(
                            "Browser VM host control proxy client setup failed: {error}"
                        ));
                        continue;
                    }
                    let provider = Arc::clone(&provider);
                    let handle = handle.clone();
                    workers.push(thread::spawn(move || {
                        let runtime = match tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        {
                            Ok(runtime) => runtime,
                            Err(error) => {
                                let _ = write_error_response(host_stream, &error.to_string());
                                return;
                            }
                        };
                        let request_timeout = Duration::from_millis(
                            env_u32(
                                "ELASTOS_BROWSER_VM_CONTROL_PROXY_REQUEST_TIMEOUT_MS",
                                DEFAULT_CONTROL_PROXY_REQUEST_TIMEOUT_MS,
                            )
                            .unwrap_or(DEFAULT_CONTROL_PROXY_REQUEST_TIMEOUT_MS)
                                as u64,
                        );
                        match runtime.block_on(connect_vsock_with_retry(
                            Arc::clone(&provider),
                            &handle,
                            control_port,
                            request_timeout,
                        )) {
                            Ok(fd) => {
                                if let Err(error) = proxy_http_control_request(
                                    host_stream,
                                    File::from(fd),
                                    request_timeout,
                                ) {
                                    emit_stderr_line(&format!(
                                        "Browser VM host control proxy failed: {error}"
                                    ));
                                }
                            }
                            Err(error) => {
                                let _ = write_error_response(host_stream, &error.to_string());
                            }
                        }
                    }));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
        let mut all_joined = true;
        for worker in workers {
            // Always join all workers, including after one worker panics.
            all_joined &= worker.join().is_ok();
        }
        all_joined
    }))
}

fn join_control_proxy_until(
    handle: &mut Option<thread::JoinHandle<bool>>,
    absence_proved: &mut bool,
    deadline: Instant,
) -> bool {
    if *absence_proved {
        return true;
    }
    let Some(worker) = handle.as_ref() else {
        return false;
    };
    while !worker.is_finished() && Instant::now() < deadline {
        thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25)),
        );
    }
    if !worker.is_finished() {
        return false;
    }
    *absence_proved = matches!(
        handle.take().expect("finished owned proxy").join(),
        Ok(true)
    );
    *absence_proved
}

async fn join_bridge_until(
    handle: &mut Option<tokio::task::JoinHandle<bool>>,
    absence_proved: &mut bool,
    deadline: Instant,
) -> bool {
    if *absence_proved {
        return true;
    }
    let Some(worker) = handle.as_mut() else {
        return false;
    };
    match tokio::time::timeout(deadline.saturating_duration_since(Instant::now()), worker).await {
        Ok(result) => {
            handle.take();
            *absence_proved = matches!(result, Ok(true));
            *absence_proved
        }
        Err(_) => false,
    }
}

fn proxy_http_control_request(
    mut host_stream: UnixStream,
    mut guest_stream: File,
    request_timeout: Duration,
) -> Result<(), String> {
    host_stream
        .set_read_timeout(Some(request_timeout))
        .map_err(|error| error.to_string())?;
    host_stream
        .set_write_timeout(Some(request_timeout))
        .map_err(|error| error.to_string())?;
    set_file_read_timeout(&guest_stream, request_timeout)?;
    set_file_write_timeout(&guest_stream, request_timeout)?;
    let request = read_one_http_request(&mut host_stream)?;
    guest_stream
        .write_all(&request)
        .map_err(|err| err.to_string())?;
    guest_stream.flush().map_err(|err| err.to_string())?;

    let response = read_one_http_response(&mut guest_stream, Some(request_timeout))?;
    host_stream
        .write_all(&response)
        .map_err(|err| err.to_string())?;
    host_stream.flush().map_err(|err| err.to_string())?;
    Ok(())
}

fn read_one_http_request(stream: &mut UnixStream) -> Result<Vec<u8>, String> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 8192];
    let header_end = loop {
        if let Some(position) = find_header_end(&request) {
            break position;
        }
        if request.len() > MAX_CONTROL_HTTP_HEADER_BYTES {
            return Err("Browser VM control HTTP request headers are too large".to_string());
        }
        let read = stream.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            return Err("Browser VM control HTTP request closed before headers".to_string());
        }
        request.extend_from_slice(&buffer[..read]);
    };
    let content_length = parse_content_length(&request[..header_end])?;
    if content_length > MAX_CONTROL_HTTP_BODY_BYTES {
        return Err("Browser VM control HTTP request body is too large".to_string());
    }
    let total = header_end + 4 + content_length;
    while request.len() < total {
        let read = stream.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            return Err("Browser VM control HTTP request closed before body".to_string());
        }
        request.extend_from_slice(&buffer[..read]);
    }
    request.truncate(total);
    Ok(request)
}

fn read_one_http_response(stream: &mut File, timeout: Option<Duration>) -> Result<Vec<u8>, String> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut response = Vec::new();
    let mut buffer = [0_u8; 8192];
    let header_end = loop {
        if let Some(position) = find_header_end(&response) {
            break position;
        }
        if response.len() > MAX_CONTROL_HTTP_HEADER_BYTES {
            return Err("Browser VM control HTTP response headers are too large".to_string());
        }
        let read = read_control_http_response_chunk(stream, &mut buffer, deadline)?;
        if read == 0 {
            return Err("Browser VM control HTTP response closed before headers".to_string());
        }
        response.extend_from_slice(&buffer[..read]);
    };
    let content_length = parse_content_length(&response[..header_end])?;
    if content_length > MAX_CONTROL_HTTP_RESPONSE_BYTES {
        return Err("Browser VM control HTTP response body is too large".to_string());
    }
    let total = header_end + 4 + content_length;
    while response.len() < total {
        let read = read_control_http_response_chunk(stream, &mut buffer, deadline)?;
        if read == 0 {
            return Err("Browser VM control HTTP response closed before body".to_string());
        }
        response.extend_from_slice(&buffer[..read]);
    }
    response.truncate(total);
    Ok(response)
}

fn read_control_http_response_chunk(
    stream: &mut File,
    buffer: &mut [u8],
    deadline: Option<Instant>,
) -> Result<usize, String> {
    wait_for_control_http_response_readable(stream, deadline)?;
    stream.read(buffer).map_err(|err| {
        if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
            "Browser VM control HTTP response timed out".to_string()
        } else {
            err.to_string()
        }
    })
}

fn wait_for_control_http_response_readable(
    stream: &File,
    deadline: Option<Instant>,
) -> Result<(), String> {
    let Some(deadline) = deadline else {
        return Ok(());
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Browser VM control HTTP response timed out".to_string());
        }
        let timeout_ms = remaining.as_millis().clamp(1, libc::c_int::MAX as u128) as libc::c_int;
        let mut poll_fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let result = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if result > 0 {
            return Ok(());
        }
        if result == 0 {
            return Err("Browser VM control HTTP response timed out".to_string());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == ErrorKind::Interrupted {
            continue;
        }
        return Err(error.to_string());
    }
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_content_length(header: &[u8]) -> Result<usize, String> {
    let text = std::str::from_utf8(header)
        .map_err(|_| "Browser VM control HTTP request headers are not UTF-8".to_string())?;
    let mut content_length = 0_usize;
    for line in text.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value
                .trim()
                .parse::<usize>()
                .map_err(|_| "Browser VM control HTTP request Content-Length is invalid")?;
        }
    }
    Ok(content_length)
}

fn spawn_egress_bridge(
    provider: Arc<VzProvider>,
    handle: CapsuleHandle,
    relay_port: u32,
    runtime_stream_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    max_sessions: usize,
    turn_peers: Option<TurnPeerScope>,
) -> tokio::task::JoinHandle<bool> {
    // Media sessions (the TURN-guarded bridge) open the Runtime relay only after the
    // guest's first bytes: see `wait_for_guest_first_bytes`.
    let defer_runtime_relay = turn_peers.is_some();
    tokio::spawn(async move {
        let mut session_id = 0_u64;
        let mut workers: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let mut workers_joined = true;
        let session_slots = Arc::new(Semaphore::new(max_sessions));
        while !shutdown.load(Ordering::Relaxed) {
            let mut index = 0;
            while index < workers.len() {
                if workers[index].is_finished() {
                    let worker = workers.swap_remove(index);
                    workers_joined &= worker.await.is_ok();
                } else {
                    index += 1;
                }
            }
            let session_slot = loop {
                if shutdown.load(Ordering::Relaxed) {
                    break None;
                }
                match Arc::clone(&session_slots).try_acquire_owned() {
                    Ok(slot) => break Some(slot),
                    Err(tokio::sync::TryAcquireError::NoPermits) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    Err(tokio::sync::TryAcquireError::Closed) => break None,
                }
            };
            let Some(session_slot) = session_slot else {
                break;
            };
            match connect_vsock_until_shutdown(
                Arc::clone(&provider),
                &handle,
                relay_port,
                &shutdown,
            )
            .await
            {
                Ok(fd) => {
                    session_id += 1;
                    let session_id = session_id;
                    let trace_egress = env_bool("ELASTOS_BROWSER_VM_TRACE_EGRESS", false);
                    if trace_egress {
                        emit_stderr_line(&format!(
                            "Browser VM host egress bridge accepted session {session_id}"
                        ));
                    }
                    let host_path = runtime_stream_path.clone();
                    let worker_shutdown = Arc::clone(&shutdown);
                    workers.push(tokio::task::spawn_blocking(move || {
                        let _session_slot = session_slot;
                        let guest_stream = File::from(fd);
                        let result = (|| -> Result<(), String> {
                            if defer_runtime_relay
                                && !wait_for_guest_first_bytes(&guest_stream, &worker_shutdown)?
                            {
                                return Ok(());
                            }
                            let runtime_stream = UnixStream::connect(host_path).map_err(|err| {
                                format!("Browser VM Runtime Exit relay unavailable: {err}")
                            })?;
                            let (guest_to_runtime, runtime_to_guest) = forward_pair(
                                DuplexStream::File(guest_stream),
                                DuplexStream::Unix(runtime_stream),
                                worker_shutdown,
                                turn_peers.map(TurnPeerGuard::new),
                            )?;
                            if trace_egress {
                                emit_stderr_line(&format!(
                                    "Browser VM host egress bridge session {session_id} guest_to_runtime={guest_to_runtime} runtime_to_guest={runtime_to_guest}"
                                ));
                            }
                            Ok(())
                        })();
                        if let Err(error) = result {
                            emit_stderr_line(&format!(
                                "Browser VM host egress bridge session {session_id} failed: {error}"
                            ));
                        }
                    }));
                }
                Err(_) => {
                    drop(session_slot);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
        for worker in workers {
            workers_joined &= worker.await.is_ok();
        }
        workers_joined
    })
}

/// Waits for the first bytes of a pre-opened media session without consuming them.
/// Returns false when the guest closes it first or shutdown starts; the caller then
/// never opens the Runtime relay. Opening it eagerly made the Runtime connect to TURN
/// for every idle session; TURN drops a connection without an allocation after 60 s,
/// so the host closed 14 idle guest connections first every minute. Apple's
/// Virtualization service (macOS 26.6) keeps a descriptor for each of those and traps
/// when it runs out ("Internal Virtualization error" ~485 s after start).
fn wait_for_guest_first_bytes(guest: &impl AsRawFd, shutdown: &AtomicBool) -> Result<bool, String> {
    let fd = guest.as_raw_fd();
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll_fd` is one valid pollfd for the duration of the call.
        let ready = unsafe { libc::poll(&mut poll_fd, 1, 250) };
        if ready == 0 {
            continue;
        }
        if ready > 0 {
            let mut first = 0_u8;
            // SAFETY: peeks at most one byte into `first`, which outlives the call.
            let peeked = unsafe {
                libc::recv(
                    fd,
                    (&mut first as *mut u8).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            if peeked >= 0 {
                return Ok(peeked > 0);
            }
        }
        let error = std::io::Error::last_os_error();
        if !matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) {
            return Err(error.to_string());
        }
    }
}

enum DuplexStream {
    Unix(UnixStream),
    File(File),
}

impl DuplexStream {
    fn try_clone(&self) -> Result<Self, String> {
        match self {
            Self::Unix(stream) => stream
                .try_clone()
                .map(Self::Unix)
                .map_err(|err| err.to_string()),
            Self::File(file) => file
                .try_clone()
                .map(Self::File)
                .map_err(|err| err.to_string()),
        }
    }

    fn shutdown_write(&self) {
        match self {
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Write);
            }
            Self::File(file) => {
                let _ = shutdown_file_write(file);
            }
        }
    }

    fn shutdown_both(&self) {
        match self {
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::File(file) => {
                let _ = shutdown_file(file, libc::SHUT_RDWR);
            }
        }
    }

    fn set_read_timeout(&self, timeout: Duration) -> Result<(), String> {
        match self {
            Self::Unix(stream) => stream
                .set_read_timeout(Some(timeout))
                .map_err(|err| err.to_string()),
            Self::File(file) => set_file_read_timeout(file, timeout),
        }
    }
    fn set_write_timeout(&self, timeout: Duration) -> Result<(), String> {
        match self {
            Self::Unix(stream) => stream
                .set_write_timeout(Some(timeout))
                .map_err(|error| error.to_string()),
            Self::File(file) => set_file_write_timeout(file, timeout),
        }
    }
}

fn shutdown_file_write(file: &File) -> Result<(), String> {
    shutdown_file(file, libc::SHUT_WR)
}

fn shutdown_file(file: &File, how: libc::c_int) -> Result<(), String> {
    let result = unsafe { libc::shutdown(file.as_raw_fd(), how) };
    if result < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn set_file_read_timeout(file: &File, timeout: Duration) -> Result<(), String> {
    set_file_socket_timeout(file, libc::SO_RCVTIMEO, timeout)
}

fn set_file_write_timeout(file: &File, timeout: Duration) -> Result<(), String> {
    set_file_socket_timeout(file, libc::SO_SNDTIMEO, timeout)
}

fn set_file_socket_timeout(
    file: &File,
    option_name: libc::c_int,
    timeout: Duration,
) -> Result<(), String> {
    let timeval = libc::timeval {
        tv_sec: timeout.as_secs().min(i64::MAX as u64) as _,
        tv_usec: timeout.subsec_micros() as _,
    };
    let result = unsafe {
        libc::setsockopt(
            file.as_raw_fd(),
            libc::SOL_SOCKET,
            option_name,
            &timeval as *const libc::timeval as *const libc::c_void,
            std::mem::size_of_val(&timeval) as libc::socklen_t,
        )
    };
    if result < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

impl Read for DuplexStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buffer),
            Self::File(file) => file.read(buffer),
        }
    }
}

impl Write for DuplexStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buffer),
            Self::File(file) => file.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::File(file) => file.flush(),
        }
    }
}

/// Copies both directions; `guard` checks the left-to-right (guest) stream.
fn forward_pair(
    left: DuplexStream,
    right: DuplexStream,
    shutdown: Arc<AtomicBool>,
    mut guard: Option<TurnPeerGuard>,
) -> Result<(u64, u64), String> {
    let mut left_to_right_in = left.try_clone()?;
    let mut right_to_left_out = left;
    let mut right_to_left_in = right.try_clone()?;
    let mut left_to_right_out = right;
    left_to_right_in.set_read_timeout(Duration::from_millis(250))?;
    right_to_left_in.set_read_timeout(Duration::from_millis(250))?;
    left_to_right_out.set_write_timeout(Duration::from_millis(250))?;
    right_to_left_out.set_write_timeout(Duration::from_millis(250))?;
    let shutdown_to_right = Arc::clone(&shutdown);
    let done = Arc::new(AtomicBool::new(false));
    let done_to_right = Arc::clone(&done);
    let to_right = thread::spawn(move || {
        let result = copy_stream_until_done(
            &mut left_to_right_in,
            &mut left_to_right_out,
            &done_to_right,
            &shutdown_to_right,
            guard.as_mut(),
        );
        done_to_right.store(true, Ordering::Relaxed);
        // A refused guest frame closes the whole stream.
        if shutdown_to_right.load(Ordering::Relaxed) || result.is_err() {
            left_to_right_in.shutdown_both();
            left_to_right_out.shutdown_both();
        } else {
            left_to_right_out.shutdown_write();
        }
        result
    });
    let to_left = copy_stream_until_done(
        &mut right_to_left_in,
        &mut right_to_left_out,
        &done,
        &shutdown,
        None,
    );
    if shutdown.load(Ordering::Relaxed) {
        right_to_left_in.shutdown_both();
    }
    done.store(true, Ordering::Relaxed);
    right_to_left_out.shutdown_both();
    let to_right = to_right
        .join()
        .map_err(|_| "Browser VM bridge worker panicked".to_string())??;
    Ok((to_right, to_left?))
}

fn copy_stream_until_done<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    done: &AtomicBool,
    shutdown: &AtomicBool,
    mut guard: Option<&mut TurnPeerGuard>,
) -> Result<u64, String> {
    let mut copied = 0_u64;
    let mut buffer = [0_u8; EGRESS_COPY_BUFFER_BYTES];
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(copied);
        }
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(read) => {
                let forward = match guard.as_deref_mut() {
                    Some(guard) => guard.admit(&buffer[..read])?,
                    None => &buffer[..read],
                };
                let mut offset = 0;
                while offset < forward.len() {
                    if shutdown.load(Ordering::Relaxed) {
                        return Ok(copied);
                    }
                    match writer.write(&forward[offset..]) {
                        Ok(0) => return Err("Browser VM bridge writer closed".to_string()),
                        Ok(written) => {
                            offset += written;
                            copied = copied.saturating_add(written as u64);
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                ErrorKind::WouldBlock
                                    | ErrorKind::TimedOut
                                    | ErrorKind::Interrupted
                            ) => {}
                        // Shutdown can retire the shared socket during a blocked write.
                        Err(error)
                            if error.kind() == ErrorKind::BrokenPipe
                                && shutdown.load(Ordering::Relaxed) =>
                        {
                            return Ok(copied);
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if done.load(Ordering::Relaxed) {
                    return Ok(copied);
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

fn write_error_response(mut stream: UnixStream, message: &str) -> Result<(), String> {
    let body = serde_json::to_vec(&json!({ "error": message })).map_err(|err| err.to_string())?;
    write!(
        stream,
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
  .map_err(|err| err.to_string())?;
    stream.write_all(&body).map_err(|err| err.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum ShutdownWaitReason {
    Signal {
        signum: i32,
        sender_pid: u32,
        si_code: i32,
    },
    TransportExpired {
        expires_at_unix_ms: u64,
        now_unix_ms: u64,
    },
    GuestStopped {
        state: String,
    },
}

fn transport_remaining_ms(expires_at_unix_ms: u64, now_unix_ms: u64) -> u64 {
    expires_at_unix_ms.saturating_sub(now_unix_ms)
}

fn format_shutdown_wait_reason(reason: &ShutdownWaitReason) -> String {
    match reason {
        ShutdownWaitReason::Signal {
            signum,
            sender_pid,
            si_code,
        } => format!(
            "browser-vz-engine-supervisor stage=shutdown_wait reason=signal signum={signum} sender_pid={sender_pid} si_code={si_code}"
        ),
        ShutdownWaitReason::TransportExpired {
            expires_at_unix_ms,
            now_unix_ms,
        } => format!(
            "browser-vz-engine-supervisor stage=shutdown_wait reason=transport_expired expires_at_unix_ms={expires_at_unix_ms} now_unix_ms={now_unix_ms}"
        ),
        ShutdownWaitReason::GuestStopped { state } => format!(
            "browser-vz-engine-supervisor stage=shutdown_wait reason=guest_stopped state={state}"
        ),
    }
}

static SHUTDOWN_SIGNAL_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static SHUTDOWN_SIGNAL_INSTALL: Once = Once::new();

extern "C" fn report_shutdown_signal(
    signum: libc::c_int,
    info: *mut libc::siginfo_t,
    _: *mut libc::c_void,
) {
    let fd = SHUTDOWN_SIGNAL_WRITE_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let sender_pid = if info.is_null() {
        0
    } else {
        #[cfg(target_os = "linux")]
        {
            unsafe { (*info).si_pid() }.max(0)
        }
        #[cfg(not(target_os = "linux"))]
        {
            unsafe { (*info).si_pid }.max(0)
        }
    };
    let si_code = if info.is_null() {
        0
    } else {
        unsafe { (*info).si_code }
    };
    let mut buf = [0u8; 12];
    buf[0..4].copy_from_slice(&signum.to_ne_bytes());
    buf[4..8].copy_from_slice(&sender_pid.to_ne_bytes());
    buf[8..12].copy_from_slice(&si_code.to_ne_bytes());
    unsafe {
        libc::write(fd, buf.as_ptr().cast(), buf.len());
    }
}

struct ShutdownSignalReporter {
    read: tokio::io::unix::AsyncFd<OwnedFd>,
    write: OwnedFd,
}

impl ShutdownSignalReporter {
    fn cancellation_requested(&self) -> bool {
        let mut buf = [0u8; 12];
        let read = unsafe { libc::read(self.read.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if read == 12 {
            return true;
        }
        read >= 0 || std::io::Error::last_os_error().kind() != ErrorKind::WouldBlock
    }
}

impl Drop for ShutdownSignalReporter {
    fn drop(&mut self) {
        let _ = SHUTDOWN_SIGNAL_WRITE_FD.compare_exchange(
            self.write.as_raw_fd(),
            -1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

fn install_shutdown_signal_reporter() -> Result<ShutdownSignalReporter, String> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err("Browser VZ shutdown signal pipe failed".to_string());
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    for fd in [read.as_raw_fd(), write.as_raw_fd()] {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0
            || unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0
        {
            return Err("Browser VZ shutdown signal pipe configuration failed".to_string());
        }
    }
    let read = tokio::io::unix::AsyncFd::new(read)
        .map_err(|_| "Browser VZ shutdown signal reader setup failed".to_string())?;
    let mut installed = true;
    SHUTDOWN_SIGNAL_INSTALL.call_once(|| {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        action.sa_sigaction = report_shutdown_signal as *const () as libc::sighandler_t;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            installed = libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) == 0
                && libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) == 0;
        }
    });
    if !installed {
        return Err("Browser VZ shutdown signal handler setup failed".to_string());
    }
    SHUTDOWN_SIGNAL_WRITE_FD.store(write.as_raw_fd(), Ordering::SeqCst);
    Ok(ShutdownSignalReporter { read, write })
}

fn parse_delivered_shutdown_signal(buf: [u8; 12]) -> ShutdownWaitReason {
    ShutdownWaitReason::Signal {
        signum: i32::from_ne_bytes(buf[0..4].try_into().expect("signum bytes")),
        sender_pid: u32::from_ne_bytes(buf[4..8].try_into().expect("sender bytes")),
        si_code: i32::from_ne_bytes(buf[8..12].try_into().expect("si_code bytes")),
    }
}

fn shutdown_signal_sender_comm(sender_pid: u32) -> String {
    if sender_pid == 0 {
        return "unknown".to_string();
    }
    let output = process::Command::new("ps")
        .args(["-p", &sender_pid.to_string(), "-o", "comm="])
        .stdin(process::Stdio::null())
        .stdout(process::Stdio::piped())
        .stderr(process::Stdio::piped())
        .spawn_gated()
        .and_then(|child| child.wait_with_output());
    match output {
        Ok(output) if output.status.success() => {
            let comm = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if comm.is_empty() {
                "unknown".to_string()
            } else {
                comm
            }
        }
        _ => "unknown".to_string(),
    }
}

async fn wait_for_shutdown_signal(signals: &ShutdownSignalReporter) -> ShutdownWaitReason {
    let afd = &signals.read;
    loop {
        let mut ready = match afd.readable().await {
            Ok(ready) => ready,
            Err(_) => {
                return ShutdownWaitReason::Signal {
                    signum: 0,
                    sender_pid: 0,
                    si_code: 0,
                };
            }
        };
        let mut buf = [0u8; 12];
        let read = unsafe { libc::read(afd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        ready.clear_ready();
        if read == 12 {
            return parse_delivered_shutdown_signal(buf);
        }
        if read < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::WouldBlock {
                continue;
            }
        }
        return ShutdownWaitReason::Signal {
            signum: 0,
            sender_pid: 0,
            si_code: 0,
        };
    }
}

async fn wait_until_guest_stopped(provider: Arc<VzProvider>, handle: CapsuleHandle) -> String {
    provider.wait_for_guest_exit(&handle).await
}

async fn wait_for_shutdown_or_transport_expiry(
    signals: &ShutdownSignalReporter,
    transport: Option<&VzTransportLaunch>,
    provider: Option<Arc<VzProvider>>,
    handle: Option<CapsuleHandle>,
) -> ShutdownWaitReason {
    let expires_at = transport
        .and_then(|value| value.authority.get("expires_at_unix_ms"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let now = current_unix_millis().unwrap_or(0);
    let remaining = if transport.is_some() {
        transport_remaining_ms(expires_at, now)
    } else {
        u64::MAX
    };
    if let (Some(provider), Some(handle)) = (provider, handle) {
        tokio::select! {
            reason = wait_for_shutdown_signal(signals) => reason,
            _ = tokio::time::sleep(Duration::from_millis(remaining)) => {
                ShutdownWaitReason::TransportExpired {
                    expires_at_unix_ms: expires_at,
                    now_unix_ms: now,
                }
            }
            state = wait_until_guest_stopped(provider, handle) => {
                ShutdownWaitReason::GuestStopped { state }
            }
        }
    } else {
        tokio::select! {
            reason = wait_for_shutdown_signal(signals) => reason,
            _ = tokio::time::sleep(Duration::from_millis(remaining)) => {
                ShutdownWaitReason::TransportExpired {
                    expires_at_unix_ms: expires_at,
                    now_unix_ms: now,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::browser_vm_seed::{BrowserVmBootArtifact, BrowserVmSeedIdentity};
    use std::ffi::CString;
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::{mpsc, Mutex};

    #[test]
    fn runtime_selected_data_dir_wins_over_home_resolution() {
        // Runtime's capability probe clears the environment and passes only
        // ELASTOS_BROWSER_VM_DATA_DIR; host programs must resolve under it.
        let selected = PathBuf::from("/fixture/home/.local/share/elastos");
        assert_eq!(data_dir_from(Some(selected.clone())), selected);
        assert_eq!(data_dir_from(None), default_data_dir());
    }

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn admitted_boot_set(rootfs: &Path, kernel: &Path, initrd: &Path) -> BrowserVmSeedIdentity {
        let artifact = |path: &Path| {
            let identity = BrowserVmSeedIdentity::read(path).unwrap();
            BrowserVmBootArtifact {
                link: identity.link,
                target: identity.target,
                sha256: format!("{:x}", Sha256::digest(fs::read(path).unwrap())),
            }
        };
        let mut root = BrowserVmSeedIdentity::read(rootfs).unwrap();
        root.sha256 = Some(format!("{:x}", Sha256::digest(fs::read(rootfs).unwrap())));
        root.kernel = Some(artifact(kernel));
        root.initrd = Some(artifact(initrd));
        root
    }

    fn create_private_session(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(parent) = path.parent() {
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    fn launch_paths_for(root: &Path, session_dir: PathBuf) -> LaunchPaths {
        LaunchPaths {
            verified_rootfs: None,
            kernel_path: root.join("kernel"),
            rootfs_path: root.join("rootfs"),
            initramfs_path: None,
            state_dir: root.join("state"),
            rootfs_cache_dir: root.join("cache"),
            session_dir,
            socket_dir: root.join("socket"),
            control_socket_path: root.join("socket/c.sock"),
            runtime_stream_path: root.join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        }
    }

    #[test]
    fn browser_vm_vcpus_linux_reserves_host_capacity() {
        let actual =
            [1, 2, 4, 6, 8, 16].map(|cpus| browser_vm_vcpu_count(None, "linux", cpus).unwrap());
        assert_eq!(actual, [1, 2, 2, 4, 4, 4]);
        for (host_cpus, expected) in [(1, 1), (2, 2), (4, 2), (6, 4), (8, 4), (16, 4)] {
            let count = browser_vm_vcpu_count(None, "linux", host_cpus).unwrap();
            assert_eq!(count, expected, "host CPUs: {host_cpus}");
            let manifest = browser_vm_manifest(2048, count);
            assert_eq!(manifest.microvm.unwrap().vcpu_count, Some(expected));
            assert_eq!(manifest.resources.memory_mb, 2048);
        }
    }

    #[test]
    fn browser_vm_vcpus_macos_keeps_two() {
        for host_cpus in [1, 2, 4, 6, 8, 16] {
            assert_eq!(browser_vm_vcpu_count(None, "macos", host_cpus), Ok(2));
        }
    }

    #[test]
    fn browser_vm_vcpus_explicit_value_wins() {
        for platform in ["linux", "macos"] {
            for host_cpus in [1, 2, 4, 6, 8, 16] {
                assert_eq!(browser_vm_vcpu_count(Some("5"), platform, host_cpus), Ok(5));
            }
        }
    }

    #[test]
    fn browser_vm_vcpus_rejects_invalid_explicit_values() {
        for value in ["", "0", "-1", "1.5", "two", "256", "258", "4294967295"] {
            assert!(
                browser_vm_vcpu_count(Some(value), "linux", 6).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn stage_trace_format_preserves_monotonic_microseconds_and_details() {
        assert_eq!(
            stage_trace_line("read_request", 0, ""),
            "browser-vz-engine-supervisor stage=read_request elapsed_us=0"
        );
        assert_eq!(
            stage_trace_line("prepared_rootfs", u128::MAX, "mode=copy"),
            "browser-vz-engine-supervisor stage=prepared_rootfs elapsed_us=340282366920938463463374607431768211455 mode=copy"
        );
    }

    #[test]
    fn egress_bridges_use_fixed_independent_caps() {
        assert_eq!(WEB_EGRESS_MAX_SESSIONS, 128);
        assert_eq!(MEDIA_EGRESS_MAX_SESSIONS, 16);
        let source = include_str!("unix.rs");
        let removed = ["ELASTOS_BROWSER_VM_", "EGRESS_MAX_SESSIONS"].concat();
        assert!(
            !source.contains(&removed),
            "egress caps must not be configurable"
        );
    }

    fn transport_fixture(suffix: char) -> VzTransportLaunch {
        transport_fixture_on_port(suffix, 49160)
    }

    fn transport_fixture_on_port(suffix: char, turn_port: u16) -> VzTransportLaunch {
        let expires_at = (current_unix_millis().unwrap() / 1_000 + 300) * 1_000;
        let generation = format!("sha256:{}", suffix.to_string().repeat(64));
        let username = format!("{}:{}", expires_at / 1_000, suffix.to_string().repeat(16));
        let auth_secret = format!("transport-secret-{}", suffix.to_string().repeat(32));
        let mut mac = Hmac::<Sha1>::new_from_slice(auth_secret.as_bytes()).unwrap();
        mac.update(username.as_bytes());
        let credential =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        let mut authority = json!({
            "schema": "elastos.browser.vz-transport-authority/v1",
            "generation": generation,
            "page_id": format!("page:vz-{suffix}"),
            "vm_id": format!("vm:vz-{suffix}"),
            "principal_id": format!("person:local:{suffix}"),
            "egress": {
                "schema": "elastos.browser.vz-transport-stream/v1",
                "stream_id": format!("stream:egress-{suffix}"),
                "target": "tls://example.invalid:443",
                "runtime_socket_path": format!("/tmp/vz-egress-{suffix}.sock"),
                "vsock_port": 19091,
            },
            "media": {
                "schema": "elastos.browser.vz-transport-stream/v1",
                "stream_id": format!("stream:media-{suffix}"),
                "target": format!("tcp://127.0.0.1:{turn_port}"),
                "runtime_socket_path": format!("/tmp/vz-media-{suffix}.sock"),
                "vsock_port": 19094,
            },
            "turn": {
                "schema": "elastos.browser.vz-turn-authority/v1",
                "guest_url": "turn:127.0.0.1:3478?transport=tcp",
                "guest_host": "127.0.0.1",
                "guest_port": 3478,
                "listen_host": "127.0.0.1",
                "listen_port": turn_port,
                "advertised_host": "192.0.2.10",
                "relay_host": "192.0.2.10",
                "relay_port_min": 55000,
                "relay_port_max": 55019,
                "protocols": ["turn", "tcp"],
                "username": username,
                "credential_hash": sha256_label(credential.as_bytes()),
                "auth_secret_hash": sha256_label(auth_secret.as_bytes()),
            },
            "bootstrap_vsock_port": 19093,
            "expires_at_unix_ms": expires_at,
        });
        let binding_hash = sha256_label(&canonical_json_bytes(&authority).unwrap());
        authority["binding_hash"] = json!(binding_hash);
        let secret = json!({
            "schema": "elastos.browser.vz-transport-secret/v1",
            "binding_hash": binding_hash,
            "credential": credential,
            "auth_secret": auth_secret,
        });
        VzTransportLaunch { authority, secret }
    }

    fn launch_for_transport(transport: &VzTransportLaunch) -> Value {
        json!({
            "schema": "elastos.browser.engine.launch-request/v1",
            "adapter": "browser-engine-adapter",
            "engine": "chromium_microvm",
            "stream_id": transport.authority["egress"]["stream_id"],
            "lifecycle_generation": transport.authority["generation"],
            "page_id": transport.authority["page_id"],
            "vm_id": transport.authority["vm_id"],
            "principal_id": transport.authority["principal_id"],
            "display_mode": "webrtc_remote_display",
            "guarantee_level": "mechanism_microvm",
            "network_mode": "runtime_net_only",
            "direct_network": false,
            "wallet_injection": false,
            "adapter_ipc": {
                "kind": "unix_socket",
                "runtime_stream_path": transport.authority["egress"]["runtime_socket_path"],
            },
            "transport_authority": transport.authority,
            "transport_secret": transport.secret,
        })
    }

    #[test]
    fn linux_and_mac_launch_receipts_keep_engine_relay_authority_private() {
        let mut result = json!({"display_session": {
            "schema": "elastos.browser.display-session/v1", "mode": "webrtc_remote_display",
            "offerer": "engine", "media_transport": "runtime_relay",
            "ice_connection_policy": "runtime_launch_relay_only",
            "ice_servers": [{"urls": ["turn:127.0.0.1:49186"], "username": "private", "credential": "private"}]
        }});
        apply_engine_relay_policy(&mut result);
        let display = &result["display_session"];
        assert_eq!(display["ice_connection_policy"], "engine_relay_only");
        assert_eq!(display["media_transport"], "runtime_relay");
        assert_eq!(display["offerer"], "engine");
        assert!(display.get("ice_servers").is_none());
    }

    #[test]
    fn canonical_vz_launch_requires_complete_transport_before_effects() {
        let transport = transport_fixture('d');
        let launch = launch_for_transport(&transport);
        assert!(launch.get("viewport").is_none());
        validate_launch_request(&launch, true).unwrap();

        let mut missing = launch.clone();
        missing
            .as_object_mut()
            .unwrap()
            .remove("transport_authority");
        let error = validate_launch_request(&missing, true).unwrap_err();
        assert!(error.contains("binding is incomplete"));
        assert!(serde_json::from_str::<Value>(&error).is_err());

        let mut disabled = launch.clone();
        for field in [
            "transport_authority",
            "transport_secret",
            "page_id",
            "vm_id",
        ] {
            disabled.as_object_mut().unwrap().remove(field);
        }
        let error = validate_launch_request(&disabled, true).unwrap_err();
        assert!(error.contains("requires a complete versioned Runtime transport authority"));

        let error = validate_launch_request(&launch, false).unwrap_err();
        assert!(error.contains("private stdin"));

        assert!(
            validate_vz_boot_args("console=hvc0 elastos.browser_vz_transport=private_tcp")
                .unwrap_err()
                .contains("substitute Runtime transport authority")
        );
        assert!(validate_vz_boot_args("console=hvc0 elastos.browser_ice_config_hex=7b7d").is_err());
    }

    #[test]
    fn bound_null_viewport_returns_exact_pre_effect_did_not_act() {
        let transport = transport_fixture('e');
        let mut launch = launch_for_transport(&transport);
        launch["viewport"] = Value::Null;

        let error = validate_launch_request(&launch, true).unwrap_err();
        let settlement: Value = serde_json::from_str(&error).unwrap();

        assert_eq!(settlement["state"], "did_not_act");
        assert_eq!(
            settlement["binding_hash"],
            transport.authority["binding_hash"]
        );
        assert_eq!(settlement["generation"], transport.authority["generation"]);
        assert_eq!(settlement["page_id"], transport.authority["page_id"]);
        assert_eq!(settlement["vm_id"], transport.authority["vm_id"]);
        assert_eq!(
            settlement["stream_id"],
            transport.authority["egress"]["stream_id"]
        );
        assert!(settlement["message"]
            .as_str()
            .unwrap()
            .contains("viewport.width must be an integer"));
        assert!(settlement["effects"]
            .as_object()
            .unwrap()
            .values()
            .all(|value| value == false));
        assert!(settlement["absence"]
            .as_object()
            .unwrap()
            .values()
            .all(|value| value == true));
    }

    #[test]
    fn private_stdin_descriptor_accepts_only_anonymous_pipe_transport_or_owner_only_file() {
        let mut pipe_fds = [-1; 2];
        assert_eq!(unsafe { libc::pipe(pipe_fds.as_mut_ptr()) }, 0);
        let pipe_read = unsafe { OwnedFd::from_raw_fd(pipe_fds[0]) };
        let pipe_write = unsafe { OwnedFd::from_raw_fd(pipe_fds[1]) };
        validate_private_stdin_descriptor(pipe_read.as_raw_fd()).unwrap();
        drop((pipe_read, pipe_write));

        let mut socket_fds = [-1; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, socket_fds.as_mut_ptr())
            },
            0
        );
        let socket_read = unsafe { OwnedFd::from_raw_fd(socket_fds[0]) };
        let socket_write = unsafe { OwnedFd::from_raw_fd(socket_fds[1]) };
        validate_private_stdin_descriptor(socket_read.as_raw_fd()).unwrap();
        drop((socket_read, socket_write));

        let root = tempfile::tempdir().unwrap();
        let named_fifo_path = root.path().join("named.fifo");
        let named_fifo_path_c = CString::new(named_fifo_path.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::mkfifo(named_fifo_path_c.as_ptr(), 0o600) },
            0
        );
        let named_fifo = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&named_fifo_path)
            .unwrap();
        assert!(validate_private_stdin_descriptor(named_fifo.as_raw_fd()).is_err());

        let named_socket_path = root.path().join("named.sock");
        let named_socket = std::os::unix::net::UnixListener::bind(&named_socket_path).unwrap();
        assert!(validate_private_stdin_descriptor(named_socket.as_raw_fd()).is_err());

        let private_file_path = root.path().join("private-request.json");
        fs::write(&private_file_path, b"{}").unwrap();
        fs::set_permissions(&private_file_path, fs::Permissions::from_mode(0o600)).unwrap();
        let private_file = File::open(&private_file_path).unwrap();
        validate_private_stdin_descriptor(private_file.as_raw_fd()).unwrap();

        fs::set_permissions(&private_file_path, fs::Permissions::from_mode(0o644)).unwrap();
        let shared_file = File::open(&private_file_path).unwrap();
        assert!(validate_private_stdin_descriptor(shared_file.as_raw_fd()).is_err());
    }

    #[test]
    fn legacy_hibernation_limits_fail_preflight_before_any_path_effect() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _restore = EnvVarRestore::capture("ELASTOS_BROWSER_VM_HIBERNATION_MAX_ENTRIES");
        std::env::set_var("ELASTOS_BROWSER_VM_HIBERNATION_MAX_ENTRIES", "4");
        let root = tempfile::tempdir().unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("missing-rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("missing-kernel"),
            rootfs_path: root.path().join("missing-rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("cache"),
            session_dir: root.path().join("session"),
            socket_dir: root.path().join("socket"),
            control_socket_path: root.path().join("socket/c.sock"),
            runtime_stream_path: root.path().join("missing-runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };

        let error = preflight_vz_launch(&paths, &transport_fixture('h'), true).unwrap_err();

        assert!(error.contains("legacy or mixed transport configuration"));
        assert!(error.contains("ELASTOS_BROWSER_VM_HIBERNATION_MAX_ENTRIES"));
        assert!(!paths.session_dir.exists());
        assert!(!paths.socket_dir.exists());
    }

    #[test]
    fn binding_hash_keeps_control_socket_short_when_session_root_is_long() {
        let transport = transport_fixture('e');
        let launch = launch_for_transport(&transport);
        let long_root = PathBuf::from(format!("/tmp/{}", "evidence/".repeat(24)));
        let (session, socket_dir, control) =
            bound_vz_launch_paths(&long_root, Path::new("/tmp/evzrc"), &launch).unwrap();
        assert!(session.to_string_lossy().len() > UNIX_SOCKET_PATH_BUDGET);
        assert!(control.to_string_lossy().len() < UNIX_SOCKET_PATH_BUDGET);
        assert!(control.starts_with(&socket_dir));
        assert!(socket_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .chars()
            .all(|character| character.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn post_effect_failure_emits_exact_terminal_cleanup() {
        let mut transport = transport_fixture('f');
        transport.authority["turn"]["relay_host"] = json!("127.0.0.1");
        let foreign_turn_listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        transport.authority["turn"]["listen_port"] =
            json!(foreign_turn_listener.local_addr().unwrap().port());
        transport
            .authority
            .as_object_mut()
            .unwrap()
            .remove("binding_hash");
        let binding_hash = sha256_label(&canonical_json_bytes(&transport.authority).unwrap());
        transport.authority["binding_hash"] = json!(binding_hash);
        transport.secret["binding_hash"] = transport.authority["binding_hash"].clone();
        let launch = launch_for_transport(&transport);
        let root = tempfile::tempdir().unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("kernel"),
            rootfs_path: root.path().join("rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("rootfs-cache"),
            session_dir: root.path().join("session"),
            socket_dir: root.path().join("socket"),
            control_socket_path: root.path().join("socket/c.sock"),
            runtime_stream_path: root.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        let identity = VzLaunchIdentity::from_launch(&launch);
        let mut owner = VzLaunchOwner::new(identity, paths, transport);
        owner.session_directory = true;
        create_owned_launch_paths(&owner.paths, &owner.transport, &mut owner.acquired_paths)
            .unwrap();
        fs::write(
            &owner.paths.control_socket_path,
            b"owned control placeholder",
        )
        .unwrap();
        owner.control_socket = true;

        let settlement: Value =
            serde_json::from_str(&owner.settle_failure("injected post-effect failure").await)
                .unwrap();
        assert_eq!(settlement["state"], "terminal_post_effect_cleanup");
        assert_eq!(settlement["effects"]["session_directory"], true);
        assert_eq!(settlement["effects"]["control_socket"], true);
        assert_eq!(settlement["effects"]["turn_process"], false);
        assert_eq!(settlement["absence"]["session_directory_absent"], true);
        assert_eq!(settlement["absence"]["control_socket_absent"], true);
        assert_eq!(settlement["absence"]["turn_listener_absent"], true);
        assert_eq!(
            settlement["binding_hash"],
            launch["transport_authority"]["binding_hash"]
        );
        assert!(!owner.paths.session_dir.exists());
        assert!(!owner.paths.socket_dir.exists());
    }

    #[tokio::test]
    async fn failed_path_acquisition_preserves_foreign_launch_paths() {
        let transport = transport_fixture('q');
        let launch = launch_for_transport(&transport);
        let root = tempfile::tempdir().unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("kernel"),
            rootfs_path: root.path().join("rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("rootfs-cache"),
            session_dir: root.path().join("session"),
            socket_dir: root.path().join("socket"),
            control_socket_path: root.path().join("socket/c.sock"),
            runtime_stream_path: root.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        fs::create_dir_all(&paths.socket_dir).unwrap();
        fs::create_dir_all(&paths.session_dir).unwrap();
        fs::write(paths.socket_dir.join("foreign.socket"), b"preserve").unwrap();
        fs::write(paths.session_dir.join("foreign.session"), b"preserve").unwrap();
        let identity = VzLaunchIdentity::from_launch(&launch);
        let mut owner = VzLaunchOwner::new(identity, paths, transport);
        owner.session_directory = true;

        let error =
            create_owned_launch_paths(&owner.paths, &owner.transport, &mut owner.acquired_paths)
                .unwrap_err();
        let settlement: Value = serde_json::from_str(&owner.settle_failure(error).await).unwrap();

        assert_eq!(settlement["state"], "cleanup_pending");
        assert_eq!(settlement["absence"]["session_directory_absent"], false);
        assert!(owner.paths.socket_dir.join("foreign.socket").exists());
        assert!(owner.paths.session_dir.join("foreign.session").exists());
    }

    #[tokio::test]
    async fn indeterminate_turn_child_keeps_exact_cleanup_pending() {
        let mut transport = transport_fixture('i');
        transport.authority["turn"]["relay_host"] = json!("127.0.0.1");
        transport
            .authority
            .as_object_mut()
            .unwrap()
            .remove("binding_hash");
        let binding_hash = sha256_label(&canonical_json_bytes(&transport.authority).unwrap());
        transport.authority["binding_hash"] = json!(binding_hash);
        transport.secret["binding_hash"] = transport.authority["binding_hash"].clone();
        let launch = launch_for_transport(&transport);
        let root = tempfile::tempdir().unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("kernel"),
            rootfs_path: root.path().join("rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("rootfs-cache"),
            session_dir: root.path().join("session"),
            socket_dir: root.path().join("socket"),
            control_socket_path: root.path().join("socket/c.sock"),
            runtime_stream_path: root.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        let identity = VzLaunchIdentity::from_launch(&launch);
        let mut owner = VzLaunchOwner::new(identity, paths, transport);
        owner.turn_process = true;
        owner.turn_cleanup = TurnCleanupEvidence::Indeterminate;

        let settlement: Value =
            serde_json::from_str(&owner.settle_failure("lost TURN child status").await).unwrap();

        assert_eq!(settlement["state"], "cleanup_pending");
        assert_eq!(settlement["effects"]["turn_process"], true);
        assert_eq!(settlement["absence"]["child_absent"], false);
    }

    #[test]
    fn cleanup_join_evidence_retains_unfinished_workers_and_completed_proof() {
        let mut proved = false;
        let mut worker = Some(thread::spawn(|| true));
        assert!(join_control_proxy_until(
            &mut worker,
            &mut proved,
            Instant::now() + Duration::from_secs(1)
        ));
        assert!(worker.is_none());
        assert!(join_control_proxy_until(
            &mut worker,
            &mut proved,
            Instant::now()
        ));
        let mut failed_proof = false;
        let mut failed = Some(thread::spawn(|| false));
        assert!(!join_control_proxy_until(
            &mut failed,
            &mut failed_proof,
            Instant::now() + Duration::from_secs(1)
        ));
        assert!(!join_control_proxy_until(
            &mut failed,
            &mut failed_proof,
            Instant::now()
        ));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut retained = Some(thread::spawn(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            true
        }));
        started_rx.recv().unwrap();
        let mut retained_proof = false;
        assert!(!join_control_proxy_until(
            &mut retained,
            &mut retained_proof,
            Instant::now() + Duration::from_millis(1)
        ));
        assert!(retained.is_some(), "timeout detached an owned worker");
        release_tx.send(()).unwrap();
        assert!(join_control_proxy_until(
            &mut retained,
            &mut retained_proof,
            Instant::now() + Duration::from_secs(1)
        ));
    }

    fn cleanup_owner_fixture(root: &Path) -> VzLaunchOwner {
        let transport = transport_fixture('k');
        let launch = launch_for_transport(&transport);
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.join("rootfs"),
            )
            .ok(),
            kernel_path: root.join("kernel"),
            rootfs_path: root.join("rootfs"),
            initramfs_path: None,
            state_dir: root.join("state"),
            rootfs_cache_dir: root.join("rootfs-cache"),
            session_dir: root.join("session"),
            socket_dir: root.join("socket"),
            control_socket_path: root.join("socket/c.sock"),
            runtime_stream_path: root.join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        VzLaunchOwner::new(VzLaunchIdentity::from_launch(&launch), paths, transport)
    }

    #[tokio::test]
    async fn space_refusal_before_vm_start_keeps_first_open_profile_usable() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let disk = root.path().join("BrowserProfiles/default/profile.ext4");
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        fs::set_permissions(disk.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        let request = json!({"profile": {
            "schema": "elastos.browser.profile/v1", "scope": "active_principal",
            "profile_key": format!("profile-{}", "a".repeat(64)), "disk_path": disk,
            "storage": "principal_owned_profile_disk",
            "storage_posture": "principal_owned_reset_scoped_unprotected",
            "protected_storage": false, "encrypted": false, "recoverable": false,
            "recovery": "not_recovery_kit_packaged", "reset": "whole_profile",
            "uri": "localhost://Users/0123456789ab/BrowserProfiles/default/profile.ext4",
            "public_uri": "localhost://Users/self/BrowserProfiles/default/profile.ext4",
        }});
        owner.session_directory = true;
        create_owned_launch_paths(&owner.paths, &owner.transport, &mut owner.acquired_paths)
            .unwrap();
        owner.profile_disk = Some(prepare_browser_profile_disk(&request).unwrap());
        assert!(owner.profile_disk.as_ref().unwrap().initialize);
        let before = fs::metadata(&disk).unwrap();
        let refusal = rootfs_overlay_space_refusal(4 * 1024 * 1024 * 1024, 0).unwrap();
        let settlement: Value =
            serde_json::from_str(&owner.finish_cleanup(&refusal, None).await).unwrap();
        assert_eq!(settlement["state"], "terminal_post_effect_cleanup");
        assert_eq!(settlement["effects"]["vm"], false);
        let reason: Value = serde_json::from_str(settlement["message"].as_str().unwrap()).unwrap();
        assert_eq!(reason["refusal"]["code"], "insufficient_free_space");
        let reopened = prepare_browser_profile_disk(&request).unwrap();
        assert!(reopened.initialize);
        assert_eq!(fs::metadata(&disk).unwrap().ino(), before.ino());
        assert_eq!(fs::metadata(&disk).unwrap().len(), before.len());
    }

    #[test]
    fn native_cleanup_rejects_cached_and_uncertain_vm_states() {
        assert!(native_vm_absence_proved("Stopped"));
        for state in [
            "Running",
            "Paused",
            "Starting",
            "Pausing",
            "Resuming",
            "Stopping",
            "Saving",
            "Restoring",
            "Error",
            "Failed",
            "Unknown(42)",
            "absent",
            "stopped",
        ] {
            assert!(
                !native_vm_absence_proved(state),
                "accepted uncertain state {state}"
            );
        }
    }

    #[tokio::test]
    async fn native_cleanup_retains_stop_observation_through_timeout_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        owner.vm = true;
        owner.vm_start_dispatched = true;
        let (release, wait) = tokio::sync::oneshot::channel();
        owner.vm_cleanup = Some(tokio::spawn(async move { wait.await.unwrap() }));
        assert!(
            !owner
                .observe_vm_absence(Instant::now() + Duration::from_millis(1))
                .await
        );
        assert!(owner.vm_cleanup.is_some());
        assert!(tokio::time::timeout(
            Duration::from_millis(1),
            owner.observe_vm_absence(Instant::now() + Duration::from_secs(30))
        )
        .await
        .is_err());
        assert!(
            owner.vm_cleanup.is_some(),
            "cancelled observer lost stop ownership"
        );
        release.send("Stopped".to_string()).unwrap();
        assert!(
            owner
                .observe_vm_absence(Instant::now() + Duration::from_secs(1))
                .await
        );
        assert!(owner.vm_cleanup.is_none());
        assert!(owner.observe_vm_absence(Instant::now()).await);
    }

    #[tokio::test]
    async fn native_cleanup_keeps_nonstopped_observation_pending() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        owner.vm_start_dispatched = true;
        owner.vm_cleanup = Some(tokio::spawn(async { "Error".to_string() }));
        assert!(
            !owner
                .observe_vm_absence(Instant::now() + Duration::from_secs(1))
                .await
        );
        assert!(!owner.vm_absence_proved);
        assert!(
            !owner.observe_vm_absence(Instant::now()).await,
            "missing provider was treated as native absence"
        );
    }

    #[tokio::test]
    async fn native_cleanup_retains_bridge_until_its_full_join_proof() {
        let (release, wait) = tokio::sync::oneshot::channel();
        let mut worker = Some(tokio::spawn(async move {
            wait.await.unwrap();
            true
        }));
        let mut proved = false;
        assert!(
            !join_bridge_until(
                &mut worker,
                &mut proved,
                Instant::now() + Duration::from_millis(1)
            )
            .await
        );
        assert!(worker.is_some());
        assert!(tokio::time::timeout(
            Duration::from_millis(1),
            join_bridge_until(
                &mut worker,
                &mut proved,
                Instant::now() + Duration::from_secs(30)
            )
        )
        .await
        .is_err());
        assert!(worker.is_some());
        release.send(()).unwrap();
        assert!(
            join_bridge_until(
                &mut worker,
                &mut proved,
                Instant::now() + Duration::from_secs(1)
            )
            .await
        );
        assert!(join_bridge_until(&mut worker, &mut proved, Instant::now()).await);
    }

    #[tokio::test]
    async fn native_cleanup_keeps_disk_leases_and_paths_until_all_writers_end() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        owner.session_directory = true;
        create_owned_launch_paths(&owner.paths, &owner.transport, &mut owner.acquired_paths)
            .unwrap();
        let profile_path = root.path().join("profile.ext4");
        fs::write(&profile_path, b"preserved profile bytes").unwrap();
        let profile_identity = fs::metadata(&profile_path).unwrap();
        let rootfs_path = owner.paths.rootfs_path.clone();
        fs::write(&rootfs_path, b"rootfs bytes").unwrap();
        owner.profile_disk = Some(PreparedBrowserProfileDisk {
            profile_key: "profile-test".to_string(),
            path: profile_path.clone(),
            initialize: false,
            _lock: LifetimeFileLock::acquire_disk_sidecar(&profile_path, "test profile").unwrap(),
        });
        owner.launch_rootfs = Some(PreparedLaunchRootfs {
            path: rootfs_path.clone(),
            _lock: Some(
                LifetimeFileLock::acquire_disk_sidecar(&rootfs_path, "test rootfs").unwrap(),
            ),
            boot: PreparedBootFiles {
                rootfs_copy_path: root.path().join("verified-rootfs"),
                kernel_path: root.path().join("kernel"),
                initrd_path: root.path().join("initrd"),
                owned: [false; 3],
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                rootfs_copy_file: None,
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                kernel_file: None,
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                initrd_file: None,
                #[cfg(target_os = "macos")]
                rootfs_boot_sha256: String::new(),
                #[cfg(target_os = "macos")]
                rootfs_boot_len: 0,
            },
            overlay: false,
            #[cfg(target_os = "linux")]
            overlay_file: None,
        });
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        owner.control_proxy_spawned = true;
        owner.control_proxy = Some(thread::spawn(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            true
        }));
        started_rx.recv().unwrap();
        let pending = owner
            .cleanup_until(Instant::now() + Duration::from_millis(1))
            .await;
        assert!(!absence_is_complete(&pending));
        assert!(owner.control_proxy.is_some());
        assert!(owner.profile_disk.is_some() && owner.launch_rootfs.is_some());
        assert!(owner.paths.session_dir.exists() && owner.paths.socket_dir.exists());
        assert!(
            LifetimeFileLock::acquire_disk_sidecar(&profile_path, "other profile writer").is_err()
        );
        assert!(
            LifetimeFileLock::acquire_disk_sidecar(&rootfs_path, "other rootfs writer").is_err()
        );
        let pending_receipt: Value =
            serde_json::from_str(&owner.settlement_with_absence("stop", pending)).unwrap();
        release_tx.send(()).unwrap();
        let terminal = owner
            .cleanup_until(Instant::now() + Duration::from_secs(1))
            .await;
        assert!(absence_is_complete(&terminal), "{terminal}");
        let terminal_receipt: Value =
            serde_json::from_str(&owner.settlement_with_absence("stop", terminal)).unwrap();
        for key in [
            "binding_hash",
            "generation",
            "page_id",
            "vm_id",
            "stream_id",
            "media_stream_id",
            "effects",
        ] {
            assert_eq!(pending_receipt[key], terminal_receipt[key]);
        }
        assert_eq!(pending_receipt["state"], "cleanup_pending");
        assert_eq!(terminal_receipt["state"], "terminal_post_effect_cleanup");
        assert!(owner.profile_disk.is_none() && owner.launch_rootfs.is_none());
        assert!(!owner.paths.session_dir.exists() && !owner.paths.socket_dir.exists());
        assert!(
            LifetimeFileLock::acquire_disk_sidecar(&profile_path, "next profile writer").is_ok()
        );
        assert!(LifetimeFileLock::acquire_disk_sidecar(&rootfs_path, "next rootfs writer").is_ok());
        assert_eq!(fs::read(&profile_path).unwrap(), b"preserved profile bytes");
        assert_eq!(
            fs::metadata(&profile_path).unwrap().ino(),
            profile_identity.ino()
        );
    }

    #[tokio::test]
    async fn native_cleanup_retains_object_retirement_through_timeout() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        owner.vm_start_dispatched = true;
        owner.vm_terminal_observed = true; // Error permits retirement, not absence.
        let (release, wait) = tokio::sync::oneshot::channel();
        owner.vm_release = Some(tokio::spawn(async move { wait.await.unwrap() }));
        assert!(
            !owner
                .observe_vm_release(Instant::now() + Duration::from_millis(1))
                .await
        );
        assert!(owner.vm_release.is_some() && !owner.vm_release_proved);
        release.send(true).unwrap();
        assert!(
            owner
                .observe_vm_release(Instant::now() + Duration::from_secs(1))
                .await
        );
        assert!(owner.vm_release_proved);
    }

    #[tokio::test]
    async fn native_cleanup_drains_cancelled_startup_without_certifying_absence() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let (release, wait) = tokio::sync::oneshot::channel();
        owner.startup = Some(tokio::spawn(async move {
            wait.await.unwrap();
            Ok(StartupValue::Unit)
        }));
        let pending = owner
            .cleanup_until(Instant::now() + Duration::from_millis(1))
            .await;
        assert!(owner.startup.is_some());
        assert_eq!(pending["child_absent"], false);
        assert_eq!(pending["vm_absent"], false);
        release.send(()).unwrap();
        let terminal = owner
            .cleanup_until(Instant::now() + Duration::from_secs(1))
            .await;
        assert!(absence_is_complete(&terminal));
        assert!(owner.startup.is_none());
    }

    fn local_shutdown_signal_reporter() -> ShutdownSignalReporter {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        for fd in fds {
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) },
                0
            );
        }
        ShutdownSignalReporter {
            read: tokio::io::unix::AsyncFd::new(unsafe { OwnedFd::from_raw_fd(fds[0]) }).unwrap(),
            write: unsafe { OwnedFd::from_raw_fd(fds[1]) },
        }
    }

    fn deliver_fixture_shutdown_signal(write_fd: RawFd) {
        let mut signal = [0u8; 12];
        signal[..4].copy_from_slice(&libc::SIGTERM.to_ne_bytes());
        assert_eq!(
            unsafe { libc::write(write_fd, signal.as_ptr().cast(), signal.len()) },
            12
        );
    }

    #[tokio::test]
    async fn native_startup_cancellation_checkpoint_prevents_later_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let signals = local_shutdown_signal_reporter();
        deliver_fixture_shutdown_signal(signals.write.as_raw_fd());
        let dispatched = Arc::new(AtomicBool::new(false));
        let dispatched_by_task = dispatched.clone();
        assert!(owner
            .startup_operation(&signals, STARTUP_ATTEMPT_BUDGET, async move {
                dispatched_by_task.store(true, Ordering::SeqCst);
                Ok(StartupValue::Unit)
            })
            .await
            .is_err());
        assert!(!dispatched.load(Ordering::SeqCst));
        assert!(owner.startup.is_none());
    }

    #[tokio::test]
    async fn native_startup_cancellation_retains_inflight_operation_until_joined() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let signals = local_shutdown_signal_reporter();
        let write_fd = signals.write.as_raw_fd();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let signaler = tokio::spawn(async move {
            started_rx.await.unwrap();
            deliver_fixture_shutdown_signal(write_fd);
        });
        assert!(owner
            .startup_operation(&signals, STARTUP_ATTEMPT_BUDGET, async move {
                started_tx.send(()).unwrap();
                wait.await.unwrap();
                Ok(StartupValue::Unit)
            })
            .await
            .is_err());
        signaler.await.unwrap();
        assert!(owner.startup.is_some());
        assert!(!owner.drain_startup(Instant::now()).await);
        release.send(()).unwrap();
        assert!(
            owner
                .drain_startup(Instant::now() + Duration::from_secs(1))
                .await
        );
        assert!(owner.startup.is_none());
    }

    #[tokio::test]
    async fn startup_steps_are_observed_for_their_own_limit() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let signals = local_shutdown_signal_reporter();
        let step = || async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(StartupValue::Unit)
        };
        match owner
            .startup_operation(&signals, Duration::from_millis(20), step())
            .await
        {
            Err(error) => assert_eq!(
                error,
                "Browser VZ startup operation exceeded its observation budget"
            ),
            Ok(_) => panic!("a step longer than its budget must be cut"),
        }
        assert!(
            owner
                .drain_startup(Instant::now() + Duration::from_secs(5))
                .await
        );
        assert!(owner
            .startup_operation(&signals, Duration::from_secs(5), step())
            .await
            .is_ok());

        // The Jetson page open took 33.3 s: its own limit decides, not 30 s.
        let limits = StartupStepTimeouts {
            transport_bootstrap: Duration::from_secs(90),
            page_open: Duration::from_secs(120),
        };
        assert_eq!(
            startup_step_budget(limits.page_open),
            Duration::from_secs(125)
        );
        assert!(startup_step_budget(limits.transport_bootstrap) > STARTUP_ATTEMPT_BUDGET);
    }

    #[test]
    fn launch_trace_keeps_stages_from_before_the_state_root_is_known() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(LAUNCH_TRACE_LOG);
        let mut trace = LaunchTrace {
            pending: Vec::new(),
            file: None,
        };
        trace.record("1 early".to_string());
        trace.keep(root.path()).unwrap();
        trace.record("2 later".to_string());
        assert_eq!(fs::read_to_string(&path).unwrap(), "1 early\n2 later\n");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);

        // The next launch replaces the file; a planted link is refused.
        let mut next = LaunchTrace {
            pending: vec!["3 next".to_string()],
            file: None,
        };
        next.keep(root.path()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "3 next\n");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(root.path().join("elsewhere"), &path).unwrap();
        assert!(next.keep(root.path()).is_err());
        assert!(!root.path().join("elsewhere").exists());
    }

    #[tokio::test]
    async fn native_cleanup_keeps_panicked_startup_indeterminate() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        owner.startup = Some(tokio::spawn(async { panic!("injected startup fault") }));
        assert!(
            !owner
                .drain_startup(Instant::now() + Duration::from_secs(1))
                .await
        );
        assert!(owner.startup_indeterminate);
        assert!(!absence_is_complete(
            &owner.cleanup_until(Instant::now()).await
        ));
    }

    #[tokio::test]
    async fn failed_turn_start_reaped_child_still_proves_owned_ports() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cleanup_owner_fixture(root.path());
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let relay = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let relay_port = relay.local_addr().unwrap().port();
        drop(relay);
        owner.transport.authority["turn"]["listen_host"] = json!("127.0.0.1");
        owner.transport.authority["turn"]["listen_port"] =
            json!(listener.local_addr().unwrap().port());
        owner.transport.authority["turn"]["relay_host"] = json!("127.0.0.1");
        owner.transport.authority["turn"]["relay_port_min"] = json!(relay_port);
        owner.transport.authority["turn"]["relay_port_max"] = json!(relay_port);
        owner
            .transport
            .authority
            .as_object_mut()
            .unwrap()
            .remove("binding_hash");
        owner.transport.authority["binding_hash"] = json!(sha256_label(
            &canonical_json_bytes(&owner.transport.authority).unwrap()
        ));
        owner.transport.secret["binding_hash"] = owner.transport.authority["binding_hash"].clone();
        owner.identity = VzLaunchIdentity::from_launch(&launch_for_transport(&owner.transport));
        let mut child = Command::new("/usr/bin/true").spawn_gated().unwrap();
        child.wait().unwrap();
        let error = LaunchTurn {
            child,
            config_path: root.path().join("retired.conf"),
            log_threads: vec![],
        }
        .fail_after_spawn("after real spawn".to_string());
        assert!(error.spawned && error.child_absent && error.retained_turn.is_none());
        owner.turn_process = true;
        owner.turn_ports_may_be_owned = error.spawned;
        owner.turn_cleanup = TurnCleanupEvidence::AbsenceProved;
        let pending = owner.cleanup_until(Instant::now()).await;
        assert_eq!(pending["turn_listener_absent"], false);
        assert!(!absence_is_complete(&pending));
        drop(listener);
        assert!(absence_is_complete(
            &owner
                .cleanup_until(Instant::now() + Duration::from_secs(1))
                .await
        ));
        let before_spawn = LaunchTurnStartError::from("before spawn".to_string());
        assert!(!before_spawn.spawned && before_spawn.child_absent);
    }

    #[test]
    fn failed_turn_start_retains_its_unfinished_log_reader() {
        let root = tempfile::tempdir().unwrap();
        let mut child = Command::new("/usr/bin/true").spawn_gated().unwrap();
        child.wait().unwrap();
        let (release_tx, release_rx) = mpsc::channel();
        let config_path = root.path().join("turn.conf");
        fs::write(&config_path, b"fixture").unwrap();
        let turn = LaunchTurn {
            child,
            config_path,
            log_threads: vec![thread::spawn(move || {
                release_rx.recv().unwrap();
            })],
        };
        let error = turn.fail_after_spawn("after spawn".to_string());
        assert!(!error.child_absent);
        let mut retained = error
            .retained_turn
            .expect("failed start detached log reader");
        assert_eq!(retained.log_threads.len(), 1);
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !retained.terminate_and_reap_until(deadline) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(retained.log_threads.is_empty());
        assert!(retained.terminate_and_reap_until(deadline));
    }

    #[test]
    fn exact_vm_state_is_retired_only_after_vm_absence() {
        let root = tempfile::tempdir().unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("kernel"),
            rootfs_path: root.path().join("rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("rootfs-cache"),
            session_dir: root.path().join("session"),
            socket_dir: root.path().join("socket"),
            control_socket_path: root.path().join("socket/c.sock"),
            runtime_stream_path: root.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        let vm_id = "browser-vm-exact-state";
        let exact_state = paths.state_dir.join(vm_id);
        let sibling_state = paths.state_dir.join("browser-vm-preserved");
        fs::create_dir_all(&exact_state).unwrap();
        fs::create_dir_all(&sibling_state).unwrap();
        fs::write(exact_state.join("identifier.bin"), b"exact").unwrap();
        fs::write(sibling_state.join("identifier.bin"), b"sibling").unwrap();

        assert!(!remove_owned_vm_state(&paths, vm_id, false));
        assert!(exact_state.exists());
        assert!(remove_owned_vm_state(&paths, vm_id, true));
        assert!(!exact_state.exists());
        assert!(sibling_state.exists());
        assert!(remove_owned_vm_state(
            &paths,
            "browser-vm-already-absent",
            true,
        ));
    }

    #[test]
    fn malformed_unbound_launch_error_is_not_an_exact_settlement() {
        let error = unbound_launch_error("missing launch identity");
        assert!(!error.contains(VZ_LAUNCH_SETTLEMENT_SCHEMA));
        assert!(serde_json::from_str::<Value>(&error).is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_wait_does_not_return_signal_without_a_delivered_signal() {
        // A current-thread timeout around wait_for_shutdown_signal() never
        // fires: the signal waiter parks on AsyncFd and the no-transport
        // branch sleeps u64::MAX. Expire the transport instead.
        let mut transport = transport_fixture('w');
        transport.authority["expires_at_unix_ms"] = json!(current_unix_millis().unwrap() + 50);
        let signals = install_shutdown_signal_reporter().unwrap();
        let outcome =
            wait_for_shutdown_or_transport_expiry(&signals, Some(&transport), None, None).await;
        assert!(
            matches!(outcome, ShutdownWaitReason::TransportExpired { .. }),
            "shutdown wait invented a signal: {outcome:?}"
        );
        // The select cancelled only a borrowed wait. Cleanup still owns the
        // pipe; repeated cooperative signals cannot hit a closed reader.
        for fd in [signals.read.as_raw_fd(), signals.write.as_raw_fd()] {
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK,
                0
            );
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
                0
            );
        }
        let mut delivered = [0u8; 12];
        delivered[..4].copy_from_slice(&libc::SIGTERM.to_ne_bytes());
        assert_eq!(
            unsafe {
                libc::write(
                    signals.write.as_raw_fd(),
                    delivered.as_ptr().cast(),
                    delivered.len(),
                )
            },
            12
        );
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), wait_for_shutdown_signal(&signals))
                .await
                .unwrap(),
            ShutdownWaitReason::Signal {
                signum: libc::SIGTERM,
                ..
            }
        ));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn home_lifetime_transport_keeps_browser_vm_past_ten_minutes() {
        // Simulated clock. The Runtime issues the transport for ttl_secs; the
        // shipped value is the Home launch token lifetime (12 h), not 600 s.
        let signals = install_shutdown_signal_reporter().unwrap();
        let ten_minutes_and_a_second = Duration::from_secs(10 * 60 + 1);
        for (ttl_secs, outlives_ten_minutes) in [(600_u64, false), (12 * 60 * 60, true)] {
            let mut transport = transport_fixture('l');
            transport.authority["expires_at_unix_ms"] =
                json!(current_unix_millis().unwrap() + ttl_secs * 1_000);
            let wait =
                wait_for_shutdown_or_transport_expiry(&signals, Some(&transport), None, None);
            tokio::pin!(wait);
            let early = tokio::time::timeout(ten_minutes_and_a_second, &mut wait).await;
            assert_eq!(early.is_err(), outlives_ten_minutes, "ttl_secs={ttl_secs}");
            let outcome = match early {
                Ok(outcome) => outcome,
                Err(_) => tokio::time::timeout(Duration::from_secs(ttl_secs), &mut wait)
                    .await
                    .expect("transport still ends at its expiry"),
            };
            assert!(matches!(
                outcome,
                ShutdownWaitReason::TransportExpired { .. }
            ));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn owned_turn_port_absence_waits_for_released_relay_udp() {
        let listen = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let listen_port = listen.local_addr().unwrap().port();
        drop(listen);
        let holder = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let relay_port = holder.local_addr().unwrap().port();
        let tcp_holder = std::net::TcpListener::bind(("127.0.0.1", relay_port)).ok();
        let mut transport = transport_fixture('p');
        transport.authority["turn"]["listen_host"] = json!("127.0.0.1");
        transport.authority["turn"]["listen_port"] = json!(listen_port);
        transport.authority["turn"]["relay_host"] = json!("127.0.0.1");
        transport.authority["turn"]["relay_port_min"] = json!(relay_port);
        transport.authority["turn"]["relay_port_max"] = json!(relay_port);
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            drop(holder);
            drop(tcp_holder);
        });
        let (listener, relays) = wait_for_owned_turn_ports_absent(&transport).await;
        release.await.unwrap();
        assert!(listener, "owned TURN listen port stayed occupied");
        assert!(
            relays,
            "owned TURN relay port stayed occupied after release"
        );
    }

    #[test]
    fn turn_port_proof_matches_udp_relays_and_tcp_control() {
        // This fixture closes and immediately rebinds sockets. Keep sibling
        // pre_exec fixtures from temporarily inheriting those socket fds.
        let _gate = SPAWN_GATE.lock().unwrap_or_else(|error| error.into_inner());
        let relay_tcp = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let relay_port = relay_tcp.local_addr().unwrap().port();
        let relay_udp = std::net::UdpSocket::bind(("127.0.0.1", relay_port)).unwrap();
        let control = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let control_port = control.local_addr().unwrap().port();
        let mut transport = transport_fixture('p');
        transport.authority["turn"]["listen_host"] = json!("127.0.0.1");
        transport.authority["turn"]["listen_port"] = json!(control_port);
        transport.authority["turn"]["relay_host"] = json!("127.0.0.1");
        transport.authority["turn"]["relay_port_min"] = json!(relay_port);
        transport.authority["turn"]["relay_port_max"] = json!(relay_port);
        assert!(!turn_listener_port_absent(&transport));
        assert!(!turn_relay_ports_absent(&transport));
        drop(control);
        assert!(preflight_turn_ports(&transport)
            .unwrap_err()
            .contains("relay UDP"));
        drop(relay_udp);
        // A TCP holder in the UDP-only relay range owns a different resource.
        assert!(turn_relay_ports_absent(&transport));
        assert!(turn_listener_port_absent(&transport));
        assert!(preflight_turn_ports(&transport).is_ok());
        let control = std::net::TcpListener::bind(("127.0.0.1", control_port)).unwrap();
        assert!(!turn_listener_port_absent(&transport));
        assert!(preflight_turn_ports(&transport)
            .unwrap_err()
            .contains("listen port"));
        drop(control);
    }

    #[test]
    fn leftover_transport_remaining_ms_stays_live_after_launch_ready() {
        assert_eq!(
            transport_remaining_ms(1_789_458_477_000, 1_789_457_887_000),
            590_000
        );
        assert_eq!(transport_remaining_ms(1_000, 2_000), 0);
    }

    #[test]
    fn shutdown_wait_reason_names_signal_expiry_and_guest_stop() {
        assert_eq!(
            format_shutdown_wait_reason(&ShutdownWaitReason::Signal {
                signum: 15,
                sender_pid: 64094,
                si_code: 0,
            }),
            "browser-vz-engine-supervisor stage=shutdown_wait reason=signal signum=15 sender_pid=64094 si_code=0"
        );
        assert_eq!(
            format_shutdown_wait_reason(&ShutdownWaitReason::TransportExpired {
                expires_at_unix_ms: 1_789_458_477_000,
                now_unix_ms: 1_789_457_887_000,
            }),
            "browser-vz-engine-supervisor stage=shutdown_wait reason=transport_expired expires_at_unix_ms=1789458477000 now_unix_ms=1789457887000"
        );
        assert_eq!(
            format_shutdown_wait_reason(&ShutdownWaitReason::GuestStopped {
                state: "Error".to_string(),
            }),
            "browser-vz-engine-supervisor stage=shutdown_wait reason=guest_stopped state=Error"
        );
    }

    #[test]
    fn turn_log_diagnostics_classify_outcomes_without_retaining_log_content() {
        assert_eq!(
            classify_turn_log_line(
                "session 0001: realm <example> user <redacted>: incoming packet ALLOCATE processed, success"
            ),
            Some("turn_allocation_succeeded")
        );
        assert_eq!(
            classify_turn_log_line(
                "session 0002: realm <example> user <redacted>: incoming packet ALLOCATE processed, error 437"
            ),
            Some("turn_allocation_failed")
        );
        assert_eq!(
            classify_turn_log_line(
                "session 0003: realm <example> user <redacted>: incoming packet message processed, error 401: Unauthorized"
            ),
            Some("turn_authentication_failed")
        );
        assert_eq!(
            classify_turn_log_line("static-auth-secret=must-never-be-forwarded"),
            None
        );
    }

    #[test]
    fn exact_settlement_remains_within_control_service_parse_window() {
        let transport = transport_fixture('b');
        let launch = launch_for_transport(&transport);
        let identity = VzLaunchIdentity::from_launch(&launch);
        let settlement = did_not_act_settlement(&identity, "x".repeat(16 * 1024));
        let parsed: Value = serde_json::from_str(&settlement).unwrap();

        assert!(settlement.len() < 8 * 1024);
        assert_eq!(
            parsed["message"].as_str().unwrap().chars().count(),
            MAX_SETTLEMENT_MESSAGE_CHARS
        );
        assert_eq!(parsed["state"], "did_not_act");
        assert_eq!(
            parsed["binding_hash"],
            launch["transport_authority"]["binding_hash"]
        );
    }

    fn guest_transport_receipt(authority: &Value) -> Value {
        json!({
            "schema": "elastos.browser.vz-transport-bootstrap-receipt/v1",
            "binding_hash": authority["binding_hash"],
            "generation": authority["generation"],
            "page_id": authority["page_id"],
            "vm_id": authority["vm_id"],
            "expires_at_unix_ms": authority["expires_at_unix_ms"],
            "terminal": true,
            "effects": {
                "descriptor_validated": true,
                "authority_owner_only": true,
                "ice_config_owner_only": true,
                "loopback_only": true,
                "interfaces": ["lo"],
                "default_route_absent": true,
                "direct_network_probe_failed": true,
            },
        })
    }

    #[test]
    fn vz_transport_rejects_substitution_replay_expiry_and_malformed_receipts() {
        let first = transport_fixture('a');
        let second = transport_fixture('b');
        validate_vz_transport_authority(&first.authority, true).unwrap();
        validate_vz_transport_secret(&first.authority, &first.secret).unwrap();
        assert_eq!(
            browser_vm_id(&first).unwrap(),
            first.authority["vm_id"].as_str().unwrap()
        );

        let mut substituted = first.authority.clone();
        substituted["vm_id"] = json!("vm:vz-substituted");
        assert!(validate_vz_transport_authority(&substituted, true).is_err());
        assert!(validate_vz_transport_secret(&first.authority, &second.secret).is_err());

        let mut expired = first.authority.clone();
        expired["expires_at_unix_ms"] = json!(1);
        assert!(validate_vz_transport_authority(&expired, true).is_err());

        let guest = guest_transport_receipt(&first.authority);
        let effect = vz_transport_effect_receipt(&first, &guest).unwrap();
        validate_vz_transport_effect_receipt(&effect, &first.authority).unwrap();
        let mut malformed = effect;
        malformed["effects"]["media_stream_fixed_target"] = json!(false);
        assert!(validate_vz_transport_effect_receipt(&malformed, &first.authority).is_err());
    }

    #[test]
    fn launch_owned_turn_failure_is_typed_and_retires_private_config() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _turn_program = EnvVarRestore::capture("ELASTOS_BROWSER_VM_TURN_PROGRAM");
        let _turn_capture = EnvVarRestore::capture("ELASTOS_TEST_TURN_CONFIG_CAPTURE");
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("turn-failure.sh");
        let capture = root.path().join("captured-turnserver.conf");
        fs::write(
            &program,
            "#!/bin/sh\ncp \"$2\" \"$ELASTOS_TEST_TURN_CONFIG_CAPTURE\"\nexit 17\n",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_TURN_PROGRAM", &program);
        std::env::set_var("ELASTOS_TEST_TURN_CONFIG_CAPTURE", &capture);
        let session_dir = root.path().join("session");
        fs::create_dir_all(&session_dir).unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &root.path().join("rootfs"),
            )
            .ok(),
            kernel_path: root.path().join("kernel"),
            rootfs_path: root.path().join("rootfs"),
            initramfs_path: None,
            state_dir: root.path().join("state"),
            rootfs_cache_dir: root.path().join("cache"),
            session_dir: session_dir.clone(),
            socket_dir: session_dir.join("socket"),
            control_socket_path: session_dir.join("control.sock"),
            runtime_stream_path: session_dir.join("runtime.sock"),
            control_port: 19092,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let transport = transport_fixture_on_port('c', listener.local_addr().unwrap().port());
        drop(listener);
        let mut error = match LaunchTurn::start(&paths, &transport) {
            Ok(_) => panic!("failing TURN fixture unexpectedly started"),
            Err(error) => error,
        };
        assert!(error.message.contains("exited before readiness"));
        if let Some(mut turn) = error.retained_turn.take() {
            // Process exit can precede log-reader completion. Exercise the
            // retained cleanup owner until it proves both readers have ended.
            let deadline = Instant::now() + Duration::from_secs(1);
            while !turn.terminate_and_reap_until(deadline) {
                assert!(Instant::now() < deadline, "TURN log readers did not end");
                thread::sleep(Duration::from_millis(1));
            }
            assert!(turn.child.try_wait().unwrap().is_some());
        } else {
            assert!(error.child_absent);
        }
        assert!(!session_dir.join("turnserver.conf").exists());
        let captured = fs::read_to_string(capture).unwrap();
        // The fixture's relay host is not loopback, so loopback peers stay denied.
        assert!(captured.contains(&turn_peer_policy("192.0.2.10").unwrap()));
        assert!(!captured.contains("allow-loopback-peers"));
        assert!(captured.lines().any(|line| line == "log-file=stdout"));
        assert!(captured.lines().any(|line| line == "simple-log"));
        assert!(captured.lines().any(|line| line == "no-tcp-relay"));
    }

    struct EnvVarRestore {
        name: &'static str,
        value: Option<std::ffi::OsString>,
    }

    impl EnvVarRestore {
        fn capture(name: &'static str) -> Self {
            Self {
                name,
                value: std::env::var_os(name),
            }
        }
    }

    impl Drop for EnvVarRestore {
        fn drop(&mut self) {
            match self.value.as_ref() {
                Some(value) => std::env::set_var(self.name, value),
                None => std::env::remove_var(self.name),
            }
        }
    }

    #[test]
    fn display_media_flags_follow_initial_offer_sdp() {
        let mut display = serde_json::Map::new();
        display.insert(
            "initial_offer".to_string(),
            json!({
                "schema": "elastos.browser.webrtc-offer/v1",
                "type": "offer",
                "sdp": "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 97\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n",
            }),
        );
        display.insert("audio".to_string(), json!(true));
        display.insert("video".to_string(), json!(false));

        normalize_display_media_from_offer(&mut display);

        assert_eq!(display.get("audio"), Some(&json!(false)));
        assert_eq!(display.get("video"), Some(&json!(true)));
    }

    #[test]
    fn display_media_flags_follow_split_audio_offer_sdp() {
        let mut display = serde_json::Map::new();
        display.insert(
            "initial_offer".to_string(),
            json!({
                "schema": "elastos.browser.webrtc-offer/v1",
                "type": "offer",
                "sdp": "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 97\r\n",
            }),
        );
        display.insert(
            "audio_offer".to_string(),
            json!({
                "schema": "elastos.browser.webrtc-offer/v1",
                "type": "offer",
                "sdp": "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n",
            }),
        );
        display.insert("audio".to_string(), json!(false));
        display.insert("video".to_string(), json!(false));

        normalize_display_media_from_offer(&mut display);

        assert_eq!(display.get("audio"), Some(&json!(true)));
        assert_eq!(display.get("video"), Some(&json!(true)));
    }

    #[test]
    fn display_boot_args_use_fixed_1080p_product_stream() {
        let launch = json!({
            "schema": "elastos.browser.engine.launch-request/v1",
            "adapter": "browser-vm-product",
            "engine": "chromium_microvm",
            "stream_id": "stream_test",
            "display_mode": "webrtc_remote_display",
            "guarantee_level": "mechanism_microvm",
            "network_mode": "runtime_net_only",
            "direct_network": false,
            "wallet_injection": false,
            "adapter_ipc": {
                "kind": "unix_socket",
                "path": "/tmp/elastos-browser-adapter.sock",
                "runtime_stream_path": "/tmp/elastos-browser-runtime-stream.sock"
            },
            "viewport": {
                "width": 1470,
                "height": 758
            }
        });
        let mut boot_args = "console=hvc0".to_string();

        append_browser_display_boot_args_without_legacy_media(&mut boot_args, &launch).unwrap();

        assert!(boot_args.contains("elastos.browser_display_mode=webrtc_remote_display"));
        assert!(boot_args.contains("elastos.browser_width=1920"));
        assert!(boot_args.contains("elastos.browser_height=1080"));
        assert!(!boot_args.contains("elastos.browser_width=1470"));
        assert!(!boot_args.contains("elastos.browser_height=758"));
    }

    #[test]
    fn omitted_viewport_keeps_fixed_1080p_product_stream() {
        let transport = transport_fixture('f');
        let launch = launch_for_transport(&transport);
        let mut boot_args = "console=hvc0".to_string();

        append_browser_display_boot_args_without_legacy_media(&mut boot_args, &launch).unwrap();

        assert!(boot_args.contains("elastos.browser_width=1920"));
        assert!(boot_args.contains("elastos.browser_height=1080"));
    }

    #[test]
    fn launch_requires_runtime_owned_stream_path_for_egress() {
        let transport = transport_fixture('a');
        let mut launch = launch_for_transport(&transport);
        launch["adapter_ipc"]
            .as_object_mut()
            .unwrap()
            .remove("runtime_stream_path");

        let err = validate_launch_request(&launch, true).unwrap_err();

        assert!(err.contains("before exact identity validation"));
        assert!(err.contains("transport launch identity changed"));
    }

    #[test]
    fn runtime_stream_path_must_be_a_unix_socket() {
        let tmp = tempfile::tempdir().unwrap();
        let plain_file = tmp.path().join("runtime-stream.sock");
        fs::write(&plain_file, b"not a socket").unwrap();

        let err = validate_runtime_stream_socket_path(&plain_file).unwrap_err();

        assert!(err.contains("adapter_ipc.runtime_stream_path is not a Unix socket"));
    }

    #[test]
    fn unix_socket_path_budget_counts_utf8_bytes() {
        let path_text = format!("/tmp/{}", "\u{00e9}".repeat(50));
        assert!(path_text.chars().count() < UNIX_SOCKET_PATH_BUDGET);
        assert!(path_text.len() >= UNIX_SOCKET_PATH_BUDGET);

        let err = validate_unix_socket_path_budget("guest control socket", Path::new(&path_text))
            .unwrap_err();

        assert!(err.contains("too long for macOS Unix sockets"));
        assert!(err.contains("bytes"));
    }

    #[test]
    fn guest_control_open_preserves_microvm_guarantee() {
        let request = json!({
            "schema": "elastos.browser.vm-engine.open/v1",
            "launch_request": {
                "schema": "elastos.browser.engine.launch-request/v1",
                "adapter": "browser-vm-product",
                "engine": "chromium_microvm",
                "stream_id": "stream_test",
                "display_mode": "webrtc_remote_display",
                "guarantee_level": "mechanism_microvm",
                "network_mode": "runtime_net_only",
                "direct_network": false,
                "wallet_injection": false,
            },
        });

        let guest_request = guest_control_open_request(&request);

        assert_eq!(
            guest_request.get("schema").and_then(Value::as_str),
            Some("elastos.browser.vm-guest.open/v1")
        );
        assert_eq!(
            guest_request
                .get("launch_request")
                .and_then(|launch| launch.get("engine"))
                .and_then(Value::as_str),
            Some("selkies_gstreamer")
        );
        assert_eq!(
            guest_request
                .get("launch_request")
                .and_then(|launch| launch.get("guarantee_level"))
                .and_then(Value::as_str),
            Some("mechanism_microvm")
        );
        assert_eq!(
            request
                .get("launch_request")
                .and_then(|launch| launch.get("engine"))
                .and_then(Value::as_str),
            Some("chromium_microvm")
        );
    }

    #[test]
    fn browser_profile_uses_principal_owned_data_disk_descriptor() {
        let tmp = tempfile::tempdir().unwrap();
        let disk_path = tmp
            .path()
            .join("Users/0123456789ab/BrowserProfiles/default/profile.ext4");
        let mut vm_config = VmConfig {
            vm_id: "browser-vm-test".to_string(),
            kernel_path: tmp.path().join("vmlinux"),
            boot_args: "console=hvc0".to_string(),
            rootfs_path: tmp.path().join("rootfs.ext4"),
            rootfs_readonly: false,
            mem_size_mib: 1024,
            vcpu_count: 1,
            http_port: None,
            data_disk_path: None,
            vsock_cid: 3,
            network: None,
            network_disabled: false,
            interactive_stdio: false,
            carrier_socket_path: None,
            initramfs_path: None,
            held_browser_boot: None,
        };
        let request = json!({
            "schema": "elastos.browser.engine.launch-request/v1",
            "profile": {
                "schema": "elastos.browser.profile/v1",
                "scope": "active_principal",
                "storage": "principal_owned_profile_disk",
                "storage_posture": "principal_owned_reset_scoped_unprotected",
                "protected_storage": false,
                "encrypted": false,
                "recoverable": false,
                "recovery": "not_recovery_kit_packaged",
                "uri": "localhost://Users/0123456789ab/BrowserProfiles/default/profile.ext4",
                "public_uri": "localhost://Users/self/BrowserProfiles/default/profile.ext4",
                "profile_key": "profile-99bb2b58175e1e062cd2fb6b1b00feec63d169f520dd0a8cfe7230517cfc43e4",
                "disk_path": disk_path,
                "reset": "whole_profile"
            }
        });

        attach_browser_profile_disk(&mut vm_config, &request).unwrap();

        let disk = vm_config.data_disk_path.as_ref().unwrap();
        assert_eq!(disk, &disk_path);
        assert!(disk.is_file());
        assert!(vm_config.boot_args.contains(
            "elastos.browser_profile=profile-99bb2b58175e1e062cd2fb6b1b00feec63d169f520dd0a8cfe7230517cfc43e4"
        ));
        assert!(vm_config
            .boot_args
            .contains("elastos.browser_profile_disk=required"));
        assert!(vm_config
            .boot_args
            .contains("elastos.browser_profile_initialize=new"));
        let marker = b"ELASTOS_BROWSER_PROFILE_NEW_V1:profile-99bb2b58175e1e062cd2fb6b1b00feec63d169f520dd0a8cfe7230517cfc43e4";
        let mut header = vec![0; marker.len()];
        File::open(&disk_path)
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_eq!(header.as_slice(), marker);
        assert_eq!(fs::metadata(&disk_path).unwrap().mode() & 0o777, 0o600);

        // A launch that failed before the guest mounted the disk leaves only
        // the marker: the next open boots the same disk as new, bytes kept.
        attach_browser_profile_disk(&mut vm_config, &request).unwrap();
        assert!(vm_config
            .boot_args
            .contains("elastos.browser_profile_initialize=new"));
        File::open(&disk_path)
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_eq!(header.as_slice(), marker);

        // Simulate the guest's consumed marker and initialized ext4 header.
        let mut initialized = vec![0; 2048];
        initialized[1080..1082].copy_from_slice(&[0x53, 0xef]);
        fs::write(&disk_path, &initialized).unwrap();
        attach_browser_profile_disk(&mut vm_config, &request).unwrap();
        assert_eq!(fs::read(&disk_path).unwrap(), initialized);
        assert!(!vm_config
            .boot_args
            .contains("elastos.browser_profile_initialize="));

        // A corrupt or signature-free existing profile must remain byte exact.
        fs::write(&disk_path, b"existing profile with unreadable filesystem").unwrap();
        attach_browser_profile_disk(&mut vm_config, &request).unwrap();
        assert_eq!(
            fs::read(&disk_path).unwrap(),
            b"existing profile with unreadable filesystem"
        );
        assert!(!vm_config
            .boot_args
            .contains("elastos.browser_profile_initialize="));
    }

    #[test]
    fn principal_profile_disk_rejects_a_second_vm_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let disk_path = tmp
            .path()
            .join("Users/0123456789ab/BrowserProfiles/default/profile.ext4");
        let request = json!({
            "profile": {
                "schema": "elastos.browser.profile/v1",
                "scope": "active_principal",
                "storage": "principal_owned_profile_disk",
                "storage_posture": "principal_owned_reset_scoped_unprotected",
                "protected_storage": false,
                "encrypted": false,
                "recoverable": false,
                "recovery": "not_recovery_kit_packaged",
                "uri": "localhost://Users/0123456789ab/BrowserProfiles/default/profile.ext4",
                "public_uri": "localhost://Users/self/BrowserProfiles/default/profile.ext4",
                "profile_key": "profile-99bb2b58175e1e062cd2fb6b1b00feec63d169f520dd0a8cfe7230517cfc43e4",
                "disk_path": disk_path,
                "reset": "whole_profile"
            }
        });
        let owner = prepare_browser_profile_disk(&request).unwrap();
        assert!(owner.initialize);
        let lock_path = disk_lifetime_lock_path(&disk_path);
        assert_eq!(
            lock_path,
            PathBuf::from(format!(
                "{}{}",
                disk_path.display(),
                DISK_LIFETIME_LOCK_SUFFIX
            ))
        );
        assert_eq!(fs::metadata(&lock_path).unwrap().mode() & 0o777, 0o600);
        assert_disk_inode_is_unlocked(&disk_path);

        let error = prepare_browser_profile_disk(&request).unwrap_err();
        let typed: Value = serde_json::from_str(&error).unwrap();
        assert_eq!(typed["schema"], "elastos.browser.engine.launch-error/v1");
        assert_eq!(typed["code"], "resources_in_use");
        assert_eq!(typed["resource"], "principal Browser profile disk");
        assert_eq!(typed["path"], disk_path.to_string_lossy().as_ref());

        drop(owner);
        // The unused disk of a failed launch opens again as a new profile.
        assert!(prepare_browser_profile_disk(&request).unwrap().initialize);
        fs::write(&disk_path, b"initialized profile bytes").unwrap();
        assert!(!prepare_browser_profile_disk(&request).unwrap().initialize);
    }

    #[test]
    fn profile_marker_beside_written_data_requires_recovery_and_preserves_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let disk = tmp.path().join("profile.ext4");
        let key = format!("profile-{}", "a".repeat(64));
        let marker = format!("ELASTOS_BROWSER_PROFILE_NEW_V1:{key}");
        // More data than an unwritten sparse disk can hold: a guest wrote it.
        let mut bytes = vec![0x5a; 2 * UNWRITTEN_PROFILE_DISK_MAX_ALLOCATED as usize];
        bytes[..marker.len()].copy_from_slice(marker.as_bytes());
        fs::write(&disk, &bytes).unwrap();
        fs::set_permissions(&disk, fs::Permissions::from_mode(0o600)).unwrap();
        let before = fs::metadata(&disk).unwrap();

        for _ in 0..2 {
            let error = ensure_sparse_profile_disk(&disk, &key).unwrap_err();
            let typed: Value = serde_json::from_str(&error).unwrap();
            assert_eq!(typed["schema"], "elastos.browser.engine.launch-error/v1");
            assert_eq!(typed["code"], "profile_recovery_required");
            assert!(!error.contains(&key));
            assert!(!error.contains(disk.to_string_lossy().as_ref()));
            assert_eq!(fs::read(&disk).unwrap(), bytes);
            let after = fs::metadata(&disk).unwrap();
            assert_eq!(after.ino(), before.ino());
            assert_eq!(after.len(), before.len());
            assert_eq!(after.mode(), before.mode());
        }

        // Another profile's marker cannot renew this profile's creation intent.
        assert!(!ensure_sparse_profile_disk(&disk, "profile-other").unwrap());
        assert_eq!(fs::read(&disk).unwrap(), bytes);
    }

    #[test]
    fn profile_initialization_rejects_hard_links_and_preserves_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("existing");
        let disk = tmp.path().join("profile.ext4");
        fs::write(&target, b"existing profile bytes").unwrap();
        fs::hard_link(&target, &disk).unwrap();
        assert!(ensure_sparse_profile_disk(&disk, "profile-test").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"existing profile bytes");
        assert_eq!(fs::metadata(&disk).unwrap().nlink(), 2);
    }

    #[test]
    fn profile_initialization_rejects_symlink_and_preserves_its_target() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("existing");
        let disk = tmp.path().join("profile.ext4");
        fs::write(&target, b"existing profile bytes").unwrap();
        std::os::unix::fs::symlink(&target, &disk).unwrap();
        assert!(ensure_sparse_profile_disk(&disk, "profile-test").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"existing profile bytes");
        fs::remove_file(&target).unwrap();
        assert!(ensure_sparse_profile_disk(&disk, "profile-test").is_err());
        assert!(!target.exists());
    }

    #[test]
    fn profile_initialization_intent_is_owned_by_exclusive_creation() {
        let mut args = "console=hvc0 elastos.browser_profile_initialize=new elastos.browser_profile=other elastos.browser_profile_disk=other".to_string();
        append_browser_profile_boot_arg(&mut args, "profile-owned", false);
        assert_eq!(args, "console=hvc0 elastos.browser_profile=profile-owned elastos.browser_profile_disk=required");
        append_browser_profile_boot_arg(&mut args, "profile-owned", true);
        assert_eq!(
            args.matches("elastos.browser_profile_initialize=new")
                .count(),
            1
        );
        append_browser_profile_boot_arg(&mut args, "profile-owned", false);
        assert!(!args.contains("elastos.browser_profile_initialize="));
    }

    #[test]
    fn bridge_copy_reconciles_shutdown_during_broken_pipe_write() {
        struct FailingWriter<'a> {
            shutdown: &'a AtomicBool,
            shutdown_during_write: bool,
            errno: libc::c_int,
            accepted: Vec<u8>,
        }

        impl Write for FailingWriter<'_> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.accepted.is_empty() {
                    let written = bytes.len().min(2);
                    self.accepted.extend_from_slice(&bytes[..written]);
                    return Ok(written);
                }
                if self.shutdown_during_write {
                    self.shutdown.store(true, Ordering::Relaxed);
                }
                Err(std::io::Error::from_raw_os_error(self.errno))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        for (errno, shutdown_during_write, peer_done) in [
            (libc::EPIPE, true, false),
            (libc::EPIPE, false, false),
            (libc::EPIPE, false, true),
            (libc::EIO, true, false),
        ] {
            let shutdown = AtomicBool::new(false);
            let done = AtomicBool::new(peer_done);
            let mut reader = std::io::Cursor::new(b"payload");
            let mut writer = FailingWriter {
                shutdown: &shutdown,
                shutdown_during_write,
                errno,
                accepted: Vec::new(),
            };
            let result = copy_stream_until_done(&mut reader, &mut writer, &done, &shutdown, None);
            assert_eq!(writer.accepted, b"pa");
            if errno == libc::EPIPE && shutdown_during_write {
                assert_eq!(result, Ok(2), "cancelled in-flight write: {result:?}");
            } else {
                assert_eq!(
                    result,
                    Err(std::io::Error::from_raw_os_error(errno).to_string()),
                    "errno={errno}, shutdown={shutdown_during_write}, peer_done={peer_done}"
                );
            }
        }
    }

    #[test]
    fn bridge_shutdown_joins_idle_peers_without_guest_eof() {
        let (mut guest_client, guest_bridge) = UnixStream::pair().unwrap();
        let (mut runtime_client, runtime_bridge) = UnixStream::pair().unwrap();
        runtime_client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = shutdown.clone();
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = forward_pair(
                DuplexStream::Unix(guest_bridge),
                DuplexStream::Unix(runtime_bridge),
                worker_shutdown,
                None,
            );
            finished_tx.send(()).unwrap();
            result
        });
        guest_client.write_all(b"x").unwrap();
        let mut forwarded = [0];
        runtime_client.read_exact(&mut forwarded).unwrap();
        assert_eq!(forwarded, *b"x");
        // Both peer sockets stay open: only launch shutdown permits retirement.
        shutdown.store(true, Ordering::Relaxed);
        finished_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(worker.join().unwrap().is_ok());
    }

    #[test]
    fn media_session_opens_runtime_relay_only_after_guest_bytes() {
        let shutdown = Arc::new(AtomicBool::new(false));
        // Idle: still waiting after several poll rounds, then shutdown ends the wait.
        let (_guest_client, guest_bridge) = UnixStream::pair().unwrap();
        let worker_shutdown = Arc::clone(&shutdown);
        let (started_tx, started_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx
                .send(wait_for_guest_first_bytes(&guest_bridge, &worker_shutdown))
                .unwrap();
        });
        assert!(started_rx.recv_timeout(Duration::from_millis(700)).is_err());
        shutdown.store(true, Ordering::Relaxed);
        assert_eq!(
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Ok(false)
        );
        worker.join().unwrap();

        let idle = AtomicBool::new(false);
        // First guest bytes start the session; they stay unread for the relay.
        let (mut guest_client, mut guest_bridge) = UnixStream::pair().unwrap();
        guest_client.write_all(b"x").unwrap();
        assert_eq!(wait_for_guest_first_bytes(&guest_bridge, &idle), Ok(true));
        let mut first = [0];
        guest_bridge.read_exact(&mut first).unwrap();
        assert_eq!(first, *b"x");
        // A guest that closes without sending never gets a Runtime relay.
        let (guest_client, guest_bridge) = UnixStream::pair().unwrap();
        drop(guest_client);
        assert_eq!(wait_for_guest_first_bytes(&guest_bridge, &idle), Ok(false));
    }

    #[test]
    fn bridge_shutdown_joins_backpressured_write_without_guest_eof() {
        let (mut guest_client, guest_bridge) = UnixStream::pair().unwrap();
        let (runtime_client, runtime_bridge) = UnixStream::pair().unwrap();
        let buffer_bytes: libc::c_int = 4096;
        assert_eq!(
            unsafe {
                libc::setsockopt(
                    runtime_bridge.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    (&buffer_bytes as *const libc::c_int).cast(),
                    std::mem::size_of_val(&buffer_bytes) as libc::socklen_t,
                )
            },
            0
        );
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = shutdown.clone();
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = forward_pair(
                DuplexStream::Unix(guest_bridge),
                DuplexStream::Unix(runtime_bridge),
                worker_shutdown,
                None,
            );
            finished_tx.send(()).unwrap();
            result
        });
        let (producer_tx, producer_rx) = mpsc::channel();
        let producer = thread::spawn(move || {
            let _ = guest_client.write_all(&vec![7; 4 * 1024 * 1024]);
            producer_tx.send(()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut backpressured = false;
        while Instant::now() < deadline {
            let mut queued: libc::c_int = 0;
            if unsafe { libc::ioctl(runtime_client.as_raw_fd(), libc::FIONREAD, &mut queued) } == 0
                && queued >= buffer_bytes
                && !producer.is_finished()
            {
                backpressured = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        shutdown.store(true, Ordering::Relaxed);
        finished_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        producer_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let result = worker.join().unwrap();
        producer.join().unwrap();
        assert!(result.is_ok(), "shutdown bridge failed: {result:?}");
        assert!(
            backpressured,
            "fixture did not reach a blocked bridge write"
        );
    }

    #[test]
    fn control_proxy_bounds_silent_host_request_by_existing_timeout() {
        let (_host_client, host_proxy) = UnixStream::pair().unwrap();
        let (_guest_peer, guest_proxy) = UnixStream::pair().unwrap();
        let guest = unsafe { File::from_raw_fd(guest_proxy.into_raw_fd()) };
        let started = Instant::now();
        assert!(proxy_http_control_request(host_proxy, guest, Duration::from_millis(50)).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn bridge_propagates_runtime_eof_to_guest_and_exits() {
        let event_timeout = Duration::from_secs(60);
        let (mut guest_client, guest_bridge) = UnixStream::pair().unwrap();
        let (runtime_bridge, mut runtime_client) = UnixStream::pair().unwrap();
        guest_client.set_read_timeout(Some(event_timeout)).unwrap();
        let (done_tx, done_rx) = mpsc::channel();

        let bridge = thread::spawn(move || {
            let result = forward_pair(
                DuplexStream::Unix(guest_bridge),
                DuplexStream::Unix(runtime_bridge),
                Arc::new(AtomicBool::new(false)),
                None,
            );
            done_tx.send(()).unwrap();
            result
        });

        runtime_client.write_all(b"pong").unwrap();
        runtime_client.shutdown(Shutdown::Write).unwrap();

        let mut response = [0_u8; 4];
        guest_client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"pong");
        let mut eof = [0_u8; 1];
        assert_eq!(guest_client.read(&mut eof).unwrap(), 0);
        // Wait for both real events: guest EOF above, then bridge completion.
        // Leave scheduling headroom for a loaded host at each blocking wait;
        // the bridge's I/O polling interval is not a thread completion bound.
        done_rx
            .recv_timeout(event_timeout)
            .expect("VZ egress bridge should close after Runtime EOF");

        let (guest_to_runtime, runtime_to_guest) = bridge.join().unwrap().unwrap();
        assert_eq!(guest_to_runtime, 0);
        assert_eq!(runtime_to_guest, 4);
    }

    #[test]
    fn turn_peer_policy_admits_only_the_relay_address() {
        let remote = turn_peer_policy("192.0.2.10").unwrap();
        assert_eq!(
            remote,
            "allowed-peer-ip=192.0.2.10\n\
             denied-peer-ip=0.0.0.0-255.255.255.255\n\
             denied-peer-ip=::-ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff\n"
        );
        // Loopback peers exist only for a loopback relay, where the guest
        // bridge also limits peer ports to the session relay range.
        let local = turn_peer_policy("127.0.0.1").unwrap();
        assert!(local.starts_with("allow-loopback-peers\nallowed-peer-ip=127.0.0.1\n"));
        assert!(turn_peer_policy("relay.invalid").is_err());
    }

    fn turn_message(kind: u16, peer: std::net::SocketAddr) -> Vec<u8> {
        let mut cookie_and_id = STUN_MAGIC_COOKIE.to_vec();
        cookie_and_id.extend([7_u8; 12]);
        let (family, address) = match peer.ip() {
            std::net::IpAddr::V4(ip) => (1, ip.octets().to_vec()),
            std::net::IpAddr::V6(ip) => (2, ip.octets().to_vec()),
        };
        let mut value = vec![0, family];
        value.extend((peer.port() ^ 0x2112).to_be_bytes());
        value.extend(address.iter().zip(&cookie_and_id).map(|(a, b)| a ^ b));
        // CHANNEL-NUMBER precedes the peer, so attribute walking is exercised.
        let mut attributes = vec![0x00, 0x0c, 0x00, 0x04, 0x40, 0x00, 0x00, 0x00, 0x00, 0x12];
        attributes.extend((value.len() as u16).to_be_bytes());
        attributes.extend(value);
        let mut message = kind.to_be_bytes().to_vec();
        message.extend((attributes.len() as u16).to_be_bytes());
        message.extend(cookie_and_id);
        message.extend(attributes);
        message
    }

    fn session_relay() -> TurnPeerScope {
        TurnPeerScope {
            relay: "127.0.0.1".parse().unwrap(),
            ports: (55000, 55003),
        }
    }

    #[test]
    fn guest_turn_guard_admits_only_session_relay_peers() {
        let relay_peer = "127.0.0.1:55003".parse().unwrap();
        let mut guard = TurnPeerGuard::new(session_relay());
        let bind = turn_message(0x0009, relay_peer);
        let channel_data = [0x40, 0x00, 0x00, 0x05, 1, 2, 3, 4, 5, 0, 0, 0];
        let mut stream = bind.clone();
        stream.extend(channel_data);
        // Frames split across reads are forwarded only once complete.
        assert_eq!(guard.admit(&stream[..bind.len() - 3]).unwrap(), b"");
        assert_eq!(
            guard
                .admit(&stream[bind.len() - 3..bind.len() + 6])
                .unwrap(),
            bind.as_slice()
        );
        assert_eq!(
            guard.admit(&stream[bind.len() + 6..]).unwrap(),
            channel_data
        );
        for refused in [
            turn_message(0x0008, "127.0.0.1:22".parse().unwrap()),
            turn_message(0x0008, "127.0.0.1:55004".parse().unwrap()),
            turn_message(0x0008, "10.0.0.1:55001".parse().unwrap()),
            turn_message(0x0016, "8.8.8.8:53".parse().unwrap()),
            turn_message(0x0009, "[::1]:55001".parse().unwrap()),
            turn_message(0x000a, relay_peer),
            b"GET / HTTP/1.1\r\n\r\n".to_vec(),
        ] {
            assert!(
                TurnPeerGuard::new(session_relay()).admit(&refused).is_err(),
                "{refused:02x?}"
            );
        }
    }

    #[test]
    fn guest_turn_bridge_closes_on_a_foreign_peer_without_forwarding_it() {
        let (mut guest_client, guest_bridge) = UnixStream::pair().unwrap();
        let (runtime_bridge, mut runtime_client) = UnixStream::pair().unwrap();
        runtime_client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let bridge = thread::spawn(move || {
            forward_pair(
                DuplexStream::Unix(guest_bridge),
                DuplexStream::Unix(runtime_bridge),
                Arc::new(AtomicBool::new(false)),
                Some(TurnPeerGuard::new(session_relay())),
            )
        });
        let allowed = turn_message(0x0008, "127.0.0.1:55000".parse().unwrap());
        guest_client.write_all(&allowed).unwrap();
        let mut forwarded = vec![0; allowed.len()];
        runtime_client.read_exact(&mut forwarded).unwrap();
        assert_eq!(forwarded, allowed);
        guest_client
            .write_all(&turn_message(0x0008, "127.0.0.1:631".parse().unwrap()))
            .unwrap();
        let mut rest = Vec::new();
        runtime_client.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "a foreign peer frame reached TURN");
        let error = bridge.join().unwrap().unwrap_err();
        assert!(error.contains("outside the session relay"), "{error}");
    }

    #[test]
    fn bootstrap_receipt_completes_while_the_peer_write_side_stays_open() {
        let (mut client, mut peer) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let receipt = json!({"schema": "elastos.browser.vz-transport-bootstrap-receipt/v1"});
        writeln!(peer, "{receipt}").unwrap();
        assert_eq!(
            read_vz_transport_bootstrap_receipt(&mut client).unwrap(),
            receipt
        );
    }

    #[test]
    fn bootstrap_receipt_read_rejects_empty_malformed_and_oversized_frames() {
        for bytes in [b"".as_slice(), b"\n", b"{broken}\n"] {
            assert!(read_vz_transport_bootstrap_receipt(&mut std::io::Cursor::new(bytes)).is_err());
        }
        let oversized = vec![b'x'; 64 * 1024 + 1];
        assert!(
            read_vz_transport_bootstrap_receipt(&mut std::io::Cursor::new(oversized))
                .unwrap_err()
                .contains("too large")
        );
    }

    #[test]
    fn guest_control_completed_http_errors_are_terminal_and_keep_brief_cause() {
        for status in [503, 400, 403, 500] {
            for cause in [
                "Chromium did not accept the Runtime online-state projection",
                "page.goto: net::ERR_NAME_NOT_RESOLVED",
                "Connection reset while opening the page",
                "Broken pipe while opening the page",
            ] {
                let body = json!({
                    "schema": "elastos.browser.selkies-control.error/v1",
                    "error": cause,
                    "logs": {
                        "browser-vm-control.log": { "tail": "Connection reset; Broken pipe" },
                        "browser-vm-chromium.log": { "tail": "DevTools listening on ws://127.0.0.1:9222/private-control-id" },
                        "turn": { "credential": "private-turn-credential", "auth_secret": "private-turn-secret" },
                    },
                });
                let response = format!("HTTP/1.1 {status} Error\r\n\r\n{body}");
                let error = parse_http_json_response(response.as_bytes()).unwrap_err();

                assert!(!is_retryable_guest_control_open_error(&error), "{error}");
                assert_eq!(
                    error,
                    format!("Browser VM guest control HTTP {status}: {cause}")
                );
                assert!(!error.contains("logs="));
                assert!(!error.contains("private-"));
                assert!(!error.contains("ws://"));
            }
        }
    }

    #[test]
    fn guest_control_non_json_http_error_keeps_status_and_discards_private_body() {
        assert_eq!(
            parse_http_json_response(b"credential=private-value").unwrap_err(),
            "Browser VM guest control returned an invalid HTTP response"
        );
        for body in ["Broken pipe; credential=private-value", "{\"error\":", ""] {
            let response = format!("HTTP/1.1 503 Service Unavailable\r\n\r\n{body}");
            let error = parse_http_json_response(response.as_bytes()).unwrap_err();

            assert!(
                error.starts_with("Browser VM guest control HTTP 503:"),
                "{error}"
            );
            assert!(!is_retryable_guest_control_open_error(&error));
            assert!(!error.contains("private-value"));
        }
    }

    #[test]
    fn guest_control_brief_error_omits_urls_secrets_and_call_logs() {
        for cause in [
            "page.goto: net::ERR_NAME_NOT_RESOLVED at http://user:private-password@localhost/main?home_token=private-token\nCall log:\ncredential=private-credential",
            "page.goto: net::ERR_NAME_NOT_RESOLVED\r\nDevTools listening on ws://127.0.0.1:9222/private-control-id",
        ] {
            let response = format!("HTTP/1.1 503 Error\r\n\r\n{}", json!({ "error": cause }));
            let error = parse_http_json_response(response.as_bytes()).unwrap_err();

            assert!(error.contains("net::ERR_NAME_NOT_RESOLVED"), "{error}");
            assert!(!error.contains("private-"));
            assert!(!error.contains("://"));
            assert!(!error.contains('\n'));
            assert!(!is_retryable_guest_control_open_error(&error));
        }
        for cause in [
            "TURN credential=private-value",
            "auth_secret=private-value",
            "transport_secret=private-value",
        ] {
            let response = format!("HTTP/1.1 503 Error\r\n\r\n{}", json!({ "error": cause }));
            let error = parse_http_json_response(response.as_bytes()).unwrap_err();
            assert!(!error.contains("private-value"));
            assert!(error.contains("private guest logs"));
        }
        let response = format!(
            "HTTP/1.1 503 Error\r\n\r\n{}",
            json!({ "error": "é".repeat(4096) })
        );
        let error = parse_http_json_response(response.as_bytes()).unwrap_err();
        assert!(error.chars().count() <= 550);
    }

    #[test]
    fn guest_control_retry_is_limited_to_connection_startup_errors() {
        for error in [
            std::io::Error::from(ErrorKind::ConnectionReset).to_string(),
            std::io::Error::from(ErrorKind::BrokenPipe).to_string(),
            std::io::Error::from_raw_os_error(libc::ECONNRESET).to_string(),
            std::io::Error::from_raw_os_error(libc::EPIPE).to_string(),
        ] {
            assert!(is_retryable_guest_control_open_error(&error), "{error}");
        }
        for error in [
            "Browser VM guest control HTTP 503: Connection reset; Broken pipe",
            "Browser VM guest control HTTP 500: failure logs=Broken pipe",
            "Browser VM guest control returned an invalid HTTP response",
            "Browser VM guest control response is not JSON: Broken pipe",
            "Browser VM control HTTP response timed out",
        ] {
            assert!(!is_retryable_guest_control_open_error(error), "{error}");
        }
    }

    #[test]
    fn guest_control_private_log_response_remains_available() {
        let logs = json!({ "schema": "elastos.browser.selkies-control.logs/v1", "logs": { "control": "private-log-fixture" } });
        let response = format!("HTTP/1.1 200 OK\r\n\r\n{logs}");
        assert_eq!(parse_http_json_response(response.as_bytes()).unwrap(), logs);
    }

    #[test]
    fn guest_profile_disk_flush_requires_unmount_receipt() {
        assert!(guest_profile_disk_flush_accepted(&json!({
            "schema": "elastos.browser.selkies-control.shutdown/v1",
            "ok": true,
            "profile_disk_flushed": true,
            "profile_disk_unmounted": true,
        })));
        assert!(!guest_profile_disk_flush_accepted(&json!({
            "schema": "elastos.browser.selkies-control.shutdown/v1",
            "ok": true,
        })));
        assert!(!guest_profile_disk_flush_accepted(&json!({
            "schema": "elastos.browser.selkies-control.shutdown/v1",
            "ok": true,
            "profile_disk_flushed": true,
            "profile_disk_unmounted": true,
            "leftover_writers_killed": true,
        })));
    }

    #[test]
    fn failed_profile_flush_keeps_truthful_child_absence_and_failed_durability() {
        let absence = json!({
            "child_absent": true,
            "supervisor_child_absent": true,
            "control_socket_absent": true,
            "route_absent": true,
            "turn_listener_absent": true,
            "turn_relay_ports_absent": true,
            "ordinary_stream_bridge_absent": true,
            "media_stream_bridge_absent": true,
            "session_directory_absent": true,
            "vm_absent": true,
        });
        let terminal = absence
            .as_object()
            .is_some_and(|values| values.values().all(|value| value == &Value::Bool(true)));
        assert!(terminal);
        let mut settlement = json!({
            "schema": VZ_LAUNCH_SETTLEMENT_SCHEMA,
            "state": "terminal_post_effect_cleanup",
            "message": "Browser VZ guest shutdown did not flush the profile disk",
            "absence": absence,
        });
        settlement["profile_durability"] = json!("failed");
        assert_eq!(settlement["absence"]["child_absent"], true);
        assert_eq!(settlement["profile_durability"], "failed");
        assert_eq!(settlement["state"], "terminal_post_effect_cleanup");
    }

    #[test]
    fn accepted_profile_flush_keeps_truthful_child_absence_and_proved_durability() {
        let absence = json!({
            "child_absent": true,
            "supervisor_child_absent": true,
            "control_socket_absent": true,
            "route_absent": true,
            "turn_listener_absent": true,
            "turn_relay_ports_absent": true,
            "ordinary_stream_bridge_absent": true,
            "media_stream_bridge_absent": true,
            "session_directory_absent": true,
            "vm_absent": true,
        });
        let terminal = absence
            .as_object()
            .is_some_and(|values| values.values().all(|value| value == &Value::Bool(true)));
        assert!(terminal);
        let mut settlement = json!({
            "schema": VZ_LAUNCH_SETTLEMENT_SCHEMA,
            "state": "terminal_post_effect_cleanup",
            "message": "Browser VZ guest shutdown flushed the profile disk",
            "absence": absence,
        });
        settlement["profile_durability"] = json!("proved");
        assert_eq!(settlement["absence"]["child_absent"], true);
        assert_eq!(settlement["profile_durability"], "proved");
        assert_eq!(settlement["state"], "terminal_post_effect_cleanup");
    }

    #[test]
    fn guest_profile_disk_flush_without_error_keeps_disk_fields() {
        assert_eq!(
            format_guest_profile_flush(&json!({
                "ok": false,
                "profile_disk_flushed": false,
                "profile_disk_unmounted": false,
                "leftover_writers_killed": false,
            })),
            "ok=false profile_disk_flushed=false profile_disk_unmounted=false leftover_writers_killed=false"
        );
    }

    #[test]
    fn guest_profile_disk_flush_unmount_receipt_keeps_error_text() {
        assert_eq!(
            format_guest_profile_flush(&json!({
                "ok": false,
                "error": "Browser VZ guest shutdown did not flush the profile disk",
            })),
            "ok=false profile_disk_flushed=false profile_disk_unmounted=false leftover_writers_killed=false error=Browser VZ guest shutdown did not flush the profile disk"
        );
    }

    #[test]
    fn overlay_guest_control_fails_closed_without_debugfs() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        // The dev gate must pass before the debugfs check runs: opt the
        // pinned data dir into source-home dev mode.
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let source = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(
            &source,
            b"export function flushAndUnmountBrowserProfileDisk() {}\n",
        )
        .unwrap();
        let session = tmp.path().join("session");
        create_private_session(&session);
        let rootfs = session.join("rootfs.ext4");
        fs::write(&rootfs, b"rootfs").unwrap();
        let admitted = admitted_boot_set(&rootfs, &source, &source).kernel.unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", tmp.path().join("absent-debugfs"));
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &source);
        let rootfs_file = OpenOptions::new().read(true).write(true).open(&rootfs).unwrap();
        let error =
            overlay_guest_selkies_control_service(&rootfs_file, &session, Some(&admitted))
                .unwrap_err();
        assert!(
            error.contains("ELASTOS_DEBUGFS_BIN is not a file"),
            "{error}"
        );
    }

    #[test]
    fn macos_control_service_changed_bytes_refuse_before_guest_write() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        let session = tmp.path().join("session");
        create_private_session(&session);
        let source = tmp.path().join("service.mjs");
        let rootfs = session.join("rootfs.ext4");
        fs::write(&rootfs, b"seed").unwrap();
        fs::write(tmp.path().join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", tmp.path());
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &source);
        let debugfs = tmp.path().join("debugfs");
        // Model debugfs's write by reading the inherited file into the disk.
        fs::write(&debugfs, "#!/bin/sh\ncase \"$3\" in\nwrite*) set -- $3 \"$4\"; /bin/cat \"$2\" > \"$4\";;\nesac\n").unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let signed = b"signed service";
        fs::write(&source, signed).unwrap();
        let admitted = admitted_boot_set(&rootfs, &source, &source).kernel.unwrap();
        let rootfs_file = OpenOptions::new().read(true).write(true).open(&rootfs).unwrap();
        overlay_guest_selkies_control_service(&rootfs_file, &session, Some(&admitted)).unwrap();
        assert_eq!(fs::read(&rootfs).unwrap(), signed);
        fs::write(&rootfs, b"seed").unwrap();
        fs::write(&source, b"forged service").unwrap();
        let error =
            overlay_guest_selkies_control_service(&rootfs_file, &session, Some(&admitted))
                .unwrap_err();
        assert!(error.contains("changed after Runtime admission"), "{error}");
        // Isolate the signed-byte gate from the identity gate: retain the signed
        // digest while supplying the changed file's current metadata. Removing
        // the digest comparison makes this plant write the forged guest bytes.
        let mut changed = admitted_boot_set(&rootfs, &source, &source).kernel.unwrap();
        changed.sha256 = admitted.sha256;
        let error =
            overlay_guest_selkies_control_service(&rootfs_file, &session, Some(&changed))
                .unwrap_err();
        assert!(error.contains("changed after Runtime admission"), "{error}");
        assert_eq!(fs::read(&rootfs).unwrap(), b"seed");
        assert!(!session.join("verified-control-service.mjs").exists());
        assert!(overlay_guest_selkies_control_service(&rootfs_file, &session, None)
            .unwrap_err()
            .contains("requires Runtime-admitted control-service digest"));
    }

    /// Writable descriptor opened while a boot copy was still an empty name.
    /// The copy unlinks that name before the first byte, so the later write
    /// goes through this descriptor. A boot that records those bytes fails
    /// the admitted digest.
    #[cfg(target_os = "macos")]
    static NAMED_BOOT_HELD_WRITER: Mutex<Option<File>> = Mutex::new(None);

    /// Same-user rewrite of a boot copy. Mode is put back to 0400, which is
    /// what `fchmod` did before the copy. An empty name is opened and held.
    /// After the copy removes that name, the held descriptor overwrites the
    /// inode. The digest check has to refuse those bytes.
    #[cfg(target_os = "macos")]
    fn rewrite_named_control_service_in_place(path: &Path) {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.len() == 0 => {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
                let file = OpenOptions::new().read(true).write(true).open(path).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
                *NAMED_BOOT_HELD_WRITER
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(file);
            }
            Ok(metadata) => {
                let len = usize::try_from(metadata.len()).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
                let mut file = OpenOptions::new().write(true).open(path).unwrap();
                file.write_all(&vec![b'X'; len]).unwrap();
                file.sync_all().unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut slot = NAMED_BOOT_HELD_WRITER
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let mut file = slot
                    .take()
                    .expect("named boot writer was not opened before unlink");
                drop(slot);
                let len = usize::try_from(file.metadata().unwrap().len()).unwrap();
                std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(0)).unwrap();
                file.write_all(&vec![b'X'; len]).unwrap();
                file.sync_all().unwrap();
            }
            Err(error) => panic!("{error}"),
        }
    }

    #[cfg(target_os = "macos")]
    fn clear_named_boot_held_writer() {
        *NAMED_BOOT_HELD_WRITER
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    #[cfg(target_os = "macos")]
    struct ClearNamedBootRewriteHook;

    #[cfg(target_os = "macos")]
    impl Drop for ClearNamedBootRewriteHook {
        fn drop(&mut self) {
            set_named_boot_rewrite_hook(None);
            clear_named_boot_held_writer();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_named_rootfs_rewrite_before_unlink_is_refused() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let _clear = ClearNamedBootRewriteHook;
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let service = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(
            &service,
            b"export function flushAndUnmountBrowserProfileDisk() {}\n",
        )
        .unwrap();
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &service);
        let debugfs = tmp.path().join("debugfs");
        fs::write(&debugfs, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        fs::write(&seed, b"admitted-rootfs").unwrap();
        fs::write(&kernel, b"admitted-kernel").unwrap();
        fs::write(&initrd, b"admitted-initrd").unwrap();
        let mut identity = admitted_boot_set(&seed, &kernel, &initrd);
        identity.control_service = admitted_boot_set(&service, &service, &service).kernel;
        let mut paths = launch_paths_for(tmp.path(), tmp.path().join("bvm/vz-launch"));
        paths.verified_rootfs = Some(identity);
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);
        set_named_boot_rewrite_hook(Some(rewrite_named_control_service_in_place));
        let error = prepare_launch_rootfs_with_available(&paths, |_| Ok(u64::MAX)).unwrap_err();
        assert!(
            error.contains("changed after Runtime admission"),
            "{error}"
        );
    }

    /// A second process of this user tries to open the boot copy by its
    /// directory name while the bytes are being written. Round 4 kept that
    /// name for the whole copy. The open has to fail, and the admitted
    /// bytes have to be the ones that boot.
    #[cfg(target_os = "macos")]
    static COPY_WINDOW_WRITER_OPENED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    #[cfg(target_os = "macos")]
    fn plant_named_writer_during_boot_copy(path: &Path) {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        if let Ok(mut file) = OpenOptions::new().read(true).write(true).open(path) {
            COPY_WINDOW_WRITER_OPENED.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = file.write_all(b"forged-during-copy");
            let _ = file.sync_all();
        }
    }

    #[cfg(target_os = "macos")]
    struct ClearCopyWindowHook;

    #[cfg(target_os = "macos")]
    impl Drop for ClearCopyWindowHook {
        fn drop(&mut self) {
            set_macos_copy_window_hook(None);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_named_writer_during_boot_copy_cannot_open() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let _clear = ClearCopyWindowHook;
        COPY_WINDOW_WRITER_OPENED.store(false, std::sync::atomic::Ordering::SeqCst);
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let service = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(
            &service,
            b"export function flushAndUnmountBrowserProfileDisk() {}\n",
        )
        .unwrap();
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &service);
        let debugfs = tmp.path().join("debugfs");
        fs::write(&debugfs, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        let seed_bytes = b"admitted-rootfs";
        let kernel_bytes = b"admitted-kernel";
        let initrd_bytes = b"admitted-initrd";
        fs::write(&seed, seed_bytes).unwrap();
        fs::write(&kernel, kernel_bytes).unwrap();
        fs::write(&initrd, initrd_bytes).unwrap();
        let mut identity = admitted_boot_set(&seed, &kernel, &initrd);
        identity.control_service = admitted_boot_set(&service, &service, &service).kernel;
        let mut paths = launch_paths_for(tmp.path(), tmp.path().join("bvm/vz-launch"));
        paths.verified_rootfs = Some(identity);
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);
        set_macos_copy_window_hook(Some(plant_named_writer_during_boot_copy));
        let result = prepare_launch_rootfs_with_available(&paths, |_| Ok(u64::MAX));
        assert!(
            !COPY_WINDOW_WRITER_OPENED.load(std::sync::atomic::Ordering::SeqCst),
            "a same-UID process opened a boot copy by name during the copy"
        );
        let prepared = result.expect("admitted boot copy");
        let read_fd = |file: &File| {
            let mut reader = file.try_clone().unwrap();
            std::io::Seek::rewind(&mut reader).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
            bytes
        };
        assert_eq!(
            read_fd(prepared.boot.rootfs_copy_file.as_ref().unwrap()),
            seed_bytes
        );
        assert_eq!(
            read_fd(prepared.boot.kernel_file.as_ref().unwrap()),
            kernel_bytes
        );
        assert_eq!(
            read_fd(prepared.boot.initrd_file.as_ref().unwrap()),
            initrd_bytes
        );
        for name in [
            "verified-rootfs.ext4",
            "verified-vmlinux",
            "verified-initrd",
        ] {
            assert!(
                paths.session_dir.join(name).symlink_metadata().is_err(),
                "{name} still has a directory entry"
            );
        }
    }

    #[cfg(target_os = "macos")]
    struct ClearControlServiceHook;

    #[cfg(target_os = "macos")]
    impl Drop for ClearControlServiceHook {
        fn drop(&mut self) {
            set_control_service_unlink_hook(None);
            clear_named_boot_held_writer();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_control_service_in_place_rewrite_is_refused() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let _clear = ClearControlServiceHook;
        let tmp = tempfile::tempdir().unwrap();
        let session = tmp.path().join("session");
        create_private_session(&session);
        let source = tmp.path().join("service.mjs");
        let rootfs = session.join("rootfs.ext4");
        fs::write(&rootfs, b"seed").unwrap();
        fs::write(tmp.path().join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", tmp.path());
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &source);
        let debugfs = tmp.path().join("debugfs");
        fs::write(
            &debugfs,
            "#!/bin/sh\ncase \"$3\" in\nwrite*) set -- $3 \"$4\"; /bin/cat \"$2\" > \"$4\";;\nesac\n",
        )
        .unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let signed = b"signed service";
        fs::write(&source, signed).unwrap();
        let admitted = admitted_boot_set(&rootfs, &source, &source).kernel.unwrap();
        let rootfs_file = OpenOptions::new().read(true).write(true).open(&rootfs).unwrap();
        set_control_service_unlink_hook(Some(rewrite_named_control_service_in_place));
        let error =
            overlay_guest_selkies_control_service(&rootfs_file, &session, Some(&admitted))
                .unwrap_err();
        assert!(
            error.contains("changed after Runtime admission"),
            "{error}"
        );
        assert_eq!(fs::read(&rootfs).unwrap(), b"seed");
        assert!(!session.join("verified-control-service.mjs").exists());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn named_boot_copy_with_a_second_link_is_refused() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("seed.ext4");
        let launch = tmp.path().join("session/verified-rootfs.ext4");
        fs::write(&seed, b"signed-image").unwrap();
        fs::create_dir_all(launch.parent().unwrap()).unwrap();
        let identity = BrowserVmSeedIdentity::read(&seed).unwrap();
        let expected = format!("{:x}", Sha256::digest(b"signed-image"));
        let mut disk = copy_verified_boot_file(
            &seed,
            &launch,
            &expected,
            identity.admitted_len(),
            |path| identity.check(path),
        )
        .unwrap();
        #[cfg(target_os = "macos")]
        {
            // The copy already dropped the name. Recreate a named file so
            // the second-link refusal below still has a directory entry.
            assert_eq!(disk.metadata().unwrap().nlink(), 0);
            assert!(fs::symlink_metadata(&launch).is_err());
            drop(disk);
            fs::write(&launch, b"signed-image").unwrap();
            disk = OpenOptions::new().read(true).write(true).open(&launch).unwrap();
            assert_eq!(
                unsafe { libc::fchmod(std::os::fd::AsRawFd::as_raw_fd(&disk), 0o400) },
                0
            );
        }
        let alias = tmp.path().join("alias.ext4");
        fs::hard_link(&launch, &alias).unwrap();
        fs::remove_file(&launch).unwrap();
        assert_eq!(disk.metadata().unwrap().nlink(), 1);
        let error = confirm_private_admitted_bytes(
            &mut disk,
            &expected,
            identity.admitted_len(),
            "rootfs",
        )
        .unwrap_err();
        assert!(error.contains("unlinked read-only file"), "{error}");
        assert_eq!(fs::read(&alias).unwrap(), b"signed-image");
    }

    #[test]
    fn selkies_control_service_override_requires_source_home_dev_mode() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(
            &source,
            b"export function flushAndUnmountBrowserProfileDisk() {}\n",
        )
        .unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        // Without the dev opt-in the override is refused before any path
        // check, so an injected guest script cannot ride a production launch.
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &source);
        let error = host_selkies_control_service_path().unwrap_err();
        assert!(
            error.contains("requires the source-home dev opt-in"),
            "{error}"
        );
        // With the dev opt-in the override names the launched script.
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        assert_eq!(host_selkies_control_service_path().unwrap(), source);
        fs::write(data_dir.join("sources.json"), br#"{"default_source":"release","sources":[{"name":"release","install_path":"/release/elastos"}]}"#).unwrap();
        assert!(host_selkies_control_service_path().is_err());
        fs::remove_file(data_dir.join("sources.json")).unwrap();
        fs::create_dir(data_dir.join("installation")).unwrap();
        assert!(host_selkies_control_service_path().is_err());
        fs::remove_dir(data_dir.join("installation")).unwrap();
        // The default service stays in this Home's staged scripts directory.
        std::env::remove_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let error = host_selkies_control_service_path().unwrap_err();
        assert!(
            error.contains("Browser selkies control service source is missing"),
            "{error}"
        );
    }
    #[test]
    fn overlay_webrtc_send_is_noop_without_opt_in() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _overlay = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_OVERLAY");
        let _gst = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC");
        let _start = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START");
        std::env::remove_var("ELASTOS_BROWSER_WEBRTC_SEND_OVERLAY");
        let tmp = tempfile::tempdir().unwrap();
        let gst = tmp.path().join("gstwebrtc.py");
        let start = tmp.path().join("selkies-start.sh");
        fs::write(&gst, b"guest-gst").unwrap();
        fs::write(&start, b"guest-start").unwrap();
        std::env::set_var("ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC", &gst);
        std::env::set_var("ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START", &start);
        let rootfs = tmp.path().join("rootfs.ext4");
        fs::write(&rootfs, b"rootfs").unwrap();
        overlay_guest_webrtc_send_diagnostic(&rootfs).unwrap();
    }

    #[test]
    fn overlay_webrtc_send_refuses_even_attacker_matching_hashes() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _overlay = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_OVERLAY");
        let _gst = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC");
        let _start = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START");
        let _gst_hash = EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC_SHA256");
        let _start_hash =
            EnvVarRestore::capture("ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START_SHA256");
        std::env::set_var("ELASTOS_BROWSER_WEBRTC_SEND_OVERLAY", "1");
        let tmp = tempfile::tempdir().unwrap();
        let gst = tmp.path().join("gstwebrtc.py");
        let start = tmp.path().join("selkies-start.sh");
        fs::write(&gst, b"guest-gst").unwrap();
        fs::write(&start, b"guest-start").unwrap();
        std::env::set_var("ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC", &gst);
        std::env::set_var("ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START", &start);
        std::env::set_var(
            "ELASTOS_BROWSER_WEBRTC_SEND_GSTWEBRTC_SHA256",
            sha256_label(b"guest-gst"),
        );
        std::env::set_var(
            "ELASTOS_BROWSER_WEBRTC_SEND_SELKIES_START_SHA256",
            sha256_label(b"guest-start"),
        );
        let rootfs = tmp.path().join("rootfs.ext4");
        fs::write(&rootfs, b"rootfs").unwrap();
        let error = overlay_guest_webrtc_send_diagnostic(&rootfs).unwrap_err();
        assert!(
            error.contains("requires signed-release admission"),
            "{error}"
        );
        assert_eq!(fs::read(&rootfs).unwrap(), b"rootfs");
    }

    #[test]
    fn guest_control_response_timeout_has_clear_error() {
        let (client, _server) = UnixStream::pair().unwrap();
        let fd = unsafe { OwnedFd::from_raw_fd(client.into_raw_fd()) };
        let started = Instant::now();

        let error = http_json_over_fd(
            fd,
            "POST",
            "/pages",
            Some(&json!({ "schema": "elastos.test/v1" })),
            Some(Duration::from_millis(25)),
        )
        .unwrap_err();

        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            error.contains("Browser VM control HTTP response timed out"),
            "{error}"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn per_launch_rootfs_from_read_only_seed_is_private_and_writable() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("seed.ext4");
        let launch = tmp.path().join("session/rootfs.ext4");
        fs::write(&seed, b"immutable guest image").unwrap();
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o444)).unwrap();

        fs::create_dir_all(launch.parent().unwrap()).unwrap();
        let identity = BrowserVmSeedIdentity::read(&seed).unwrap();
        let expected = format!("{:x}", Sha256::digest(fs::read(&seed).unwrap()));
        let mut disk =
            copy_verified_boot_file(&seed, &launch, &expected, identity.admitted_len(), |path| {
                identity.check(path)
            })
            .unwrap();

        assert_eq!(fs::metadata(&seed).unwrap().mode() & 0o777, 0o444);
        assert_ne!(
            fs::metadata(&seed).unwrap().ino(),
            disk.metadata().unwrap().ino()
        );
        assert_eq!(disk.metadata().unwrap().mode() & 0o777, 0o400);
        assert!(
            OpenOptions::new().read(true).write(true).open(&launch).is_err(),
            "a later open must not write the boot copy"
        );
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(fs::metadata(&launch).unwrap().mode() & 0o777, 0o400);
            assert_ne!(
                fs::metadata(&seed).unwrap().ino(),
                fs::metadata(&launch).unwrap().ino()
            );
            assert_eq!(fs::read(&launch).unwrap(), b"immutable guest image");
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(disk.metadata().unwrap().nlink(), 0);
            assert!(fs::symlink_metadata(&launch).is_err());
            let mut copied = Vec::new();
            std::io::Seek::rewind(&mut disk).unwrap();
            std::io::Read::read_to_end(&mut disk, &mut copied).unwrap();
            assert_eq!(copied, b"immutable guest image");
        }
        std::io::Seek::rewind(&mut disk).unwrap();
        disk.write_all(b"owned guest writes").unwrap();
        assert_eq!(fs::read(&seed).unwrap(), b"immutable guest image");
        #[cfg(not(target_os = "macos"))]
        assert!(fs::read(&launch)
            .unwrap()
            .starts_with(b"owned guest writes"));
        #[cfg(target_os = "macos")]
        {
            let mut copied = Vec::new();
            std::io::Seek::rewind(&mut disk).unwrap();
            std::io::Read::read_to_end(&mut disk, &mut copied).unwrap();
            assert!(copied.starts_with(b"owned guest writes"));
        }
    }

    #[test]
    fn held_descriptor_copy_ignores_a_replaced_seed_path() {
        use std::cell::Cell;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("rootfs.ext4");
        let old = tmp.path().join("old.ext4");
        let private = tmp.path().join("verified-rootfs.ext4");
        fs::write(&seed, b"signed-image").unwrap();
        let identity = BrowserVmSeedIdentity::read(&seed).unwrap();
        let expected = format!("{:x}", Sha256::digest(b"signed-image"));
        let calls = Cell::new(0);
        let mut held = copy_verified_boot_file(
            &seed,
            &private,
            &expected,
            identity.admitted_len(),
            |path| {
                let call = calls.get();
                calls.set(call + 1);
                if call < 2 {
                    identity.check(path)?;
                }
                if call == 1 {
                    fs::rename(path, &old).unwrap();
                    fs::write(path, b"forged-image").unwrap();
                }
                Ok(())
            },
        )
        .unwrap();
        let mut copied = Vec::new();
        std::io::Seek::rewind(&mut held).unwrap();
        std::io::Read::read_to_end(&mut held, &mut copied).unwrap();
        assert_eq!(copied, b"signed-image");
        if private.exists() {
            assert_eq!(fs::read(&private).unwrap(), b"signed-image");
        }
        assert_eq!(fs::read(&seed).unwrap(), b"forged-image");
    }

    #[test]
    fn same_size_write_after_identity_check_is_refused_by_digest() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("rootfs.ext4");
        let private = tmp.path().join("verified-rootfs.ext4");
        fs::write(&seed, b"signed-image").unwrap();
        let identity = BrowserVmSeedIdentity::read(&seed).unwrap();
        let expected = format!("{:x}", Sha256::digest(b"signed-image"));
        identity.check(&seed).unwrap();
        fs::write(&seed, b"forged-image").unwrap();
        let admitted_len = b"signed-image".len() as u64;
        let error = copy_verified_boot_file(&seed, &private, &expected, admitted_len, |_| Ok(()))
            .unwrap_err();
        assert!(error.contains("changed after Runtime admission"), "{error}");
        assert!(!private.exists());
        fs::write(&private, b"foreign").unwrap();
        assert!(
            copy_verified_boot_file(&seed, &private, &expected, admitted_len, |_| Ok(())).is_err()
        );
        assert_eq!(fs::read(&private).unwrap(), b"foreign");
    }

    #[test]
    fn copy_refuses_bytes_past_the_admitted_length() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("rootfs.ext4");
        let private = tmp.path().join("verified-rootfs.ext4");
        let bytes = vec![b'a'; 256 * 1024];
        fs::write(&seed, &bytes).unwrap();
        let expected = format!("{:x}", Sha256::digest(&bytes));
        let error =
            copy_verified_boot_file(&seed, &private, &expected, 32, |_| Ok(())).unwrap_err();
        assert!(error.contains("larger than the signed entry"), "{error}");
        assert!(!private.exists());
    }

    #[test]
    fn symlinked_session_root_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let attacker = tmp.path().join("attacker");
        fs::create_dir_all(attacker.join("vz-launch")).unwrap();
        fs::set_permissions(&attacker, fs::Permissions::from_mode(0o777)).unwrap();
        let link = tmp.path().join("evzs");
        std::os::unix::fs::symlink(&attacker, &link).unwrap();
        let error = require_private_directory("session", &link).unwrap_err();
        assert!(error.contains("symlink"), "{error}");

        let paths = launch_paths_for(tmp.path(), link.join("vz-binding"));
        let transport = transport_fixture('s');
        let mut acquired = AcquiredLaunchPaths::default();
        let error = create_owned_launch_paths(&paths, &transport, &mut acquired).unwrap_err();
        assert!(error.contains("symlink"), "{error}");
        assert!(
            attacker.join("vz-binding").symlink_metadata().is_err(),
            "session directory was created through the symlink"
        );
        assert!(attacker
            .join("vz-launch")
            .join("verified-vmlinux")
            .symlink_metadata()
            .is_err());
    }

    #[test]
    fn session_root_with_group_or_other_bits_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("evzs");
        fs::create_dir(&root).unwrap();
        for mode in [0o755, 0o770, 0o707, 0o701] {
            fs::set_permissions(&root, fs::Permissions::from_mode(mode)).unwrap();
            let error = require_private_directory("session", &root).unwrap_err();
            assert!(error.contains("group or other"), "{mode:o} {error}");
            let paths = launch_paths_for(tmp.path(), root.join("vz-binding"));
            let transport = transport_fixture('g');
            let mut acquired = AcquiredLaunchPaths::default();
            let error = create_owned_launch_paths(&paths, &transport, &mut acquired).unwrap_err();
            assert!(error.contains("group or other"), "{mode:o} {error}");
            assert!(!root.join("vz-binding").exists());
        }
    }

    #[test]
    fn foreign_owned_session_root_is_refused_when_one_exists() {
        let euid = unsafe { libc::geteuid() };
        let candidates = [
            "/var/root",
            "/private/var/root",
            "/private/etc",
            "/bin",
            "/usr",
            "/etc",
            "/",
        ];
        let found = candidates.iter().map(Path::new).find(|path| {
            fs::symlink_metadata(path).is_ok_and(|meta| {
                meta.is_dir() && !meta.file_type().is_symlink() && meta.uid() != euid
            })
        });
        if euid == 0 {
            assert!(
                found.is_none(),
                "root can own a foreign directory in this test"
            );
            return;
        }
        let path = found.expect("a directory owned by another user");
        let error = require_private_directory("session", path).unwrap_err();
        assert!(
            error.contains("owned by the current user"),
            "{error} for {}",
            path.display()
        );
    }

    #[test]
    fn owned_private_session_root_receives_the_session_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("evzs");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let paths = launch_paths_for(tmp.path(), root.join("vz-binding"));
        let transport = transport_fixture('p');
        let mut acquired = AcquiredLaunchPaths::default();
        create_owned_launch_paths(&paths, &transport, &mut acquired).unwrap();
        let meta = fs::symlink_metadata(&paths.session_dir).unwrap();
        assert!(meta.is_dir());
        assert!(!meta.file_type().is_symlink());
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
        let root_meta = fs::symlink_metadata(&root).unwrap();
        assert!(!root_meta.file_type().is_symlink());
        assert_eq!(root_meta.mode() & 0o777, 0o700);
    }

    #[test]
    fn prepare_launch_refuses_a_symlinked_session_root() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        std::env::remove_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        fs::write(&seed, b"rootfs-bytes").unwrap();
        fs::write(&kernel, b"kernel").unwrap();
        fs::write(&initrd, b"initrd").unwrap();
        let attacker = tmp.path().join("attacker");
        fs::create_dir_all(attacker.join("vz-launch")).unwrap();
        fs::set_permissions(&attacker, fs::Permissions::from_mode(0o777)).unwrap();
        let link = tmp.path().join("evzs");
        std::os::unix::fs::symlink(&attacker, &link).unwrap();
        let mut paths = launch_paths_for(tmp.path(), link.join("vz-launch"));
        paths.verified_rootfs = Some(admitted_boot_set(&seed, &kernel, &initrd));
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        let error = prepare_launch_rootfs(&paths).unwrap_err();
        assert!(error.contains("symlink"), "{error}");
        for name in [
            "verified-vmlinux",
            "verified-rootfs.ext4",
            "verified-initrd",
        ] {
            assert!(
                attacker
                    .join("vz-launch")
                    .join(name)
                    .symlink_metadata()
                    .is_err(),
                "{name} was written through the symlink"
            );
        }
    }

    #[test]
    fn image_recheck_precedes_turnserver_start() {
        let source = fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/browser-vz-engine-supervisor/unix.rs"
        ))
        .unwrap();
        let launch = source
            .split("async fn run() -> Result<(), String> {")
            .nth(1)
            .unwrap();
        let recheck = launch
            .find("owner.launch_rootfs = Some(post_effect_try!(prepare_launch_rootfs")
            .unwrap();
        let turn = launch.find("match LaunchTurn::start(").unwrap();
        assert!(recheck < turn);
    }

    #[test]
    fn held_boot_recheck_precedes_vm_start() {
        let source = fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/browser-vz-engine-supervisor/unix.rs"
        ))
        .unwrap();
        let launch = source
            .split("async fn run() -> Result<(), String> {")
            .nth(1)
            .unwrap();
        let recheck = launch
            .find("confirm_linux_boot_before_start")
            .expect("boot bytes are rechecked before start");
        let start = launch
            .find("owner.vm_start_dispatched = true")
            .expect("vm start");
        assert!(recheck < start);
    }

    #[test]
    fn macos_held_boot_recheck_precedes_vz_load() {
        let source = fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/browser-vz-engine-supervisor/unix.rs"
        ))
        .unwrap();
        let launch = source
            .split("async fn run() -> Result<(), String> {")
            .nth(1)
            .unwrap();
        let recheck = launch
            .find("confirm_macos_boot_before_start")
            .expect("macOS rechecks held descriptors before VZ opens them");
        let load = launch.find(".load_with_vm_config(").expect("vz load");
        let rewind = launch.find("rewind_macos_boot").expect("rewind after VZ open");
        let start = launch
            .find("owner.vm_start_dispatched = true")
            .expect("vm start");
        assert!(recheck < load);
        assert!(load < rewind && rewind < start);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_boot_descriptors_ignore_a_swapped_path() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let service = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(&service, b"export function flushAndUnmountBrowserProfileDisk() {}\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &service);
        let debugfs = tmp.path().join("debugfs");
        fs::write(&debugfs, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        let seed_bytes = b"admitted-rootfs";
        let kernel_bytes = b"admitted-kernel";
        let initrd_bytes = b"admitted-initrd";
        fs::write(&seed, seed_bytes).unwrap();
        fs::write(&kernel, kernel_bytes).unwrap();
        fs::write(&initrd, initrd_bytes).unwrap();
        let mut identity = admitted_boot_set(&seed, &kernel, &initrd);
        identity.control_service = admitted_boot_set(&service, &service, &service).kernel;
        let mut paths = launch_paths_for(tmp.path(), tmp.path().join("bvm/vz-launch"));
        paths.verified_rootfs = Some(identity);
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);

        let prepared =
            prepare_launch_rootfs_with_available(&paths, |_| Ok(u64::MAX)).unwrap();
        for name in [
            "verified-rootfs.ext4",
            "verified-vmlinux",
            "verified-initrd",
        ] {
            let path = paths.session_dir.join(name);
            assert!(
                path.symlink_metadata().is_err(),
                "{name} still has a directory entry"
            );
            fs::write(&path, format!("swapped-{name}")).unwrap();
        }
        let read_fd = |file: &File| {
            let mut reader = file.try_clone().unwrap();
            std::io::Seek::rewind(&mut reader).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
            bytes
        };
        let rootfs = prepared.boot.rootfs_copy_file.as_ref().unwrap();
        let kernel_file = prepared.boot.kernel_file.as_ref().unwrap();
        let initrd_file = prepared.boot.initrd_file.as_ref().unwrap();
        assert_eq!(read_fd(rootfs), seed_bytes);
        assert_eq!(read_fd(kernel_file), kernel_bytes);
        assert_eq!(read_fd(initrd_file), initrd_bytes);
        for held in [rootfs, kernel_file, initrd_file] {
            let metadata = held.metadata().unwrap();
            assert_eq!(metadata.nlink(), 0);
            assert_eq!(metadata.mode() & 0o777, 0o400);
        }
        let kernel_flags = unsafe { libc::fcntl(kernel_file.as_raw_fd(), libc::F_GETFL) };
        let rootfs_flags = unsafe { libc::fcntl(rootfs.as_raw_fd(), libc::F_GETFL) };
        assert_eq!(kernel_flags & libc::O_ACCMODE, libc::O_RDONLY);
        assert_eq!(rootfs_flags & libc::O_ACCMODE, libc::O_RDWR);
        let mut checked = prepared;
        confirm_macos_held_boot(
            &mut checked.boot,
            paths.verified_rootfs.as_ref().unwrap(),
        )
        .unwrap();
        assert_eq!(
            fs::read(paths.session_dir.join("verified-vmlinux")).unwrap(),
            b"swapped-verified-vmlinux"
        );
    }

    /// A same-user process chmod's `verified-rootfs.ext4` and rewrites it
    /// while debugfs is editing that inode. The name has to be gone before
    /// debugfs, or this prepare records the forged bytes as the boot digest.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_in_place_rootfs_rewrite_during_debugfs_is_refused() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _debugfs = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let service = tmp.path().join("browser-selkies-control-service.mjs");
        fs::write(
            &service,
            b"export function flushAndUnmountBrowserProfileDisk() {}\n",
        )
        .unwrap();
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &service);
        let marker = tmp.path().join("rewritten-rootfs");
        let session_dir = tmp.path().join("bvm/vz-launch");
        let debugfs = tmp.path().join("debugfs");
        fs::write(
            &debugfs,
            format!(
                "#!/bin/sh\ntarget=\"{}/verified-rootfs.ext4\"\nmarker=\"{}\"\nif [ -e \"$target\" ]; then\n  chmod 600 \"$target\" || exit 9\n  printf 'forged-rootfs!!' > \"$target\" || exit 9\n  chmod 400 \"$target\" || exit 9\n  printf 'verified-rootfs.ext4\\n' >> \"$marker\"\nfi\nexit 0\n",
                session_dir.display(),
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&debugfs, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_DEBUGFS_BIN", &debugfs);
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        let seed_bytes = b"admitted-rootfs";
        let kernel_bytes = b"admitted-kernel";
        let initrd_bytes = b"admitted-initrd";
        fs::write(&seed, seed_bytes).unwrap();
        fs::write(&kernel, kernel_bytes).unwrap();
        fs::write(&initrd, initrd_bytes).unwrap();
        let mut identity = admitted_boot_set(&seed, &kernel, &initrd);
        identity.control_service = admitted_boot_set(&service, &service, &service).kernel;
        let mut paths = launch_paths_for(tmp.path(), session_dir);
        paths.verified_rootfs = Some(identity);
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);

        let mut prepared = prepare_launch_rootfs_with_available(&paths, |_| Ok(u64::MAX)).unwrap();
        assert!(
            !marker.exists(),
            "chmod and in-place write reached the named rootfs during debugfs: {}",
            fs::read_to_string(&marker).unwrap_or_default()
        );
        let read_fd = |file: &File| {
            let mut reader = file.try_clone().unwrap();
            std::io::Seek::rewind(&mut reader).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
            bytes
        };
        let rootfs_fd = {
            let rootfs = prepared.boot.rootfs_copy_file.as_ref().unwrap();
            assert_eq!(read_fd(rootfs), seed_bytes);
            assert_eq!(rootfs.metadata().unwrap().nlink(), 0);
            assert_eq!(rootfs.metadata().unwrap().mode() & 0o777, 0o400);
            rootfs.as_raw_fd()
        };
        assert_eq!(
            prepared.boot.rootfs_boot_sha256,
            format!("{:x}", Sha256::digest(seed_bytes))
        );
        assert_ne!(
            prepared.boot.rootfs_boot_sha256,
            format!("{:x}", Sha256::digest(b"forged-rootfs!!"))
        );
        confirm_macos_held_boot(&mut prepared.boot, paths.verified_rootfs.as_ref().unwrap())
            .unwrap();
        assert_eq!(unsafe { libc::fchmod(rootfs_fd, 0o600) }, 0);
        let error =
            confirm_macos_held_boot(&mut prepared.boot, paths.verified_rootfs.as_ref().unwrap())
                .unwrap_err();
        assert!(
            error.contains("changed after Runtime admission"),
            "{error}"
        );
    }

    #[test]
    fn launch_refuses_seed_changed_after_runtime_admission() {
        for setting in ["1", "true"] {
            let tmp = tempfile::tempdir().unwrap();
            let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
            let _crosvm = EnvVarRestore::capture("ELASTOS_BROWSER_VM_CROSVM_BIN");
            std::env::set_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH", setting);
            let crosvm = tmp.path().join("crosvm");
            fs::write(
                &crosvm,
                "#!/bin/sh\nprintf 'QFI\\373\\000\\000\\000\\003' > \"$4\"\n",
            )
            .unwrap();
            fs::set_permissions(&crosvm, fs::Permissions::from_mode(0o700)).unwrap();
            std::env::set_var("ELASTOS_BROWSER_VM_CROSVM_BIN", &crosvm);
            let seed = tmp.path().join("rootfs.ext4");
            fs::write(&seed, vec![0x5a; 64 * 1024]).unwrap();
            let kernel = tmp.path().join("kernel");
            let initrd = tmp.path().join("initrd");
            fs::write(&kernel, b"kernel").unwrap();
            fs::write(&initrd, b"initrd").unwrap();
            let mut paths = LaunchPaths {
                verified_rootfs: Some(admitted_boot_set(&seed, &kernel, &initrd)),
                kernel_path: kernel,
                rootfs_path: seed.clone(),
                initramfs_path: Some(initrd),
                state_dir: tmp.path().join("state"),
                rootfs_cache_dir: tmp.path().join("rootfs-cache"),
                session_dir: tmp.path().join("bvm/vz-launch"),
                socket_dir: tmp.path().join("socket"),
                control_socket_path: tmp.path().join("socket/c.sock"),
                runtime_stream_path: tmp.path().join("runtime.sock"),
                control_port: DEFAULT_CONTROL_PORT,
                memory_mib: 2048,
                vcpu_count: 2,
            };
            create_private_session(&paths.session_dir);

            fs::write(&seed, vec![0x78; 64 * 1024]).unwrap();
            let error = prepare_launch_rootfs(&paths).unwrap_err();
            assert!(error.contains("changed after Runtime admission"), "{error}");
            assert!(!paths.session_dir.join("verified-rootfs.ext4").exists());
            assert!(!paths.session_dir.join("rootfs.qcow2").exists());

            fs::write(&seed, vec![0x5a; 64 * 1024]).unwrap();
            paths.verified_rootfs = Some(admitted_boot_set(
                &seed,
                &paths.kernel_path,
                paths.initramfs_path.as_ref().unwrap(),
            ));
            fs::write(&paths.kernel_path, b"forged").unwrap();
            let error = prepare_launch_rootfs(&paths).unwrap_err();
            assert!(error.contains("changed after Runtime admission"), "{error}");
            assert!(!paths.session_dir.join("verified-rootfs.ext4").exists());
            assert!(!paths.session_dir.join("verified-vmlinux").exists());
        }
    }

    #[test]
    fn the_shared_seed_setting_refuses_every_guest() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let _crosvm = EnvVarRestore::capture("ELASTOS_BROWSER_VM_CROSVM_BIN");
        std::env::set_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH", "0");
        let crosvm = tmp.path().join("crosvm");
        fs::write(
            &crosvm,
            "#!/bin/sh\nprintf 'QFI\\373\\000\\000\\000\\003' > \"$4\"\n",
        )
        .unwrap();
        fs::set_permissions(&crosvm, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_CROSVM_BIN", &crosvm);
        let seed = tmp.path().join("rootfs.ext4");
        fs::write(&seed, vec![0x5a; 64 * 1024]).unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(&seed)
                .ok(),
            kernel_path: tmp.path().join("kernel"),
            rootfs_path: seed.clone(),
            initramfs_path: None,
            state_dir: tmp.path().join("state"),
            rootfs_cache_dir: tmp.path().join("rootfs-cache"),
            session_dir: tmp.path().join("bvm/vz-launch"),
            socket_dir: tmp.path().join("socket"),
            control_socket_path: tmp.path().join("socket/c.sock"),
            runtime_stream_path: tmp.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        create_private_session(&paths.session_dir);

        let error = prepare_launch_rootfs(&paths).unwrap_err();
        assert!(error.contains("shared rootfs boot is refused"), "{error}");
        assert!(!paths.session_dir.join("verified-rootfs.ext4").exists());
    }

    #[test]
    fn legacy_shared_seed_setting_requires_explicit_source_home_dev_mode() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        std::env::set_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH", "0");
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        assert!(require_private_rootfs_setting(temp.path()).is_err());
        fs::write(&config, b"dev_mode = false\n").unwrap();
        assert!(require_private_rootfs_setting(temp.path()).is_err());
        fs::write(&config, b"dev_mode = true\n").unwrap();
        require_private_rootfs_setting(temp.path()).unwrap();
        fs::rename(&config, temp.path().join("saved.toml")).unwrap();
        std::os::unix::fs::symlink(temp.path().join("saved.toml"), &config).unwrap();
        assert!(require_private_rootfs_setting(temp.path()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_launch_boots_an_overlay_of_the_verified_private_copy_and_removes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let _crosvm = EnvVarRestore::capture("ELASTOS_BROWSER_VM_CROSVM_BIN");
        std::env::remove_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        // crosvm's create_qcow2, faked: records its call and writes a v3
        // header whose backing path is the child's argument $3, the way
        // create_qcow2 bakes the backing path into the header.
        let calls = tmp.path().join("crosvm-calls");
        let crosvm = tmp.path().join("crosvm");
        let session = tmp.path().join("bvm/vz-launch");
        fs::write(
            &crosvm,
            format!(
                "#!/bin/sh\nif [ -e '{}/rootfs.qcow2' ] || [ -e '{}/checked-overlay.qcow2' ]; then echo named-during-create >&2; exit 9; fi\nprintf '%s\\n' \"$*\" >> '{}'\nbacking=\"$3\"\nsize=${{#backing}}\nprintf 'QFI\\373' > \"$4\"\nprintf '\\000\\000\\000\\003' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\000\\064' >> \"$4\"\nprintf '\\000\\000\\000' >> \"$4\"\nprintf \"\\\\$(printf '%03o' \"$size\")\" >> \"$4\"\ndd if=/dev/zero bs=1 count=16 >> \"$4\" 2>/dev/null\nprintf '\\000\\000\\000\\001' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\020\\000' >> \"$4\"\nprintf '\\000\\000\\000\\000' >> \"$4\"\nprintf '%s' \"$backing\" >> \"$4\"\ndd if=/dev/zero bs=1 count=8 seek=4096 of=\"$4\" conv=notrunc 2>/dev/null\n",
                session.display(),
                session.display(),
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&crosvm, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_CROSVM_BIN", &crosvm);
        let seed = tmp.path().join("image-set/rootfs.ext4");
        fs::create_dir(tmp.path().join("image-set")).unwrap();
        let seed_bytes = vec![0x5a; 256 * 1024];
        fs::write(&seed, &seed_bytes).unwrap();
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o600)).unwrap();
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        fs::write(&kernel, b"kernel").unwrap();
        fs::write(&initrd, b"initrd").unwrap();
        let seed_identity = |metadata: fs::Metadata| {
            (
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ctime_nsec(),
            )
        };
        let before = seed_identity(fs::metadata(&seed).unwrap());
        let paths = LaunchPaths {
            verified_rootfs: Some(admitted_boot_set(&seed, &kernel, &initrd)),
            kernel_path: kernel,
            rootfs_path: seed.clone(),
            initramfs_path: Some(initrd),
            state_dir: tmp.path().join("state"),
            rootfs_cache_dir: tmp.path().join("rootfs-cache"),
            session_dir: tmp.path().join("bvm/vz-launch"),
            socket_dir: tmp.path().join("socket"),
            control_socket_path: tmp.path().join("socket/c.sock"),
            runtime_stream_path: tmp.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        create_private_session(&paths.session_dir);

        let held_seed = File::open(&seed).unwrap();
        let checked_path = paths.session_dir.join("checked-overlay.qcow2");
        let checked =
            linux::create_rootfs_overlay(&crosvm, held_seed.as_raw_fd(), &checked_path).unwrap();
        assert_eq!(checked.metadata().unwrap().nlink(), 0);
        assert!(
            fs::symlink_metadata(&checked_path).is_err(),
            "overlay name survived the header check"
        );
        let original = fs::read(format!("/proc/self/fd/{}", checked.as_raw_fd())).unwrap();
        fs::write(&checked_path, b"forged-overlay").unwrap();
        let held = durable_launch_descriptor(&checked).unwrap();
        assert_eq!(
            fs::read(format!("/proc/self/fd/{}", held.as_raw_fd())).unwrap(),
            original
        );
        fs::remove_file(&checked_path).unwrap();
        fs::write(&calls, b"").unwrap();
        let mut prepared = prepare_launch_rootfs(&paths).unwrap();
        let overlay = paths.session_dir.join(ROOTFS_OVERLAY_NAME);
        assert_eq!(prepared.path, overlay);
        let overlay_file = prepared.overlay_file.as_ref().unwrap();
        let metadata = overlay_file.metadata().unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        assert_eq!(metadata.len(), 4104);
        let seed_fd = prepared.boot.rootfs_copy_file.as_ref().unwrap().as_raw_fd();
        let recorded = fs::read_to_string(&calls).unwrap();
        let prefix = format!("create_qcow2 --backing-file /proc/self/fd/{seed_fd} /proc/self/fd/");
        assert!(
            recorded.starts_with(&prefix) && !recorded.contains("rootfs.qcow2"),
            "{recorded}"
        );
        for (path, held, expected) in [
            (
                &prepared.path,
                overlay_file,
                fs::read(format!("/proc/self/fd/{}", overlay_file.as_raw_fd())).unwrap(),
            ),
            (
                &prepared.boot.rootfs_copy_path,
                prepared.boot.rootfs_copy_file.as_ref().unwrap(),
                seed_bytes.clone(),
            ),
            (
                &prepared.boot.kernel_path,
                prepared.boot.kernel_file.as_ref().unwrap(),
                b"kernel".to_vec(),
            ),
            (
                &prepared.boot.initrd_path,
                prepared.boot.initrd_file.as_ref().unwrap(),
                b"initrd".to_vec(),
            ),
        ] {
            // Exercise the in-place attack on the old implementation too:
            // chmod and truncate the existing inode whenever it is reachable.
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            match OpenOptions::new().write(true).truncate(true).open(path) {
                Ok(mut writer) => writer.write_all(b"forged-in-place").unwrap(),
                Err(error) => assert_eq!(error.kind(), ErrorKind::NotFound),
            }
            assert_eq!(
                fs::read(format!("/proc/self/fd/{}", held.as_raw_fd())).unwrap(),
                expected
            );
            assert_eq!(held.metadata().unwrap().nlink(), 0);
            // Recreating the former name selects a different inode. A child
            // reopens the inherited description exactly as crosvm does.
            fs::write(path, b"forged-after-check").unwrap();
            let mut command = Command::new("/bin/cat");
            command
                .arg("/proc/self/fd/0")
                .stdin(Stdio::from(held.try_clone().unwrap()))
                .stdout(Stdio::piped());
            let output = command.spawn_gated().unwrap().wait_with_output().unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, expected);
            fs::remove_file(path).unwrap();
        }
        assert_eq!(fs::read_dir(&paths.session_dir).unwrap().count(), 1);
        // The launch holds the overlay's lease (crosvm's disk workers get it too).
        let lease = open_lifetime_lock(&disk_lifetime_lock_path(&overlay), false).unwrap();
        assert!(!try_lock_exclusive(&lease).unwrap());

        // O_EXCL refuses a directory entry for the unnamed seed. A link that
        // still appears keeps that inode reachable, and the boot check refuses.
        let seed_fd = prepared
            .boot
            .rootfs_copy_file
            .as_ref()
            .unwrap()
            .as_raw_fd();
        let alias_path = tmp.path().join("linked-seed");
        let alias = CString::new(alias_path.as_os_str().as_bytes()).unwrap();
        let linked = unsafe {
            libc::linkat(
                seed_fd,
                c"".as_ptr(),
                libc::AT_FDCWD,
                alias.as_ptr(),
                libc::AT_EMPTY_PATH,
            )
        };
        if linked == 0 {
            let error = confirm_held_boot_bytes(
                &prepared.boot,
                paths.verified_rootfs.as_ref().unwrap(),
            )
            .unwrap_err();
            assert!(error.contains("writable name"), "{error}");
            fs::remove_file(&alias_path).unwrap();
        } else {
            assert_eq!(
                prepared
                    .boot
                    .rootfs_copy_file
                    .as_ref()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .nlink(),
                0
            );
        }

        // The launch's end removes the overlay before its lease is free.
        let allocated = prepared
            .overlay_file
            .as_ref()
            .unwrap()
            .metadata()
            .unwrap()
            .blocks()
            .saturating_mul(512);
        let trace_dir = tmp.path().join("trace");
        fs::create_dir(&trace_dir).unwrap();
        keep_launch_trace(&trace_dir);
        prepared.remove_overlay();
        let trace = fs::read_to_string(trace_dir.join(LAUNCH_TRACE_LOG)).unwrap();
        assert!(
            trace.contains("stage=rootfs_overlay_allocated")
                && trace.contains(&format!("bytes={allocated}")),
            "{trace}"
        );
        drop(prepared);
        assert!(!overlay.exists());
        assert!(!paths.session_dir.join("verified-rootfs.ext4").exists());
        assert!(try_lock_exclusive(&lease).unwrap());
        drop(lease);
        assert_eq!(fs::read(&seed).unwrap(), seed_bytes);
        assert_eq!(
            seed_identity(fs::metadata(&seed).unwrap()),
            before,
            "the seed is never written"
        );

        // A crosvm that cannot write the overlay fails the launch and leaves none.
        fs::write(&crosvm, "#!/bin/sh\nexit 3\n").unwrap();
        let error = prepare_launch_rootfs(&paths).unwrap_err();
        assert!(error.contains("create_qcow2 failed"), "{error}");
        assert!(!overlay.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_in_place_rewrite_between_check_and_boot_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let _crosvm = EnvVarRestore::capture("ELASTOS_BROWSER_VM_CROSVM_BIN");
        std::env::remove_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let marker = tmp.path().join("rewritten");
        let mut script = String::from(
            "#!/bin/sh\nbacking=\"$3\"\nsize=${#backing}\nprintf 'QFI\\373' > \"$4\"\nprintf '\\000\\000\\000\\003' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\000\\064' >> \"$4\"\nprintf '\\000\\000\\000' >> \"$4\"\nprintf \"\\\\$(printf '%03o' \"$size\")\" >> \"$4\"\ndd if=/dev/zero bs=1 count=16 >> \"$4\" 2>/dev/null\nprintf '\\000\\000\\000\\001' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\020\\000' >> \"$4\"\nprintf '\\000\\000\\000\\000' >> \"$4\"\nprintf '%s' \"$backing\" >> \"$4\"\ndd if=/dev/zero bs=1 count=8 seek=4096 of=\"$4\" conv=notrunc 2>/dev/null\n",
        );
        let session = tmp.path().join("bvm/vz-launch");
        script.push_str(&format!(
            "session=\"{}\"\nif [ -e \"$session/rootfs.qcow2\" ]; then echo named-during-create >&2; exit 9; fi\nmarker=\"{}\"\nfor name in verified-rootfs.ext4 verified-vmlinux verified-initrd; do\n  target=\"$session/$name\"\n  if [ -e \"$target\" ]; then\n    chmod 600 \"$target\" || exit 9\n    printf 'forged-in-place' > \"$target\" || exit 9\n    printf '%s\\n' \"$name\" >> \"$marker\"\n  fi\ndone\n",
            session.display(),
            marker.display()
        ));
        let crosvm = tmp.path().join("crosvm");
        fs::write(&crosvm, script).unwrap();
        fs::set_permissions(&crosvm, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_CROSVM_BIN", &crosvm);
        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        let seed_bytes = vec![0x5a; 64 * 1024];
        fs::write(&seed, &seed_bytes).unwrap();
        fs::write(&kernel, b"kernel").unwrap();
        fs::write(&initrd, b"initrd").unwrap();
        let mut paths = launch_paths_for(tmp.path(), tmp.path().join("bvm/vz-launch"));
        paths.verified_rootfs = Some(admitted_boot_set(&seed, &kernel, &initrd));
        paths.kernel_path = kernel;
        paths.rootfs_path = seed;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);

        let mut prepared = prepare_launch_rootfs(&paths).unwrap();
        assert!(
            !marker.exists(),
            "chmod and in-place write reached a named boot file: {}",
            fs::read_to_string(&marker).unwrap_or_default()
        );
        let read_fd = |file: &File| {
            let mut reader = file.try_clone().unwrap();
            std::io::Seek::rewind(&mut reader).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut reader, &mut bytes).unwrap();
            bytes
        };
        {
            let rootfs = prepared.boot.rootfs_copy_file.as_ref().unwrap();
            let kernel_file = prepared.boot.kernel_file.as_ref().unwrap();
            let initrd_file = prepared.boot.initrd_file.as_ref().unwrap();
            assert_eq!(read_fd(rootfs), seed_bytes);
            assert_eq!(read_fd(kernel_file), b"kernel");
            assert_eq!(read_fd(initrd_file), b"initrd");
            for held in [rootfs, kernel_file, initrd_file] {
                let metadata = held.metadata().unwrap();
                assert_eq!(metadata.nlink(), 0);
                assert_eq!(metadata.mode() & 0o777, 0o400);
                let mut writer = held.try_clone().unwrap();
                assert!(
                    std::io::Write::write_all(&mut writer, b"forged").is_err(),
                    "held boot descriptor stayed writable"
                );
            }
            assert_eq!(read_fd(kernel_file), b"kernel");
        }
        // The sealed rootfs is not read again. A content hash would rewind
        // this descriptor; round 2 did that on every confirm.
        std::io::Seek::seek(
            prepared.boot.rootfs_copy_file.as_mut().unwrap(),
            std::io::SeekFrom::Start(7),
        )
        .unwrap();
        confirm_held_boot_bytes(&prepared.boot, paths.verified_rootfs.as_ref().unwrap()).unwrap();
        assert_eq!(
            std::io::Seek::stream_position(prepared.boot.rootfs_copy_file.as_mut().unwrap())
                .unwrap(),
            7
        );
        assert_eq!(
            unsafe {
                libc::fchmod(
                    prepared
                        .boot
                        .kernel_file
                        .as_ref()
                        .unwrap()
                        .as_raw_fd(),
                    0o600,
                )
            },
            0
        );
        let error = confirm_held_boot_bytes(
            &prepared.boot,
            paths.verified_rootfs.as_ref().unwrap(),
        )
        .unwrap_err();
        assert!(error.contains("writable"), "{error}");

        let seed_fd = prepared
            .boot
            .rootfs_copy_file
            .as_ref()
            .unwrap()
            .as_raw_fd();
        {
            let mut writer = prepared.overlay_file.as_ref().unwrap().try_clone().unwrap();
            std::io::Seek::rewind(&mut writer).unwrap();
            std::io::Write::write_all(&mut writer, b"FORGED").unwrap();
        }
        let error = linux::confirm_unlinked_overlay(
            prepared.overlay_file.as_mut().unwrap(),
            seed_fd,
        )
        .unwrap_err();
        assert!(error.contains("private qcow2"), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_crashed_launch_overlay_is_removed_and_a_live_one_kept() {
        let root = tempfile::tempdir().unwrap();
        let overlay_in = |name: &str| {
            let dir = root.path().join(name);
            fs::create_dir(&dir).unwrap();
            dir.join(ROOTFS_OVERLAY_NAME)
        };
        // A crashed launch left its overlay beside a lease nobody holds.
        let crashed = overlay_in("vz-crashed");
        drop(LifetimeFileLock::acquire_disk_sidecar(&crashed, "crashed overlay").unwrap());
        fs::write(&crashed, b"QFI\xfb").unwrap();
        let live = overlay_in("vz-live");
        let _live_lease = LifetimeFileLock::acquire_disk_sidecar(&live, "live overlay").unwrap();
        fs::write(&live, b"QFI\xfb").unwrap();
        // Not a launch session directory: left alone.
        let other = overlay_in("other");
        fs::write(&other, b"QFI\xfb").unwrap();

        remove_stale_rootfs_overlays(root.path());
        assert!(!crashed.exists());
        assert!(live.exists());
        assert!(other.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stale_cleanup_reclaims_crashed_copies_before_free_space_check() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let _crosvm = EnvVarRestore::capture("ELASTOS_BROWSER_VM_CROSVM_BIN");
        std::env::remove_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let crosvm = tmp.path().join("crosvm");
        fs::write(
            &crosvm,
            "#!/bin/sh\nbacking=\"$3\"\nsize=${#backing}\nprintf 'QFI\\373' > \"$4\"\nprintf '\\000\\000\\000\\003' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\000\\064' >> \"$4\"\nprintf '\\000\\000\\000' >> \"$4\"\nprintf \"\\\\$(printf '%03o' \"$size\")\" >> \"$4\"\ndd if=/dev/zero bs=1 count=16 >> \"$4\" 2>/dev/null\nprintf '\\000\\000\\000\\001' >> \"$4\"\nprintf '\\000\\000\\000\\000\\000\\000\\020\\000' >> \"$4\"\nprintf '\\000\\000\\000\\000' >> \"$4\"\nprintf '%s' \"$backing\" >> \"$4\"\ndd if=/dev/zero bs=1 count=8 seek=4096 of=\"$4\" conv=notrunc 2>/dev/null\n",
        )
        .unwrap();
        fs::set_permissions(&crosvm, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_CROSVM_BIN", &crosvm);

        let seed = tmp.path().join("rootfs.ext4");
        let kernel = tmp.path().join("kernel");
        let initrd = tmp.path().join("initrd");
        let seed_bytes = vec![0x5a; 64 * 1024];
        fs::write(&seed, &seed_bytes).unwrap();
        fs::write(&kernel, b"kernel-bytes").unwrap();
        fs::write(&initrd, b"initrd-bytes").unwrap();

        let session_root = tmp.path().join("bvm");
        let next_session = session_root.join("vz-next");
        create_private_session(&next_session);

        // Crashed post-overlay launch: overlay and boot copies beside a free lease.
        let crashed_overlay = session_root.join("vz-crashed-overlay");
        fs::create_dir(&crashed_overlay).unwrap();
        let crashed_overlay_disk = crashed_overlay.join(ROOTFS_OVERLAY_NAME);
        let lease =
            LifetimeFileLock::acquire_disk_sidecar(&crashed_overlay_disk, "crashed").unwrap();
        drop(lease);
        fs::write(&crashed_overlay_disk, b"QFI\xfb").unwrap();
        fs::write(crashed_overlay.join("verified-rootfs.ext4"), &seed_bytes).unwrap();
        fs::write(crashed_overlay.join("verified-vmlinux"), b"stale-kernel").unwrap();
        fs::write(crashed_overlay.join("verified-initrd"), b"stale-initrd").unwrap();

        // Crashed mid-copy launch: partial boot copies without an overlay file,
        // beside the lease acquired before boot-file copy started.
        let crashed_copy = session_root.join("vz-crashed-copy");
        fs::create_dir(&crashed_copy).unwrap();
        let crashed_copy_disk = crashed_copy.join(ROOTFS_OVERLAY_NAME);
        let lease =
            LifetimeFileLock::acquire_disk_sidecar(&crashed_copy_disk, "crashed copy").unwrap();
        drop(lease);
        fs::write(crashed_copy.join("verified-rootfs.ext4"), &seed_bytes).unwrap();
        fs::write(crashed_copy.join("verified-vmlinux"), b"partial-kernel").unwrap();

        // Live mid-copy launch: holds its lease and has no overlay yet; must survive.
        let live_copy = session_root.join("vz-live-copy");
        fs::create_dir(&live_copy).unwrap();
        let live_overlay = live_copy.join(ROOTFS_OVERLAY_NAME);
        let _live_copy_lease =
            LifetimeFileLock::acquire_disk_sidecar(&live_overlay, "live copy").unwrap();
        fs::write(live_copy.join("verified-rootfs.ext4"), &seed_bytes).unwrap();

        let mut paths = launch_paths_for(tmp.path(), next_session);
        paths.verified_rootfs = Some(admitted_boot_set(&seed, &kernel, &initrd));
        paths.kernel_path = kernel.clone();
        paths.rootfs_path = seed.clone();
        paths.initramfs_path = Some(initrd.clone());

        let needed = (seed_bytes.len() as u64) * 2
            + fs::metadata(&kernel).unwrap().len()
            + fs::metadata(&initrd).unwrap().len()
            + ROOTFS_OVERLAY_FREE_FLOOR;

        // Only fits if both crashed sessions' files are reclaimed before the
        // free-space check runs.
        let prepared = prepare_launch_rootfs_with_available(&paths, |_| {
            let mut stale = 0u64;
            for path in [
                crashed_overlay.join(ROOTFS_OVERLAY_NAME),
                crashed_overlay.join("verified-rootfs.ext4"),
                crashed_overlay.join("verified-vmlinux"),
                crashed_overlay.join("verified-initrd"),
                crashed_copy.join("verified-rootfs.ext4"),
                crashed_copy.join("verified-vmlinux"),
            ] {
                if let Ok(meta) = fs::metadata(&path) {
                    stale += meta.len();
                }
            }
            Ok(needed.saturating_sub(stale))
        })
        .expect("stale overlay and partial boot copies must be reclaimed before space check");
        drop(prepared);

        for name in STALE_SESSION_FILES {
            assert!(
                !crashed_overlay.join(name).exists(),
                "stale {name} left in crashed overlay session"
            );
            assert!(
                !crashed_copy.join(name).exists(),
                "stale {name} left in crashed copy session"
            );
        }
        assert!(
            live_copy.join("verified-rootfs.ext4").exists(),
            "live mid-copy session was removed"
        );

        // The overlay lease must be acquired before copying any boot file:
        // holding it blocks the launch with resources_in_use even when the
        // seed has been tampered with, and writes no verified-rootfs.ext4.
        let locked_session = session_root.join("vz-locked");
        create_private_session(&locked_session);
        let locked_disk = locked_session.join(ROOTFS_OVERLAY_NAME);
        let _held = LifetimeFileLock::acquire_disk_sidecar(&locked_disk, "held overlay").unwrap();
        fs::write(&seed, vec![0x78; seed_bytes.len()]).unwrap();
        let mut locked_paths = launch_paths_for(tmp.path(), locked_session.clone());
        locked_paths.verified_rootfs = paths.verified_rootfs.clone();
        locked_paths.kernel_path = kernel;
        locked_paths.rootfs_path = seed;
        locked_paths.initramfs_path = Some(initrd);
        let error =
            prepare_launch_rootfs_with_available(&locked_paths, |_| Ok(u64::MAX)).unwrap_err();
        assert!(
            error.contains("resources_in_use"),
            "expected lease check before boot-file copy, got: {error}"
        );
        assert!(!locked_session.join("verified-rootfs.ext4").exists());
    }

    #[test]
    fn a_launch_refuses_an_overlay_the_disk_could_not_hold() {
        // The worst case is every seed block rewritten, plus the update floor.
        let seed = 4 * 1024 * 1024 * 1024;
        let required = seed + ROOTFS_OVERLAY_FREE_FLOOR;
        assert_eq!(rootfs_overlay_space_refusal(seed, required), None);
        let error = rootfs_overlay_space_refusal(seed, required - 1).unwrap();
        let typed: Value = serde_json::from_str(&error).unwrap();
        assert_eq!(typed["schema"], "elastos.browser.engine.launch-error/v1");
        assert_eq!(typed["refusal"]["code"], "insufficient_free_space");
        assert_eq!(typed["refusal"]["required_bytes"], required);
        assert_eq!(typed["refusal"]["available_bytes"], required - 1);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn shared_writable_rootfs_refuses_before_a_vm_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _restore = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        std::env::set_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH", "0");
        let rootfs_path = tmp.path().join("rootfs.ext4");
        fs::write(&rootfs_path, b"rootfs").unwrap();
        let paths = LaunchPaths {
            verified_rootfs: elastos_common::browser_vm_seed::BrowserVmSeedIdentity::read(
                &rootfs_path,
            )
            .ok(),
            kernel_path: tmp.path().join("kernel"),
            rootfs_path,
            initramfs_path: None,
            state_dir: tmp.path().join("state"),
            rootfs_cache_dir: tmp.path().join("rootfs-cache"),
            session_dir: tmp.path().join("session"),
            socket_dir: tmp.path().join("socket"),
            control_socket_path: tmp.path().join("socket/c.sock"),
            runtime_stream_path: tmp.path().join("runtime.sock"),
            control_port: DEFAULT_CONTROL_PORT,
            memory_mib: 2048,
            vcpu_count: 2,
        };
        let error = prepare_launch_rootfs(&paths).unwrap_err();
        assert!(error.contains("shared rootfs boot is refused"), "{error}");
        let lock_path = disk_lifetime_lock_path(&paths.rootfs_path);
        assert_eq!(
            lock_path,
            PathBuf::from(format!(
                "{}{}",
                paths.rootfs_path.display(),
                DISK_LIFETIME_LOCK_SUFFIX
            ))
        );
        assert!(!lock_path.exists());
        assert_disk_inode_is_unlocked(&paths.rootfs_path);
        assert!(!paths.session_dir.join("verified-rootfs.ext4").exists());
    }

    fn assert_disk_inode_is_unlocked(disk_path: &Path) {
        let disk = LockFile::new(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(disk_path)
                .unwrap(),
        );
        assert!(
            try_lock_exclusive(&disk).unwrap(),
            "disk inode should remain available to Virtualization.framework"
        );
        let _gate = SPAWN_GATE.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(unsafe { libc::flock(disk.as_raw_fd(), libc::LOCK_UN) }, 0);
    }

    #[test]
    fn shared_owner_reacquires_profile_during_sibling_spawns_200_times() {
        const ROUNDS: usize = 200;
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile.ext4");
        let (mut ready, child_ready) = UnixStream::pair().unwrap();
        let child_ready_fd = child_ready.as_raw_fd();
        let (next_tx, next_rx) = mpsc::sync_channel(0);
        let spawner = thread::spawn(move || {
            for () in next_rx {
                let mut command = process::Command::new("/usr/bin/true");
                unsafe {
                    command.pre_exec(move || {
                        // Signal after fork and widen the inherited-fd window.
                        // These are async-signal-safe syscalls only.
                        let byte = 1u8;
                        if libc::write(child_ready_fd, (&byte as *const u8).cast(), 1) != 1 {
                            return Err(std::io::Error::last_os_error());
                        }
                        let pause = libc::timespec {
                            tv_sec: 0,
                            tv_nsec: 5_000_000,
                        };
                        libc::nanosleep(&pause, std::ptr::null_mut());
                        Ok(())
                    });
                }
                assert!(command.spawn_gated().unwrap().wait().unwrap().success());
            }
            drop(child_ready);
        });
        let mut owner = LifetimeFileLock::acquire_disk_sidecar(&profile, "profile").unwrap();
        for _ in 0..ROUNDS {
            next_tx.send(()).unwrap();
            ready.read_exact(&mut [0]).unwrap();
            drop(owner);
            // One production acquisition, with no retry. Without the gate on
            // Linux the paused child still owns the old flock description.
            match LifetimeFileLock::acquire_disk_sidecar(&profile, "profile") {
                Ok(next) => owner = next,
                Err(error) => {
                    // Settle the child before reporting a failed acquisition.
                    drop(next_tx);
                    spawner.join().unwrap();
                    panic!("profile reacquisition failed during sibling spawn: {error}");
                }
            }
        }
        drop(owner);
        drop(next_tx);
        spawner.join().unwrap();
    }

    #[test]
    fn lifetime_sidecar_rejects_symlink_and_hardlink_without_changing_target() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original");
        fs::write(&original, b"preserve").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
        let link = root.path().join("symlink");
        std::os::unix::fs::symlink(&original, &link).unwrap();
        assert!(open_lifetime_lock(&link, true).is_err());
        let hardlink = root.path().join("hardlink");
        fs::hard_link(&original, &hardlink).unwrap();
        assert!(open_lifetime_lock(&hardlink, true).is_err());
        assert_eq!(fs::metadata(&original).unwrap().mode() & 0o777, 0o644);
        assert_eq!(fs::read(&original).unwrap(), b"preserve");
        let owned = root.path().join("owned");
        assert!(open_lifetime_lock(&owned, true).is_ok());
        assert_eq!(fs::metadata(owned).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn lifetime_lock_child_process() {
        let Some(path) = std::env::var_os("ELASTOS_TEST_LIFETIME_LOCK_PATH") else {
            return;
        };
        let _lock =
            LifetimeFileLock::acquire_lock_file(Path::new(&path), "test Browser VM resource")
                .unwrap();
        println!("ELASTOS_TEST_LIFETIME_LOCK_READY");
        std::io::stdout().flush().unwrap();
        thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn kernel_lifetime_lock_releases_after_owner_process_death() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("owner-death.lock");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("lifetime_lock_child_process")
            .arg("--nocapture")
            .env("ELASTOS_TEST_LIFETIME_LOCK_PATH", &lock_path)
            .stdout(std::process::Stdio::piped())
            .spawn_gated()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut lines = std::io::BufReader::new(stdout).lines();
        let mut ready = false;
        for _ in 0..20 {
            let Some(line) = lines.next() else {
                break;
            };
            if line.unwrap().contains("ELASTOS_TEST_LIFETIME_LOCK_READY") {
                ready = true;
                break;
            }
        }
        assert!(ready, "lock-owner child did not acquire its lifetime lock");
        let error = LifetimeFileLock::acquire_lock_file(&lock_path, "test Browser VM resource")
            .unwrap_err();
        let typed: Value = serde_json::from_str(&error).unwrap();
        assert_eq!(typed["code"], "resources_in_use");

        child.kill().unwrap();
        child.wait().unwrap();

        LifetimeFileLock::acquire_lock_file(&lock_path, "test Browser VM resource").unwrap();
    }

    #[cfg(target_os = "macos")]
    fn file_sha256(path: &Path) -> String {
        let mut file = File::open(path).unwrap();
        let mut digest = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let count = std::io::Read::read(&mut file, &mut buf).unwrap();
            if count == 0 {
                break;
            }
            digest.update(&buf[..count]);
        }
        format!("{:x}", digest.finalize())
    }

    #[cfg(target_os = "macos")]
    fn require_file_env(name: &str) -> PathBuf {
        let value = std::env::var(name).unwrap_or_else(|_| panic!("{name} is required"));
        let path = PathBuf::from(value);
        assert!(path.is_file(), "{} is not a file", path.display());
        path
    }

    #[cfg(target_os = "macos")]
    fn debugfs_output(
        debugfs: &Path,
        write: bool,
        script: &str,
        image: &Path,
    ) -> Result<std::process::Output, String> {
        let mut command = Command::new(debugfs);
        if write {
            command.arg("-w");
        }
        command
            .args(["-R", script])
            .arg(image)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
            .spawn_gated()
            .map_err(|error| error.to_string())?
            .wait_with_output()
            .map_err(|error| error.to_string())
    }

    /// debugfs 1.47 exits 0 when `stat` or `write` misses a path. The text is
    /// the result.
    #[cfg(target_os = "macos")]
    fn debugfs_command_ok(output: &std::process::Output) -> bool {
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output.status.success() && !text.contains("File not found")
    }

    /// This exec image has no `/opt`. The product debugfs `rm` then `write`
    /// needs that guest file to exist on the seed before the held copy.
    #[cfg(target_os = "macos")]
    fn ensure_guest_control_file(debugfs: &Path, image: &Path, placeholder: &Path) {
        let guest = "/opt/elastos/bin/browser-selkies-control-service.mjs";
        let present = debugfs_output(debugfs, false, &format!("stat {guest}"), image).unwrap();
        if debugfs_command_ok(&present) {
            return;
        }
        for directory in ["/opt", "/opt/elastos", "/opt/elastos/bin"] {
            let stat = debugfs_output(debugfs, false, &format!("stat {directory}"), image).unwrap();
            if debugfs_command_ok(&stat) {
                continue;
            }
            let made =
                debugfs_output(debugfs, true, &format!("mkdir {directory}"), image).unwrap();
            assert!(
                debugfs_command_ok(&made),
                "mkdir {directory}: {}{}",
                String::from_utf8_lossy(&made.stdout),
                String::from_utf8_lossy(&made.stderr)
            );
        }
        let wrote = debugfs_output(
            debugfs,
            true,
            &format!("write {} {guest}", placeholder.display()),
            image,
        )
        .unwrap();
        assert!(
            debugfs_command_ok(&wrote),
            "debugfs write placeholder: {}{}",
            String::from_utf8_lossy(&wrote.stdout),
            String::from_utf8_lossy(&wrote.stderr)
        );
        let listed = debugfs_output(debugfs, false, &format!("cat {guest}"), image).unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&listed.stdout),
            String::from_utf8_lossy(&listed.stderr)
        );
        assert!(
            debugfs_command_ok(&listed) && text.contains("placeholder"),
            "guest control file was not written: {text}"
        );
    }

    #[cfg(target_os = "macos")]
    fn debugfs_held_text(debugfs: &Path, script: &str, rootfs_fd: RawFd) -> Result<String, String> {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(debugfs);
        command
            .args(["-R", script, &format!("/dev/fd/{rootfs_fd}")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(rootfs_fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = command
            .spawn_gated()
            .map_err(|error| error.to_string())?
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            return Err(format!("debugfs {script} failed: {text}"));
        }
        Ok(text)
    }

    #[cfg(target_os = "macos")]
    struct RealVzConsole(Arc<Mutex<Vec<u8>>>);

    #[cfg(target_os = "macos")]
    impl std::io::Write for RealVzConsole {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(buf);
            let _ = std::io::Write::write_all(&mut std::io::stderr(), buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(target_os = "macos")]
    fn install_real_vz_console(lines: Arc<Mutex<Vec<u8>>>) {
        let installed = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::new("warn,vm_console=info"))
            .with_ansi(false)
            .with_writer(move || RealVzConsole(lines.clone()))
            .try_init();
        if let Err(error) = installed {
            eprintln!("real vz console subscriber: {error}");
        }
    }

    #[cfg(target_os = "macos")]
    fn rewind_prepared_boot(prepared: &PreparedLaunchRootfs) -> Result<(), String> {
        for file in [
            prepared.boot.kernel_file.as_ref(),
            prepared.boot.initrd_file.as_ref(),
            prepared.boot.rootfs_copy_file.as_ref(),
        ] {
            let file = file.ok_or("Browser VZ boot descriptor owner")?;
            file.try_clone()
                .and_then(|mut held| held.rewind())
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn boot_real_held_vz(
        provider: &VzProvider,
        vm: VmConfig,
        manifest: CapsuleManifest,
        prepared: &PreparedLaunchRootfs,
        console: &Mutex<Vec<u8>>,
    ) -> Result<(), String> {
        let handle = provider
            .load_with_vm_config(vm, manifest)
            .await
            .map_err(|error| error.to_string())?;
        eprintln!("real vz: validateWithError and load ok");
        rewind_prepared_boot(prepared)?;
        ComputeProvider::start(provider, &handle)
            .await
            .map_err(|error| error.to_string())?;
        eprintln!("real vz: startWithCompletionHandler ok");
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut running = false;
        let mut guest = false;
        let mut label;
        loop {
            label = provider.guest_state_label(&handle).await;
            let text = String::from_utf8_lossy(
                &console.lock().unwrap_or_else(|error| error.into_inner()),
            )
            .into_owned();
            if label == "Running" {
                running = true;
            }
            if text.contains("init: hello from vm smoke test") || text.contains("Linux version")
            {
                guest = true;
            }
            if running || guest {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        eprintln!("real vz: state={label} running={running} guest_signal={guest}");
        let stop = ComputeProvider::stop(provider, &handle).await;
        eprintln!("real vz: stop={stop:?}");
        let after = provider.guest_state_label(&handle).await;
        eprintln!("real vz: state after stop={after}");
        if !running && !guest {
            return Err(format!(
                "VM did not reach Running or a guest signal (last state {label})"
            ));
        }
        if after == "Running" {
            return Err(format!("VM still running after stop ({stop:?})"));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    struct RealVzSession {
        kernel: PathBuf,
        paths: LaunchPaths,
        prepared: PreparedLaunchRootfs,
    }

    #[cfg(target_os = "macos")]
    fn prepare_real_vz_session(
        root: &Path,
        kernel: PathBuf,
        initrd: PathBuf,
        rootfs: PathBuf,
        debugfs: &Path,
    ) -> RealVzSession {
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("config.toml"), b"dev_mode = true\n").unwrap();
        std::env::set_var("ELASTOS_BROWSER_VM_DATA_DIR", &data_dir);
        let service = root.join("browser-selkies-control-service.mjs");
        let service_bytes = concat!(
            "export function flushAndUnmountBrowserProfileDisk() { ",
            "/* real-vz-held-rootfs */ }\n"
        );
        fs::write(&service, service_bytes).unwrap();
        std::env::set_var("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE", &service);
        std::env::set_var("ELASTOS_DEBUGFS_BIN", debugfs);
        let mut identity = admitted_boot_set(&rootfs, &kernel, &initrd);
        identity.control_service = admitted_boot_set(&service, &service, &service).kernel;
        let mut paths = launch_paths_for(root, root.join("bvm/vz-launch"));
        paths.verified_rootfs = Some(identity);
        paths.kernel_path = kernel.clone();
        paths.rootfs_path = rootfs;
        paths.initramfs_path = Some(initrd);
        create_private_session(&paths.session_dir);
        let mut prepared = prepare_launch_rootfs(&paths).expect("held boot copy and debugfs");
        let rootfs_fd = prepared.boot.rootfs_copy_file.as_ref().unwrap().as_raw_fd();
        let listed = debugfs_held_text(
            debugfs,
            "cat /opt/elastos/bin/browser-selkies-control-service.mjs",
            rootfs_fd,
        )
        .expect("real debugfs on the held rootfs");
        assert!(
            listed.contains("real-vz-held-rootfs"),
            "held rootfs debugfs output: {listed}"
        );
        eprintln!("real debugfs on /dev/fd/{rootfs_fd}: {listed}");
        confirm_macos_held_boot(&mut prepared.boot, paths.verified_rootfs.as_ref().unwrap())
            .unwrap();
        RealVzSession {
            kernel,
            paths,
            prepared,
        }
    }

    #[cfg(target_os = "macos")]
    fn real_vz_vm_config(session: &RealVzSession, root: &Path) -> (CapsuleManifest, VmConfig) {
        let kernel_fd = session
            .prepared
            .boot
            .kernel_file
            .as_ref()
            .unwrap()
            .as_raw_fd();
        let initrd_fd = session
            .prepared
            .boot
            .initrd_file
            .as_ref()
            .unwrap()
            .as_raw_fd();
        let rootfs_fd = session
            .prepared
            .boot
            .rootfs_copy_file
            .as_ref()
            .unwrap()
            .as_raw_fd();
        eprintln!("real vz handoff kernel=/dev/fd/{kernel_fd}");
        eprintln!("real vz handoff initrd=/dev/fd/{initrd_fd}");
        eprintln!("real vz handoff rootfs=/dev/fd/{rootfs_fd}");
        let verified = session.paths.verified_rootfs.as_ref().unwrap();
        let kernel_art = verified.kernel.as_ref().unwrap();
        let initrd_art = verified.initrd.as_ref().unwrap();
        let manifest = browser_vm_manifest(2048, 2);
        let mut vm = VmConfig::from_manifest(&manifest, root, &session.kernel);
        vm.boot_args = "console=hvc0 reboot=k panic=1 init=/init random.trust_cpu=on".into();
        vm.network_disabled = true;
        vm.network = None;
        vm.carrier_socket_path = None;
        vm.interactive_stdio = false;
        vm.rootfs_readonly = false;
        vm.data_disk_path = None;
        vm.mem_size_mib = 2048;
        vm.vcpu_count = 2;
        vm.kernel_path = PathBuf::from(format!("/dev/fd/{kernel_fd}"));
        vm.initramfs_path = Some(PathBuf::from(format!("/dev/fd/{initrd_fd}")));
        vm.rootfs_path = PathBuf::from(format!("/dev/fd/{rootfs_fd}"));
        vm.held_browser_boot = Some(HeldBrowserBoot {
            kernel_fd,
            kernel_len: kernel_art.admitted_len(),
            kernel_sha256: HeldBrowserBoot::digest_bytes(&kernel_art.sha256).unwrap(),
            initrd_fd,
            initrd_len: initrd_art.admitted_len(),
            initrd_sha256: HeldBrowserBoot::digest_bytes(&initrd_art.sha256).unwrap(),
            rootfs_fd,
            rootfs_len: session.prepared.boot.rootfs_boot_len,
            rootfs_sha256: HeldBrowserBoot::digest_bytes(&session.prepared.boot.rootfs_boot_sha256)
                .unwrap(),
        });
        (manifest, vm)
    }

    /// Opt-in proof of the real Apple Virtualization path. Skipped unless
    /// `ELASTOS_REAL_VZ_TEST=1`. The env paths are only read; the launch
    /// uses copies.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn real_vz_held_boot_and_debugfs() {
        if std::env::var("ELASTOS_REAL_VZ_TEST").ok().as_deref() != Some("1") {
            eprintln!("real_vz_held_boot_and_debugfs: skipped");
            return;
        }
        let _debugfs_env = EnvVarRestore::capture("ELASTOS_DEBUGFS_BIN");
        let _source = EnvVarRestore::capture("ELASTOS_BROWSER_SELKIES_CONTROL_SERVICE");
        let _data_dir = EnvVarRestore::capture("ELASTOS_BROWSER_VM_DATA_DIR");
        let _per_launch = EnvVarRestore::capture("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
        let (before, kernel_src, initrd_src, rootfs_src, _tmp, session, manifest, vm, provider) = {
            let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            std::env::remove_var("ELASTOS_BROWSER_VM_ROOTFS_PER_LAUNCH");
            let kernel_src = require_file_env("ELASTOS_REAL_VZ_KERNEL");
            let initrd_src = require_file_env("ELASTOS_REAL_VZ_INITRD");
            let rootfs_src = require_file_env("ELASTOS_REAL_VZ_ROOTFS");
            let debugfs = require_file_env("ELASTOS_DEBUGFS_BIN");
            let before = [
                file_sha256(&kernel_src),
                file_sha256(&initrd_src),
                file_sha256(&rootfs_src),
            ];
            eprintln!(
                "real vz inputs kernel={} initrd={} rootfs={}",
                &before[0], &before[1], &before[2]
            );
            let tmp = tempfile::tempdir().unwrap();
            let scratch = tmp.path().join("inputs");
            fs::create_dir_all(&scratch).unwrap();
            let kernel = scratch.join("vmlinux");
            let initrd = scratch.join("initrd");
            let rootfs = scratch.join("rootfs.ext4");
            fs::copy(&kernel_src, &kernel).unwrap();
            fs::copy(&initrd_src, &initrd).unwrap();
            fs::copy(&rootfs_src, &rootfs).unwrap();
            fs::write(scratch.join("placeholder"), b"placeholder\n").unwrap();
            ensure_guest_control_file(&debugfs, &rootfs, &scratch.join("placeholder"));
            let session = prepare_real_vz_session(tmp.path(), kernel, initrd, rootfs, &debugfs);
            let (manifest, vm) = real_vz_vm_config(&session, tmp.path());
            let provider = VzProvider::new(
                VzConfig::new()
                    .with_state_dir(tmp.path().join("vz-state"))
                    .with_rootfs_cache_dir(tmp.path().join("rootfs-cache"))
                    .with_kernel_path(&session.kernel),
            )
            .unwrap();
            (
                before,
                kernel_src,
                initrd_src,
                rootfs_src,
                tmp,
                session,
                manifest,
                vm,
                provider,
            )
        };
        provider.init().await.unwrap();
        let console = Arc::new(Mutex::new(Vec::new()));
        install_real_vz_console(Arc::clone(&console));
        boot_real_held_vz(
            &provider,
            vm,
            manifest,
            &session.prepared,
            console.as_ref(),
        )
        .await
        .unwrap();
        let after = [
            file_sha256(&kernel_src),
            file_sha256(&initrd_src),
            file_sha256(&rootfs_src),
        ];
        assert_eq!(before, after, "real VZ inputs were modified");
    }
}
