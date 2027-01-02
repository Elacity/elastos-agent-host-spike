//! The agent's Runtime in this process.
//!
//! The local gateway starts it on the Home data folder. It binds loopback,
//! keeps its own coordinates, and serves a stored-agent launch and stop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::AtomicU64;
#[cfg(unix)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use elastos_runtime::capability::{PendingRequestStore, Settler};
use elastos_runtime::primitives::audit::AuditLog;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{extract::State, Extension, Json, Router};
use elastos_runtime::session::Session;

use crate::api::middleware::{auth_middleware, shell_only_middleware, ApiState};
use crate::api::server::ServerConfig;

const COORDS_FILE: &str = "agent-runtime-coords.json";
/// What Home says when the agent Runtime's own task has ended.
pub(crate) const TASK_ENDED: &str = "agent runtime task ended";

static FAULTS: OnceLock<Mutex<HashMap<PathBuf, &'static str>>> = OnceLock::new();
/// A planted task panic, kept per data folder so one test's plant never
/// lands in another test's agent Runtime. `done` fires once Home has finished
/// the ended task.
#[cfg(all(test, unix))]
struct PlantedPanic {
    armed: bool,
    done: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static PLANTED_PANICS: OnceLock<Mutex<HashMap<PathBuf, PlantedPanic>>> = OnceLock::new();

fn faults() -> &'static Mutex<HashMap<PathBuf, &'static str>> {
    FAULTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The name Home gives when this data folder's agent Runtime task has ended.
pub(crate) fn task_fault(data_dir: &Path) -> Option<&'static str> {
    let Ok(map) = faults().lock() else {
        return Some(TASK_ENDED);
    };
    map.get(data_dir).copied()
}

#[cfg(all(test, unix))]
pub(crate) fn arm_task_fault(data_dir: &Path, name: &'static str) {
    if let Ok(mut map) = faults().lock() {
        map.insert(data_dir.to_path_buf(), name);
    }
}

#[cfg(all(test, unix))]
pub(crate) fn clear_task_fault(data_dir: &Path) {
    clear_fault(data_dir);
}

#[cfg(unix)]
fn note_fault(data_dir: &Path, name: &'static str) {
    if let Ok(mut map) = faults().lock() {
        map.insert(data_dir.to_path_buf(), name);
    }
}

fn clear_fault(data_dir: &Path) {
    if let Ok(mut map) = faults().lock() {
        map.remove(data_dir);
    }
}

#[cfg(all(test, unix))]
fn planted_panics() -> std::sync::MutexGuard<'static, HashMap<PathBuf, PlantedPanic>> {
    PLANTED_PANICS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

/// Panic this data folder's agent Runtime task. The notice fires after Home
/// has finished the ended task, so the caller waits on that, not on time.
#[cfg(all(test, unix))]
pub(crate) fn plant_task_panic(data_dir: &Path) -> Arc<tokio::sync::Notify> {
    let done = Arc::new(tokio::sync::Notify::new());
    planted_panics().insert(
        data_dir.to_path_buf(),
        PlantedPanic {
            armed: true,
            done: Arc::clone(&done),
        },
    );
    done
}

#[cfg(all(test, unix))]
fn has_planted_task_panic(data_dir: &Path) -> bool {
    planted_panics()
        .get(data_dir)
        .is_some_and(|planted| planted.armed)
}

#[cfg(all(test, unix))]
fn take_planted_panic(data_dir: &Path) -> bool {
    match planted_panics().get_mut(data_dir) {
        Some(planted) if planted.armed => {
            planted.armed = false;
            true
        }
        _ => false,
    }
}

#[cfg(all(test, unix))]
fn finish_planted_panic(data_dir: &Path) {
    if let Some(planted) = planted_panics().remove(data_dir) {
        planted.done.notify_one();
    }
}

#[cfg(test)]
pub(crate) fn dirs_lock_works() -> bool {
    dirs().lock().is_ok()
}

#[cfg(all(test, unix))]
static REGISTRIES: OnceLock<
    Mutex<HashMap<PathBuf, std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>>,
> = OnceLock::new();

#[cfg(all(test, unix))]
fn registries(
) -> &'static Mutex<HashMap<PathBuf, std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>> {
    REGISTRIES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(all(test, unix))]
fn note_registry(
    data_dir: &Path,
    registry: std::sync::Arc<elastos_runtime::provider::ProviderRegistry>,
) {
    if let Ok(mut map) = registries().lock() {
        map.insert(data_dir.to_path_buf(), registry);
    }
}

#[cfg(all(test, unix))]
fn clear_registry(data_dir: &Path) {
    if let Ok(mut map) = registries().lock() {
        map.remove(data_dir);
    }
}

/// The provider registry this process installed for the agent Runtime.
#[cfg(all(test, unix))]
pub(crate) fn installed_provider_registry(
    data_dir: &Path,
) -> Option<std::sync::Arc<elastos_runtime::provider::ProviderRegistry>> {
    registries().lock().ok()?.get(data_dir).cloned()
}

#[cfg(unix)]
const KIND: &str = "agent";
#[cfg(unix)]
const RESERVED: &[&str] = &[
    "runtime-coords.json",
    "gateway-runtime-coords.json",
    "home-runtime-coords.json",
];

static DIRS: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();

fn dirs() -> &'static Mutex<HashMap<PathBuf, u64>> {
    DIRS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(unix)]
fn next_instance() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether `data_dir` is the folder of the agent Runtime started in this process.
pub(crate) fn serves(data_dir: Option<&Path>) -> bool {
    data_dir.is_some_and(|dir| {
        dirs()
            .lock()
            .map(|set| set.contains_key(dir))
            .unwrap_or(false)
    })
}

pub(crate) fn coords_path(data_dir: &Path) -> PathBuf {
    data_dir.join(COORDS_FILE)
}

pub(crate) struct AgentPlane {
    instance: u64,
    api_url: String,
    server: tokio::task::AbortHandle,
    watcher: tokio::task::JoinHandle<()>,
    coords_path: PathBuf,
    data_dir: PathBuf,
    pub(crate) runtime: Arc<crate::runtime::Runtime>,
}

impl std::fmt::Debug for AgentPlane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentPlane")
            .field("coords_path", &self.coords_path)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

/// One guest Off asked the plane to end, and what was true afterwards.
#[derive(Clone)]
pub(crate) struct EndedGuest {
    pub(crate) agent_id: String,
    pub(crate) session_id: String,
    pub(crate) status: String,
    pub(crate) ended: bool,
    pub(crate) effect_inflight: bool,
}

impl AgentPlane {
    /// Stop every live guest first, so each end revokes that guest's grants
    /// and closes its pending plans, then stop the listener. The report says
    /// whether that session actually ended and whether a plan effect is still
    /// in flight. A caller signs `ok` only from those two facts.
    /// Tests call this directly. The routes take [`hold_off`] themselves and
    /// call [`Self::shutdown_held`].
    #[cfg(all(test, unix))]
    pub(crate) async fn shutdown(self) -> Vec<EndedGuest> {
        let _hold = hold_off(&self.data_dir, None).await;
        self.shutdown_held().await
    }

    async fn shutdown_held(mut self) -> Vec<EndedGuest> {
        let capsules = self.runtime.list_capsules().await;
        let mut ids = std::collections::HashSet::new();
        for info in &capsules {
            if info.ended_at.is_none() {
                ids.insert(info.id.clone());
            }
            if let Some(principal) = info.principal.as_deref() {
                ids.extend(self.runtime.inflight_plan_sessions(principal));
            }
        }
        let mut live: Vec<String> = ids.into_iter().collect();
        live.sort();
        let mut ended = Vec::new();
        for id in live {
            let agent_id = self
                .runtime
                .agent_session(&id)
                .await
                .map(|record| record.agent_id)
                .or_else(|| {
                    capsules
                        .iter()
                        .find(|info| info.id == id)
                        .and_then(|info| info.principal.clone())
                })
                .unwrap_or_default();
            let _ = self
                .runtime
                .stop_capsule_with_reason(&id, "agents off")
                .await;
            let info = self.runtime.get_capsule(&id).await;
            let effect_inflight = self.runtime.plan_effect_inflight(&id);
            let (status, session_ended) = match &info {
                Some(info) => (info.status.clone(), info.ended_at.is_some()),
                None => ("stopped".to_string(), true),
            };
            ended.push(EndedGuest {
                agent_id,
                session_id: id,
                status,
                ended: session_ended,
                effect_inflight,
            });
        }
        pause_off_window(&self.data_dir).await;
        {
            let set = dirs().lock().unwrap_or_else(|err| err.into_inner());
            if set.get(&self.data_dir).copied() == Some(self.instance) {
                let _ = std::fs::remove_file(&self.coords_path);
            }
        }
        self.server.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut self.watcher).await;
        ended
    }
}

impl Drop for AgentPlane {
    fn drop(&mut self) {
        let mut set = dirs().lock().unwrap_or_else(|err| err.into_inner());
        let owns = if set.get(&self.data_dir).copied() == Some(self.instance) {
            let _ = std::fs::remove_file(&self.coords_path);
            set.remove(&self.data_dir);
            true
        } else {
            false
        };
        drop(set);
        self.server.abort();
        self.watcher.abort();
        // This url died with this plane. A newer plane has a different url.
        crate::api::gateway::forget_plane_shell(&self.api_url);
        if !owns {
            return;
        }
        clear_fault(&self.data_dir);
        clear_ended_guests(&self.data_dir);
        #[cfg(all(test, unix))]
        clear_registry(&self.data_dir);
        #[cfg(all(test, unix))]
        planted_panics().remove(&self.data_dir);
        #[cfg(all(test, unix))]
        stop_gaps().remove(&self.data_dir);
    }
}

// Retry transient health failures while this Home owns a listening plane.
// An ended plane returns immediately; an unknown Home gets one health probe.
pub(crate) async fn live_coords(data_dir: &Path) -> Option<crate::runtime_control::RuntimeCoords> {
    #[cfg(unix)]
    {
        let expected_url = match live_plane(data_dir) {
            LivePlane::Ended => return None,
            LivePlane::Listening(url) => Some(url),
            LivePlane::Absent => None,
        };
        read_live(coords_path(data_dir), expected_url.as_deref(), data_dir).await
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        None
    }
}

#[cfg(unix)]
enum LivePlane {
    Absent,
    Ended,
    Listening(String),
}

#[cfg(unix)]
fn live_plane(data_dir: &Path) -> LivePlane {
    let homes = homes_lock();
    match homes.get(data_dir) {
        Some(slot) => match slot.live.as_ref() {
            Some(plane) if !plane.server.is_finished() => {
                LivePlane::Listening(plane.api_url.clone())
            }
            _ => LivePlane::Ended,
        },
        None => LivePlane::Absent,
    }
}

/// Whether this process still owns a listening agent plane.
pub(crate) fn listener_is_listening(data_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        matches!(live_plane(data_dir), LivePlane::Listening(_))
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        false
    }
}

#[derive(Default)]
struct HomeSlot {
    starting: Option<Arc<crate::runtime::Runtime>>,
    live: Option<AgentPlane>,
    retiring: Option<Arc<crate::runtime::Runtime>>,
}

impl HomeSlot {
    fn occupied(&self) -> bool {
        self.starting.is_some() || self.live.is_some() || self.retiring.is_some()
    }
}

static HOMES: OnceLock<Mutex<HashMap<PathBuf, HomeSlot>>> = OnceLock::new();

fn homes() -> &'static Mutex<HashMap<PathBuf, HomeSlot>> {
    HOMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn homes_lock() -> std::sync::MutexGuard<'static, HashMap<PathBuf, HomeSlot>> {
    homes().lock().unwrap_or_else(|err| err.into_inner())
}

static GATES: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();

fn home_gate(data_dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
    let mut gates = GATES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    gates
        .entry(data_dir.to_path_buf())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

static START_EPOCHS: OnceLock<
    Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<crate::runtime::StartEpoch>>>>,
> = OnceLock::new();

/// The Home's start/stop gate. It exists before a runtime is watched, and the
/// plane binds its runtime to this same mutex.
fn home_start_epoch(data_dir: &Path) -> Arc<tokio::sync::Mutex<crate::runtime::StartEpoch>> {
    let mut epochs = START_EPOCHS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    epochs
        .entry(data_dir.to_path_buf())
        .or_insert_with(|| {
            Arc::new(tokio::sync::Mutex::new(
                crate::runtime::StartEpoch::default(),
            ))
        })
        .clone()
}

/// Start the agent Runtime when this process already owns `data_dir`.
/// Tests use this handle. The Home path keeps the plane in the map itself.
#[cfg(test)]
pub(crate) async fn start(
    data_dir: &Path,
    providers: Option<std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>,
) -> anyhow::Result<AgentPlane> {
    let gate = home_gate(data_dir);
    let _hold = gate.lock().await;
    if !crate::agents::build_allows() {
        anyhow::bail!(crate::agents::FEATURE_OFF);
    }
    #[cfg(unix)]
    {
        start_owned(data_dir.to_path_buf(), providers, false)
            .await
            .map(|(plane, _)| plane)
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, providers);
        anyhow::bail!("agent runtime coordinates are owner-only");
    }
}

/// Start the agent Runtime when the build and the owner both allow it, without
/// a second Home start. A process that does not own the data folder leaves the
/// record as it is: the owning Home is the one that binds the listener.
pub(crate) async fn ensure_running(
    data_dir: &Path,
    providers: Option<Arc<elastos_runtime::provider::ProviderRegistry>>,
) -> anyhow::Result<()> {
    let gate = home_gate(data_dir);
    let _hold = gate.lock().await;
    keep_plane(data_dir, providers, false).await
}

/// Start this Home's plane before the enabled flag is written. A retiring
/// plane is refused first, and a failed start leaves that flag untouched.
pub(crate) async fn bring_up_for_enable(
    data_dir: &Path,
    providers: Option<Arc<elastos_runtime::provider::ProviderRegistry>>,
) -> anyhow::Result<()> {
    let gate = home_gate(data_dir);
    let _hold = gate.lock().await;
    keep_plane(data_dir, providers, true).await
}

async fn keep_plane(
    data_dir: &Path,
    providers: Option<Arc<elastos_runtime::provider::ProviderRegistry>>,
    allow_off: bool,
) -> anyhow::Result<()> {
    if !crate::agents::build_allows() {
        return match allow_off {
            true => Err(crate::agents::Refused(crate::agents::FEATURE_OFF.into()).into()),
            false => Ok(()),
        };
    }
    if !allow_off && !crate::agents::home_enabled(data_dir) {
        return Ok(());
    }
    if serves(Some(data_dir)) {
        return Ok(());
    }
    let owner = crate::host_lock::active_host_process(data_dir)?;
    if owner.as_ref().map(|info| info.pid) != Some(std::process::id()) {
        return Ok(());
    }
    // A retiring plane is this Home's previous runtime. Release it when it
    // is idle. A start while it is still busy is refused by name.
    release_or_refuse(data_dir).await?;
    #[cfg(unix)]
    {
        let (plane, _starting) = start_owned(data_dir.to_path_buf(), providers, allow_off).await?;
        let old = homes_lock()
            .entry(data_dir.to_path_buf())
            .or_default()
            .live
            .replace(plane);
        drop(old);
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (providers, allow_off);
        if allow_off {
            anyhow::bail!("agent runtime coordinates are owner-only");
        }
        Ok(())
    }
}

/// End one agent's grants on this Home's agent Runtime and leave the guest
/// running. A Home whose plane is not in this process has nothing to revoke.
pub(crate) async fn revoke_agent_grants(data_dir: &Path, agent_id: &str) {
    let runtime = homes_lock().get(data_dir).and_then(|slot| {
        slot.live
            .as_ref()
            .map(|plane| std::sync::Arc::clone(&plane.runtime))
    });
    if let Some(runtime) = runtime {
        runtime
            .revoke_live_agent_grants(agent_id, "agent off")
            .await;
    }
}

fn retiring_runtime(data_dir: &Path) -> Option<Arc<crate::runtime::Runtime>> {
    homes_lock()
        .get(data_dir)
        .and_then(|slot| slot.retiring.clone())
}

async fn runtime_busy(runtime: &crate::runtime::Runtime) -> bool {
    if runtime.admitted_load_in_flight() {
        return true;
    }
    if runtime.any_plan_effect_inflight() {
        return true;
    }
    runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none())
}

pub(crate) async fn release_idle_retiring(data_dir: &Path) {
    let Some(runtime) = retiring_runtime(data_dir) else {
        return;
    };
    if runtime_busy(&runtime).await {
        return;
    }
    let mut homes = homes_lock();
    if let Some(slot) = homes.get_mut(data_dir) {
        if slot
            .retiring
            .as_ref()
            .is_some_and(|held| Arc::ptr_eq(held, &runtime))
        {
            slot.retiring = None;
        }
    }
    homes.retain(|_, slot| slot.occupied());
}

/// The agent Runtime this process is running for `data_dir`, when it has one.
pub(crate) fn plane_runtime(data_dir: &Path) -> Option<Arc<crate::runtime::Runtime>> {
    let homes = homes_lock();
    let slot = homes.get(data_dir)?;
    slot.live
        .as_ref()
        .map(|plane| Arc::clone(&plane.runtime))
        .or_else(|| slot.retiring.clone())
}

/// This Home ends, so nobody asks for its planes any more.
pub(crate) fn let_go(data_dir: &Path) {
    let slot = homes_lock().remove(data_dir);
    drop(slot);
}

/// The starting, live and retiring planes for this Home. Another Home's planes
/// are not in the list: the map is keyed by the data folder. Moving a plane
/// from live to retiring happens under this one lock, so a reader never sees
/// neither.
pub(crate) fn watched_runtimes(data_dir: &Path) -> Vec<Arc<crate::runtime::Runtime>> {
    let homes = homes_lock();
    let Some(slot) = homes.get(data_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(live) = &slot.live {
        found.push(Arc::clone(&live.runtime));
    }
    if let Some(starting) = &slot.starting {
        if !found.iter().any(|live| Arc::ptr_eq(live, starting)) {
            found.push(Arc::clone(starting));
        }
    }
    if let Some(old) = &slot.retiring {
        found.push(Arc::clone(old));
    }
    found
}

async fn release_or_refuse(data_dir: &Path) -> anyhow::Result<()> {
    release_idle_retiring(data_dir).await;
    if retiring_runtime(data_dir).is_some() {
        return Err(
            crate::agents::Refused("the previous agent runtime is still stopping".into()).into(),
        );
    }
    Ok(())
}

/// Whether a `stopping` row may be closed. No plane in this process means the
/// session is not running here: a Home that just restarted, or a plane that
/// has already shut down. The live plane and the retiring plane both have to
/// show the capsule ended and no plan effect in flight.
pub(crate) async fn stopping_session_has_ended(data_dir: &Path, session_id: &str) -> bool {
    let watched = watched_runtimes(data_dir);
    if watched.is_empty() {
        return true;
    }
    for runtime in &watched {
        let still_running = runtime
            .get_capsule(session_id)
            .await
            .is_some_and(|info| info.ended_at.is_none());
        if still_running || runtime.plan_effect_inflight(session_id) {
            return false;
        }
    }
    true
}

#[cfg(all(test, unix))]
pub(crate) fn plant_retiring_runtime(data_dir: &Path, runtime: Arc<crate::runtime::Runtime>) {
    homes_lock()
        .entry(data_dir.to_path_buf())
        .or_default()
        .retiring = Some(runtime);
}

#[cfg(all(test, unix))]
pub(crate) async fn retire_live_plane_for_test(
    data_dir: &Path,
) -> Option<Arc<crate::runtime::Runtime>> {
    let gate = home_gate(data_dir);
    let _hold = gate.lock().await;
    let mut plane = take_live_for_stop(data_dir)?;
    let runtime = Arc::clone(&plane.runtime);
    plane.server.abort();
    let _ = tokio::time::timeout(Duration::from_secs(2), &mut plane.watcher).await;
    drop(plane);
    Some(runtime)
}

/// Data folders whose next Stop waits in the gap. Kept per folder so one
/// test's gap never delays another test's Stop.
#[cfg(all(test, unix))]
static STOP_GAPS: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();

#[cfg(all(test, unix))]
fn stop_gaps() -> std::sync::MutexGuard<'static, std::collections::HashSet<PathBuf>> {
    STOP_GAPS
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

#[cfg(all(test, unix))]
pub(crate) fn arm_stop_gap(data_dir: &Path) {
    stop_gaps().insert(data_dir.to_path_buf());
}

/// A test holds Off in the window after the guest is stopped and before the
/// off flag is durable. Unarmed, Off does not wait.
#[cfg(all(test, unix))]
struct OffWindow {
    entered: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static OFF_WINDOWS: OnceLock<Mutex<HashMap<PathBuf, OffWindow>>> = OnceLock::new();

#[cfg(all(test, unix))]
pub(crate) struct OffWindowPause {
    pub(crate) entered: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
pub(crate) fn arm_off_window(data_dir: &Path) -> OffWindowPause {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    OFF_WINDOWS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(
            data_dir.to_path_buf(),
            OffWindow {
                entered: std::sync::Arc::clone(&entered),
                release: std::sync::Arc::clone(&release),
            },
        );
    OffWindowPause { entered, release }
}

/// Starts one Home refuses while an Off, a Retire or a plane stop is under
/// way. `plane` counts holds of the whole plane, `agents` holds of one agent.
/// Counted, so the first of two holds to end does not reopen Starts.
#[derive(Default)]
struct ClosedStarts {
    plane: usize,
    agents: HashMap<String, usize>,
}

static CLOSED_STARTS: OnceLock<Mutex<HashMap<PathBuf, ClosedStarts>>> = OnceLock::new();

fn closed_starts() -> std::sync::MutexGuard<'static, HashMap<PathBuf, ClosedStarts>> {
    CLOSED_STARTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

/// Whether an [`OffHold`] of this Home refuses a Start of `agent_id`. The
/// Start reads it under the start gate, inside `refuse_start`.
pub(crate) fn starts_closed(data_dir: &Path, agent_id: &str) -> bool {
    closed_starts().get(data_dir).is_some_and(|closed| {
        closed.plane > 0 || closed.agents.get(agent_id).is_some_and(|count| *count > 0)
    })
}

/// New Starts of this Home, or of one agent, stay refused until this value
/// is dropped. It holds no lock: the start gate was let go when it was made,
/// so a Stop under it may wait on a launch turn. The lock order is at
/// [`crate::runtime::StartEpoch`].
pub(crate) struct OffHold {
    data_dir: PathBuf,
    agent_id: Option<String>,
}

impl Drop for OffHold {
    fn drop(&mut self) {
        let mut map = closed_starts();
        let Some(closed) = map.get_mut(&self.data_dir) else {
            return;
        };
        match self.agent_id.as_deref() {
            Some(agent_id) => {
                if let Some(count) = closed.agents.get_mut(agent_id) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        closed.agents.remove(agent_id);
                    }
                }
            }
            None => closed.plane = closed.plane.saturating_sub(1),
        }
        if closed.plane == 0 && closed.agents.is_empty() {
            map.remove(&self.data_dir);
        }
    }
}

/// Take this Home's start gate, then any watched runtime gate that is not
/// that one, in address order. Bump the plane generation or one agent's
/// generation and mark new Starts refused, then let every gate go. A Start
/// that read the old generation fails at registration. A Start that opens
/// later is refused until the returned hold is dropped, after the caller
/// has written the off flag or the tombstone.
pub(crate) async fn hold_off(data_dir: &Path, agent_id: Option<&str>) -> OffHold {
    let mut epochs = vec![home_start_epoch(data_dir)];
    for runtime in watched_runtimes(data_dir) {
        epochs.push(runtime.start_epoch_handle());
    }
    epochs.sort_by_key(|epoch| Arc::as_ptr(epoch) as usize);
    epochs.dedup_by(|left, right| Arc::ptr_eq(left, right));
    let mut guards = Vec::with_capacity(epochs.len());
    for epoch in epochs {
        guards.push(epoch.lock_owned().await);
    }
    for guard in &mut guards {
        guard.bump(agent_id);
    }
    let mut map = closed_starts();
    let closed = map.entry(data_dir.to_path_buf()).or_default();
    match agent_id {
        Some(agent_id) => *closed.agents.entry(agent_id.to_string()).or_insert(0) += 1,
        None => closed.plane += 1,
    }
    drop(map);
    drop(guards);
    OffHold {
        data_dir: data_dir.to_path_buf(),
        agent_id: agent_id.map(str::to_string),
    }
}

pub(crate) async fn pause_off_window(data_dir: &Path) {
    #[cfg(all(test, unix))]
    {
        let window = OFF_WINDOWS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(data_dir);
        if let Some(window) = window {
            window.entered.notify_one();
            window.release.notified().await;
        }
    }
    #[cfg(not(all(test, unix)))]
    {
        let _ = data_dir;
    }
}

#[cfg(all(test, unix))]
pub(crate) fn release_dir_for_test(data_dir: &Path) {
    if let Ok(mut set) = dirs().lock() {
        set.remove(data_dir);
    }
}

/// End the plane's HTTP task and leave the runtime and its guest in place.
#[cfg(all(test, unix))]
pub(crate) fn end_live_listener_for_test(data_dir: &Path) -> bool {
    let homes = homes_lock();
    let Some(plane) = homes.get(data_dir).and_then(|slot| slot.live.as_ref()) else {
        return false;
    };
    plane.server.abort();
    true
}

/// Wait for cancellation through the watcher, without polling the port.
#[cfg(all(test, unix))]
pub(crate) async fn end_live_listener_and_wait_for_test(data_dir: &Path) -> bool {
    let watcher = {
        let mut homes = homes_lock();
        let Some(plane) = homes.get_mut(data_dir).and_then(|slot| slot.live.as_mut()) else {
            return false;
        };
        plane.server.abort();
        std::mem::replace(&mut plane.watcher, tokio::spawn(async {}))
    };
    watcher.await.unwrap();
    true
}

/// Whether this Home's plane still has `capsule_id` running.
pub(crate) fn instance_is_running(data_dir: &Path, capsule_id: &str) -> bool {
    watched_runtimes(data_dir)
        .iter()
        .any(|runtime| runtime.capsule_is_running(capsule_id))
}

/// Stop the agent Runtime for this Home. Live guests end first, inside
/// [`AgentPlane::shutdown`], so their grants and pending plans end with them.
/// The live runtime is recorded as retiring before it leaves the map, under
/// the same lock, so a reader never sees neither. The plan-close result is
/// the caller's to answer: a failed signature is not dropped here.
pub(crate) async fn stop_running(data_dir: &Path) -> (Vec<EndedGuest>, anyhow::Result<()>) {
    let gate = home_gate(data_dir);
    let _hold = gate.lock().await;
    let Some(plane) = take_live_for_stop(data_dir) else {
        return (Vec::new(), Ok(()));
    };
    #[cfg(all(test, unix))]
    if stop_gaps().remove(data_dir) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let runtime = Arc::clone(&plane.runtime);
    let dir = plane.data_dir.clone();
    let ended = plane.shutdown_held().await;
    if !runtime_busy(&runtime).await {
        let mut homes = homes_lock();
        if let Some(slot) = homes.get_mut(data_dir) {
            slot.retiring = None;
        }
        homes.retain(|_, slot| slot.occupied());
    }
    let closed = crate::api::gateway::close_home_plans(&dir, "agents off").map(|_| ());
    crate::resource_bridge::notify_plan_waiters(Some(data_dir));
    (ended, closed)
}

fn take_live_for_stop(data_dir: &Path) -> Option<AgentPlane> {
    let mut homes = homes_lock();
    let slot = homes.get_mut(data_dir)?;
    let runtime = slot.live.as_ref().map(|plane| Arc::clone(&plane.runtime))?;
    slot.retiring = Some(runtime);
    slot.live.take()
}

/// A grant whose asker has no live capsule is refused. The shell session is
/// not the asker; the pending request names the guest.
async fn grant_if_asker_is_live(
    State(state): State<crate::api::handlers::CapabilityState>,
    Extension(session): Extension<Session>,
    Extension(runtime): Extension<Arc<crate::runtime::Runtime>>,
    Extension(data_dir): Extension<Option<PathBuf>>,
    Json(input): Json<crate::api::handlers::GrantRequestInput>,
) -> Response {
    #[cfg(test)]
    if let Some(dir) = data_dir.as_deref() {
        if crate::api::gateway::gateway_tests::seams::take_grant_kind(dir, "timeout") {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    if let Some(request) = state.pending_store.get_request(&input.request_id).await {
        let live = runtime
            .get_capsule(request.session_id.as_str())
            .await
            .is_some_and(|info| info.ended_at.is_none());
        if !live {
            return (StatusCode::CONFLICT, "the asking session has ended").into_response();
        }
        if let Some(dir) = data_dir.as_deref() {
            if let Some(record) = runtime.agent_session(request.session_id.as_str()).await {
                if let Err(error) = crate::agents::refuse_inactive_agent(dir, &record.agent_id) {
                    return (StatusCode::CONFLICT, error.to_string()).into_response();
                }
                let owner = crate::agents::owner_of(dir, &record.agent_id).unwrap_or_default();
                if !crate::agents::owner_is_admin_now(dir, &owner).unwrap_or(false) {
                    return (StatusCode::FORBIDDEN, crate::agents::OWNER_NOT_ADMIN).into_response();
                }
                if request.principal_did.is_none() {
                    return (
                        StatusCode::CONFLICT,
                        "the agent that asks has no identity of its own",
                    )
                        .into_response();
                }
            }
        }
    }
    match crate::api::handlers::grant_request(State(state), Extension(session), Json(input)).await {
        Ok(body) => body.into_response(),
        Err((status, text)) => (status, text).into_response(),
    }
}

/// The routes a stored agent uses. A guest, app, or native start is not mounted.
/// A POST to the revoke path is not a route. Delete is the revoke.
async fn capability_post_is_absent() -> StatusCode {
    StatusCode::NOT_FOUND
}

pub(crate) fn router(config: ServerConfig) -> anyhow::Result<Router> {
    let runtime = config.runtime.clone();
    let session_registry = config.session_registry.clone();
    let data_dir = config.data_dir.clone();
    let attach_secret = config.attach_secret.clone();
    let audit_log = config.audit_log.clone();
    let pending = config.pending_store.clone();
    let api_state = ApiState {
        session_registry: session_registry.clone(),
    };
    let audit = audit_log.unwrap_or_else(|| {
        std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new())
    });
    let capability_state = crate::api::handlers::CapabilityState {
        pending_store: pending.clone(),
        capability_manager: config.capability_manager.clone(),
        capability_store: config.capability_store.clone(),
        policy_evaluator: std::sync::Arc::new(elastos_runtime::capability::PolicyEvaluator::new(
            Box::new(elastos_runtime::capability::evaluator::ShellPassthroughVerifier),
            config.capability_manager.audit_log().clone(),
        )),
        host_state: Some(runtime.host_state()),
        v2_guests: runtime.component_guests(),
    };
    let mut capsules = Router::new()
        .route("/api/capsules", get(crate::api::routes::list_capsules))
        .route("/api/capsules", post(crate::api::routes::launch_capsule));
    if crate::agents::build_allows() {
        capsules = capsules.route("/api/capsules/stop-agent", post(stop_and_settle));
    }
    capsules = capsules
        .route(
            "/api/capsules/enforce-revocations",
            post(crate::api::routes::enforce_revocations),
        )
        .route(
            "/api/capsules/stop-app",
            post(crate::api::routes::stop_app).layer(axum::extract::DefaultBodyLimit::max(4096)),
        );
    let capsules = capsules
        .layer(from_fn(shell_only_middleware))
        .layer(from_fn_with_state(api_state.clone(), auth_middleware))
        .layer(Extension(data_dir.clone()))
        .layer(Extension(audit))
        .layer(Extension(pending))
        .layer(Extension(runtime.clone()))
        .layer(Extension(crate::api::routes::AgentsOnly(true)));
    let asks = Router::new()
        .route("/api/audit", get(crate::api::handlers::get_audit_log))
        .route("/api/capability/pending", get(list_owner_pending))
        .route(
            "/api/capability/grant",
            post(grant_if_asker_is_live).layer(from_fn_with_state(
                (data_dir.as_deref()).map(crate::runtime::shared_home_bundle_and_trust_dir),
                crate::api::server::refuse_while_home_is_locked,
            )),
        )
        .route(
            "/api/capability/:id",
            axum::routing::delete(crate::api::handlers::revoke_capability)
                .post(capability_post_is_absent),
        )
        .route(
            "/api/capability/deny",
            post(crate::api::handlers::deny_request),
        )
        .layer(Extension(data_dir.clone()))
        .layer(Extension(runtime))
        .layer(from_fn(attach_shell_only))
        .layer(from_fn_with_state(api_state, auth_middleware))
        .with_state(capability_state);
    let mut app = Router::new()
        .route("/api/health", get(crate::api::routes::health))
        .merge(capsules)
        .merge(asks);
    if let Some(secret) = attach_secret {
        app = app.merge(
            Router::new()
                .route(
                    "/api/auth/attach",
                    post(crate::api::handlers::attach::attach),
                )
                .with_state(crate::api::handlers::attach::AttachState {
                    data_dir,
                    session_registry,
                    secret,
                    shells: crate::api::handlers::attach::AttachShells::default(),
                }),
        );
    }
    #[cfg(test)]
    {
        app = app.route("/api/test/plane-route-panic", get(planted_route_panic));
    }
    Ok(app)
}

#[cfg(test)]
async fn planted_route_panic() -> &'static str {
    panic!("planted agent route panic")
}

/// The attach-secret shell, with no VM. A guest and a Home app session are named and refused.
pub(crate) fn shell_refusal(session: &Session) -> Option<&'static str> {
    if session.is_shell() && session.vm_id.is_none() {
        return None;
    }
    if !session.is_shell() && session.vm_id.is_some() {
        return Some("a guest session is refused");
    }
    Some("a Home app session is refused")
}

async fn attach_shell_only(req: Request<Body>, next: Next) -> Response {
    match req.extensions().get::<Session>().map(shell_refusal) {
        None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Session not found in request extensions",
        )
            .into_response(),
        Some(Some(reason)) => (StatusCode::FORBIDDEN, reason).into_response(),
        Some(None) => next.run(req).await,
    }
}

async fn list_owner_pending(
    axum::extract::State(state): axum::extract::State<crate::api::handlers::CapabilityState>,
    Extension(runtime): Extension<Arc<crate::runtime::Runtime>>,
    Extension(_session): Extension<Session>,
) -> Json<serde_json::Value> {
    let mut requests = Vec::new();
    for ask in state.pending_store.list_pending().await {
        let session_id = ask.session_id.to_string();
        let agent_id = runtime
            .agent_session(&session_id)
            .await
            .map(|row| row.agent_id)
            .unwrap_or_default();
        requests.push(serde_json::json!({
            "request_id": ask.id.to_string(), "session_id": session_id, "agent_id": agent_id,
            "resource": ask.resource.to_string(), "action": ask.action.to_string(),
            "reason": ask.reason, "requested_at": ask.requested_at.unix_secs,
            "expires_at": ask.expires_at.unix_secs,
        }));
    }
    Json(serde_json::json!({ "requests": requests }))
}

#[derive(serde::Deserialize)]
struct PlaneStopBody {
    agent_id: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cause: Option<String>,
}

async fn stop_and_settle(
    Extension(runtime): Extension<Arc<crate::runtime::Runtime>>,
    Extension(audit): Extension<Arc<AuditLog>>,
    Extension(pending): Extension<Arc<PendingRequestStore>>,
    Extension(data_dir): Extension<Option<PathBuf>>,
    body: axum::body::Bytes,
) -> Response {
    #[cfg(test)]
    if data_dir.as_deref().is_some_and(|dir| {
        crate::api::gateway::seams::take_grant_kind(dir, "drop-stop-before-settle")
    }) {
        panic!("planted stop drop before settle");
    }
    // The same fields Stop accepts. `cause` names why an ask is denied and is
    // not a Stop field, so the body Stop reads has no cause.
    let forward = if let Ok(request) = serde_json::from_slice::<PlaneStopBody>(&body) {
        let agent_id = request.agent_id.trim();
        if !agent_id.is_empty() {
            let mut ids = runtime.live_sessions_for_agent(agent_id).await;
            if let Some(session_id) = request.session_id.as_deref() {
                ids.retain(|id| id == session_id);
            }
            let reason = match request.cause.as_deref() {
                Some(cause) if !cause.is_empty() => format!("{cause}: {agent_id}"),
                _ => format!("denied: {agent_id} stopped"),
            };
            deny_waiting_asks(&pending, &ids, &reason).await;
        }
        let mut value = serde_json::json!({ "agent_id": request.agent_id });
        if let Some(session_id) = request.session_id {
            value["session_id"] = serde_json::json!(session_id);
        }
        serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
    } else {
        body.to_vec()
    };
    let answer = crate::api::routes::stop_agent_session(
        Extension(runtime),
        Extension(audit),
        forward.into(),
    )
    .await;
    #[cfg(test)]
    if data_dir
        .as_deref()
        .is_some_and(|dir| crate::api::gateway::seams::take_grant_kind(dir, "drop-stop-reply"))
    {
        panic!("planted stop reply drop");
    }
    #[cfg(not(test))]
    let _ = data_dir;
    answer
}

/// `stop_and_settle` on the plane this process still holds. A dead listener
/// leaves that plane live. Agents Off leaves it retiring.
pub(crate) async fn stop_on_retiring(dir: &Path, body: Vec<u8>) -> Option<reqwest::Response> {
    let runtime = plane_runtime(dir)?;
    let (pending, _, _) = runtime.instance_authority_plane()?;
    let (audit, held) = (Extension(Arc::new(AuditLog::new())), Extension(pending));
    let answer = stop_and_settle(
        Extension(runtime),
        audit,
        held,
        Extension(None),
        body.into(),
    )
    .await;
    let (head, body) = answer.into_parts();
    let bytes = axum::body::to_bytes(body, 1 << 20).await.ok()?;
    Some(Response::from_parts(head, bytes).into())
}

/// Deny every still-waiting ask of these sessions. `reason` names why.
pub(crate) async fn deny_waiting_asks(
    store: &PendingRequestStore,
    session_ids: &[String],
    reason: &str,
) {
    for ask in store.list_pending().await {
        if session_ids
            .iter()
            .any(|id| id == &ask.session_id.to_string())
        {
            let _ = store
                .deny_request_by(ask.id.as_str(), reason, Settler::Runtime)
                .await;
        }
    }
}

/// Close waiting asks for this agent's selected live sessions under `cause`.
pub(crate) async fn deny_agent_asks(
    data_dir: &Path,
    agent_id: &str,
    session_id: Option<&str>,
    cause: &str,
) {
    let Some(runtime) = plane_runtime(data_dir) else {
        return;
    };
    let Some((store, _, _)) = runtime.instance_authority_plane() else {
        return;
    };
    let mut ids = runtime.live_sessions_for_agent(agent_id).await;
    if let Some(sid) = session_id {
        ids.retain(|id| id == sid);
    }
    deny_waiting_asks(&store, &ids, &format!("{cause}: {agent_id}")).await;
}

/// A crashed write leaves `.{coords}.{nonce}.tmp` beside the coordinates,
/// and that file holds the attach secret. Start removes those siblings
/// before it writes a new file.
#[cfg(unix)]
fn sweep_coord_temps(data_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    let prefix = format!(".{COORDS_FILE}.");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
async fn start_owned(
    data_dir: PathBuf,
    providers: Option<std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>,
    allow_off: bool,
) -> anyhow::Result<(AgentPlane, StartingPlane)> {
    let owner = crate::host_lock::active_host_process(&data_dir)?;
    if owner.as_ref().map(|info| info.pid) != Some(std::process::id()) {
        anyhow::bail!("agent runtime starts for the owner of this data folder");
    }
    release_or_refuse(&data_dir).await?;
    sweep_coord_temps(&data_dir);
    let path = coords_path(&data_dir);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            anyhow::bail!("agent coordinates path is a symlink");
        }
        Ok(meta) if meta.is_file() => std::fs::remove_file(&path)?,
        Ok(_) => anyhow::bail!("agent coordinates path is not a file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if RESERVED.contains(&COORDS_FILE) {
        anyhow::bail!("agent coordinates use their own file");
    }
    if !allow_off && !crate::agents::home_enabled(&data_dir) {
        anyhow::bail!(crate::agents::NOT_ENABLED);
    }
    let instance = next_instance();
    dirs()
        .lock()
        .expect("agent plane set")
        .insert(data_dir.clone(), instance);
    let started = listen(data_dir.clone(), providers, instance).await;
    if started.is_err() {
        if let Ok(mut set) = dirs().lock() {
            if set.get(&data_dir).copied() == Some(instance) {
                set.remove(&data_dir);
            }
        }
    }
    started
}

/// Agents run in their own processes too. Most agent tests use a Home with no
/// installed worker, and run their guests here instead.
#[cfg(unix)]
pub(crate) fn app_provider(data_dir: &Path) -> elastos_compute::providers::ComponentProvider {
    #[cfg(test)]
    if !data_dir.join("bin/elastos-component-worker").exists() {
        return elastos_compute::providers::ComponentProvider::new();
    }
    crate::worker_load_home::app_provider(data_dir)
}

#[cfg(unix)]
async fn listen(
    data_dir: PathBuf,
    providers: Option<std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>,
    instance: u64,
) -> anyhow::Result<(AgentPlane, StartingPlane)> {
    let (loaded, _) = elastos_runtime::bootstrap::RuntimeConfig::load(&data_dir);
    let storage = std::sync::Arc::new(
        elastos_storage::providers::LocalFSProvider::new(data_dir.join("agent-runtime-storage"))
            .await?,
    );
    let mut runtime = crate::runtime::Runtime::with_providers_and_component(
        storage,
        Vec::new(),
        Some(std::sync::Arc::new(app_provider(&data_dir))),
    );
    runtime.bind_home_epoch(home_start_epoch(&data_dir));
    // This Home already has the one plan book. A second Runtime, including a
    // plane that starts again after the previous one, uses that book.
    if let Some(book) = crate::runtime::wired_plan_book(&data_dir) {
        runtime.plan_book = book;
    }
    let runtime = std::sync::Arc::new(runtime);
    runtime
        .configure_capsule_admission(&data_dir, &loaded.trusted_keys, loaded.dev_mode)
        .await?;
    // The shell reads recent capability evidence through the bounded memory log.
    let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let sessions = std::sync::Arc::new(elastos_runtime::session::SessionRegistry::new(
        audit.clone(),
    ));
    let store = std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new());
    let manager = std::sync::Arc::new(elastos_runtime::capability::CapabilityManager::new(
        store.clone(),
        audit.clone(),
        std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ));
    let pending = std::sync::Arc::new(elastos_runtime::capability::PendingRequestStore::new(
        audit.clone(),
    ));
    let registry = providers
        .unwrap_or_else(|| std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new()));
    #[cfg(test)]
    let installed = registry.clone();
    runtime
        .set_provider_registry(registry, manager.clone(), pending.clone(), data_dir.clone())
        .await;
    runtime.keep_revocations_in_memory();
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let attach_secret = hex::encode(secret);
    let mut failure = None;
    for _ in 0..4 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        if address.ip() != std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
            anyhow::bail!("agent runtime bind is not loopback");
        }
        let addr = format!("127.0.0.1:{}", address.port());
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let config = ServerConfig {
            runtime: runtime.clone(),
            session_registry: sessions.clone(),
            capability_manager: manager.clone(),
            capability_store: store.clone(),
            pending_store: pending.clone(),
            namespace_store: None,
            provider_registry: None,
            audit_log: Some(audit.clone()),
            identity_state: None,
            docs_dir: None,
            addr: addr.clone(),
            capsule_dir: None,
            data_dir: Some(data_dir.clone()),
            local_apps_dir: Some(data_dir.clone()),
            tls_config: None,
            supervisor: None,
            ready_tx: Some(ready_tx),
            attach_secret: Some(attach_secret.clone()),
            host_helpers: Vec::new(),
            agents_only: true,
            listener: Some(listener),
        };
        let mut running = spawn_agent_server(config, data_dir.clone());
        let ready = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = ready_rx => result.is_ok(),
                _ = &mut running.watcher => false,
            }
        })
        .await;
        if ready.ok() == Some(true) && health_probes(&format!("http://{addr}"), 50, || true).await {
            let api_url = format!("http://{addr}");
            let starting = match publish_coords(&data_dir, &runtime, &api_url, &attach_secret) {
                Ok(starting) => starting,
                Err(error) => {
                    running.stop().await;
                    return Err(error);
                }
            };
            clear_fault(&data_dir);
            #[cfg(test)]
            note_registry(&data_dir, installed.clone());
            let _ = crate::api::gateway::reconcile_lost_plan_receipts(&data_dir);
            return Ok((
                AgentPlane {
                    instance,
                    api_url: api_url.clone(),
                    server: running.server,
                    watcher: running.watcher,
                    coords_path: coords_path(&data_dir),
                    data_dir,
                    runtime,
                },
                starting,
            ));
        }
        running.stop().await;
        failure = Some(anyhow::anyhow!("agent runtime did not become ready"));
    }
    Err(failure.unwrap_or_else(|| anyhow::anyhow!("agent runtime did not bind")))
}

#[cfg(unix)]
struct RunningServer {
    server: tokio::task::AbortHandle,
    watcher: tokio::task::JoinHandle<()>,
}

#[cfg(unix)]
impl RunningServer {
    async fn stop(self) {
        self.server.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.watcher).await;
    }
}

#[cfg(unix)]
fn spawn_agent_server(config: ServerConfig, data_dir: PathBuf) -> RunningServer {
    #[cfg(test)]
    let server_dir = data_dir.clone();
    let server = tokio::spawn(async move {
        let serve = crate::api::server::start_server_with_sessions(config);
        #[cfg(test)]
        {
            tokio::pin!(serve);
            loop {
                tokio::select! {
                    biased;
                    result = &mut serve => {
                        if let Err(error) = result {
                            tracing::info!(%error, "agent runtime stopped");
                        }
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                        if take_planted_panic(&server_dir) {
                            panic!("planted agent runtime task panic");
                        }
                    }
                }
            }
        }
        #[cfg(not(test))]
        if let Err(error) = serve.await {
            tracing::info!(%error, "agent runtime stopped");
        }
    });
    let abort = server.abort_handle();
    let watcher = tokio::spawn(async move {
        if let Err(error) = server.await {
            if error.is_panic() {
                note_fault(&data_dir, TASK_ENDED);
                crate::api::gateway::finish_task_ended(&data_dir).await;
                #[cfg(test)]
                finish_planted_panic(&data_dir);
            }
        }
    });
    RunningServer {
        server: abort,
        watcher,
    }
}

fn ended_guest_memory() -> &'static Mutex<HashMap<PathBuf, Vec<EndedGuest>>> {
    static ENDED_GUESTS: OnceLock<Mutex<HashMap<PathBuf, Vec<EndedGuest>>>> = OnceLock::new();
    ENDED_GUESTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn ended_guests(data_dir: &Path) -> Vec<EndedGuest> {
    ended_guest_memory()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(data_dir)
        .cloned()
        .unwrap_or_default()
}

#[cfg(unix)]
fn remember_ended_guests(data_dir: &Path, ended: &[EndedGuest]) {
    ended_guest_memory()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(data_dir.to_path_buf(), ended.to_vec());
}

fn clear_ended_guests(data_dir: &Path) {
    ended_guest_memory()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(data_dir);
}

/// The listener task ended in a panic, or Stop met `TASK_ENDED`. Stop every
/// live guest on the in-process plane runtime. The sessions stay remembered
/// until this plane is dropped, so a later Stop can report them.
#[cfg(unix)]
pub(crate) async fn end_plane_guests_after_task_panic(data_dir: &Path) -> Vec<EndedGuest> {
    let Some(runtime) = plane_runtime(data_dir) else {
        return ended_guests(data_dir);
    };
    let mut ended = Vec::new();
    for info in runtime.list_capsules().await {
        if info.ended_at.is_some() {
            continue;
        }
        let session_id = info.id.clone();
        let agent_id = info.principal.unwrap_or_default();
        let _ = runtime
            .stop_capsule_with_reason(&session_id, TASK_ENDED)
            .await;
        let after = runtime.get_capsule(&session_id).await;
        let effect_inflight = runtime.plan_effect_inflight(&session_id);
        let (status, session_ended) = match &after {
            Some(info) => (info.status.clone(), info.ended_at.is_some()),
            None => ("stopped".to_string(), true),
        };
        ended.push(EndedGuest {
            agent_id,
            session_id,
            status,
            ended: session_ended,
            effect_inflight,
        });
    }
    if ended.is_empty() {
        return ended_guests(data_dir);
    }
    remember_ended_guests(data_dir, &ended);
    ended
}

/// The Home gate serializes starts. Keep this watch until keep_plane has
/// installed the live plane, including while startup reconciles receipts.
#[cfg(unix)]
pub(super) struct StartingPlane(PathBuf);

#[cfg(unix)]
impl Drop for StartingPlane {
    fn drop(&mut self) {
        let mut homes = homes_lock();
        if let Some(slot) = homes.get_mut(&self.0) {
            slot.starting = None;
            if !slot.occupied() {
                homes.remove(&self.0);
            }
        }
    }
}

#[cfg(unix)]
pub(super) fn publish_coords(
    data_dir: &Path,
    runtime: &Arc<crate::runtime::Runtime>,
    api_url: &str,
    attach_secret: &str,
) -> anyhow::Result<StartingPlane> {
    let watch = StartingPlane(data_dir.to_path_buf());
    homes_lock().entry(watch.0.clone()).or_default().starting = Some(Arc::clone(runtime));
    write_coords(&coords_path(data_dir), api_url, attach_secret)?;
    Ok(watch)
}

#[cfg(unix)]
fn write_coords(path: &Path, api_url: &str, attach_secret: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("agent coordinates path has no parent"))?;
    let parent_meta = std::fs::symlink_metadata(parent)?;
    anyhow::ensure!(
        parent_meta.is_dir() && !parent_meta.file_type().is_symlink(),
        "agent coordinates parent must be a real directory"
    );
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce)
        .map_err(|error| anyhow::anyhow!("OS randomness unavailable: {error}"))?;
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| anyhow::anyhow!("agent coordinates filename is invalid"))?;
    let temporary = parent.join(format!(".{file_name}.{}.tmp", hex::encode(nonce)));
    let data = serde_json::to_vec_pretty(&crate::runtime_control::RuntimeCoords {
        api_url: api_url.to_string(),
        attach_secret: attach_secret.to_string(),
        pid: std::process::id(),
        runtime_kind: KIND.to_string(),
        binary_sha256: String::new(),
        policy_sha256: String::new(),
        dependency_sha256: String::new(),
        generation: String::new(),
        process_start: String::new(),
        home_url: String::new(),
    })?;
    let write_result = (|| -> anyhow::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW);
        let mut file = options.open(&temporary)?;
        file.write_all(&data)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    write_result?;
    let meta = std::fs::symlink_metadata(path)?;
    let owner_only = !meta.file_type().is_symlink()
        && meta.permissions().mode() & 0o777 == 0o600
        && meta.uid() == unsafe { libc::getuid() };
    if !owner_only {
        let _ = std::fs::remove_file(path);
        anyhow::bail!("agent coordinates are not owner-only");
    }
    Ok(())
}

#[cfg(unix)]
async fn read_live(
    path: PathBuf,
    expected_url: Option<&str>,
    data_dir: &Path,
) -> Option<crate::runtime_control::RuntimeCoords> {
    let coords: crate::runtime_control::RuntimeCoords =
        serde_json::from_slice(&read_owner_only(&path)?).ok()?;
    if expected_url.is_some_and(|url| url != coords.api_url)
        || coords.runtime_kind != KIND
        || coords.pid != std::process::id()
        || !coords.api_url.starts_with("http://127.0.0.1:")
        || crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url).is_err()
    {
        return None;
    }
    let healthy = if expected_url.is_some() {
        health_probes(&coords.api_url, 5, || {
            matches!(
                live_plane(data_dir),
                LivePlane::Listening(url) if url == coords.api_url
            )
        })
        .await
    } else {
        health_probes(&coords.api_url, 1, || false).await
    };
    healthy.then_some(coords)
}

#[cfg(unix)]
fn read_owner_only(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.mode() & 0o777 != 0o600
        || meta.uid() != unsafe { libc::getuid() }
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

/// Another process's agent plane. A missing file, or a valid record whose pid
/// is dead, is absent. This does not delete the file. A present file that is
/// not an owner-only loopback agent record is an error.
#[cfg(unix)]
pub(crate) fn remote_plane_coords(
    data_dir: &Path,
) -> anyhow::Result<Option<crate::runtime_control::RuntimeCoords>> {
    let path = coords_path(data_dir);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            anyhow::bail!("agent coordinates are not a regular file");
        }
        Ok(_) => {}
    }
    let bytes = read_owner_only(&path)
        .ok_or_else(|| anyhow::anyhow!("agent coordinates are not owner-only"))?;
    let coords: crate::runtime_control::RuntimeCoords = serde_json::from_slice(&bytes)
        .map_err(|error| anyhow::anyhow!("agent coordinates are unreadable: {error}"))?;
    anyhow::ensure!(
        coords.runtime_kind == KIND,
        "agent coordinates are not an agent runtime"
    );
    anyhow::ensure!(
        !coords.attach_secret.is_empty()
            && coords.api_url.starts_with("http://127.0.0.1:")
            && crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url).is_ok(),
        "agent coordinates are not a loopback runtime"
    );
    if !crate::runtime_control::pid_is_alive(coords.pid) {
        return Ok(None);
    }
    Ok(Some(coords))
}

#[cfg(unix)]
async fn health_probes(url: &str, attempts: usize, mut keep_trying: impl FnMut() -> bool) -> bool {
    let Ok(client) = crate::tls_provider::short_loopback_client() else {
        return false;
    };
    for attempt in 0..attempts {
        if attempt > 0 && !keep_trying() {
            break;
        }
        if client
            .get(format!("{url}/api/health"))
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            return true;
        }
        if attempt + 1 == attempts || !keep_trying() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[cfg(test)]
mod tests {
    use elastos_runtime::capability::{
        Action, PendingRequestStore, RequestStatus, ResourceId, Settler,
    };
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_runtime::session::{Session, SessionId, SessionType};
    use std::sync::Arc;

    #[cfg(unix)]
    async fn probe_fixture(
        attempts: usize,
        keep_trying: impl FnMut() -> bool,
        recover: bool,
    ) -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = hits.clone();
        let router = axum::Router::new().route(
            "/api/health",
            axum::routing::get(move || {
                let hit = requests.fetch_add(1, Ordering::SeqCst);
                async move {
                    if recover && hit > 0 {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let healthy = super::health_probes(&url, attempts, keep_trying).await;
        server.abort();
        let _ = server.await;
        let count = hits.load(Ordering::SeqCst);
        assert_eq!(healthy, recover && count > 1);
        count
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_live_stops_probing_when_plane_rebinds_to_new_url() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            None,
        ));
        let make_plane = move |data_dir: std::path::PathBuf, api_url: String| {
            let watcher = tokio::spawn(std::future::pending::<()>());
            super::AgentPlane {
                instance: 0,
                api_url,
                server: watcher.abort_handle(),
                watcher,
                coords_path: super::coords_path(&data_dir),
                data_dir,
                runtime: runtime.clone(),
            }
        };
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = hits.clone();
        let path = dir.path().to_path_buf();
        let rebound = make_plane(path.clone(), "http://127.0.0.1:1".to_string());
        let replacement = Arc::new(std::sync::Mutex::new(Some(rebound)));
        let router = axum::Router::new().route(
            "/api/health",
            axum::routing::get(move || {
                let hit = requests.fetch_add(1, Ordering::SeqCst);
                if hit == 0 {
                    let next = replacement.lock().unwrap().take().unwrap();
                    let old = super::homes_lock()
                        .get_mut(&path)
                        .unwrap()
                        .live
                        .replace(next);
                    // Drop owns other locks and task cleanup; release HOMES first.
                    drop(old);
                }
                async move {
                    if hit == 0 {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        axum::http::StatusCode::OK
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        super::write_coords(&super::coords_path(dir.path()), &url, "fixture-secret").unwrap();
        let old = super::homes_lock().insert(
            dir.path().to_path_buf(),
            super::HomeSlot {
                live: Some(make_plane(dir.path().to_path_buf(), url)),
                ..super::HomeSlot::default()
            },
        );
        drop(old);
        let coords = super::live_coords(dir.path()).await;
        let slot = super::homes_lock().remove(dir.path()).unwrap();
        let plane = slot.live.unwrap();
        plane.server.abort();
        plane.watcher.abort();
        while !plane.watcher.is_finished() {
            tokio::task::yield_now().await;
        }
        drop(plane);
        server.abort();
        let _ = server.await;
        let count = hits.load(Ordering::SeqCst);
        assert!(
            coords.is_none(),
            "old coordinates survived the rebind; hits={count}"
        );
        assert_eq!(count, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn health_probes_retry_a_transient_failure() {
        assert_eq!(probe_fixture(5, || true, true).await, 2);
        let made = crate::tls_provider::LOOPBACK_CLIENTS.get();
        assert_eq!(probe_fixture(5, || true, true).await, 2);
        assert_eq!(crate::tls_provider::LOOPBACK_CLIENTS.get(), made);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn health_probes_stop_when_the_listener_ends() {
        assert_eq!(probe_fixture(5, || false, true).await, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn health_probes_recheck_the_listener_after_sleep() {
        let mut checks = 0;
        assert_eq!(
            probe_fixture(
                5,
                || {
                    checks += 1;
                    checks == 1
                },
                true
            )
            .await,
            1
        );
        assert_eq!(checks, 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn health_probes_bound_persistent_failure() {
        assert_eq!(probe_fixture(5, || true, false).await, 5);
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_home_without_a_live_plane_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            super::live_plane(dir.path()),
            super::LivePlane::Absent
        ));
        super::homes_lock().insert(dir.path().to_path_buf(), super::HomeSlot::default());
        let ended = matches!(super::live_plane(dir.path()), super::LivePlane::Ended);
        super::homes_lock().remove(dir.path());
        assert!(ended, "a held Home slot owns its coordinate lookup");
        assert!(matches!(
            super::live_plane(dir.path()),
            super::LivePlane::Absent
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ending_the_listener_of_an_unknown_home_does_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(!super::end_live_listener_for_test(dir.path()));
        assert!(!super::end_live_listener_and_wait_for_test(dir.path()).await);
        assert!(super::retire_live_plane_for_test(dir.path())
            .await
            .is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_off_window_pauses_until_the_test_releases_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pause = super::arm_off_window(dir.path());
        let path = dir.path().to_path_buf();
        let waiting = tokio::spawn(async move { super::pause_off_window(&path).await });
        pause.entered.notified().await;
        pause.release.notify_one();
        waiting.await.expect("off window");
    }

    #[cfg(unix)]
    #[test]
    fn start_sweeps_a_planted_coordinates_temp_that_holds_a_secret() {
        let dir = tempfile::tempdir().expect("temp dir");
        let planted = dir
            .path()
            .join(format!(".{}.deadbeef.tmp", super::COORDS_FILE));
        std::fs::write(&planted, b"attach-secret-plant").unwrap();
        assert!(planted.is_file());
        super::sweep_coord_temps(dir.path());
        assert!(!planted.exists(), "start removes the planted secret file");
    }

    #[test]
    fn the_plane_helpers_start_disarmed_and_a_fresh_folder_has_no_registry() {
        assert!(super::dirs_lock_works());
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().expect("temp dir");
            assert!(super::installed_provider_registry(dir.path()).is_none());
        }
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().expect("temp dir");
            assert!(!super::has_planted_task_panic(dir.path()));
        }
        #[cfg(unix)]
        {
            fn name_task_faults(
                arm: fn(&std::path::Path, &'static str),
                clear: fn(&std::path::Path),
            ) {
                let _ = (arm, clear);
            }
            name_task_faults(super::arm_task_fault, super::clear_task_fault);
        }
        #[cfg(unix)]
        {
            // Named so a build without the agents feature still compiles them.
            // Calling the gap here would delay another test's stop.
            fn name_plane_plants(
                plant: fn(&std::path::Path, std::sync::Arc<crate::runtime::Runtime>),
                arm: fn(&std::path::Path),
                release: fn(&std::path::Path),
            ) {
                let _ = (plant, arm, release);
            }
            name_plane_plants(
                super::plant_retiring_runtime,
                super::arm_stop_gap,
                super::release_dir_for_test,
            );
        }
        #[cfg(unix)]
        {
            // A plant on a fresh folder reaches no listener: the plant is
            // kept per data folder, and no agent Runtime serves this one.
            let dir = tempfile::tempdir().expect("temp dir");
            let _done = super::plant_task_panic(dir.path());
            assert!(super::has_planted_task_panic(dir.path()));
            super::planted_panics().remove(dir.path());
            assert!(!super::has_planted_task_panic(dir.path()));
        }
    }

    #[test]
    fn only_the_unbound_attach_shell_may_answer() {
        assert!(super::shell_refusal(&Session::new(SessionType::Shell, None)).is_none());
        assert_eq!(
            super::shell_refusal(&Session::new(SessionType::Shell, Some("vm".into()))),
            Some("a Home app session is refused")
        );
        assert_eq!(
            super::shell_refusal(&Session::new(SessionType::Capsule, Some("guest-vm".into()))),
            Some("a guest session is refused")
        );
        assert_eq!(
            super::shell_refusal(&Session::new(SessionType::Capsule, None)),
            Some("a Home app session is refused")
        );
    }

    #[tokio::test]
    async fn stop_denies_that_agents_ask_and_leaves_the_other() {
        let store = PendingRequestStore::new(Arc::new(AuditLog::new()));
        let kept = store
            .create_request(
                SessionId::from_string("session-b"),
                ResourceId::new("localhost://UsersAI/b/journal"),
                Action::Write,
            )
            .await;
        let denied = store
            .create_request(
                SessionId::from_string("session-a"),
                ResourceId::new("localhost://UsersAI/a/journal"),
                Action::Read,
            )
            .await;
        super::deny_waiting_asks(
            &store,
            &["session-a".to_string()],
            "denied: agent-a stopped",
        )
        .await;
        match store.get_request(denied.id.as_str()).await.unwrap().status {
            RequestStatus::Denied { reason, settled_by } => {
                assert!(reason.contains("agent-a"), "{reason}");
                assert_eq!(settled_by, Settler::Runtime);
            }
            other => panic!("ask stayed {other:?}"),
        }
        assert!(store
            .get_request(kept.id.as_str())
            .await
            .unwrap()
            .is_pending());
    }

    #[tokio::test]
    async fn a_second_ask_is_accepted_while_the_first_is_pending() {
        let store = PendingRequestStore::new(Arc::new(AuditLog::new()));
        let session = SessionId::from_string("session-a");
        let resource = ResourceId::new("localhost://UsersAI/a/journal");
        let first = store
            .create_request(session.clone(), resource.clone(), Action::Write)
            .await;
        let second = store.create_request(session, resource, Action::Write).await;
        assert!(first.is_pending() && second.is_pending());
        assert_ne!(first.id.as_str(), second.id.as_str());
        assert_eq!(store.list_pending().await.len(), 2);
    }
}
