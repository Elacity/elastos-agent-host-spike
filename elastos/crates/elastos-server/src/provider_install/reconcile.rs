//! How the approved services are started again and kept up to date.

use super::*;

/// Whether one approved grant may be started on this pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveStart {
    Ready,
    Wait,
    Stop,
}

pub(super) struct StartAttempt {
    pub(super) failures: u32,
    pub(super) next_at: tokio::time::Instant,
    pub(super) terminal: bool,
    /// Set while this watcher believes the grant's process is in the running map.
    /// Cleared when that process is gone, which counts as one failed live start.
    pub(super) running: bool,
}

/// Failed live starts, keyed by the approved bundle and the approval time.
/// A start that returns and then leaves the running map counts too, so a
/// provider that exits after init backs off instead of respawning every tick.
/// Removing the grant, or approving it again with a new time, starts over.
/// The map stays in the watcher.
pub(super) struct StartAttempts {
    pub(super) by_grant: BTreeMap<(String, u64), StartAttempt>,
}

impl StartAttempts {
    pub(super) fn new() -> Self {
        Self {
            by_grant: BTreeMap::new(),
        }
    }

    pub(super) fn retain_live(&mut self, live: &BTreeMap<String, u64>) {
        self.by_grant
            .retain(|(cid, granted_at), _| live.get(cid).copied() == Some(*granted_at));
    }

    pub(super) fn decision(&self, cid: &str, granted_at: u64) -> LiveStart {
        match self
            .by_grant
            .iter()
            .find_map(|((key_cid, key_at), attempt)| {
                (key_cid == cid && *key_at == granted_at).then_some(attempt)
            }) {
            Some(attempt) if attempt.terminal => LiveStart::Stop,
            Some(attempt) if tokio::time::Instant::now() < attempt.next_at => LiveStart::Wait,
            _ => LiveStart::Ready,
        }
    }

    pub(super) fn make_room(&mut self, cid: &str, granted_at: u64) {
        let present = self
            .by_grant
            .keys()
            .any(|(key_cid, key_at)| key_cid == cid && *key_at == granted_at);
        if present || self.by_grant.len() < LIVE_START_TRACKED {
            return;
        }
        // Cap is keyed lexicographically. Eviction is unreachable while
        // LIVE_START_TRACKED equals MAX_GRANTS and retain_live runs each pass.
        if let Some(first) = self.by_grant.keys().next().cloned() {
            self.by_grant.remove(&first);
        }
    }

    pub(super) fn record(&mut self, cid: &str, granted_at: u64) {
        self.make_room(cid, granted_at);
        let attempt = self
            .by_grant
            .entry((cid.to_string(), granted_at))
            .or_insert(StartAttempt {
                failures: 0,
                next_at: tokio::time::Instant::now(),
                terminal: false,
                running: false,
            });
        if attempt.terminal {
            return;
        }
        attempt.failures = attempt.failures.saturating_add(1);
        if attempt.failures >= LIVE_START_ATTEMPTS {
            attempt.terminal = true;
            attempt.running = false;
            tracing::warn!(
                %cid,
                granted_at,
                "Approved provider stays stopped until Home restarts or the provider is uninstalled and approved again"
            );
            return;
        }
        let shift = attempt.failures.saturating_sub(1).min(4);
        let delay = LIVE_START_BACKOFF_FLOOR
            .saturating_mul(1_u32 << shift)
            .min(LIVE_START_BACKOFF_CEILING);
        attempt.next_at = tokio::time::Instant::now() + delay;
    }

    /// Remember a launch that is in the running map. A later pass that finds
    /// it gone counts that launch through `count_exit`.
    pub(super) fn note_running(&mut self, cid: &str, granted_at: u64) {
        self.make_room(cid, granted_at);
        let attempt = self
            .by_grant
            .entry((cid.to_string(), granted_at))
            .or_insert(StartAttempt {
                failures: 0,
                next_at: tokio::time::Instant::now(),
                terminal: false,
                running: false,
            });
        if !attempt.terminal {
            attempt.running = true;
        }
    }

    pub(super) fn take_exit(&mut self, cid: &str, granted_at: u64) -> bool {
        let Some(attempt) = self
            .by_grant
            .iter_mut()
            .find_map(|((key_cid, key_at), attempt)| {
                (key_cid == cid && *key_at == granted_at).then_some(attempt)
            })
        else {
            return false;
        };
        if !attempt.running {
            return false;
        }
        attempt.running = false;
        true
    }

    /// Count a launch that has left the running map, then say whether another
    /// start is allowed. The bool is true only when this pass counted that exit.
    pub(super) fn count_exit(&mut self, cid: &str, granted_at: u64) -> (LiveStart, bool) {
        let counted = self.take_exit(cid, granted_at);
        if counted {
            self.record(cid, granted_at);
        }
        (self.decision(cid, granted_at), counted)
    }
}

#[cfg(all(test, unix))]
pub(super) static LIVE_WATCH_STARTS: std::sync::Mutex<BTreeMap<std::path::PathBuf, u64>> =
    std::sync::Mutex::new(BTreeMap::new());

#[cfg(all(test, unix))]
pub(super) fn note_live_watch_start(data_dir: &Path) {
    let mut starts = LIVE_WATCH_STARTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let count = starts.entry(data_dir.to_path_buf()).or_insert(0);
    *count = count.saturating_add(1);
}

#[cfg(all(test, unix))]
pub(crate) fn live_watch_starts(data_dir: &Path) -> u64 {
    LIVE_WATCH_STARTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(data_dir)
        .copied()
        .unwrap_or(0)
}

#[cfg(all(test, unix))]
pub(super) static LIVE_WATCH_EXITS: std::sync::Mutex<BTreeMap<std::path::PathBuf, u64>> =
    std::sync::Mutex::new(BTreeMap::new());

#[cfg(all(test, unix))]
pub(super) fn note_live_watch_exit(data_dir: &Path) {
    let mut exits = LIVE_WATCH_EXITS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let count = exits.entry(data_dir.to_path_buf()).or_insert(0);
    *count = count.saturating_add(1);
}

#[cfg(all(test, unix))]
pub(crate) fn live_watch_exits(data_dir: &Path) -> u64 {
    LIVE_WATCH_EXITS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(data_dir)
        .copied()
        .unwrap_or(0)
}

pub(super) fn record_counted_exit(data_dir: &Path, counted_exit: bool) {
    #[cfg(all(test, unix))]
    if counted_exit {
        note_live_watch_exit(data_dir);
    }
    #[cfg(not(all(test, unix)))]
    {
        let _ = (data_dir, counted_exit);
    }
}

pub(super) struct ReconcileScope<'a> {
    pub(super) stop: Option<&'a tokio::sync::watch::Receiver<bool>>,
    pub(super) attempts: Option<&'a mut StartAttempts>,
}

// A pending Inbox card leaves the predecessor eligible at Home startup.
// Only an approved successor takes its place in the launch queue.
pub(super) fn approved_start_candidates(store: &Store) -> Vec<String> {
    store
        .grants
        .keys()
        .filter(|cid| {
            !store
                .replacements
                .iter()
                .any(|(new, old)| old == *cid && store.grants.contains_key(new))
        })
        .cloned()
        .collect()
}
/// Whether another maker offers the service of this name.
pub(super) fn is_outside(name: &str) -> bool {
    elastos_common::outside_service::claims_to_be(name)
}
/// Start every approved provider while this process holds the Home host lock.
/// A subordinate runtime cannot take that lock, so it starts none.
#[rustfmt::skip]
pub async fn start_all_approved_providers(runtime: &Runtime, registry: &Arc<ProviderRegistry>, data_dir: &Path) {
    reconcile_providers(
        runtime,
        registry,
        data_dir,
        ReconcileScope {
            stop: None,
            attempts: None,
        },
    )
    .await;
}
pub(super) async fn reconcile_providers(
    runtime: &Runtime,
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    mut scope: ReconcileScope<'_>,
) -> bool {
    if scope.stop.is_some_and(|stop| *stop.borrow()) {
        return true;
    }
    if !crate::host_lock::process_holds_host_lock(data_dir) {
        if approved_providers_present(data_dir) {
            tracing::warn!(
                "Approved provider start refused: this process does not hold the host lock"
            );
        }
        return false;
    }
    let mut healthy = true;
    // A locked Home runs nothing of other makers, as it does with their apps.
    // This is no failure of theirs: they start again when it is open.
    let closed = crate::shared_files::home_is_locked(data_dir);
    if closed {
        for (name, cid, _) in running_bundles(runtime).await {
            if is_outside(&name) {
                if let Err(error) = stop_approved_provider_bundle(runtime, registry, &cid).await {
                    tracing::warn!(%error, service = %name, "A service did not stop with the lock");
                }
            }
        }
    }
    // A withdrawal can come through another program of this Home.
    let withdrawn = stop_withdrawn(data_dir).await.unwrap_or_else(|error| {
        healthy = false;
        tracing::warn!(%error, "What is withdrawn did not stop");
        Default::default()
    });
    match with_store(data_dir, false, |store| {
        let mut granted_at = store
            .grants
            .iter()
            .map(|(cid, grant)| (cid.clone(), grant.granted_at))
            .collect::<BTreeMap<_, _>>();
        // An update that is withdrawn before it ran is tried, refused and given up.
        let rests = |cid: &String| {
            let request = &store.grants[cid].request;
            let named = (request.publisher_did.clone(), cid.clone());
            let gone = withdrawn.contains_key(&named) && !store.replacements.contains_key(cid);
            is_outside(&request.scheme) && (closed || gone)
        };
        let mut candidates = approved_start_candidates(store);
        candidates.retain(|cid| !rests(cid));
        granted_at.retain(|cid, _| !rests(cid));
        Ok(((candidates, granted_at), false))
    }) {
        Ok((candidates, granted_at)) => {
            if let Some(attempts) = scope.attempts.as_mut() {
                attempts.retain_live(&granted_at);
            }
            for cid in candidates {
                if scope.stop.is_some_and(|stop| *stop.borrow()) {
                    break;
                }
                let (old, approved_at) = match with_store(data_dir, false, |store| {
                    Ok((
                        (
                            store.replacements.get(&cid).cloned(),
                            store.grants.get(&cid).map(|grant| grant.granted_at),
                        ),
                        false,
                    ))
                }) {
                    Ok(pair) => pair,
                    Err(error) => {
                        healthy = false;
                        tracing::warn!(%error, "Provider update store refused");
                        continue;
                    }
                };
                // A library provider is not a stdio child. Starting it fails
                // closed, and that failure drops an approved update grant.
                // Home loads the chosen one (`connection_module`), so a leftover
                // replacement is settled here without dropping either grant.
                if stored_bundle_is_carrier_library(data_dir, &cid)
                    || old.as_ref().is_some_and(|predecessor| {
                        stored_bundle_is_carrier_library(data_dir, predecessor)
                    })
                {
                    if old.is_some() {
                        if let Err(error) = with_store(data_dir, false, |s| {
                            s.replacements.remove(&cid);
                            s.update_cards.remove(&cid);
                            Ok(((), true))
                        }) {
                            healthy = false;
                            tracing::warn!(
                                %error,
                                "Library replacement record could not be settled"
                            );
                        }
                    }
                    continue;
                }
                let started = runtime
                    .running_bundle_providers
                    .lock()
                    .await
                    .values()
                    .any(|entry| entry.cid == cid);
                if let (true, true, Some(attempts), Some(approved_at)) =
                    (started, old.is_none(), scope.attempts.as_mut(), approved_at)
                {
                    // The process is up. Remember the launch so a later exit
                    // counts, and leave a running provider alone.
                    attempts.note_running(&cid, approved_at);
                } else if !started {
                    // A locked Home starts none. The first pass after the unlock does.
                    if crate::shared_files::home_is_locked(data_dir) {
                        return healthy;
                    }
                    if let Some(approved_at) = approved_at {
                        let decision = scope
                            .attempts
                            .as_ref()
                            .map(|attempts| attempts.decision(&cid, approved_at))
                            .unwrap_or(LiveStart::Ready);
                        match decision {
                            LiveStart::Stop => continue,
                            LiveStart::Wait => {
                                healthy = false;
                                continue;
                            }
                            LiveStart::Ready => {}
                        }
                        // A launch that returned and then left the running map
                        // is one failed live start. This is what stops a
                        // provider that answers init and then exits.
                        if old.is_none() {
                            let (decision, counted_exit) = scope
                                .attempts
                                .as_mut()
                                .map(|attempts| attempts.count_exit(&cid, approved_at))
                                .unwrap_or((LiveStart::Ready, false));
                            record_counted_exit(data_dir, counted_exit);
                            match decision {
                                LiveStart::Stop => continue,
                                LiveStart::Wait => {
                                    healthy = false;
                                    continue;
                                }
                                LiveStart::Ready => {}
                            }
                        }
                    }
                    #[cfg(all(test, unix))]
                    if scope.attempts.is_some() {
                        note_live_watch_start(data_dir);
                    }
                    if let Err(error) =
                        start_approved_provider_bundle(runtime, registry, data_dir, &cid).await
                    {
                        // Home was locked meanwhile. That says nothing about this approval.
                        if crate::shared_files::home_is_locked(data_dir) {
                            return healthy;
                        }
                        healthy = false;
                        tracing::warn!(%cid, %error, "Approved provider start refused");
                        // A concurrent start may have won after the initial snapshot.
                        // Hold its launch lock through rollback so its grant stays live.
                        let running = runtime.running_bundle_providers.lock().await;
                        if running.values().any(|entry| entry.cid == cid) {
                            continue;
                        }
                        if let (true, Some(attempts), Some(approved_at)) =
                            (old.is_none(), scope.attempts.as_mut(), approved_at)
                        {
                            attempts.record(&cid, approved_at);
                        }
                        // A refused successor is terminal. Retain the original grant
                        // unchanged and release the slot for a later fixed bundle.
                        if let Some(old) = &old {
                            match with_store(data_dir, false, |s| {
                                s.grants.remove(&cid);
                                s.replacements.remove(&cid);
                                s.update_cards.remove(&cid);
                                Ok(((), true))
                            }) {
                                Err(error) => {
                                    tracing::warn!(%error, "Provider update rollback could not be saved")
                                }
                                Ok(()) => {
                                    drop(running);
                                    give_up_update(data_dir, old, &cid);
                                    let running = runtime
                                        .running_bundle_providers
                                        .lock()
                                        .await
                                        .values()
                                        .any(|entry| &entry.cid == old);
                                    // On Home restart the predecessor may still need its first start.
                                    if !running {
                                        if let Err(error) = start_approved_provider_bundle(
                                            runtime, registry, data_dir, old,
                                        )
                                        .await
                                        {
                                            tracing::warn!(%error, "Previous provider restart refused");
                                        }
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if let (true, Some(attempts), Some(approved_at)) =
                        (old.is_none(), scope.attempts.as_mut(), approved_at)
                    {
                        attempts.note_running(&cid, approved_at);
                    }
                }
                if let Some(old) = old {
                    if let Err(error) = stop_approved_provider_bundle(runtime, registry, &old).await
                    {
                        healthy = false;
                        tracing::warn!(%error, "Provider update stop refused");
                        continue;
                    }
                    let settled = with_store(data_dir, false, |s| {
                        let age = s
                            .grants
                            .get(&cid)
                            .and_then(|g| claim_age(s, &g.request.scheme, &cid));
                        if let (Some(age), Some(grant)) = (age, s.grants.get_mut(&cid)) {
                            grant.granted_at = age;
                        }
                        s.grants.remove(&old);
                        s.replacements.remove(&cid);
                        s.update_cards.remove(&cid);
                        Ok((s.grants.get(&cid).map(|g| g.request.scheme.clone()), true))
                    });
                    match settled {
                        // The old bundle of another maker's service is of no use.
                        Ok(Some(name)) if is_outside(&name) => {
                            crate::outside_services::kept::update_settled(data_dir, &name);
                            if let Err(error) = remove_unused_slot(data_dir, &old) {
                                tracing::warn!(%error, "The files of an old version stay");
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            healthy = false;
                            tracing::warn!(%error, "Provider update record could not be settled");
                        }
                    }
                }
            }
        }
        Err(error) => {
            healthy = false;
            tracing::warn!(%error, "Approved provider store refused");
        }
    }
    healthy
}

/// An update of another maker's service did not start. A refresh does not offer
/// this bundle again. The owner can still ask for it.
pub(super) fn give_up_update(data: &Path, old: &str, cid: &str) {
    let name = with_store(data, false, |store| {
        let old = store.grants.get(old);
        Ok((old.map(|grant| grant.request.scheme.clone()), false))
    });
    let name = name.ok().flatten();
    let Some(name) = name.filter(|name| is_outside(name)) else {
        return;
    };
    use crate::outside_services::kept;
    let given_up = kept::go_back(data, &name, cid)
        .and_then(|()| kept::declined(data, &name, cid))
        .and_then(|()| remove_unused_slot(data, cid));
    if let Err(error) = given_up {
        tracing::warn!(%error, service = %name, "A failed update was not cleared away");
    }
}

pub struct ProviderUpdates {
    pub(super) stop: tokio::sync::watch::Sender<bool>,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
}

impl ProviderUpdates {
    /// Signal the watcher and await its bounded teardown before provider
    /// shutdown and host-lock release.
    pub async fn shutdown(mut self) {
        self.shutdown_within(WATCHER_SHUTDOWN_TIMEOUT).await;
    }

    pub(super) async fn shutdown_within(&mut self, timeout: std::time::Duration) {
        let _ = self.stop.send(true);
        let Some(task) = self.task.as_mut() else {
            return;
        };
        if tokio::time::timeout(timeout, &mut *task).await.is_err() {
            tracing::warn!("Provider update watcher timed out during shutdown; aborting");
            task.abort();
            let _ = (&mut *task).await;
        }
        self.task = None;
    }
}

impl Drop for ProviderUpdates {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The Home owns this worker and shuts it down before provider shutdown.
pub fn watch_updates(
    runtime: &Arc<Runtime>,
    registry: &Arc<ProviderRegistry>,
    data: &Path,
) -> ProviderUpdates {
    let runtime = Arc::downgrade(runtime);
    let registry = Arc::downgrade(registry);
    let data = data.to_path_buf();
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut saved = SAVED.subscribe();
        let mut delay = std::time::Duration::from_millis(250);
        let mut healthy = true;
        let mut attempts = StartAttempts::new();
        let mut watch = crate::outside_services::limits::Watch::new();
        loop {
            if *stop_rx.borrow() {
                break;
            }
            tokio::select! {
                biased;
                _ = stop_rx.changed() => break,
                // After a refusal the wait is a wait: a save does not shorten it.
                _ = saved.changed(), if healthy => {}
                _ = tokio::time::sleep(delay) => {}
            }
            saved.mark_unchanged();
            if *stop_rx.borrow() {
                break;
            }
            let (Some(runtime), Some(registry)) = (runtime.upgrade(), registry.upgrade()) else {
                break;
            };
            // A provider that a lock stopped did not fail, so it has all its starts.
            if stopped_by_lock().remove(&crate::auth_state_files::home_key(&data)) {
                attempts = StartAttempts::new();
            }
            // Same candidate set as Home startup: a brand-new grant starts on
            // this pass. Replacement rollback is unchanged.
            healthy = reconcile_providers(
                &runtime,
                &registry,
                &data,
                ReconcileScope {
                    stop: Some(&stop_rx),
                    attempts: Some(&mut attempts),
                },
            )
            .await;
            watch.look(&runtime, &registry, &data).await;
            delay = if healthy {
                SAVED_ELSEWHERE_LOOK
            } else {
                (delay * 2).clamp(
                    std::time::Duration::from_secs(2),
                    std::time::Duration::from_secs(60),
                )
            };
        }
    });
    ProviderUpdates {
        stop: stop_tx,
        task: Some(task),
    }
}

#[rustfmt::skip]
pub fn approved_providers_present(data: &Path) -> bool {
    with_store(data, false, |store| Ok((!store.grants.is_empty(), false))).unwrap_or_else(|error| { tracing::warn!(%error, "Approved provider store refused"); false })
}
