//! Chain reads `/etc/resolv.conf` once, inside the fence, at start.
//!
//! Before each chain dispatch the Runtime stats that path again. The identity
//! is the file's device and inode, or absent when the path is missing. A
//! symlink is followed, which is what macOS's `/etc/resolv.conf` is. When the
//! identity changed, the running helper is killed and `spawn_path_allow` starts
//! another only if the current release admits the original authority and pin.
//! The new helper starts from the first Init the live helper accepted and
//! replays the later ones it kept (`InitLog`). The new helper is kept
//! beside the bridge the caller already holds. The fence is that same start.
//! One observed identity restarts at most once. The dispatch that saw the
//! change before sending uses the replacement. An in-flight call ends with
//! `chain_resolver_changed`. Only `accept_following_init` retries an Init once.
//! Other dispatches return that name. A failed start leaves the helper down
//! and its reason in the log, and dispatches return `chain is off`. After
//! `RETRY_PAUSE` the next dispatch starts the helper again. Chain stays off
//! only when another start cannot differ: the release check read everything
//! and refused, the program's bytes changed, the accepted Inits cannot be
//! repeated, or Home is ending.

use super::bridge::{BridgeError, ProviderBridge, ProviderConfig};
use super::checked_executable::{PreparedExecutable, CHANGED_PROGRAM};
use super::CheckedExecutable;
use elastos_common::ProviderAuthority;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;

pub(super) const CHAIN_RESOLVER_CHANGED: &str = "chain_resolver_changed";
pub(super) const CHAIN_IS_OFF: &str = "chain is off";

/// Raw follow-up Inits a restart replays after the saved config, in order.
/// One more than this and the next restart fails closed: chain is off.
const MAX_REPLAYED_INITS: usize = 8;
/// After a failed start, dispatches are refused this long without another
/// one: on macOS each start writes a new copy of the program.
const RETRY_PAUSE: Duration = Duration::from_secs(5);
pub(super) const PROTECTED: &str = "protected_content_network";

/// The saved config with the refresh `raw` folded in, when one Init gives a
/// fresh helper exactly what the live helper holds after the saved Init and
/// then `raw`. Only a refresh whose `extra` names nothing but the Runtime
/// issuer and a protected-content network folds: chain-provider's Init sets
/// a protected network beside the networks it keeps, and replaces the issuer,
/// clearing it when the Init names none. `None` for everything else (a flat
/// Init, `networks`, `operator_settings`, any other key) and for a result a
/// fresh helper refuses (full `networks` beside a protected network, or a
/// protected network without an issuer); the caller replays `raw` instead.
fn refreshed_extra(
    stored: &serde_json::Value,
    raw: &serde_json::Value,
) -> Option<serde_json::Value> {
    const ISSUER: &str = "protected_content_runtime_issuer";
    let named = raw.get("extra")?.as_object()?;
    if raw.get("networks").is_some() || named.keys().any(|key| key != ISSUER && key != PROTECTED) {
        return None;
    }
    let mut held = match stored {
        serde_json::Value::Object(held) => held.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(network) = named.get(PROTECTED) {
        held.insert(PROTECTED.to_string(), network.clone());
    }
    match named.get(ISSUER) {
        Some(issuer) => {
            held.insert(ISSUER.to_string(), issuer.clone());
        }
        None => {
            held.remove(ISSUER);
        }
    }
    let present = |key: &str| held.get(key).is_some_and(|value| !value.is_null());
    if present(PROTECTED) && (present("networks") || !present(ISSUER)) {
        return None;
    }
    Some(serde_json::Value::Object(held))
}

/// Every Init the live helper accepted, in order: the spawn Init first, then
/// each later Init (typed or raw) that does not fold into it. A restart
/// starts the helper with `first` and replays `rest`.
struct InitLog {
    first: ProviderConfig,
    rest: Vec<serde_json::Value>,
    /// More than `MAX_REPLAYED_INITS` kept: the next restart fails closed.
    overflowed: bool,
}

impl InitLog {
    /// One accepted Init joins the log. It folds into `first` only while
    /// nothing is kept after it and `refreshed_extra` proves one Init holds
    /// the result; otherwise it is kept, in order, up to the bound.
    fn push(&mut self, raw: &serde_json::Value) {
        if self.rest.is_empty() {
            if let Some(extra) = refreshed_extra(&self.first.extra, raw) {
                self.first.extra = extra;
                return;
            }
        }
        if self.rest.len() >= MAX_REPLAYED_INITS {
            self.overflowed = true;
            tracing::warn!("chain Init not kept for replay: the next restart leaves chain off");
        } else {
            self.rest.push(raw.clone());
        }
    }
}

/// Sends each kept Init to a restarted helper, in order, each bounded like
/// the start Init. A refused, failed or late one ends the restart: the caller
/// shuts the helper down.
pub(super) async fn replay_inits(
    bridge: &ProviderBridge,
    inits: &[serde_json::Value],
) -> Result<(), BridgeError> {
    for config in inits {
        let request = serde_json::json!({"op": "init", "config": replay_config(config)});
        let answer =
            tokio::time::timeout(super::bridge::INIT_TIMEOUT, bridge.send_raw_line(request))
                .await
                .map_err(|_| BridgeError::Timeout)??;
        if answer["status"] != "ok" {
            return Err(BridgeError::Refused(CHAIN_IS_OFF.to_string()));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolverIdentity {
    Absent,
    File { dev: u64, ino: u64 },
}

#[cfg(test)]
thread_local! {
    static RESOLV_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn resolv_override() -> Option<PathBuf> {
    RESOLV_OVERRIDE.with(|slot| slot.borrow().clone())
}

#[cfg(not(test))]
fn resolv_override() -> Option<PathBuf> {
    None
}

pub(super) fn resolv_conf_path() -> PathBuf {
    resolv_override().unwrap_or_else(|| PathBuf::from("/etc/resolv.conf"))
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
thread_local! {
    static RESOLV_SWAP_AFTER_OPEN: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static RACE_RESTART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    static RACE_BEFORE_RECORD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    static REFUSED_REPLAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next replayed Init is one every helper refuses at admission.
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
pub(super) fn arm_refused_replay() {
    REFUSED_REPLAY.with(|slot| slot.set(true));
}

#[cfg(not(test))]
fn replay_config(config: &serde_json::Value) -> serde_json::Value {
    config.clone()
}

/// Test seam: an armed replay sends an Init every helper refuses instead.
#[cfg(test)]
fn replay_config(config: &serde_json::Value) -> serde_json::Value {
    if REFUSED_REPLAY.with(|slot| slot.replace(false)) {
        serde_json::json!({"extra": {"node_supervisor": "operator"}})
    } else {
        config.clone()
    }
}

/// The next Init the helper accepts meets a restart before it is recorded.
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
pub(super) fn arm_race_before_record() {
    RACE_BEFORE_RECORD.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(super) fn take_race_before_record() -> bool {
    RACE_BEFORE_RECORD.with(|slot| slot.replace(false))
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
pub(super) fn arm_race_restart() {
    RACE_RESTART.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(super) fn take_race_restart() -> bool {
    RACE_RESTART.with(|slot| slot.replace(false))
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
pub(super) fn arm_resolv_swap_after_open(path: &Path) {
    RESOLV_SWAP_AFTER_OPEN.with(|slot| *slot.borrow_mut() = Some(path.to_path_buf()));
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
fn clear_resolv_swap_after_open() {
    RESOLV_SWAP_AFTER_OPEN.with(|slot| *slot.borrow_mut() = None);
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
pub(super) fn swap_resolv_after_open(path: &Path) {
    RESOLV_SWAP_AFTER_OPEN.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_deref() == Some(path) {
            *slot = None;
            std::fs::rename(path.with_extension("next"), path).unwrap();
        }
    });
}

fn identity_from(opened: Option<Option<(u64, u64)>>, path: &Path) -> ResolverIdentity {
    match opened {
        Some(Some((dev, ino))) => ResolverIdentity::File { dev, ino },
        Some(None) => ResolverIdentity::Absent,
        None => read_identity(path).unwrap_or(ResolverIdentity::Absent),
    }
}

/// `metadata` follows a symlink. Absence is `NotFound`. Any other error is
/// not an identity: the caller keeps the helper it already started.
fn read_identity(path: &Path) -> Result<ResolverIdentity, ()> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(path) {
        Ok(meta) => Ok(ResolverIdentity::File {
            dev: meta.dev(),
            ino: meta.ino(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ResolverIdentity::Absent),
        Err(_) => Err(()),
    }
}

struct Inputs {
    component_key: String,
    authority: ProviderAuthority,
    binary: CheckedExecutable,
    data_dir: PathBuf,
    /// Every Init the live helper accepted (`InitLog`). A restart sends its
    /// first entry and replays the rest.
    config: std::sync::Mutex<InitLog>,
    resolv: PathBuf,
}

tokio::task_local! {
    static TAKEN_BY: ChainHelper;
}

/// Notes which helper takes a request, so that ending the request ends that
/// helper and never one that was started since.
#[derive(Clone, Default)]
pub struct ChainHelper(Arc<std::sync::Mutex<Option<u64>>>);

impl ChainHelper {
    pub async fn note<T>(&self, request: impl std::future::Future<Output = T>) -> T {
        TAKEN_BY.scope(self.clone(), request).await
    }

    pub(super) fn takes(generation: u64) {
        let _ = TAKEN_BY.try_with(|helper| {
            *helper.0.lock().unwrap_or_else(|err| err.into_inner()) = Some(generation);
        });
    }

    pub(super) fn generation(&self) -> Option<u64> {
        *self.0.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl ProviderBridge {
    /// Ends the request that `helper` noted, with its connection and any other
    /// request of that helper. The next request starts a clean one. Other
    /// providers' helpers are left alone.
    pub async fn end_chain_requests(&self, helper: &ChainHelper) {
        if let (Some(resolver), Some(seen)) = (self.chain_resolver(), helper.generation()) {
            resolver.stop(self, seen).await;
        }
    }
}

/// Why the helper does not start again.
#[derive(Debug)]
pub enum RestartFailure {
    /// The release check read what it needs and refused: chain stays off.
    Final(String),
    /// The check or the start did not finish, or nothing proves that it did.
    /// A later request asks again.
    Retry(String),
}

pub(super) struct ChainResolver {
    inputs: Inputs,
    held: std::sync::Mutex<ResolverIdentity>,
    replacement: std::sync::Mutex<Option<Arc<ProviderBridge>>>,
    restart: AsyncMutex<()>,
    /// Held by the bridge from an Init's dispatch to its record, so Inits
    /// are recorded in the order the helper took them.
    init_order: AsyncMutex<()>,
    off: AtomicBool,
    /// The helper was ended and none runs. A request from this time on starts
    /// a new one.
    ended: std::sync::Mutex<Option<Instant>>,
    generation: AtomicU64,
    restarts: AtomicU64,
}

impl ChainResolver {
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
    pub(super) fn changed_for_test(binary: &Path, data: &Path) -> Arc<Self> {
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../../capsules/chain-provider/capsule.json"
        ))
        .unwrap();
        let resolv = data.join("resolv.conf");
        std::fs::write(&resolv, "nameserver 127.0.0.1").unwrap();
        Arc::new(Self {
            inputs: Inputs {
                component_key: "chain-provider".into(),
                authority: manifest.authority.unwrap(),
                binary: CheckedExecutable::for_test(binary)
                    .with_home_data_dir(data)
                    .with_chain_restart_check(|data, path, _| {
                        Ok(CheckedExecutable::for_test(path).with_home_data_dir(data))
                    }),
                data_dir: data.to_path_buf(),
                resolv,
                config: std::sync::Mutex::new(InitLog {
                    first: ProviderConfig::default(),
                    rest: Vec::new(),
                    overflowed: false,
                }),
            },
            held: std::sync::Mutex::new(ResolverIdentity::Absent),
            replacement: std::sync::Mutex::new(None),
            restart: AsyncMutex::new(()),
            init_order: AsyncMutex::new(()),
            off: AtomicBool::new(false),
            ended: std::sync::Mutex::new(None),
            generation: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
        })
    }

    pub(super) fn prepare(
        component_key: &str,
        authority: &ProviderAuthority,
        binary: &CheckedExecutable,
        data_dir: &Path,
        config: &ProviderConfig,
        opened: Option<Option<(u64, u64)>>,
    ) -> Arc<Self> {
        let resolv = resolv_conf_path();
        let held = identity_from(opened, &resolv);
        Arc::new(Self {
            inputs: Inputs {
                component_key: component_key.to_string(),
                authority: authority.clone(),
                binary: binary.duplicate(),
                data_dir: data_dir.to_path_buf(),
                config: std::sync::Mutex::new(InitLog {
                    first: config.clone(),
                    rest: Vec::new(),
                    overflowed: false,
                }),
                resolv,
            },
            held: std::sync::Mutex::new(held),
            replacement: std::sync::Mutex::new(None),
            restart: AsyncMutex::new(()),
            init_order: AsyncMutex::new(()),
            off: AtomicBool::new(false),
            ended: std::sync::Mutex::new(None),
            generation: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
        })
    }

    fn log(&self) -> std::sync::MutexGuard<'_, InitLog> {
        let guard = self.inputs.config.lock();
        guard.unwrap_or_else(|err| err.into_inner())
    }

    pub(super) fn init_order(&self) -> &AsyncMutex<()> {
        &self.init_order
    }

    /// The one record of an Init the helper accepted, typed or raw, with its
    /// `config` as sent. A refused Init is never recorded. It is taken under
    /// the restart lock: when a restart ran after the dispatch sampled
    /// `observed`, the helper that accepted this Init is gone and the
    /// replacement does not hold it, so the caller is told
    /// `chain_resolver_changed` rather than ok. The base config's
    /// `operator_settings` is derived again from this process's environment
    /// at every start, restarts included, as before.
    pub(super) async fn record_accepted(
        &self,
        observed: u64,
        raw: &serde_json::Value,
    ) -> Result<(), BridgeError> {
        let _lock = self.restart.lock().await;
        if self.off.load(Ordering::Acquire) {
            return Err(BridgeError::Refused(CHAIN_IS_OFF.to_string()));
        }
        if self.generation() != observed {
            return Err(BridgeError::Refused(CHAIN_RESOLVER_CHANGED.to_string()));
        }
        self.log().push(raw);
        Ok(())
    }

    /// The first Init's `extra`, the kept Inits, and whether the log
    /// overflowed: what the next restart sends.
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
    pub(super) fn restart_plan(&self) -> (serde_json::Value, Vec<serde_json::Value>, bool) {
        let log = self.log();
        (log.first.extra.clone(), log.rest.clone(), log.overflowed)
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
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
    pub(super) fn restarts(&self) -> u64 {
        self.restarts.load(Ordering::Acquire)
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
    fn bump_generation_for_test(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// `None` means the call uses the bridge it already has. `Some` is the
    /// helper started after a previous change. An error is the whole dispatch.
    /// Checking the program's file may take `limit`; then this call gives up.
    pub(super) async fn before(
        &self,
        host: &ProviderBridge,
        limit: std::time::Duration,
    ) -> Result<(Option<Arc<ProviderBridge>>, u64), BridgeError> {
        let lock = self.restart.lock().await;
        if !self.needs_restart()? {
            return Ok(self.sampled());
        }
        // Dispatch keeps its restart lock available while file verification runs.
        drop(lock);
        let binary = self.inputs.binary.duplicate();
        let data = self.inputs.data_dir.clone();
        let authority = self.inputs.authority.clone();
        let prepare = async {
            tokio::task::spawn_blocking(move || binary.recheck_chain_restart(&data, &authority))
                .await
                .map_err(|_| RestartFailure::Retry("chain restart worker failed".into()))??;
            super::os_entry::prepare_executable(&self.inputs.binary)
                .await
                .map_err(RestartFailure::Retry)
        };
        let prepared = tokio::time::timeout(limit, prepare)
            .await
            .map_err(|_| BridgeError::Timeout)?;
        let _lock = self.restart.lock().await;
        if self.needs_restart()? {
            self.restart_once(host, prepared).await?;
        }
        Ok(self.sampled())
    }

    /// Ends every open chain request of helper `seen` at once by ending it. A
    /// helper started since has none of them and goes on.
    pub(super) async fn stop(&self, host: &ProviderBridge, seen: u64) {
        let _lock = self.restart.lock().await;
        if self.generation() != seen {
            return;
        }
        // Marked before it ends: from here every request starts a new helper.
        *self.ended.lock().unwrap_or_else(|err| err.into_inner()) = Some(Instant::now());
        self.generation.fetch_add(1, Ordering::Release);
        let live = self.live();
        let live = live.as_deref().unwrap_or(host);
        live.abandon_child_for_restart().await;
    }

    fn needs_restart(&self) -> Result<bool, BridgeError> {
        let ended = *self.ended.lock().unwrap_or_else(|err| err.into_inner());
        if self.off.load(Ordering::Acquire) || ended.is_some_and(|from| Instant::now() < from) {
            return Err(BridgeError::Refused(CHAIN_IS_OFF.to_string()));
        }
        let held = *self.held.lock().unwrap_or_else(|err| err.into_inner());
        Ok(ended.is_some() || read_identity(&self.inputs.resolv).is_ok_and(|now| now != held))
    }

    fn sampled(&self) -> (Option<Arc<ProviderBridge>>, u64) {
        (self.live(), self.generation())
    }

    pub(super) fn live(&self) -> Option<Arc<ProviderBridge>> {
        self.replacement
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    async fn restart_once(
        &self,
        host: &ProviderBridge,
        prepared: Result<PreparedExecutable, RestartFailure>,
    ) -> Result<(), BridgeError> {
        // Bump before the await so a call already on the old helper sees the
        // change without a second flag.
        self.generation.fetch_add(1, Ordering::Release);
        let live = self.live();
        let live = live.as_deref().unwrap_or(host);
        live.abandon_child_for_restart().await;
        // One snapshot of the log, taken under the restart lock that every
        // record also takes. An overflowed log cannot be replayed: fail closed.
        let (config, replay) = {
            let log = self.log();
            (
                log.first.clone(),
                (!log.overflowed).then(|| log.rest.clone()),
            )
        };
        // A replacement does not attach another resolver. The host bridge is
        // the one the caller holds, and this start is the same fence.
        let attach_resolver = false;
        let mut told = CHAIN_IS_OFF.to_string();
        // Set where another start cannot differ from this one.
        let mut for_good = replay.is_none();
        let spawned = match (&replay, prepared) {
            (Some(_), Ok(prepared)) => {
                ProviderBridge::spawn_path_allow_with(
                    &self.inputs.component_key,
                    &self.inputs.authority,
                    &self.inputs.binary,
                    &self.inputs.data_dir,
                    config,
                    attach_resolver,
                    Some(prepared),
                )
                .await
            }
            (_, Err(RestartFailure::Final(reason))) => {
                for_good = true;
                told.clone_from(&reason);
                Err(BridgeError::Refused(reason))
            }
            (Some(_), Err(RestartFailure::Retry(reason))) => {
                for_good = reason == CHANGED_PROGRAM;
                Err(BridgeError::Refused(reason))
            }
            (None, _) => Err(BridgeError::Refused(CHAIN_IS_OFF.to_string())),
        };
        // The follow-ups go to the new helper in the order the live helper
        // took them. A refused one stops this helper: chain is off rather than
        // running on authority the live helper had dropped.
        let spawned = match (spawned, replay) {
            (Ok(confined), Some(inits)) if !inits.is_empty() => {
                match replay_inits(confined.bridge(), &inits).await {
                    Ok(()) => Ok(confined),
                    Err(error) => {
                        for_good = matches!(error, BridgeError::Refused(_));
                        let _ = Box::pin(confined.bridge().shutdown()).await;
                        Err(error)
                    }
                }
            }
            (spawned, _) => spawned,
        };
        self.restarts.fetch_add(1, Ordering::Release);
        // A call that sampled the generation during the spawn has to see a
        // second change, or it treats this helper as the one it already held.
        self.generation.fetch_add(1, Ordering::Release);
        // A failed start keeps the ended helper here: `chain_addresses` goes on
        // naming the addresses of the Inits the next start repeats.
        let ended = match &spawned {
            Ok(confined) => {
                let live = Arc::clone(confined.bridge());
                let now = identity_from(live.resolv_opened.get().copied(), &self.inputs.resolv);
                *self.held.lock().unwrap_or_else(|err| err.into_inner()) = now;
                *self.replacement.lock().unwrap_or_else(|e| e.into_inner()) = Some(live);
                None
            }
            Err(error) => {
                tracing::warn!(%error, for_good, "the chain helper did not start again");
                self.off.store(for_good, Ordering::Release);
                Some(Instant::now() + RETRY_PAUSE)
            }
        };
        *self.ended.lock().unwrap_or_else(|err| err.into_inner()) = ended;
        spawned.map(drop).map_err(|_| BridgeError::Refused(told))
    }

    /// A call that overlapped a change does not keep its answer. Only
    /// `accept_following_init` retries an Init once. Once chain is off for
    /// good every answer is `chain is off`.
    pub(super) fn map_transport<T>(
        &self,
        observed: u64,
        result: Result<T, BridgeError>,
    ) -> Result<T, BridgeError> {
        if self.off.load(Ordering::Acquire) {
            return Err(BridgeError::Refused(CHAIN_IS_OFF.to_string()));
        }
        if self.generation.load(Ordering::Acquire) != observed {
            return Err(BridgeError::Refused(CHAIN_RESOLVER_CHANGED.to_string()));
        }
        result
    }

    pub(super) async fn shutdown_replacement(&self) {
        let _lock = self.restart.lock().await;
        self.off.store(true, Ordering::Release);
        let live = self
            .replacement
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(live) = live {
            let _ = Box::pin(live.shutdown()).await;
        }
    }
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
fn set_resolv_override(path: Option<PathBuf>) {
    RESOLV_OVERRIDE.with(|slot| *slot.borrow_mut() = path);
}

#[cfg(test)]
mod tests {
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
    async fn check_restart_progress(stop: bool) {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("refused");
        let resolver = ChainResolver::changed_for_test(&path, home.path());
        let host = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        let result = super::super::checked_executable::assert_verification_progress(
            &path,
            resolver.before(&host, REQUEST_LIMIT),
            || {
                assert!(
                    resolver.restart.try_lock().is_ok(),
                    "restart lock available during verification"
                );
                if stop {
                    resolver.off.store(true, Ordering::Release);
                } else {
                    *resolver.held.lock().unwrap() =
                        read_identity(&resolver.inputs.resolv).unwrap();
                }
            },
        )
        .await;
        assert_eq!(
            resolver.restarts(),
            0,
            "concurrent restart or shutdown wins"
        );
        if stop {
            assert!(matches!(result, Err(BridgeError::Refused(reason)) if reason == CHAIN_IS_OFF));
        } else {
            assert!(result.is_ok());
        }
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
    async fn restart_lock_and_recheck_progress() {
        check_restart_progress(false).await;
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
    async fn restart_shutdown_recheck_progress() {
        check_restart_progress(true).await;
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
    const REQUEST_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

    /// A program check that hangs: the request ends at its own limit, and
    /// neither the next request nor shutdown finds the lock taken.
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
    async fn a_hanging_check_after_a_removal_ends_the_request() {
        use super::*;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("hanging");
        let resolver = ChainResolver::changed_for_test(&path, home.path());
        *resolver.held.lock().unwrap() = read_identity(&resolver.inputs.resolv).unwrap();
        let host = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::io::empty()),
            tokio::io::sink(),
        );
        assert!(!resolver.needs_restart().unwrap());
        resolver.stop(&host, resolver.generation()).await;
        // The check stays stuck until this test lets it go, after the request.
        let (_gate, entered, release) = super::super::checked_executable::arm_verify_gate(&path);
        let limit = std::time::Duration::from_millis(50);
        let result = resolver.before(&host, limit).await;
        assert!(matches!(result, Err(BridgeError::Timeout)));
        assert!(resolver.restart.try_lock().is_ok(), "shutdown can go on");
        entered
            .recv_timeout(REQUEST_LIMIT)
            .expect("the check began");
        release.send(()).unwrap();
        assert!(
            resolver.needs_restart().unwrap(),
            "the next one tries again"
        );
    }

    use super::{read_identity, ResolverIdentity};

    #[test]
    fn chain_restart_uses_spawn_path_allow() {
        let src = include_str!("chain_resolver.rs");
        let production = src.split("mod tests").next().unwrap();
        assert!(
            production.contains("ProviderBridge::spawn_path_allow_with("),
            "deleting the restart's spawn_path_allow turns this red"
        );
        assert!(
            production.contains("let attach_resolver = false;"),
            "the restart must pass attach_resolver false"
        );
        assert!(
            production.contains("fn record_accepted"),
            "deleting the accepted-Init record turns this red"
        );
        assert!(
            production.contains("self.inputs.config"),
            "the restart must clone the accepted config"
        );
        let bridge = include_str!("bridge.rs");
        let follow = bridge
            .split("fn accept_following_init")
            .nth(1)
            .expect("accept_following_init");
        let follow = follow.split("\n    pub async fn request").next().unwrap();
        assert_eq!(
            follow.matches("ProviderRequest::Init").count(),
            2,
            "the second Init tries once more, then returns the name"
        );
        assert!(
            follow.contains("chain_resolver_changed"),
            "a second change is refused by name"
        );
        assert!(
            !production.contains("ProviderBridge::spawn("),
            "a plain spawn is a wider fence"
        );
    }

    #[test]
    fn resolver_identity_is_absent_or_the_file_and_rename_changes_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resolv.conf");
        assert_eq!(read_identity(&path), Ok(ResolverIdentity::Absent));
        std::fs::write(&path, b"nameserver 127.0.0.1\n").unwrap();
        let ResolverIdentity::File { ino: first, .. } = read_identity(&path).unwrap() else {
            panic!("a present file has a device and inode");
        };
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read_identity(&link), read_identity(&path));
        let next = dir.path().join("resolv.next");
        std::fs::write(&next, b"nameserver 127.0.0.2\n").unwrap();
        std::fs::rename(&next, &path).unwrap();
        let ResolverIdentity::File { ino: second, .. } = read_identity(&path).unwrap() else {
            panic!("the renamed file is present");
        };
        assert_ne!(first, second, "rename replaces the inode");
        assert_eq!(read_identity(&link), read_identity(&path));
    }

    /// A refresh folds into the saved config only when one Init gives a fresh
    /// helper what the live helper holds; anything else is replayed.
    #[test]
    fn a_chain_refresh_folds_only_when_one_init_can_hold_it() {
        use super::refreshed_extra;
        use serde_json::json;
        let network = json!({"id": "net"});
        let protected = json!({
            "protected_content_runtime_issuer": "0xaa",
            "protected_content_network": network,
            "kept": 1,
        });
        // Issuer only: the network stays, the issuer is the new one.
        let issuer_only = json!({"extra": {"protected_content_runtime_issuer": "0xbb"}});
        assert_eq!(
            refreshed_extra(&protected, &issuer_only),
            Some(json!({
                "protected_content_runtime_issuer": "0xbb",
                "protected_content_network": network,
                "kept": 1,
            }))
        );
        // Without a protected network, an Init naming no issuer folds as a
        // cleared issuer.
        assert_eq!(
            refreshed_extra(
                &json!({"protected_content_runtime_issuer": "0xaa"}),
                &json!({"extra": {}})
            ),
            Some(json!({}))
        );
        // A cleared issuer beside a protected network: no single fresh Init
        // holds that, so it is replayed.
        assert_eq!(refreshed_extra(&protected, &json!({"extra": {}})), None);
        // A flat Init, `networks`, `operator_settings` or another key are
        // replayed as sent.
        assert_eq!(
            refreshed_extra(&protected, &json!({"base_path": "/x"})),
            None
        );
        for named in [
            json!({"networks": [network]}),
            json!({"operator_settings": {"a": 1}}),
            json!({"node_supervisor": null}),
        ] {
            assert_eq!(refreshed_extra(&json!({}), &json!({"extra": named})), None);
        }
        // Saved full networks beside a refreshed protected network are
        // ambiguous to a fresh helper.
        let adds_protected = json!({"extra": {
            "protected_content_runtime_issuer": "0xaa",
            "protected_content_network": network,
        }});
        assert_eq!(
            refreshed_extra(&json!({"networks": [network]}), &adds_protected),
            None
        );
        // chain-provider also reads a top-level `networks` beside `extra`.
        assert_eq!(
            refreshed_extra(&json!({}), &json!({"extra": {}, "networks": [network]})),
            None
        );
    }

    /// One log keeps every Init that does not fold, in the order the helper
    /// took it, whichever kind comes first; past the bound it is marked
    /// overflowed and keeps no more.
    #[test]
    fn the_init_log_keeps_order_and_its_bound() {
        use super::{InitLog, ProviderConfig, MAX_REPLAYED_INITS};
        use serde_json::json;
        let log = |extra| InitLog {
            first: ProviderConfig {
                extra,
                ..ProviderConfig::default()
            },
            rest: Vec::new(),
            overflowed: false,
        };
        let raw_kept = json!({"extra": {"operator_settings": {}}});
        let typed_issuer = serde_json::to_value(ProviderConfig {
            extra: json!({"protected_content_runtime_issuer": "0xbb"}),
            ..ProviderConfig::default()
        })
        .unwrap();
        // A raw Init that is kept, then a typed Init that alone would fold:
        // the typed one is kept after it.
        let mut first = log(json!({}));
        first.push(&raw_kept);
        first.push(&typed_issuer);
        assert_eq!(first.rest, vec![raw_kept.clone(), typed_issuer.clone()]);
        assert_eq!(first.first.extra, json!({}));
        // The reverse: the typed issuer folds, the raw one is kept.
        let mut second = log(json!({}));
        second.push(&typed_issuer);
        second.push(&raw_kept);
        assert_eq!(
            second.first.extra,
            json!({"protected_content_runtime_issuer": "0xbb"})
        );
        assert_eq!(second.rest, vec![raw_kept.clone()]);
        // A typed Init that cannot fold is kept before a raw one.
        let typed_kept = serde_json::to_value(ProviderConfig {
            extra: json!({"operator_settings": {}}),
            ..ProviderConfig::default()
        })
        .unwrap();
        let raw_issuer = json!({"extra": {"protected_content_runtime_issuer": "0xcc"}});
        let mut third = log(json!({}));
        third.push(&typed_kept);
        third.push(&raw_issuer);
        assert_eq!(third.rest, vec![typed_kept, raw_issuer]);
        // The bound.
        let mut full = log(json!({}));
        for _ in 0..=MAX_REPLAYED_INITS {
            full.push(&raw_kept);
        }
        assert_eq!(full.rest.len(), MAX_REPLAYED_INITS);
        assert!(full.overflowed);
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
    mod restart {
        use super::super::{
            set_resolv_override, BridgeError, ChainHelper, CheckedExecutable, ProviderAuthority,
            ProviderBridge, ProviderConfig, RestartFailure, CHAIN_IS_OFF, CHAIN_RESOLVER_CHANGED,
            RETRY_PAUSE,
        };
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use std::sync::Arc;

        fn tests_lock() -> &'static tokio::sync::Mutex<()> {
            static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            &LOCK
        }

        struct ClearOverride;
        impl Drop for ClearOverride {
            fn drop(&mut self) {
                set_resolv_override(None);
                super::super::clear_resolv_swap_after_open();
            }
        }

        #[test]
        fn resolver_test_hooks_stay_on_the_arming_thread_and_path() {
            use super::super::{
                arm_race_before_record, arm_race_restart, arm_refused_replay,
                arm_resolv_swap_after_open, replay_config, resolv_override, swap_resolv_after_open,
                take_race_before_record, take_race_restart,
            };
            let home = tempfile::tempdir().unwrap();
            let resolv = home.path().join("resolv.conf");
            let other = home.path().join("other.conf");
            for path in [&resolv, &other] {
                std::fs::write(path, b"old").unwrap();
                std::fs::write(path.with_extension("next"), b"new").unwrap();
            }
            let _guard = ClearOverride;
            set_resolv_override(Some(resolv.clone()));
            arm_resolv_swap_after_open(&resolv);
            arm_race_restart();
            arm_race_before_record();
            arm_refused_replay();
            let config = serde_json::json!({"fixture": true});
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        assert_eq!(resolv_override(), None);
                        swap_resolv_after_open(&resolv);
                        assert!(!take_race_restart());
                        assert!(!take_race_before_record());
                        assert_eq!(replay_config(&config), config);
                    })
                    .join()
                    .unwrap();
            });
            assert_eq!(resolv_override(), Some(resolv.clone()));
            assert!(take_race_restart());
            assert!(take_race_before_record());
            assert_ne!(replay_config(&config), config);
            assert_eq!(replay_config(&config), config);
            swap_resolv_after_open(&other);
            assert_eq!(std::fs::read(&other).unwrap(), b"old");
            assert!(other.with_extension("next").exists());
            assert_eq!(std::fs::read(&resolv).unwrap(), b"old");
            swap_resolv_after_open(&resolv);
            assert_eq!(std::fs::read(&resolv).unwrap(), b"new");
            assert!(!resolv.with_extension("next").exists());
            // The hook is consumed once, even if another replacement appears.
            std::fs::write(resolv.with_extension("next"), b"later").unwrap();
            swap_resolv_after_open(&resolv);
            assert_eq!(std::fs::read(&resolv).unwrap(), b"new");
        }

        #[test]
        fn resolver_swap_is_cleared_on_unwind() {
            let home = tempfile::tempdir().unwrap();
            let resolv = home.path().join("resolv.conf");
            std::fs::write(&resolv, b"old").unwrap();
            std::fs::write(resolv.with_extension("next"), b"new").unwrap();
            let result = std::panic::catch_unwind(|| {
                let _guard = ClearOverride;
                set_resolv_override(Some(resolv.clone()));
                super::super::arm_resolv_swap_after_open(&resolv);
                panic!("fixture unwind");
            });
            assert!(result.is_err());
            assert_eq!(super::super::resolv_override(), None);
            super::super::swap_resolv_after_open(&resolv);
            assert_eq!(std::fs::read(&resolv).unwrap(), b"old");
            assert!(resolv.with_extension("next").exists());
        }

        fn chain_binary() -> PathBuf {
            let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../target/provider-fence-tests/debug/chain-provider");
            assert!(
                binary.is_file(),
                "chain-provider is not at {}. Run `just prepare-providers` before this row.",
                binary.display()
            );
            binary
        }

        fn authority() -> ProviderAuthority {
            let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
                "../../../../../capsules/chain-provider/capsule.json"
            ))
            .unwrap();
            manifest.authority.unwrap()
        }

        fn pinned(path: &Path, data: &Path) -> CheckedExecutable {
            pin_from(path, data, path)
        }

        fn pin_from(path: &Path, data: &Path, source: &Path) -> CheckedExecutable {
            use sha2::{Digest, Sha256};
            let digest = hex::encode(Sha256::digest(std::fs::read(source).unwrap()));
            CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
                .unwrap()
                .with_home_data_dir(data)
        }

        fn admit_fixture(pin: CheckedExecutable) -> CheckedExecutable {
            pin.with_chain_restart_check(|data, path, original| {
                assert_eq!(original, &authority());
                // The fixture release always names the original bytes, even
                // if the private copy changed before spawn verification.
                Ok(pin_from(path, data, &chain_binary()))
            })
        }

        struct Started {
            bridge: Arc<ProviderBridge>,
            resolv: PathBuf,
            _home: tempfile::TempDir,
            _guard: ClearOverride,
        }

        async fn start(resolv_body: Option<&[u8]>) -> Started {
            let home = tempfile::tempdir().unwrap();
            let data = home.path().join("data");
            std::fs::create_dir(&data).unwrap();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
            let resolv = home.path().join("resolv.conf");
            if let Some(body) = resolv_body {
                std::fs::write(&resolv, body).unwrap();
            }
            set_resolv_override(Some(resolv.clone()));
            let bridge = ProviderBridge::spawn_path_allow(
                "chain-provider",
                &authority(),
                &admit_fixture(pinned(&chain_binary(), &data)),
                &data,
                ProviderConfig {
                    base_path: data.display().to_string(),
                    ..ProviderConfig::default()
                },
            )
            .await
            .unwrap_or_else(|err| panic!("chain start failed: {err}"));
            Started {
                bridge: Arc::clone(bridge.bridge()),
                resolv,
                _home: home,
                _guard: ClearOverride,
            }
        }

        async fn networks(bridge: &ProviderBridge) -> Result<serde_json::Value, BridgeError> {
            bridge
                .send_raw(&serde_json::json!({"op": "networks"}))
                .await
        }

        fn replace_by_rename(path: &Path, body: &[u8]) {
            let next = path.with_extension("next");
            std::fs::write(&next, body).unwrap();
            std::fs::rename(&next, path).unwrap();
        }

        /// Absent at start, then the file appears, then a rename. Each observed
        /// identity restarts once. The dispatch that sees the change is
        /// answered by the replacement.
        #[tokio::test]
        async fn chain_resolver_rename_and_absent_start_restart_once() {
            let _lock = tests_lock().lock().await;
            let started = start(None).await;
            let first = networks(&started.bridge).await.unwrap();
            assert_eq!(first["status"], "ok", "{first}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 0);
            std::fs::write(&started.resolv, b"nameserver 127.0.0.1\n").unwrap();
            let changed = networks(&started.bridge).await.unwrap();
            assert_eq!(changed["status"], "ok", "{changed}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let again = networks(&started.bridge).await.unwrap();
            assert_eq!(again["status"], "ok", "{again}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
            let renamed = networks(&started.bridge).await.unwrap();
            assert_eq!(renamed["status"], "ok", "{renamed}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 2);
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 2);
            started.bridge.shutdown().await.unwrap();
        }

        /// The owner withdraws an address: the open request ends with its
        /// connection, and one clean helper answers what is still allowed.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn ending_chain_requests_replaces_the_helper_once() {
            let _lock = tests_lock().lock().await;
            let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", source.local_addr().unwrap());
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let row = |id: &str, url: &str| {
                serde_json::json!({"id":id, "display_name":id, "kind":"evm_json_rpc", "chain_id":1,
                    "native_symbol":"T", "provider":"operator", "mainnet":false, "rpc_url":url})
            };
            let init = serde_json::json!({"op":"init", "config":{"networks":[row("slow", &url)]}});
            let ready = started.bridge.send_raw(&init).await.unwrap();
            assert_eq!(ready["status"], "ok", "{ready}");
            let named = started.bridge.chain_addresses(Some("slow"));
            assert_eq!(named, started.bridge.chain_addresses(None));
            assert_eq!(named, [url]);
            assert!(started.bridge.chain_addresses(Some("other")).is_empty());

            let (first, late) = (ChainHelper::default(), ChainHelper::default());
            let ask = |helper: &ChainHelper| {
                let (bridge, helper) = (Arc::clone(&started.bridge), helper.clone());
                let request = serde_json::json!({"op":"block_number", "network":"slow"});
                tokio::spawn(async move { helper.note(bridge.send_raw(&request)).await })
            };
            let (open, second) = (ask(&first), ask(&late));
            let (mut held, _) = tokio::time::timeout(super::REQUEST_LIMIT, source.accept())
                .await
                .unwrap()
                .unwrap();
            let both_noted = async {
                while first.generation().is_none() || late.generation().is_none() {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(super::REQUEST_LIMIT, both_noted)
                .await
                .unwrap();
            // One that was never sent has no helper to end.
            started
                .bridge
                .end_chain_requests(&ChainHelper::default())
                .await;
            assert!(!open.is_finished());
            started.bridge.end_chain_requests(&first).await;
            assert!(open.await.unwrap().is_err());
            assert!(second.await.unwrap().is_err());
            // The kernel closed the helper's connection: the read reaches its end.
            let mut sent = Vec::new();
            let ended = tokio::io::AsyncReadExt::read_to_end(&mut held, &mut sent);
            tokio::time::timeout(super::REQUEST_LIMIT, ended)
                .await
                .unwrap()
                .unwrap();
            // Nothing runs now. The next request starts one helper for all.
            assert_eq!(started.bridge.chain_resolver_restarts(), 0);
            let (after, same) = tokio::join!(networks(&started.bridge), networks(&started.bridge));
            let after = after.unwrap();
            assert_eq!(after["data"]["networks"][0]["id"], "slow", "{after}");
            assert_eq!(same.unwrap(), after);
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            // The same removal reaches a second request late. Its helper is
            // gone already, so the new one keeps running.
            let running = started.bridge.chain_helper_pid().await.unwrap();
            started.bridge.end_chain_requests(&late).await;
            assert_eq!(networks(&started.bridge).await.unwrap(), after);
            assert_eq!(started.bridge.chain_helper_pid().await, Some(running));
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            assert_eq!(started.bridge.chain_addresses(None).len(), 1);
            // Shutdown ends the helper that runs now, not only the first one.
            started.bridge.shutdown().await.unwrap();
            assert_eq!(unsafe { libc::kill(running, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }

        /// Two dispatches that both see one new identity start one helper.
        /// Neither has sent yet, so both are answered by that helper.
        #[tokio::test]
        async fn chain_resolver_two_dispatches_restart_once() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let warm = networks(&started.bridge).await.unwrap();
            assert_eq!(warm["status"], "ok", "{warm}");
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
            let bridge = Arc::clone(&started.bridge);
            let left = Arc::clone(&bridge);
            let right = Arc::clone(&bridge);
            let (one, two) = tokio::join!(async move { networks(&left).await }, async move {
                networks(&right).await
            },);
            assert_eq!(one.unwrap()["status"], "ok");
            assert_eq!(two.unwrap()["status"], "ok");
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            let after = networks(&bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            bridge.shutdown().await.unwrap();
        }

        /// After shutdown a resolver change does not start chain again.
        #[tokio::test]
        async fn a_resolv_change_after_shutdown_leaves_chain_off() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let warm = networks(&started.bridge).await.unwrap();
            assert_eq!(warm["status"], "ok", "{warm}");
            started.bridge.shutdown().await.unwrap();
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
            let after = networks(&started.bridge).await.unwrap_err();
            assert_eq!(after.to_string(), CHAIN_IS_OFF);
            assert_eq!(started.bridge.chain_resolver_restarts(), 0);
        }

        async fn start_copy(
            bind: impl FnOnce(CheckedExecutable) -> CheckedExecutable,
        ) -> (Started, PathBuf) {
            let home = tempfile::tempdir().unwrap();
            let data = home.path().join("data");
            std::fs::create_dir(&data).unwrap();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
            let copy = home.path().join("chain-copy");
            std::fs::copy(chain_binary(), &copy).unwrap();
            std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).unwrap();
            let resolv = home.path().join("resolv.conf");
            std::fs::write(&resolv, b"nameserver 127.0.0.1\n").unwrap();
            let _guard = ClearOverride;
            set_resolv_override(Some(resolv.clone()));
            let started = ProviderBridge::spawn_path_allow(
                "chain-provider",
                &authority(),
                &bind(pinned(&copy, &data)),
                &data,
                ProviderConfig {
                    base_path: data.display().to_string(),
                    ..ProviderConfig::default()
                },
            )
            .await
            .unwrap_or_else(|err| panic!("chain start failed: {err}"));
            let bridge = Arc::clone(started.bridge());
            let warm = networks(&bridge).await.unwrap();
            assert_eq!(warm["status"], "ok", "{warm}");
            (
                Started {
                    bridge,
                    resolv,
                    _home: home,
                    _guard,
                },
                copy,
            )
        }

        async fn assert_restart_refusal(started: Started, expected: &str) {
            let bridge = &started.bridge;
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.9\n");
            let first = networks(bridge).await;
            let attempts = bridge.chain_resolver_restarts();
            let next = networks(bridge).await;
            let final_attempts = bridge.chain_resolver_restarts();
            bridge.shutdown().await.unwrap();
            assert!(
                matches!(&first, Err(BridgeError::Refused(reason)) if reason == expected),
                "{first:?}"
            );
            assert_eq!(attempts, 1);
            assert!(matches!(next, Err(BridgeError::Refused(reason)) if reason == CHAIN_IS_OFF));
            assert_eq!(final_attempts, 1);
        }

        #[tokio::test]
        async fn chain_restart_requires_release_admission() {
            let _lock = tests_lock().lock().await;
            let (started, _) = start_copy(std::convert::identity).await;
            assert_restart_refusal(started, "chain restart requires release admission").await;
        }

        #[tokio::test]
        async fn chain_restart_reports_the_admission_refusal_once() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static CALLS: AtomicUsize = AtomicUsize::new(0);
            refusal_before_preparation(
                |pin| {
                    pin.with_chain_restart_check(|_, _, _| {
                        CALLS.fetch_add(1, Ordering::SeqCst);
                        Err(RestartFailure::Final(
                            "fixture chain member withdrawn".into(),
                        ))
                    })
                },
                "fixture chain member withdrawn",
            )
            .await;
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        }

        #[tokio::test]
        async fn chain_restart_dispatch_reports_the_callback_refusal() {
            let _lock = tests_lock().lock().await;
            let (started, _) = start_copy(|pin| {
                pin.with_chain_restart_check(|_, _, _| {
                    Err(RestartFailure::Final("chain release withdrawn".into()))
                })
            })
            .await;
            assert_restart_refusal(started, "chain release withdrawn").await;
        }

        #[test]
        fn chain_restart_accepts_the_resolved_home_of_a_symlinked_pin() {
            let home = tempfile::tempdir().unwrap();
            let data = home.path().join("data");
            let alias = home.path().join("alias");
            std::fs::create_dir(&data).unwrap();
            std::os::unix::fs::symlink(&data, &alias).unwrap();
            let path = alias.join("chain-provider");
            std::fs::write(&path, b"original").unwrap();
            let pin = pinned(&path, &alias)
                .with_chain_restart_check(|data, path, _| Ok(pinned(path, data)));
            let resolved = alias.canonicalize().unwrap();
            pin.duplicate()
                .recheck_chain_restart(&resolved, &authority())
                .unwrap();
            assert!(matches!(
                pin.recheck_chain_restart(home.path(), &authority()),
                Err(RestartFailure::Final(reason))
                    if reason == "chain restart Home differs from the original Home"
            ));
        }

        #[test]
        fn chain_restart_binds_path_home_and_digest() {
            let home = tempfile::tempdir().unwrap();
            let data = home.path();
            let path = data.join("chain-provider");
            std::fs::write(&path, b"original").unwrap();
            let pin = pinned(&path, data);
            let check = |callback| {
                pin.duplicate()
                    .with_chain_restart_check(callback)
                    .duplicate()
                    .recheck_chain_restart(data, &authority())
            };
            check(|data, path, _| Ok(pinned(path, data))).unwrap();
            assert!(check(|data, path, _| Ok(pin_from(&data.join("other"), data, path))).is_err());
            assert!(check(|data, path, _| Ok(pinned(path, &data.join("other")))).is_err());
            std::fs::write(&path, b"replacement").unwrap();
            assert!(check(|data, path, _| Ok(pinned(path, data))).is_err());
        }

        // Even when preparation would fail, admission owns the first refusal.
        async fn refusal_before_preparation(
            bind: impl FnOnce(CheckedExecutable) -> CheckedExecutable,
            expected: &str,
        ) {
            let _lock = tests_lock().lock().await;
            let home = tempfile::tempdir().unwrap();
            let data = home.path();
            let resolv = data.join("resolv.conf");
            let _guard = ClearOverride;
            set_resolv_override(Some(resolv.clone()));
            let resolver = super::super::ChainResolver::prepare(
                "chain-provider",
                &authority(),
                &bind(CheckedExecutable::for_test(&data.join("absent"))),
                data,
                &ProviderConfig::default(),
                None,
            );
            let host = ProviderBridge::from_io(
                tokio::io::BufReader::new(tokio::io::empty()),
                tokio::io::sink(),
            );
            replace_by_rename(&resolv, b"nameserver 127.0.0.9\n");
            for reason in [expected, CHAIN_IS_OFF] {
                let Some(BridgeError::Refused(actual)) = resolver
                    .before(&host, std::time::Duration::from_secs(30))
                    .await
                    .err()
                else {
                    panic!("expected a restart refusal");
                };
                assert_eq!(actual, reason);
                assert!(resolver.live().is_none());
                assert_eq!(resolver.restarts(), 1);
            }
        }

        #[tokio::test]
        async fn chain_restart_checks_admission_before_preparation() {
            refusal_before_preparation(
                std::convert::identity,
                "chain restart requires release admission",
            )
            .await;
        }

        /// A start that fails after the identity changed does not try again.
        /// Later dispatches name chain as off.
        #[tokio::test]
        async fn chain_resolver_failed_restart_leaves_chain_off() {
            let _lock = tests_lock().lock().await;
            let (started, copy) = start_copy(admit_fixture).await;
            let Started {
                bridge,
                resolv,
                _home: home,
                _guard,
            } = started;
            let aside = home.path().join("chain-aside");
            std::fs::rename(&copy, &aside).unwrap();
            std::fs::write(&copy, b"not-the-helper").unwrap();
            replace_by_rename(&resolv, b"nameserver 127.0.0.9\n");
            let failed = networks(&bridge).await.unwrap_err();
            assert_eq!(failed.to_string(), CHAIN_IS_OFF);
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            replace_by_rename(&resolv, b"nameserver 127.0.0.8\n");
            let still = networks(&bridge).await.unwrap_err();
            assert_eq!(still.to_string(), CHAIN_IS_OFF);
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            bridge.shutdown().await.unwrap();
        }

        /// The reasons the log gives for the starts that failed.
        #[derive(Clone, Default)]
        struct LoggedReasons(Arc<std::sync::Mutex<Vec<String>>>);

        impl tracing::field::Visit for LoggedReasons {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "error" {
                    self.0.lock().unwrap().push(format!("{value:?}"));
                }
            }
        }

        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LoggedReasons {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                event.record(&mut self.clone());
            }
        }

        /// The first restart finds no room for the program's private copy. Its
        /// reason is in the log, no request starts another one during the
        /// pause, and the first request after it is answered by a helper that
        /// holds every accepted setting.
        #[tokio::test]
        async fn a_failed_chain_restart_is_tried_again_after_a_pause() {
            use std::time::{Duration, Instant};
            use tracing_subscriber::prelude::*;
            let _lock = tests_lock().lock().await;
            let (started, _) = start_copy(|pin| admit_fixture(pin).require_private_copy()).await;
            let bridge = &started.bridge;
            let resolver = bridge.chain_resolver().unwrap();
            let start_from = |from| *resolver.ended.lock().unwrap() = Some(from);
            // The setting reaches a replacement, never the first helper.
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
            assert_eq!(networks(bridge).await.unwrap()["status"], "ok");
            let url = "http://127.0.0.1:9";
            let init = serde_json::json!({"op":"init", "config":{"networks":[{"id":"late",
                "display_name":"Late", "kind":"evm_json_rpc", "chain_id":1, "native_symbol":"T",
                "provider":"operator", "mainnet":false, "rpc_url":url}]}});
            let ready = bridge.send_raw(&init).await.unwrap();
            assert_eq!(ready["status"], "ok", "{ready}");
            assert_eq!(bridge.chain_addresses(Some("late")), [url]);
            assert_eq!(bridge.chain_resolver_restarts(), 1);

            let copies = started._home.path().join("data/provider-copies");
            let aside = started._home.path().join("copies-aside");
            std::fs::rename(&copies, &aside).unwrap();
            std::fs::write(&copies, b"no room for a copy").unwrap();
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.3\n");
            let reasons = LoggedReasons::default();
            let logged = tracing_subscriber::registry().with(reasons.clone());
            let logged = crate::isolated_test_subscriber::with_isolated_test_subscriber(logged);
            let begun = Instant::now();
            let failed = networks(bridge).await.unwrap_err();
            drop(logged);
            assert_eq!(failed.to_string(), CHAIN_IS_OFF);
            assert_eq!(bridge.chain_resolver_restarts(), 2);
            assert_eq!(bridge.chain_helper_pid().await, None);
            assert_eq!(
                *reasons.0.lock().unwrap(),
                ["provider copy directory has unsafe ownership or permissions"]
            );
            // The owner is asked about the addresses the next helper will use.
            assert_eq!(bridge.chain_addresses(Some("late")), [url]);

            // The cause is gone. Until the pause is over nothing is started.
            std::fs::remove_file(&copies).unwrap();
            std::fs::rename(&aside, &copies).unwrap();
            let from = resolver.ended.lock().unwrap().unwrap();
            assert!(from >= begun + RETRY_PAUSE, "a failed start has a pause");
            start_from(begun + Duration::from_secs(3600));
            let early = networks(bridge).await.unwrap_err();
            assert_eq!(early.to_string(), CHAIN_IS_OFF);
            assert_eq!(bridge.chain_resolver_restarts(), 2);

            start_from(begun);
            let answer = networks(bridge)
                .await
                .unwrap_or_else(|err| panic!("not tried again: {err}"));
            assert_eq!(answer["data"]["networks"][0]["id"], "late", "{answer}");
            assert_eq!(bridge.chain_addresses(Some("late")), [url]);
            assert_eq!(networks(bridge).await.unwrap(), answer);
            assert_eq!(bridge.chain_resolver_restarts(), 3);

            // Home is ending: a request after that starts nothing.
            bridge.shutdown().await.unwrap();
            start_from(begun);
            let after = networks(bridge).await.unwrap_err();
            assert_eq!(after.to_string(), CHAIN_IS_OFF);
            assert_eq!(bridge.chain_resolver_restarts(), 3);
        }

        /// The release check cannot open Home's folder, or a file of the
        /// release in it. That ends no more than this start: the reason is in
        /// the log, and the first request after the pause is answered.
        #[tokio::test]
        async fn a_release_check_that_cannot_read_is_asked_again_after_a_pause() {
            use std::time::{Duration, Instant};
            use tracing_subscriber::prelude::*;
            let _lock = tests_lock().lock().await;
            for (unread, reason) in [
                ("data", "chain restart cannot open Home: "),
                ("data/release", "release cannot be read: "),
            ] {
                let (started, _) = start_copy(|pin| {
                    pin.with_chain_restart_check(|data, path, _| {
                        std::fs::read(data.join("release")).map_err(|error| {
                            RestartFailure::Retry(format!("release cannot be read: {error}"))
                        })?;
                        Ok(pin_from(path, data, &chain_binary()))
                    })
                })
                .await;
                let bridge = &started.bridge;
                let resolver = bridge.chain_resolver().unwrap();
                let home = started._home.path();
                std::fs::write(home.join("data/release"), b"signed").unwrap();
                std::fs::rename(home.join(unread), home.join("aside")).unwrap();
                replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
                let reasons = LoggedReasons::default();
                let logged = tracing_subscriber::registry().with(reasons.clone());
                let logged = crate::isolated_test_subscriber::with_isolated_test_subscriber(logged);
                let failed = networks(bridge).await.unwrap_err();
                drop(logged);
                assert_eq!(failed.to_string(), CHAIN_IS_OFF, "{unread}");
                assert_eq!(bridge.chain_resolver_restarts(), 1, "{unread}");
                let logged = reasons.0.lock().unwrap().join("\n");
                assert!(logged.starts_with(reason), "{unread}: {logged}");

                // It can be read again. The pause still holds, then it is over.
                std::fs::rename(home.join("aside"), home.join(unread)).unwrap();
                let begun = Instant::now();
                *resolver.ended.lock().unwrap() = Some(begun + Duration::from_secs(3600));
                let early = networks(bridge).await.unwrap_err();
                assert_eq!(early.to_string(), CHAIN_IS_OFF, "{unread}");
                assert_eq!(bridge.chain_resolver_restarts(), 1, "{unread}");
                *resolver.ended.lock().unwrap() = Some(begun);
                let answer = networks(bridge).await;
                assert_eq!(bridge.chain_resolver_restarts(), 2, "{unread}: {answer:?}");
                bridge.shutdown().await.unwrap();
                assert_eq!(answer.unwrap()["status"], "ok", "{unread}");
            }
        }

        /// Where another start cannot differ, chain is off after the pause too.
        #[tokio::test]
        async fn a_chain_restart_refused_for_good_is_not_tried_again() {
            let _lock = tests_lock().lock().await;
            for cause in ["release check", "program", "too many Inits", "refused Init"] {
                let (started, copy) = start_copy(|pin| match cause {
                    "release check" => pin,
                    _ => admit_fixture(pin),
                })
                .await;
                let bridge = &started.bridge;
                let resolver = bridge.chain_resolver().unwrap();
                match cause {
                    "program" => {
                        std::fs::remove_file(&copy).unwrap();
                        std::fs::write(&copy, b"not-the-helper").unwrap();
                    }
                    "too many Inits" => resolver.log().overflowed = true,
                    "refused Init" => {
                        let kept = bridge.send_raw(&kept_protected_init()).await.unwrap();
                        assert_eq!(kept["status"], "ok", "{kept}");
                        super::super::arm_refused_replay();
                    }
                    _ => {}
                }
                replace_by_rename(&started.resolv, b"nameserver 127.0.0.9\n");
                assert!(networks(bridge).await.is_err(), "{cause}");
                assert_eq!(bridge.chain_resolver_restarts(), 1, "{cause}");
                *resolver.ended.lock().unwrap() = Some(std::time::Instant::now());
                let after = networks(bridge).await;
                bridge.shutdown().await.unwrap();
                assert!(
                    matches!(&after, Err(BridgeError::Refused(reason)) if reason == CHAIN_IS_OFF),
                    "{cause}: {after:?}"
                );
                assert_eq!(bridge.chain_resolver_restarts(), 1, "{cause}");
            }
        }

        fn issuer_hex() -> String {
            let key = ed25519_dalek::SigningKey::from_bytes(&[0x42; 32]);
            format!("0x{}", hex::encode(key.verifying_key().to_bytes()))
        }

        /// Product settings live in a fixture file: the generic Runtime names
        /// no product.
        fn second_init_settings() -> serde_json::Value {
            let text = std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/chain-second-init.json"
            ))
            .unwrap();
            serde_json::from_str(&text.replace("__ISSUER__", &issuer_hex())).unwrap()
        }

        fn protected_config() -> ProviderConfig {
            ProviderConfig {
                extra: second_init_settings(),
                ..ProviderConfig::default()
            }
        }

        fn esc_name(value: &serde_json::Value) -> String {
            value["data"]["networks"]
                .as_array()
                .and_then(|nets| nets.iter().find(|net| net["id"] == "esc-mainnet"))
                .and_then(|net| net["display_name"].as_str())
                .unwrap_or("")
                .to_string()
        }

        /// The last Ok Init is what the restarted helper receives.
        #[tokio::test]
        async fn protected_settings_survive_a_resolv_replacement() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let before = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&before), "Elastos Smart Chain", "{before}");
            let applied = started
                .bridge
                .accept_following_init(protected_config())
                .await
                .unwrap();
            assert!(
                matches!(
                    applied,
                    super::super::super::bridge::ProviderResponse::Ok { .. }
                ),
                "{applied:?}"
            );
            let armed = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&armed), "Protected ESC", "{armed}");
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.2\n");
            let changed = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&changed), "Protected ESC", "{changed}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&after), "Protected ESC", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        fn base_restart_settings() -> serde_json::Value {
            let text = std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/chain-base-restart.json"
            ))
            .unwrap();
            serde_json::from_str(&text.replace("__ISSUER__", &issuer_hex())).unwrap()
        }

        struct OperatorEnv {
            base: Option<String>,
            bitcoin: Option<String>,
        }

        impl OperatorEnv {
            fn set(base: &str, bitcoin: &str) -> Self {
                let previous = Self {
                    base: std::env::var("BASE_RPC_URL").ok(),
                    bitcoin: std::env::var("BITCOIN_REST_URL").ok(),
                };
                std::env::set_var("BASE_RPC_URL", base);
                std::env::set_var("BITCOIN_REST_URL", bitcoin);
                previous
            }
        }

        impl Drop for OperatorEnv {
            fn drop(&mut self) {
                restore_env("BASE_RPC_URL", self.base.as_deref());
                restore_env("BITCOIN_REST_URL", self.bitcoin.as_deref());
            }
        }

        fn restore_env(key: &str, value: Option<&str>) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }

        struct Hits {
            port: u16,
            hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
            stop: std::sync::mpsc::Sender<()>,
            done: std::sync::mpsc::Receiver<std::io::Result<()>>,
            worker: Option<std::thread::JoinHandle<()>>,
        }

        impl Drop for Hits {
            fn drop(&mut self) {
                let _ = self.stop.send(());
                // A read and two writes each have a 2 s bound. Allow those
                // operations plus a margin, then join only a finished thread.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
                let result = self.done.recv_timeout(std::time::Duration::from_secs(7));
                let worker = self.worker.take().unwrap();
                while !worker.is_finished() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let joined = worker.is_finished() && worker.join().is_ok();
                if !std::thread::panicking() {
                    assert!(joined, "chain stub worker failed to stop: {result:?}");
                    result
                        .unwrap()
                        .expect("chain stub accept/read/write failed");
                }
            }
        }

        fn accept_before(
            mut accept: impl FnMut() -> std::io::Result<std::net::TcpStream>,
            stop: &std::sync::mpsc::Receiver<()>,
            timeout: std::time::Duration,
        ) -> std::io::Result<Option<std::net::TcpStream>> {
            let deadline = std::time::Instant::now() + timeout;
            loop {
                match stop.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    _ => return Ok(None),
                }
                if std::time::Instant::now() >= deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "chain stub client did not connect before accept deadline",
                    ));
                }
                match accept() {
                    Ok(socket) => return Ok(Some(socket)),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        match stop.recv_timeout(std::time::Duration::from_millis(10)) {
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            _ => return Ok(None),
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
        }

        #[test]
        fn chain_stub_missing_client_has_a_deadline() {
            let (_stop, receiver) = std::sync::mpsc::channel();
            // A client that never connects leaves nonblocking accept at WouldBlock.
            let error = accept_before(
                || Err(std::io::ErrorKind::WouldBlock.into()),
                &receiver,
                std::time::Duration::from_millis(50),
            )
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
            assert!(error.to_string().contains("client did not connect"));
        }

        #[test]
        fn chain_stub_drop_cancels_idle_accept() {
            drop(Hits::serve());
        }

        impl Hits {
            fn serve() -> Self {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let port = listener.local_addr().unwrap().port();
                let (stop, cancelled) = std::sync::mpsc::channel();
                let (finished, done) = std::sync::mpsc::channel();
                let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let record = std::sync::Arc::clone(&hits);
                let worker = std::thread::spawn(move || {
                    let result = (|| -> std::io::Result<()> {
                        for _ in 0..64 {
                            let Some(mut sock) = accept_before(
                                || listener.accept().map(|(socket, _)| socket),
                                &cancelled,
                                std::time::Duration::from_secs(10),
                            )?
                            else {
                                return Ok(());
                            };
                            // Accepted sockets can inherit nonblocking mode on BSD hosts.
                            sock.set_nonblocking(false)?;
                            sock.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
                            sock.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
                            let mut buf = [0u8; 2048];
                            let n = std::io::Read::read(&mut sock, &mut buf)?;
                            let text = String::from_utf8_lossy(&buf[..n]);
                            let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                            record.lock().unwrap().push(path.clone());
                            let body: &[u8] = if text.contains("eth_chainId") {
                                br#"{"jsonrpc":"2.0","id":1,"result":"0x2105"}"#
                            } else if text.contains("eth_blockNumber") {
                                br#"{"jsonrpc":"2.0","id":1,"result":"0x10"}"#
                            } else if path.contains("tip/height") {
                                b"800000"
                            } else if path.contains("tip/hash") {
                                b"0000000000000000000000000000000000000000000000000000000000000001"
                            } else {
                                b"{}"
                            };
                            let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                            std::io::Write::write_all(&mut sock, header.as_bytes())?;
                            std::io::Write::write_all(&mut sock, body)?;
                        }
                        Ok(())
                    })();
                    let _ = finished.send(result);
                });
                Self {
                    port,
                    hits,
                    stop,
                    done,
                    worker: Some(worker),
                }
            }

            fn saw(&self, marker: &str) -> bool {
                self.hits
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|path| path.contains(marker))
            }

            fn clear(&self) {
                self.hits.lock().unwrap().clear();
            }
        }

        fn url_stayed_out(text: &str) {
            assert!(!text.contains("127.0.0.1"), "{text}");
            assert!(!text.contains("/env"), "{text}");
            assert!(!text.contains("/accepted"), "{text}");
            assert!(!text.contains("/btc"), "{text}");
            assert!(!text.contains("/kept"), "{text}");
        }

        async fn status_text(bridge: &ProviderBridge, id: &str) -> String {
            bridge
                .send_raw(&serde_json::json!({"op": "status", "network": id}))
                .await
                .unwrap_or_else(|err| panic!("{id}: {err}"))
                .to_string()
        }

        fn display_name(value: &serde_json::Value, id: &str) -> String {
            value["data"]["networks"]
                .as_array()
                .and_then(|nets| nets.iter().find(|net| net["id"] == id))
                .and_then(|net| net["display_name"].as_str())
                .unwrap_or("")
                .to_string()
        }

        /// First start applies BASE_RPC_URL to the default network. The accepted
        /// network keeps the rpc from its Init, including after a restart that
        /// injects BASE_RPC_URL again. BITCOIN_REST_URL still fills btc-mainnet,
        /// which this Init did not replace.
        #[tokio::test]
        async fn an_accepted_network_keeps_its_rpc_when_base_rpc_url_is_set() {
            let _lock = tests_lock().lock().await;
            let hits = Hits::serve();
            let _env = OperatorEnv::set(
                &format!("http://127.0.0.1:{}/env", hits.port),
                &format!("http://127.0.0.1:{}/btc", hits.port),
            );
            let mut extra = base_restart_settings();
            let id = extra["accepted_id"].as_str().unwrap().to_string();
            let accepted = format!("http://127.0.0.1:{}/accepted", hits.port);
            extra["accepted_rpc_url"] = serde_json::json!(&accepted);
            // The caller names this settings section in the fixture.
            let section = extra["accepted_section"].as_str().unwrap().to_string();
            assert!(
                extra
                    .get(section.as_str())
                    .is_some_and(serde_json::Value::is_object),
                "the Init settings section is missing"
            );
            extra[section.as_str()]["rpc_url"] = serde_json::json!(&accepted);
            let accepted_name = extra["accepted_display_name"].as_str().unwrap().to_string();
            let object = extra.as_object_mut().unwrap();
            object.remove("accepted_id");
            object.remove("accepted_rpc_url");
            object.remove("accepted_display_name");
            object.remove("accepted_section");
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let first = status_text(&started.bridge, &id).await;
            assert!(
                hits.saw("/env"),
                "{first} hits {:?}",
                hits.hits.lock().unwrap()
            );
            url_stayed_out(&first);
            hits.clear();
            let bitcoin = status_text(&started.bridge, "btc-mainnet").await;
            assert!(hits.saw("/btc"), "{bitcoin}");
            url_stayed_out(&bitcoin);
            let applied = started
                .bridge
                .accept_following_init(ProviderConfig {
                    extra,
                    ..ProviderConfig::default()
                })
                .await
                .unwrap();
            assert!(
                matches!(
                    applied,
                    super::super::super::bridge::ProviderResponse::Ok { .. }
                ),
                "{applied:?}"
            );
            let armed = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&armed, &id), accepted_name, "{armed}");
            hits.clear();
            let armed_status = status_text(&started.bridge, &id).await;
            assert!(hits.saw("/accepted"), "{armed_status}");
            assert!(!hits.saw("/env"), "{armed_status}");
            url_stayed_out(&armed_status);
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.7\n");
            let changed = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&changed, &id), accepted_name, "{changed}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&after, &id), accepted_name, "{after}");
            hits.clear();
            let after_status = status_text(&started.bridge, &id).await;
            assert!(hits.saw("/accepted"), "{after_status}");
            assert!(!hits.saw("/env"), "{after_status}");
            url_stayed_out(&after_status);
            hits.clear();
            let bitcoin_after = status_text(&started.bridge, "btc-mainnet").await;
            assert!(hits.saw("/btc"), "{bitcoin_after}");
            url_stayed_out(&bitcoin_after);
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// A bad operator URL does not change the running network list, and
        /// the refused Init is not what a resolv restart starts from.
        #[tokio::test]
        async fn an_invalid_operator_setting_leaves_the_saved_init() {
            let _lock = tests_lock().lock().await;
            let hits = Hits::serve();
            let _env = OperatorEnv::set(
                &format!("http://127.0.0.1:{}/kept", hits.port),
                &format!("http://127.0.0.1:{}/btc", hits.port),
            );
            let started = start(Some(b"nameserver 192.0.2.10\n")).await;
            let first = status_text(&started.bridge, "base-mainnet").await;
            assert!(hits.saw("/kept"), "{first}");
            url_stayed_out(&first);
            let before = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&before, "base-mainnet"), "Base", "{before}");
            let secret = "saved-init-secret-key";
            let refused = started
                .bridge
                .request(super::super::super::bridge::ProviderRequest::Init {
                    config: ProviderConfig {
                        extra: serde_json::json!({
                            "networks": [{
                                "id": "base-mainnet",
                                "display_name": "Should Not Stick",
                                "kind": "evm_json_rpc",
                                "chain_id": 8453,
                                "native_symbol": "ETH",
                                "provider": "test",
                                "mainnet": true,
                                "explorer_url": null,
                                "rpc_url": "https://staged.example.invalid"
                            }],
                            "operator_settings": {
                                "BASE_RPC_URL": format!("http://evil.example/v2/{secret}")
                            }
                        }),
                        ..ProviderConfig::default()
                    },
                })
                .await
                .unwrap();
            let refused_text = format!("{refused:?}");
            assert!(
                matches!(
                    refused,
                    super::super::super::bridge::ProviderResponse::Error { .. }
                ),
                "{refused:?}"
            );
            assert!(!refused_text.contains(secret), "{refused_text}");
            assert!(!refused_text.contains("evil.example"), "{refused_text}");
            let running = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&running, "base-mainnet"), "Base", "{running}");
            assert_eq!(esc_name(&running), "Elastos Smart Chain", "{running}");
            hits.clear();
            let still = status_text(&started.bridge, "base-mainnet").await;
            assert!(hits.saw("/kept"), "{still}");
            assert!(!hits.saw("evil"), "{still}");
            url_stayed_out(&still);
            replace_by_rename(&started.resolv, b"nameserver 192.0.2.11\n");
            hits.clear();
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(display_name(&after, "base-mainnet"), "Base", "{after}");
            assert_eq!(esc_name(&after), "Elastos Smart Chain", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let after_status = status_text(&started.bridge, "base-mainnet").await;
            assert!(hits.saw("/kept"), "{after_status}");
            url_stayed_out(&after_status);
            started.bridge.shutdown().await.unwrap();
        }

        /// The dispatch samples the generation under the restart lock. A
        /// restart in that gap is `chain_resolver_changed`, not a dead process.
        #[tokio::test]
        async fn a_restart_during_dispatch_is_chain_resolver_changed() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 192.0.2.20\n")).await;
            super::super::arm_race_restart();
            let err = networks(&started.bridge)
                .await
                .expect_err("the raced dispatch must be the changed-resolver name");
            let text = err.to_string();
            assert_eq!(text, "chain_resolver_changed");
            started.bridge.shutdown().await.unwrap();
        }

        /// resolv.conf changes after spawn and before Home's second Init.
        /// That Init has not been sent, so it is answered by the replacement
        /// and the protected settings land there.
        #[tokio::test]
        async fn a_change_between_spawn_and_the_second_init_is_tried_once() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.4\n");
            let applied = started
                .bridge
                .accept_following_init(protected_config())
                .await
                .unwrap();
            assert!(
                matches!(
                    applied,
                    super::super::super::bridge::ProviderResponse::Ok { .. }
                ),
                "{applied:?}"
            );
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&after), "Protected ESC", "{after}");
            started.bridge.shutdown().await.unwrap();
        }

        /// A raw chain Init as the Runtime's refresh sends it.
        fn raw_init(extra: serde_json::Value) -> serde_json::Value {
            serde_json::json!({"op": "init", "config": ProviderConfig {
                extra,
                ..ProviderConfig::default()
            }})
        }

        #[tokio::test]
        async fn chain_route_checks_survive_restart() {
            let _lock = tests_lock().lock().await;
            let started = start(None).await;
            let bridge = &started.bridge;
            let saved = bridge.chain_restart_plan().unwrap();
            let row = serde_json::json!({"id":"local", "kind":"bitcoin_rest", "rpc_url":"https://local.test",
                "display_name":"Local BTC", "native_symbol":"BTC", "provider":"operator", "mainnet":false});
            let duplicate = raw_init(serde_json::json!({"networks":[row,row]}));
            let first = bridge.send_raw(&duplicate).await;
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.1\n");
            let second = bridge.send_raw(&duplicate).await;
            bridge.shutdown().await.unwrap();
            let code = "www_chain_routes_refused";
            assert!(matches!(first, Err(BridgeError::Refused(s)) if s == code));
            assert!(matches!(second, Err(BridgeError::Refused(s)) if s == code));
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            assert!(bridge.chain_restart_plan().unwrap() == saved); // Keep settings private.
        }

        fn other_issuer_hex() -> String {
            let key = ed25519_dalek::SigningKey::from_bytes(&[0x43; 32]);
            format!("0x{}", hex::encode(key.verifying_key().to_bytes()))
        }

        /// The chain-refresh row: a raw Init with an issuer and a protected
        /// network, then a raw refresh with a new issuer only, then a
        /// resolver change. The restart Init holds the network and the new
        /// issuer, not the old one, and the restarted helper shows the
        /// protected network, which a fresh helper accepts only beside an
        /// issuer. (The issuer the helper trusts is visible only to a signed
        /// release operation, which this generic crate cannot make; the
        /// restart Init is the observable.)
        #[tokio::test]
        async fn a_chain_refresh_survives_a_resolver_restart() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let first = started
                .bridge
                .send_raw(&serde_json::json!({"op": "init", "config": protected_config()}))
                .await
                .unwrap();
            assert_eq!(first["status"], "ok", "{first}");
            let issuer = other_issuer_hex();
            let refresh = raw_init(serde_json::json!({"protected_content_runtime_issuer": issuer}));
            let refreshed = started.bridge.send_raw(&refresh).await.unwrap();
            assert_eq!(refreshed["status"], "ok", "{refreshed}");
            let (extra, follow, overflowed) = started.bridge.chain_restart_plan().unwrap();
            assert_eq!(extra["protected_content_runtime_issuer"], issuer.as_str());
            assert_ne!(
                extra["protected_content_runtime_issuer"],
                issuer_hex().as_str()
            );
            assert_eq!(
                extra["protected_content_network"]["display_name"],
                "Protected ESC"
            );
            assert!(follow.is_empty() && !overflowed, "{follow:?}");
            let armed = networks(&started.bridge).await.unwrap();
            assert_eq!(esc_name(&armed), "Protected ESC", "{armed}");
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.3\n");
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(esc_name(&after), "Protected ESC", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// A raw Init that names no issuer clears the live helper's issuer
        /// while its protected network stays. No single fresh Init holds that,
        /// so the restart replays the clearing Init after the saved one: the
        /// cleared issuer is not trusted again, and the restarted helper
        /// accepts that sequence and still shows the protected network.
        #[tokio::test]
        async fn a_cleared_issuer_is_not_trusted_after_a_restart() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let first = started
                .bridge
                .send_raw(&serde_json::json!({"op": "init", "config": protected_config()}))
                .await
                .unwrap();
            assert_eq!(first["status"], "ok", "{first}");
            let clear = raw_init(serde_json::json!({}));
            let cleared = started.bridge.send_raw(&clear).await.unwrap();
            assert_eq!(cleared["status"], "ok", "{cleared}");
            let (extra, follow, overflowed) = started.bridge.chain_restart_plan().unwrap();
            assert_eq!(
                extra["protected_content_runtime_issuer"],
                issuer_hex().as_str()
            );
            assert_eq!(
                follow,
                vec![clear["config"].clone()],
                "the clearing Init is replayed"
            );
            assert!(follow[0]["extra"]
                .get("protected_content_runtime_issuer")
                .is_none());
            assert!(!overflowed);
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.4\n");
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(esc_name(&after), "Protected ESC", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// Past the replay bound the next restart fails closed: chain is off,
        /// never a helper missing an Init the live one took.
        #[tokio::test]
        async fn a_follow_up_list_past_its_bound_leaves_chain_off() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let first = started
                .bridge
                .send_raw(&serde_json::json!({"op": "init", "config": protected_config()}))
                .await
                .unwrap();
            assert_eq!(first["status"], "ok", "{first}");
            let clear = raw_init(serde_json::json!({}));
            for _ in 0..=super::super::MAX_REPLAYED_INITS {
                let answer = started.bridge.send_raw(&clear).await.unwrap();
                assert_eq!(answer["status"], "ok", "{answer}");
            }
            let (_, follow, overflowed) = started.bridge.chain_restart_plan().unwrap();
            assert_eq!(follow.len(), super::super::MAX_REPLAYED_INITS);
            assert!(overflowed);
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.6\n");
            let off = networks(&started.bridge).await.unwrap_err();
            assert_eq!(off.to_string(), CHAIN_IS_OFF);
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// A kept Init that is the only source of the protected network:
        /// `operator_settings` stops it folding, so the restart shows the
        /// protected network only if the replay ran.
        fn kept_protected_init() -> serde_json::Value {
            let mut extra = second_init_settings();
            extra["operator_settings"] = serde_json::json!({});
            raw_init(extra)
        }

        /// The replay runs: the restarted helper starts from the spawn Init
        /// and ends in the live state only by replaying the kept Init.
        #[tokio::test]
        async fn a_kept_init_is_replayed_after_a_restart() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let kept = kept_protected_init();
            let answer = started.bridge.send_raw(&kept).await.unwrap();
            assert_eq!(answer["status"], "ok", "{answer}");
            let (extra, rest, overflowed) = started.bridge.chain_restart_plan().unwrap();
            assert!(extra.get("protected_content_network").is_none(), "{extra}");
            assert_eq!(rest, vec![kept["config"].clone()]);
            assert!(!overflowed);
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.7\n");
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(esc_name(&after), "Protected ESC", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// A replayed Init the new helper refuses stops it: chain is off.
        #[tokio::test]
        async fn a_refused_replay_leaves_chain_off() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let answer = started
                .bridge
                .send_raw(&kept_protected_init())
                .await
                .unwrap();
            assert_eq!(answer["status"], "ok", "{answer}");
            super::super::arm_refused_replay();
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.8\n");
            let off = networks(&started.bridge).await.unwrap_err();
            assert_eq!(off.to_string(), CHAIN_IS_OFF);
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let still = networks(&started.bridge).await.unwrap_err();
            assert_eq!(still.to_string(), CHAIN_IS_OFF);
            started.bridge.shutdown().await.unwrap();
        }

        /// A restart between the helper accepting an issuer rotation and its
        /// record: the replacement never held the rotation, so the caller is
        /// told `chain_resolver_changed`, not ok, and the log keeps the issuer
        /// the replacement holds. Sent again, the rotation is recorded.
        #[tokio::test]
        async fn a_restart_before_the_record_is_not_reported_ok() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let first = started
                .bridge
                .send_raw(&serde_json::json!({"op": "init", "config": protected_config()}))
                .await
                .unwrap();
            assert_eq!(first["status"], "ok", "{first}");
            let rotate = raw_init(
                serde_json::json!({"protected_content_runtime_issuer": other_issuer_hex()}),
            );
            super::super::arm_race_before_record();
            let raced = started.bridge.send_raw(&rotate).await.unwrap_err();
            assert_eq!(raced.to_string(), CHAIN_RESOLVER_CHANGED);
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            let (extra, rest, _) = started.bridge.chain_restart_plan().unwrap();
            assert_eq!(
                extra["protected_content_runtime_issuer"],
                issuer_hex().as_str()
            );
            assert!(rest.is_empty(), "{rest:?}");
            let again = started.bridge.send_raw(&rotate).await.unwrap();
            assert_eq!(again["status"], "ok", "{again}");
            let (extra, _, _) = started.bridge.chain_restart_plan().unwrap();
            assert_eq!(
                extra["protected_content_runtime_issuer"],
                other_issuer_hex().as_str()
            );
            started.bridge.shutdown().await.unwrap();
        }

        /// An Init the helper refuses does not become the restart config.
        #[tokio::test]
        async fn a_refused_init_is_not_recorded() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            let refused = started
                .bridge
                .request(super::super::super::bridge::ProviderRequest::Init {
                    config: ProviderConfig {
                        extra: serde_json::json!({"node_supervisor": "operator"}),
                        ..ProviderConfig::default()
                    },
                })
                .await
                .unwrap();
            assert!(
                matches!(
                    refused,
                    super::super::super::bridge::ProviderResponse::Error { .. }
                ),
                "{refused:?}"
            );
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.5\n");
            let after = networks(&started.bridge).await.unwrap();
            assert_eq!(after["status"], "ok", "{after}");
            assert_eq!(esc_name(&after), "Elastos Smart Chain", "{after}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// Replace resolv.conf, then read a wallet balance. The helper answers
        /// that read. The address is not hex, so the row does not call upstream.
        #[tokio::test]
        async fn a_resolv_change_then_a_balance_read_is_answered_once() {
            let _lock = tests_lock().lock().await;
            let started = start(Some(b"nameserver 127.0.0.1\n")).await;
            replace_by_rename(&started.resolv, b"nameserver 127.0.0.3\n");
            let answer = started
                .bridge
                .send_raw(&serde_json::json!({
                    "op": "balance",
                    "network": "esc-mainnet",
                    "address": "0xnot",
                }))
                .await
                .unwrap_or_else(|err| panic!("balance was not answered: {err}"));
            assert_eq!(answer["status"], "error", "{answer}");
            assert_eq!(answer["code"], "invalid_address", "{answer}");
            assert_eq!(started.bridge.chain_resolver_restarts(), 1);
            started.bridge.shutdown().await.unwrap();
        }

        /// The file is replaced after the fence opens it and before the record.
        /// The record is the opened descriptor, so the next read restarts once.
        #[tokio::test]
        async fn a_resolv_file_replaced_between_open_and_record_restarts_once() {
            let _lock = tests_lock().lock().await;
            let home = tempfile::tempdir().unwrap();
            let data = home.path().join("data");
            std::fs::create_dir(&data).unwrap();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
            let resolv = home.path().join("resolv.conf");
            std::fs::write(&resolv, b"nameserver 127.0.0.1\n").unwrap();
            std::fs::write(resolv.with_extension("next"), b"nameserver 127.0.0.2\n").unwrap();
            let _guard = ClearOverride;
            set_resolv_override(Some(resolv.clone()));
            super::super::arm_resolv_swap_after_open(&resolv);
            let started = ProviderBridge::spawn_path_allow(
                "chain-provider",
                &authority(),
                &admit_fixture(pinned(&chain_binary(), &data)),
                &data,
                ProviderConfig {
                    base_path: data.display().to_string(),
                    ..ProviderConfig::default()
                },
            )
            .await
            .unwrap_or_else(|err| panic!("chain start failed: {err}"));
            assert!(!resolv.with_extension("next").exists());
            let bridge = started.bridge();
            let answer = networks(bridge)
                .await
                .unwrap_or_else(|err| panic!("not answered: {err}"));
            assert_eq!(answer["status"], "ok", "{answer}");
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            let again = networks(bridge).await.unwrap();
            assert_eq!(again["status"], "ok", "{again}");
            assert_eq!(bridge.chain_resolver_restarts(), 1);
            bridge.shutdown().await.unwrap();
        }

        /// `chain_resolver_changed` is the generation moving under a call that
        /// already sampled it. A call that has not sent yet does not use it.
        #[tokio::test]
        async fn chain_resolver_changed_is_only_an_in_flight_call() {
            let _lock = tests_lock().lock().await;
            let home = tempfile::tempdir().unwrap();
            let data = home.path().join("data");
            std::fs::create_dir(&data).unwrap();
            let resolver = super::super::ChainResolver::prepare(
                "chain-provider",
                &authority(),
                &pinned(&chain_binary(), &data),
                &data,
                &ProviderConfig::default(),
                None,
            );
            let observed = resolver.generation();
            resolver.bump_generation_for_test();
            let err = resolver.map_transport(observed, Ok(())).unwrap_err();
            assert_eq!(err.to_string(), CHAIN_RESOLVER_CHANGED);
            assert!(resolver
                .map_transport(resolver.generation(), Ok(()))
                .is_ok());
        }

        struct TlsPqEnv {
            base: Option<String>,
            tls_pq: Option<String>,
        }

        impl TlsPqEnv {
            fn capture() -> Self {
                Self {
                    base: std::env::var("BASE_RPC_URL").ok(),
                    tls_pq: std::env::var("ELASTOS_TLS_PQ").ok(),
                }
            }
        }

        impl Drop for TlsPqEnv {
            fn drop(&mut self) {
                restore_env("BASE_RPC_URL", self.base.as_deref());
                restore_env("ELASTOS_TLS_PQ", self.tls_pq.as_deref());
            }
        }

        fn parse_client_hello_supported_groups(body: &[u8]) -> Option<Vec<u16>> {
            let mut i = 2 + 32;
            let sid_len = *body.get(i)? as usize;
            i = i.checked_add(1)?.checked_add(sid_len)?;
            let cs_bytes = body.get(i..i.checked_add(2)?)?;
            let cs_len = u16::from_be_bytes([cs_bytes[0], cs_bytes[1]]) as usize;
            i = i.checked_add(2)?.checked_add(cs_len)?;
            let cm_len = *body.get(i)? as usize;
            i = i.checked_add(1)?.checked_add(cm_len)?;
            let ext_bytes = body.get(i..i.checked_add(2)?)?;
            let ext_len = u16::from_be_bytes([ext_bytes[0], ext_bytes[1]]) as usize;
            i = i.checked_add(2)?;
            let ext_end = i.checked_add(ext_len)?;
            if ext_end > body.len() {
                return None;
            }
            while i + 4 <= ext_end {
                let ext_type = u16::from_be_bytes([body[i], body[i + 1]]);
                let entry_len = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
                i = i.checked_add(4)?;
                let entry_end = i.checked_add(entry_len)?;
                if entry_end > ext_end {
                    return None;
                }
                if ext_type == 0x000a {
                    let list_bytes = body.get(i..i.checked_add(2)?)?;
                    let list_len = u16::from_be_bytes([list_bytes[0], list_bytes[1]]) as usize;
                    let list_start = i + 2;
                    let list_end = list_start.checked_add(list_len)?;
                    if list_end > entry_end || !list_len.is_multiple_of(2) {
                        return None;
                    }
                    let mut groups = Vec::with_capacity(list_len / 2);
                    for pair in body[list_start..list_end].chunks_exact(2) {
                        groups.push(u16::from_be_bytes([pair[0], pair[1]]));
                    }
                    return Some(groups);
                }
                i = entry_end;
            }
            None
        }

        fn read_client_hello_supported_groups(
            sock: &mut std::net::TcpStream,
        ) -> std::io::Result<Vec<u16>> {
            let mut handshake = Vec::new();
            let expected_total = loop {
                let mut header = [0u8; 5];
                std::io::Read::read_exact(sock, &mut header)?;
                if header[0] != 0x16 {
                    let kind = header[0];
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("expected TLS handshake record 0x16, got 0x{kind:02x}"),
                    ));
                }
                let record_len = u16::from_be_bytes([header[3], header[4]]) as usize;
                let start = handshake.len();
                if start.saturating_add(record_len) > 64 * 1024 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "ClientHello exceeded 64 KiB",
                    ));
                }
                handshake.resize(start + record_len, 0);
                std::io::Read::read_exact(sock, &mut handshake[start..])?;
                if handshake.len() >= 4 {
                    if handshake[0] != 0x01 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("expected ClientHello 0x01, got 0x{:02x}", handshake[0]),
                        ));
                    }
                    let body_len = ((handshake[1] as usize) << 16)
                        | ((handshake[2] as usize) << 8)
                        | (handshake[3] as usize);
                    if handshake.len() >= 4 + body_len {
                        break 4 + body_len;
                    }
                }
            };
            parse_client_hello_supported_groups(&handshake[4..expected_total]).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ClientHello missing supported_groups extension",
                )
            })
        }

        struct ClientHelloCapture {
            port: u16,
            observed: std::sync::Arc<std::sync::Mutex<Vec<Vec<u16>>>>,
            stop: std::sync::mpsc::Sender<()>,
            done: std::sync::mpsc::Receiver<std::io::Result<()>>,
            worker: Option<std::thread::JoinHandle<()>>,
        }

        impl Drop for ClientHelloCapture {
            fn drop(&mut self) {
                let _ = self.stop.send(());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
                let result = self.done.recv_timeout(std::time::Duration::from_secs(7));
                let worker = self.worker.take().unwrap();
                while !worker.is_finished() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let joined = worker.is_finished() && worker.join().is_ok();
                if !std::thread::panicking() {
                    assert!(joined, "TLS capture worker failed to stop: {result:?}");
                    result.unwrap().expect("TLS capture accept/read failed");
                }
            }
        }

        impl ClientHelloCapture {
            fn serve() -> Self {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let port = listener.local_addr().unwrap().port();
                let (stop, cancelled) = std::sync::mpsc::channel();
                let (finished, done) = std::sync::mpsc::channel();
                let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let record = std::sync::Arc::clone(&observed);
                let worker = std::thread::spawn(move || {
                    let result = (|| -> std::io::Result<()> {
                        for _ in 0..64 {
                            let Some(mut sock) = accept_before(
                                || listener.accept().map(|(socket, _)| socket),
                                &cancelled,
                                std::time::Duration::from_secs(10),
                            )?
                            else {
                                return Ok(());
                            };
                            sock.set_nonblocking(false)?;
                            sock.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
                            let groups = read_client_hello_supported_groups(&mut sock)?;
                            record.lock().unwrap().push(groups);
                        }
                        Ok(())
                    })();
                    let _ = finished.send(result);
                });
                Self {
                    port,
                    observed,
                    stop,
                    done,
                    worker: Some(worker),
                }
            }

            fn take(&self) -> Vec<Vec<u16>> {
                std::mem::take(&mut *self.observed.lock().unwrap())
            }
        }

        /// Confined chain-provider runs with a cleared environment, so Runtime
        /// forwards `ELASTOS_TLS_PQ` through `operator_settings`. Default uses
        /// hybrid `X25519MLKEM768`; `ELASTOS_TLS_PQ=off` uses classical groups
        /// and keeps them after a `/etc/resolv.conf` restart.
        #[tokio::test]
        async fn confined_chain_provider_honors_elastos_tls_pq_across_restart() {
            const X25519_MLKEM768: u16 = 0x11ec;
            const X25519: u16 = 0x001d;
            const SECP256R1: u16 = 0x0017;
            const SECP384R1: u16 = 0x0018;

            let _lock = tests_lock().lock().await;
            let _env = TlsPqEnv::capture();
            let capture = ClientHelloCapture::serve();
            let url = format!("https://127.0.0.1:{}", capture.port);
            std::env::set_var("BASE_RPC_URL", &url);

            std::env::remove_var("ELASTOS_TLS_PQ");
            let hybrid = start(Some(b"nameserver 127.0.0.1\n")).await;
            let reply = status_text(&hybrid.bridge, "base-mainnet").await;
            assert!(reply.contains("upstream_unreachable"), "{reply}");
            url_stayed_out(&reply);
            // This source hangs up at once. It is asked three times in all, each time on a
            // new connection, and then no more. One that stays silent is asked once
            // (`a_silent_chain_does_not_hold_up_the_others` of chain-provider).
            let all_are = |expected: &[u16]| {
                assert_eq!(capture.take(), vec![expected.to_vec(); 3]);
            };
            all_are(&[X25519_MLKEM768, X25519, SECP256R1, SECP384R1]);
            hybrid.bridge.shutdown().await.unwrap();

            std::env::set_var("ELASTOS_TLS_PQ", "off");
            let classical = start(Some(b"nameserver 127.0.0.1\n")).await;
            let reply = status_text(&classical.bridge, "base-mainnet").await;
            assert!(reply.contains("upstream_unreachable"), "{reply}");
            url_stayed_out(&reply);
            let classical_expected = [X25519, SECP256R1, SECP384R1];
            all_are(&classical_expected);

            replace_by_rename(&classical.resolv, b"nameserver 127.0.0.2\n");
            let reply = status_text(&classical.bridge, "base-mainnet").await;
            assert!(reply.contains("upstream_unreachable"), "{reply}");
            url_stayed_out(&reply);
            assert_eq!(classical.bridge.chain_resolver_restarts(), 1);
            all_are(&classical_expected);
            classical.bridge.shutdown().await.unwrap();
        }
    }
}
