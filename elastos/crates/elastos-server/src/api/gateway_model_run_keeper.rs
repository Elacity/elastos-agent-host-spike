//! Home's own care for the runs that contacts have open on its models.
//!
//! A run goes on while the rule that admitted it still says yes. When the owner
//! stops sharing, ends an access or a contact, or an access is over, Home writes
//! the end into its list of runs and sees to it that the model's program stops.

use super::*;

/// A model's program that does not answer a cancel holds nobody up for longer.
/// It has the request then, and Home answers for the run by itself.
const CANCEL_WAIT: Duration = Duration::from_secs(2);
/// A Stop is answered after this time, also when Home still looks through the
/// open runs. The look goes on.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Home looks at the open runs again after this time, then after twice as long
/// each time up to the second one.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
const LOOK_AGAIN_MOST: Duration = Duration::from_secs(30);
/// No model runs longer for one answer (`MAX_RUNTIME_MS_LIMIT` of its program),
/// and that time counts from its turn, for which a run waits ten minutes at most.
const LONGEST_RUN: Duration = Duration::from_secs(3600 + 600);

/// Looks again whether this contact may still have the run. `None`: they may,
/// and the answer of the model's program goes out. An answer that was whole
/// before stays theirs.
pub(super) async fn withhold_ended_run(
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    query: RetainedRunQuery<'_>,
) -> Option<Value> {
    if query.record.is_whole() {
        return None;
    }
    let (home, profile) = (data_dir.to_path_buf(), network.clone());
    let id = query.run_id.to_string();
    let look = look_in_time(
        move || -> anyhow::Result<Option<(RemoteModelRunRecord, bool)>> {
            let mut run = remote_model_run(&home, &id)?.context("the model run has no record")?;
            let now = crate::auth::now_ts();
            let goes_on = |run: &RemoteModelRunRecord| {
                super::super::gateway_home_system::model_run_may_go_on(&home, &profile, run, now)
            };
            if run.is_whole() || (!run.share_ended && goes_on(&run)?) {
                return Ok(None);
            }
            let mut lasts = true;
            if run.is_open() {
                if let Err(err) = mark_share_ended(&home, &BTreeSet::from([id.clone()])) {
                    tracing::warn!("the end of {id} could not be written down: {err:#}");
                    lasts = false;
                }
                run.share_ended = true;
            }
            Ok(Some((run, lasts)))
        },
    );
    match look.await {
        Some(Ok(Ok(None))) => None,
        Some(Ok(Ok(Some((record, lasts))))) => {
            // Home stops the program. The contact need not come back for that.
            let keeper = RunKeeper::of(registry, data_dir, network);
            keeper.wake.notify_one();
            if !lasts {
                // What is not written down could be undone by sharing again. So
                // nothing goes out, and nobody reads yet that the answer ended.
                return Some(denied("provider_failure", "model access is unavailable"));
            }
            let now = crate::auth::now_ts();
            let RetainedRunQuery {
                operation,
                run_id,
                after_sequence,
                ..
            } = query;
            Some(index_settlement_reply(
                data_dir,
                now,
                operation,
                run_id,
                &record,
                after_sequence,
            ))
        }
        // Not known is neither a yes nor a no: nothing goes out, and the run stays.
        None => Some(denied(
            MODEL_AUTHORITY_TIMEOUT_CODE,
            MODEL_AUTHORITY_TIMEOUT_MESSAGE,
        )),
        Some(look) => {
            tracing::warn!("whether a model run may go on is not known: {look:?}");
            Some(denied("provider_failure", "model access is unavailable"))
        }
    }
}

/// What the contact gets for a question that the model's program just took.
/// `settled` is the status of an answer that came at once; it is theirs only when
/// Home has looked whether they still may have it.
pub(super) async fn answer_admitted_run(
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    (run_id, record, settled): (String, RemoteModelRunRecord, Option<String>),
    result: Value,
) -> Value {
    let keeper = RunKeeper::of(registry, data_dir, network);
    let (home, profile, run) = (data_dir.to_path_buf(), network.clone(), record.clone());
    let look = look_in_time(move || {
        let now = crate::auth::now_ts();
        super::super::gateway_home_system::model_run_may_go_on(&home, &profile, &run, now)
    });
    let look = look.await;
    let now = crate::auth::now_ts();
    match look {
        Some(Ok(Ok(true))) => {
            if let Some(status) = settled {
                settle_run(data_dir, now, &run_id, &status);
            }
        }
        Some(Ok(Ok(false))) => {
            keeper.look().await;
            let ended = remote_model_run(data_dir, &run_id).ok().flatten();
            return match ended.filter(|run| run.share_ended) {
                Some(run) => index_settlement_reply(data_dir, now, "runs_get", &run_id, &run, 0),
                None => denied("provider_failure", "model access is unavailable"),
            };
        }
        // The run already started. A look that Home could not make in time
        // cannot prove that it may go on, so it is cancelled too.
        _ => {
            cancel_runs(registry, data_dir, vec![(run_id, record)]).await;
            if settled.is_some() {
                return denied(
                    MODEL_AUTHORITY_TIMEOUT_CODE,
                    MODEL_AUTHORITY_TIMEOUT_MESSAGE,
                );
            }
        }
    }
    json!({ "ok": true, "result": result })
}

fn mark_share_ended(data_dir: &Path, ended: &BTreeSet<String>) -> anyhow::Result<()> {
    update_run_index(data_dir, crate::auth::now_ts(), |index| {
        for (run_id, record) in &mut index.runs {
            record.share_ended |= ended.contains(run_id) && record.is_open();
        }
        Ok(())
    })
}

/// The runs to end: those whose contact has no right to them any more, and
/// those that ended before and that the model's program has not confirmed. A
/// run that Home cannot judge now goes on, and the next look asks again.
fn runs_to_end(
    data_dir: &Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
) -> anyhow::Result<Vec<(String, RemoteModelRunRecord)>> {
    let now = crate::auth::now_ts();
    // Runs of one access have one answer, so many of them take one look.
    let mut judged = BTreeMap::new();
    let mut runs = remote_model_runs(data_dir, |record| record.terminal_at.is_none())?;
    runs.retain(|(run_id, run)| {
        let access = (
            run.grant_id.clone(),
            run.source_endpoint_did.clone(),
            run.requester_principal_id.clone(),
            run.offer_id.clone(),
            run.offer_is_hosted,
        );
        run.share_ended
            || *judged.entry(access).or_insert_with(|| {
                super::super::gateway_home_system::model_run_may_go_on(data_dir, network, run, now)
                    .map(|goes_on| !goes_on)
                    .unwrap_or_else(|err| {
                        tracing::warn!("whether {run_id} may go on is not known: {err:#}");
                        false
                    })
            })
    });
    Ok(runs)
}

/// Home's own look at the runs that contacts have open here. It begins with Home
/// and does not depend on anybody who reads: it ends a run whose right is gone,
/// and asks the model's program again until that confirms.
struct RunKeeper {
    registry: std::sync::Weak<ProviderRegistry>,
    data_dir: PathBuf,
    network: crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    wake: tokio::sync::Notify,
    /// Ends a rest, without a look at once.
    look_often: tokio::sync::Notify,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
    /// When nothing that was open can still run. From then on Home looks seldom,
    /// until the next run or the next Stop.
    until: std::sync::Mutex<tokio::time::Instant>,
}

type RunKeepers = std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<RunKeeper>>>;

fn run_keepers(
) -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Arc<RunKeeper>>> {
    static KEEPERS: OnceLock<RunKeepers> = OnceLock::new();
    let keepers = KEEPERS.get_or_init(Default::default);
    keepers.lock().unwrap_or_else(|error| error.into_inner())
}

impl RunKeeper {
    /// The keeper of this Home, for a run that was just admitted or ended.
    fn of(
        registry: &Arc<ProviderRegistry>,
        data_dir: &Path,
        network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    ) -> Arc<Self> {
        let now = tokio::time::Instant::now();
        let until = now + LONGEST_RUN;
        let mut keepers = run_keepers();
        let known = keepers.get(&crate::auth_state_files::home_key(data_dir));
        if let Some(known) = known.filter(|known| {
            std::ptr::eq(known.registry.as_ptr(), Arc::as_ptr(registry))
                && known.network == *network
        }) {
            known.stay_awake();
            return known.clone();
        }
        // It holds no registry, so Home can end while a run is open.
        let keeper = Arc::new(Self {
            registry: Arc::downgrade(registry),
            data_dir: data_dir.to_path_buf(),
            network: network.clone(),
            wake: tokio::sync::Notify::new(),
            look_often: tokio::sync::Notify::new(),
            looking: tokio::sync::Mutex::new(()),
            until: std::sync::Mutex::new(until),
        });
        keepers.insert(crate::auth_state_files::home_key(data_dir), keeper.clone());
        tokio::spawn(keeper.clone().keep());
        keeper
    }

    /// There is a new run, or one that has to end: from now on Home looks often
    /// again, for as long as a run can take. One that looks often goes on.
    fn stay_awake(&self) {
        let now = tokio::time::Instant::now();
        let mut until = self.until.lock().unwrap_or_else(|error| error.into_inner());
        if *until <= now {
            self.look_often.notify_one();
        }
        *until = now + LONGEST_RUN;
    }

    async fn keep(self: Arc<Self>) {
        let mut wait = LOOK_AGAIN;
        loop {
            tokio::select! {
                () = self.wake.notified() => wait = LOOK_AGAIN,
                () = self.look_often.notified() => {
                    wait = LOOK_AGAIN;
                    continue;
                }
                () = tokio::time::sleep(until_next_look(wait)) => {
                    wait = (wait * 2).min(LOOK_AGAIN_MOST);
                }
            }
            self.look().await;
            let mut keepers = run_keepers();
            let other = |keeper: &Arc<Self>| !Arc::ptr_eq(keeper, &self);
            if self.registry.strong_count() == 0 {
                keepers.retain(|_, keeper| other(keeper));
            }
            // Home has ended, or another keeper took over.
            if keepers.values().all(other) {
                return;
            }
            drop(keepers);
            let until = *self.until.lock().unwrap_or_else(|error| error.into_inner());
            if tokio::time::Instant::now() >= until {
                wait = LONGEST_RUN;
            }
        }
    }

    async fn look(&self) {
        let _one = self.looking.lock().await;
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let (home, network) = (self.data_dir.clone(), self.network.clone());
        match tokio::task::spawn_blocking(move || runs_to_end(&home, &network)).await {
            Ok(Ok(runs)) => {
                end_runs(&registry, &self.data_dir, runs).await;
            }
            other => tracing::warn!("open model runs could not be looked through: {other:?}"),
        }
    }
}

fn until_next_look(wait: Duration) -> Duration {
    // The other tests count what the model's program is asked.
    #[cfg(test)]
    if !looks::REPEATED.get() {
        return LONGEST_RUN;
    }
    wait
}

/// Home begins, and some runs may be open from before. So every Stop finds a
/// keeper, also when no contact has asked for anything yet.
pub(crate) fn look_after_model_runs(
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
) {
    let _ = RunKeeper::of(registry, data_dir, network);
}

/// For tests: whether Home looks after its runs. `after` changes that first.
#[cfg(all(test, unix))]
pub(crate) fn has_run_keeper(data_dir: &Path, after: Option<KeeperEnd>) -> bool {
    let key = crate::auth_state_files::home_key(data_dir);
    let mut keepers = run_keepers();
    match (after, keepers.get(&key)) {
        (Some(KeeperEnd::NewProcess), _) => drop(keepers.remove(&key)),
        (Some(KeeperEnd::LongestTime), Some(keeper)) => {
            *keeper.until.lock().unwrap() = tokio::time::Instant::now();
            keeper.wake.notify_one();
        }
        _ => {}
    }
    keepers.contains_key(&key)
}

/// What a run can outlast: the process of this Home, or the keeper's own time.
#[cfg(all(test, unix))]
pub(crate) enum KeeperEnd {
    NewProcess,
    LongestTime,
}

/// The owner stopped sharing something or ended a contact: the open runs of
/// whoever may not ask any more end with it. The look has a task of its own, so
/// a page that closes does not stop it.
pub(in crate::api::gateway) async fn end_open_runs(data_dir: &Path) {
    let keeper = run_keepers()
        .get(&crate::auth_state_files::home_key(data_dir))
        .cloned();
    // Without one, this Home has no network over which a contact could ask.
    if let Some(keeper) = keeper {
        keeper.stay_awake();
        let look = tokio::spawn(async move { keeper.look().await });
        if tokio::time::timeout(STOP_WAIT, look).await.is_err() {
            tracing::warn!("Home still looks through the open model runs");
        }
    }
}

/// End every open run created under a grant, after its denial was saved.
/// Returns the run ids that received a cancel request.
pub(crate) async fn cancel_grant_runs(
    registry: Arc<ProviderRegistry>,
    data_dir: &Path,
    grant_id: &str,
) -> anyhow::Result<Vec<String>> {
    if let Some(keeper) = run_keepers().get(&crate::auth_state_files::home_key(data_dir)) {
        keeper.stay_awake();
    }
    let runs = remote_model_runs_for_grant(data_dir, grant_id)?;
    Ok(end_runs(&registry, data_dir, runs).await)
}

/// Home's own record comes first, so a cancel that is lost changes nothing for
/// the contact; and a record that cannot be written stops no cancel.
async fn end_runs(
    registry: &ProviderRegistry,
    data_dir: &Path,
    runs: Vec<(String, RemoteModelRunRecord)>,
) -> Vec<String> {
    let open = runs.iter().filter(|(_, run)| run.is_open());
    let open: BTreeSet<_> = open.map(|(run_id, _)| run_id.clone()).collect();
    if !open.is_empty() {
        if let Err(err) = mark_share_ended(data_dir, &open) {
            tracing::warn!("the end of {open:?} could not be written down: {err:#}");
        }
    }
    cancel_runs(registry, data_dir, runs).await
}

/// Asks the model's program to stop those of these runs that it has not
/// settled. Returns the ones that received the request.
async fn cancel_runs(
    registry: &ProviderRegistry,
    data_dir: &Path,
    runs: Vec<(String, RemoteModelRunRecord)>,
) -> Vec<String> {
    let open = runs.iter().filter(|(_, run)| run.terminal_at.is_none());
    let asked = open.map(|(run_id, record)| async move {
        cancel_run(registry, data_dir, run_id, record)
            .await
            .then(|| run_id.clone())
    });
    let asked = futures_util::future::join_all(asked).await;
    asked.into_iter().flatten().collect()
}

async fn cancel_run(
    registry: &ProviderRegistry,
    data_dir: &Path,
    run_id: &str,
    record: &RemoteModelRunRecord,
) -> bool {
    let context = match remote_context(&record.remote_principal_id, &record.grant_id) {
        Ok(context) => context,
        Err(err) => {
            tracing::warn!(
                "revoke cancel for {run_id} skipped: no model context for {}: {err}",
                record.remote_principal_id
            );
            return false;
        }
    };
    let request = json!({
        "run_id": run_id,
        "request_id": format!("revoke:{}", record.request_id),
    });
    let Ok(normalized) =
        normalize_model_provider_request("runs_cancel", &request, &context, &record.capsule_id)
    else {
        return false;
    };
    match tokio::time::timeout(CANCEL_WAIT, registry.send_raw("model", &normalized)).await {
        Ok(Ok(result)) if provider_status_error(&result).is_none() => {
            // A settled cancel closes the record; a later sweep skips it.
            if let Some(status) = run_result_terminal_status(&result) {
                mark_run_settled(data_dir, crate::auth::now_ts(), run_id, &status);
            }
            return true;
        }
        Ok(Ok(result)) => {
            if provider_error_code(&result) == "run_not_found" {
                // Nothing runs there under this name, so nobody asks again.
                let now = crate::auth::now_ts();
                mark_run_settled(data_dir, now, run_id, "settlement_unknown");
            }
            tracing::info!(
                "revoke cancel for {run_id} returned {}",
                provider_status_error(&result).unwrap_or_default()
            )
        }
        Ok(Err(err)) => tracing::info!("revoke cancel for {run_id} failed: {err}"),
        Err(_) => tracing::warn!("revoke cancel for {run_id} has no answer yet"),
    }
    false
}
