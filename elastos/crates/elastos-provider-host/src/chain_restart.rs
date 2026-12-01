//! Chain reads `/etc/resolv.conf` once, inside the fence, at start.
//!
//! Before each chain dispatch the Runtime stats that path again. The identity
//! is the file's device and inode, or absent when the path is missing. A
//! symlink is followed, which is what macOS's `/etc/resolv.conf` is. When the
//! identity changed, the running helper is killed and `spawn_path_allow` starts
//! another with the same component key, authority, binary, and data directory.
//! The new helper starts from the first Init the live helper accepted and
//! replays the later ones it kept (`InitLog`). The new helper is kept
//! beside the bridge the caller already holds. The fence is that same start.
//! One observed identity restarts at most once. The dispatch that saw the
//! change before sending uses the replacement. An in-flight call ends with
//! `chain_resolver_changed`. Only `accept_following_init` retries an Init once.
//! Other dispatches return that name. A failed start leaves the
//! helper down, and later dispatches return `chain is off`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

pub const CHAIN_RESOLVER_CHANGED: &str = "chain_resolver_changed";
pub const CHAIN_IS_OFF: &str = "chain is off";

/// A boxed Send boundary also breaks recursive Runtime bridge shutdown sizing.
pub type Shutdown<'a, E> = std::pin::Pin<Box<dyn Future<Output = Result<(), E>> + Send + 'a>>;

/// Runtime supplies all authority, process, and transport operations.
/// None selects the original borrowed bridge; Some selects a replacement.
pub trait Host: Send + Sync {
    type Inputs: Send + Sync;
    type Config: Clone + Send + Sync;
    type Handle: Clone + Send + Sync;
    type Error: Send;
    fn fenced_start(
        inputs: &Self::Inputs,
        config: Self::Config,
    ) -> impl Future<Output = Result<Started<Self::Handle>, Self::Error>> + Send;
    fn abandon(&self, replacement: Option<&Self::Handle>) -> impl Future<Output = ()> + Send;
    fn shutdown(handle: &Self::Handle) -> Shutdown<'_, Self::Error>;
    fn replay(
        handle: &Self::Handle,
        inits: &[serde_json::Value],
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn refused(name: &'static str) -> Self::Error;
    fn extra(config: &Self::Config) -> &serde_json::Value;
    fn extra_mut(config: &mut Self::Config) -> &mut serde_json::Value;
}

/// The receipt identifies the resolver file actually opened for the fence.
/// Outer None means this platform supplied no receipt; inner None is absence.
pub struct Started<T> {
    pub handle: T,
    pub opened: Option<Option<(u64, u64)>>,
}

/// Raw follow-up Inits a restart replays after the saved config, in order.
/// One more than this and the next restart fails closed: chain is off.
pub const MAX_REPLAYED_INITS: usize = 8;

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
    const PROTECTED: &str = "protected_content_network";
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
struct InitLog<H: Host> {
    first: H::Config,
    rest: Vec<serde_json::Value>,
    /// More than `MAX_REPLAYED_INITS` kept: the next restart fails closed.
    overflowed: bool,
}

impl<H: Host> InitLog<H> {
    /// One accepted Init joins the log. It folds into `first` only while
    /// nothing is kept after it and `refreshed_extra` proves one Init holds
    /// the result; otherwise it is kept, in order, up to the bound.
    fn push(&mut self, raw: &serde_json::Value) {
        if self.rest.is_empty() {
            if let Some(extra) = refreshed_extra(H::extra(&self.first), raw) {
                *H::extra_mut(&mut self.first) = extra;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResolverIdentity {
    Absent,
    File { dev: u64, ino: u64 },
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

pub struct ChainResolver<H: Host> {
    inputs: H::Inputs,
    config: std::sync::Mutex<InitLog<H>>,
    resolv: PathBuf,
    held: std::sync::Mutex<ResolverIdentity>,
    replacement: std::sync::Mutex<Option<H::Handle>>,
    restart: AsyncMutex<()>,
    /// Held by the bridge from an Init's dispatch to its record, so Inits
    /// are recorded in the order the helper took them.
    init_order: AsyncMutex<()>,
    off: AtomicBool,
    generation: AtomicU64,
    restarts: AtomicU64,
}

impl<H: Host> ChainResolver<H> {
    pub fn prepare(
        inputs: H::Inputs,
        config: H::Config,
        resolv: PathBuf,
        opened: Option<Option<(u64, u64)>>,
    ) -> Arc<Self> {
        let held = identity_from(opened, &resolv);
        Arc::new(Self {
            inputs,
            config: std::sync::Mutex::new(InitLog {
                first: config,
                rest: Vec::new(),
                overflowed: false,
            }),
            resolv,
            held: std::sync::Mutex::new(held),
            replacement: std::sync::Mutex::new(None),
            restart: AsyncMutex::new(()),
            init_order: AsyncMutex::new(()),
            off: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
        })
    }

    fn log(&self) -> std::sync::MutexGuard<'_, InitLog<H>> {
        let guard = self.config.lock();
        guard.unwrap_or_else(|err| err.into_inner())
    }

    pub fn init_order(&self) -> &AsyncMutex<()> {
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
    pub async fn record_accepted(
        &self,
        observed: u64,
        raw: &serde_json::Value,
    ) -> Result<(), H::Error> {
        let _lock = self.restart.lock().await;
        if self.off.load(Ordering::Acquire) {
            return Err(H::refused(CHAIN_IS_OFF));
        }
        if self.generation() != observed {
            return Err(H::refused(CHAIN_RESOLVER_CHANGED));
        }
        self.log().push(raw);
        Ok(())
    }

    /// Read-only snapshot of the accepted replay log, for host diagnostics.
    pub fn restart_plan(&self) -> (serde_json::Value, Vec<serde_json::Value>, bool) {
        let log = self.log();
        (
            H::extra(&log.first).clone(),
            log.rest.clone(),
            log.overflowed,
        )
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn restarts(&self) -> u64 {
        self.restarts.load(Ordering::Acquire)
    }

    #[cfg(test)]
    fn bump_generation_for_test(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// `None` means the call uses the bridge it already has. `Some` is the
    /// helper started after a previous change. An error is the whole dispatch.
    pub async fn before(&self, host: &H) -> Result<(Option<H::Handle>, u64), H::Error> {
        let _lock = self.restart.lock().await;
        if self.off.load(Ordering::Acquire) {
            return Err(H::refused(CHAIN_IS_OFF));
        }
        let now = match read_identity(&self.resolv) {
            Ok(identity) => identity,
            Err(()) => return Ok(self.sampled()),
        };
        let held = *self.held.lock().unwrap_or_else(|err| err.into_inner());
        if now != held {
            self.restart_once(host).await?;
        }
        Ok(self.sampled())
    }

    fn sampled(&self) -> (Option<H::Handle>, u64) {
        (self.live(), self.generation())
    }

    fn live(&self) -> Option<H::Handle> {
        self.replacement
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    async fn restart_once(&self, host: &H) -> Result<(), H::Error> {
        // Bump before the await so a call already on the old helper sees the
        // change without a second flag.
        self.generation.fetch_add(1, Ordering::Release);
        host.abandon(self.live().as_ref()).await;
        // One snapshot of the log, taken under the restart lock that every
        // record also takes. An overflowed log cannot be replayed: fail closed.
        let (config, replay) = {
            let log = self.log();
            (
                log.first.clone(),
                (!log.overflowed).then(|| log.rest.clone()),
            )
        };
        // Runtime owns the fenced start and each replay transport operation.
        let spawned = match replay {
            Some(inits) => match H::fenced_start(&self.inputs, config).await {
                Ok(started) => match H::replay(&started.handle, &inits).await {
                    Ok(()) => Ok(started),
                    Err(error) => {
                        let _ = H::shutdown(&started.handle).await;
                        Err(error)
                    }
                },
                Err(error) => Err(error),
            },
            None => Err(H::refused(CHAIN_IS_OFF)),
        };
        self.restarts.fetch_add(1, Ordering::Release);
        let off = spawned.is_err();
        let now = identity_from(spawned.as_ref().ok().and_then(|s| s.opened), &self.resolv);
        let replacement = spawned.ok().map(|started| started.handle);
        *self
            .replacement
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = replacement;
        *self.held.lock().unwrap_or_else(|err| err.into_inner()) = now;
        // A call that sampled the generation during the spawn has to see a
        // second change, or it treats this helper as the one it already held.
        self.generation.fetch_add(1, Ordering::Release);
        if off {
            self.off.store(true, Ordering::Release);
            return Err(H::refused(CHAIN_IS_OFF));
        }
        Ok(())
    }

    /// A call that overlapped a change does not keep its answer. Only
    /// `accept_following_init` retries an Init once. After a failed restart
    /// every answer is `chain is off`.
    pub fn map_transport<T>(
        &self,
        observed: u64,
        result: Result<T, H::Error>,
    ) -> Result<T, H::Error> {
        if self.off.load(Ordering::Acquire) {
            return Err(H::refused(CHAIN_IS_OFF));
        }
        if self.generation.load(Ordering::Acquire) != observed {
            return Err(H::refused(CHAIN_RESOLVER_CHANGED));
        }
        result
    }

    /// Await the caller's transport in its task, then validate the sampled generation.
    /// Runtime supplies acceptance semantics; raw refresh recording can use record_accepted.
    pub async fn dispatch<T, F, Fut, A>(
        &self,
        observed: u64,
        operation: F,
        init_candidate: Option<&serde_json::Value>,
        is_init_accepted: A,
    ) -> Result<T, H::Error>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, H::Error>>,
        A: FnOnce(&T) -> bool,
    {
        let result = self.map_transport(observed, operation().await)?;
        if is_init_accepted(&result) {
            if let Some(config) = init_candidate {
                self.record_accepted(observed, config).await?;
            }
        }
        Ok(result)
    }

    pub async fn shutdown_replacement(&self) {
        let _lock = self.restart.lock().await;
        self.off.store(true, Ordering::Release);
        let live = self
            .replacement
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(live) = live {
            let _ = H::shutdown(&live).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Default, serde::Serialize)]
    struct ProviderConfig {
        extra: serde_json::Value,
        base_path: String,
    }

    #[derive(Default)]
    struct FakeState {
        path: PathBuf,
        fail_start: AtomicBool,
        fail_replay: AtomicBool,
        starts: AtomicU64,
        abandoned: AtomicU64,
        shutdowns: AtomicU64,
        configs: std::sync::Mutex<Vec<serde_json::Value>>,
        replays: std::sync::Mutex<Vec<serde_json::Value>>,
    }
    #[derive(Clone, Default)]
    struct FakeHost(Arc<FakeState>);
    impl Host for FakeHost {
        type Inputs = Arc<FakeState>;
        type Config = ProviderConfig;
        type Handle = FakeHost;
        type Error = &'static str;
        async fn fenced_start(
            inputs: &Self::Inputs,
            config: Self::Config,
        ) -> Result<Started<Self::Handle>, Self::Error> {
            inputs.starts.fetch_add(1, Ordering::SeqCst);
            inputs.configs.lock().unwrap().push(config.extra);
            tokio::task::yield_now().await;
            if inputs.fail_start.load(Ordering::SeqCst) {
                return Err("start failed");
            }
            let opened = match read_identity(&inputs.path).unwrap() {
                ResolverIdentity::Absent => None,
                ResolverIdentity::File { dev, ino } => Some((dev, ino)),
            };
            Ok(Started {
                handle: FakeHost(inputs.clone()),
                opened: Some(opened),
            })
        }
        async fn abandon(&self, replacement: Option<&Self::Handle>) {
            let target = replacement.unwrap_or(self);
            target.0.abandoned.fetch_add(1, Ordering::SeqCst);
        }
        fn shutdown(handle: &Self::Handle) -> Shutdown<'_, Self::Error> {
            Box::pin(async move {
                handle.0.shutdowns.fetch_add(1, Ordering::SeqCst);
                Err("shutdown failed after cleanup")
            })
        }
        async fn replay(
            handle: &Self::Handle,
            inits: &[serde_json::Value],
        ) -> Result<(), Self::Error> {
            handle.0.replays.lock().unwrap().extend_from_slice(inits);
            if handle.0.fail_replay.load(Ordering::SeqCst) {
                Err("replay refused")
            } else {
                Ok(())
            }
        }
        fn refused(name: &'static str) -> Self::Error {
            name
        }
        fn extra(config: &Self::Config) -> &serde_json::Value {
            &config.extra
        }
        fn extra_mut(config: &mut Self::Config) -> &mut serde_json::Value {
            &mut config.extra
        }
    }
    fn fixture() -> (tempfile::TempDir, FakeHost, Arc<ChainResolver<FakeHost>>) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("resolv.conf");
        std::fs::write(&path, "first").unwrap();
        let host = FakeHost(Arc::new(FakeState {
            path: path.clone(),
            ..Default::default()
        }));
        let resolver =
            ChainResolver::prepare(host.0.clone(), ProviderConfig::default(), path, None);
        (home, host, resolver)
    }
    fn rename(host: &FakeHost) {
        let next = host.0.path.with_extension("next");
        std::fs::write(&next, "next").unwrap();
        std::fs::rename(next, &host.0.path).unwrap();
    }

    #[tokio::test]
    async fn chain_resolver_changed_is_only_an_in_flight_call() {
        let (_home, _host, resolver) = fixture();
        let observed = resolver.generation();
        resolver.bump_generation_for_test();
        let err = resolver.map_transport(observed, Ok(())).unwrap_err();
        assert_eq!(err.to_string(), CHAIN_RESOLVER_CHANGED);
        assert!(resolver
            .map_transport(resolver.generation(), Ok(()))
            .is_ok());
    }

    #[tokio::test]
    async fn concurrent_change_restarts_once_and_shutdown_takes_replacement_once() {
        let (_home, host, resolver) = fixture();
        rename(&host);
        let (a, b) = tokio::join!(resolver.before(&host), resolver.before(&host));
        assert!(a.unwrap().0.is_some());
        assert!(b.unwrap().0.is_some());
        assert_eq!(resolver.restarts(), 1);
        assert_eq!(host.0.starts.load(Ordering::SeqCst), 1);
        assert_eq!(host.0.abandoned.load(Ordering::SeqCst), 1);
        assert_eq!(
            host.0.shutdowns.load(Ordering::SeqCst),
            0,
            "restart abandons, without protocol shutdown"
        );
        std::fs::write(&host.0.path, "same inode").unwrap();
        resolver.before(&host).await.unwrap();
        assert_eq!(resolver.restarts(), 1);
        resolver.shutdown_replacement().await;
        resolver.shutdown_replacement().await;
        assert_eq!(host.0.shutdowns.load(Ordering::SeqCst), 1);
        assert_eq!(resolver.before(&host).await.err(), Some(CHAIN_IS_OFF));
    }

    #[tokio::test]
    async fn absence_is_an_identity_and_an_opened_absence_beats_a_later_stat() {
        let (_home, host, resolver) = fixture();
        std::fs::remove_file(&host.0.path).unwrap();
        resolver.before(&host).await.unwrap();
        resolver.before(&host).await.unwrap();
        assert_eq!(resolver.restarts(), 1);
        std::fs::write(&host.0.path, "new").unwrap();
        let bound = ChainResolver::<FakeHost>::prepare(
            host.0.clone(),
            ProviderConfig::default(),
            host.0.path.clone(),
            Some(None),
        );
        bound.before(&host).await.unwrap();
        bound.before(&host).await.unwrap();
        assert_eq!(
            bound.restarts(),
            1,
            "an opened absence is kept until the next dispatch"
        );
    }

    #[tokio::test]
    async fn overflowing_accepted_init_log_stops_before_another_start() {
        let (_home, host, resolver) = fixture();
        for _ in 0..=MAX_REPLAYED_INITS {
            resolver
                .record_accepted(0, &serde_json::json!({"networks": []}))
                .await
                .unwrap();
        }
        rename(&host);
        assert_eq!(resolver.before(&host).await.err(), Some(CHAIN_IS_OFF));
        assert_eq!(resolver.restarts(), 1);
        assert_eq!(host.0.starts.load(Ordering::SeqCst), 0);
        assert_eq!(host.0.abandoned.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failed_restart_or_replay_leaves_chain_off() {
        for replay_failure in [false, true] {
            let (_home, host, resolver) = fixture();
            resolver
                .record_accepted(0, &serde_json::json!({"networks": []}))
                .await
                .unwrap();
            host.0.fail_start.store(!replay_failure, Ordering::SeqCst);
            host.0.fail_replay.store(replay_failure, Ordering::SeqCst);
            rename(&host);
            assert_eq!(resolver.before(&host).await.err(), Some(CHAIN_IS_OFF));
            assert_eq!(resolver.before(&host).await.err(), Some(CHAIN_IS_OFF));
            assert_eq!(resolver.map_transport(0, Ok(())), Err(CHAIN_IS_OFF));
            assert_eq!(host.0.starts.load(Ordering::SeqCst), 1);
            assert_eq!(
                host.0.shutdowns.load(Ordering::SeqCst),
                u64::from(replay_failure)
            );
        }
    }

    tokio::task_local! { static DISPATCH_CONTEXT: u64; }
    #[tokio::test]
    async fn dispatch_keeps_task_context_and_records_only_accepted_init() {
        let (_home, host, resolver) = fixture();
        let candidate = serde_json::json!({"extra": {"protected_content_runtime_issuer": "0xaa"}});
        let operation = || async {
            assert_eq!(DISPATCH_CONTEXT.get(), 17);
            Ok(true)
        };
        DISPATCH_CONTEXT
            .scope(
                17,
                resolver.dispatch(0, operation, Some(&candidate), |ok| *ok),
            )
            .await
            .unwrap();
        let accepted = resolver.restart_plan();
        assert_eq!(accepted.0["protected_content_runtime_issuer"], "0xaa");
        for result in [
            Ok(false),
            Err("timeout"),
            Err("parse"),
            Err("fence revoked"),
        ] {
            let answer = resolver
                .dispatch(
                    0,
                    || async { result },
                    Some(&serde_json::json!({})),
                    |ok| *ok,
                )
                .await;
            assert_eq!(answer, result);
            assert_eq!(resolver.restart_plan(), accepted);
        }
        rename(&host);
        resolver.before(&host).await.unwrap();
        assert_eq!(host.0.configs.lock().unwrap()[0], accepted.0);
        assert_eq!(
            resolver
                .dispatch(0, || async { Ok(true) }, Some(&candidate), |ok| *ok)
                .await,
            Err(CHAIN_RESOLVER_CHANGED)
        );
        assert_eq!(resolver.restart_plan(), accepted);
    }

    #[tokio::test]
    async fn metadata_errors_keep_the_helper_and_opened_receipt_beats_later_stat() {
        let (_home, host, resolver) = fixture();
        let receipt = read_identity(&host.0.path).unwrap();
        rename(&host);
        let ResolverIdentity::File { dev, ino } = receipt else {
            panic!("opened file");
        };
        let bound = ChainResolver::<FakeHost>::prepare(
            host.0.clone(),
            ProviderConfig::default(),
            host.0.path.clone(),
            Some(Some((dev, ino))),
        );
        bound.before(&host).await.unwrap();
        assert_eq!(bound.restarts(), 1);
        std::fs::remove_file(&host.0.path).unwrap();
        std::os::unix::fs::symlink(&host.0.path, &host.0.path).unwrap();
        resolver.before(&host).await.unwrap();
        assert_eq!(
            resolver.restarts(),
            0,
            "stat error keeps the current helper"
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
        use super::{InitLog, MAX_REPLAYED_INITS};
        use serde_json::json;
        let log = |extra| InitLog::<FakeHost> {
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
}
