use super::*;

/// One ended entry the sweeper removes at its deadline, if the entry still
/// records this end. The registry is held weakly: a Runtime that has gone
/// takes its registry with it, and its removals are then nothing.
struct DueRemoval {
    registry: std::sync::Weak<CapsuleRegistry>,
    id: String,
    ended_at: std::time::Instant,
    /// The plan book that names this session's unknown steps. The removal
    /// drops those names once the row is gone.
    plan_book: Arc<StdMutex<PlanBook>>,
}

/// The sweeper's deadline queue, ordered by deadline and then by arrival.
struct RetentionQueue {
    due: std::collections::BTreeMap<(std::time::Instant, u64), DueRemoval>,
    arrivals: u64,
    /// Whether the sweeper thread runs. It is started by the first end that
    /// schedules a removal, and by a later one if that start failed.
    sweeping: bool,
}

/// The one retention sweeper of the process: a plain thread, outside every
/// tokio runtime, so no runtime's shutdown can cancel a removal. It waits on
/// [`RetentionSweeper::wake`] until the earliest deadline, with the queue's
/// lock released while it waits, and takes the registry lock only after the
/// deadline has come.
pub(super) struct RetentionSweeper {
    queue: StdMutex<RetentionQueue>,
    wake: std::sync::Condvar,
}

pub(super) static RETENTION_SWEEPER: RetentionSweeper = RetentionSweeper {
    queue: StdMutex::new(RetentionQueue {
        due: std::collections::BTreeMap::new(),
        arrivals: 0,
        sweeping: false,
    }),
    wake: std::sync::Condvar::new(),
};

impl RetentionSweeper {
    /// Removes `id` from `registry` at `deadline` if the entry still records
    /// the end at `ended_at`. A thread that cannot be started is logged; a
    /// listing still prunes the entry, and the next end tries the start again.
    pub(super) fn schedule(
        &'static self,
        registry: &Arc<CapsuleRegistry>,
        id: &str,
        ended_at: std::time::Instant,
        deadline: std::time::Instant,
        plan_book: &Arc<StdMutex<PlanBook>>,
    ) {
        let mut queue = self.queue.lock().unwrap_or_else(|err| err.into_inner());
        let arrival = queue.arrivals;
        queue.arrivals += 1;
        queue.due.insert(
            (deadline, arrival),
            DueRemoval {
                registry: Arc::downgrade(registry),
                id: id.to_string(),
                ended_at,
                plan_book: Arc::clone(plan_book),
            },
        );
        if !queue.sweeping {
            let started = std::thread::Builder::new()
                .name("ended-capsule-retention".into())
                .spawn(move || self.sweep());
            match started {
                Ok(_) => queue.sweeping = true,
                Err(error) => {
                    tracing::error!(%error, "activation {id}: no thread for its retention")
                }
            }
        }
        drop(queue);
        self.wake.notify_one();
    }

    /// The sweeper thread: one removal at a time, each at its deadline.
    fn sweep(&'static self) {
        loop {
            let due = self.next_due();
            if let Some(registry) = due.registry.upgrade() {
                let removed = {
                    let mut capsules = registry.blocking_write();
                    remove_ended_entry(&mut capsules, &due.id, due.ended_at)
                };
                if removed {
                    purge_unknown_session(&mut plan_book(due.plan_book.as_ref()), &due.id);
                }
            }
        }
    }

    /// Waits until the earliest deadline has come and takes that removal.
    fn next_due(&self) -> DueRemoval {
        let mut queue = self.queue.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            let now = std::time::Instant::now();
            let wait = match queue.due.first_entry() {
                Some(first) if first.key().0 <= now => return first.remove(),
                Some(first) => Some(first.key().0.saturating_duration_since(now)),
                None => None,
            };
            queue = match wait {
                Some(wait) => {
                    self.wake
                        .wait_timeout(queue, wait)
                        .unwrap_or_else(|err| err.into_inner())
                        .0
                }
                None => self.wake.wait(queue).unwrap_or_else(|err| err.into_inner()),
            };
        }
    }
}

/// Takes a settled ended entry away only if it is still this end's: a reader
/// may have pruned it first, or a later start may have replaced it, and
/// neither is this end's to remove. An entry whose revocation is not saved
/// stays.
fn remove_ended_entry(
    capsules: &mut HashMap<String, RunningCapsuleInfo>,
    id: &str,
    ended_at: std::time::Instant,
) -> bool {
    if capsules
        .get(id)
        .is_some_and(|info| info.authority_settled && info.ended_at == Some(ended_at))
    {
        capsules.remove(id);
        true
    } else {
        false
    }
}

/// Drops the oldest unsettled ended rows past [`UNSETTLED_ENDED_CAP`].
pub(super) fn prune_unsettled_over_cap(
    capsules: &mut HashMap<String, RunningCapsuleInfo>,
) -> Vec<String> {
    let mut unsettled: Vec<(std::time::Instant, String)> = capsules
        .iter()
        .filter_map(|(id, info)| {
            let ended_at = info.ended_at?;
            if info.authority_settled {
                None
            } else {
                Some((ended_at, id.clone()))
            }
        })
        .collect();
    if unsettled.len() <= UNSETTLED_ENDED_CAP {
        return Vec::new();
    }
    unsettled.sort();
    let excess = unsettled.len() - UNSETTLED_ENDED_CAP;
    let mut removed = Vec::new();
    for (_, id) in unsettled.into_iter().take(excess) {
        capsules.remove(&id);
        removed.push(id);
    }
    removed
}

/// Drops the oldest activation stops whose row is already gone, past
/// [`UNSETTLED_ENDED_CAP`]. A stop for a row that is still listed stays.
pub(super) async fn cap_orphan_stops(
    registry: &CapsuleRegistry,
    stops: &StdRwLock<HashMap<String, Arc<ActivationStop>>>,
) {
    let present: HashSet<String> = registry.read().await.keys().cloned().collect();
    let mut guard = stops.write().unwrap_or_else(|err| err.into_inner());
    let mut orphans: Vec<(std::time::Instant, String)> = guard
        .iter()
        .filter(|(id, stop)| !present.contains(*id) && stop.flag.requested.load(Ordering::Acquire))
        .map(|(id, stop)| {
            let at = stop
                .unsettled_at
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .unwrap_or_else(std::time::Instant::now);
            (at, id.clone())
        })
        .collect();
    if orphans.len() <= UNSETTLED_ENDED_CAP {
        return;
    }
    orphans.sort();
    let excess = orphans.len() - UNSETTLED_ENDED_CAP;
    for (_, id) in orphans.into_iter().take(excess) {
        guard.remove(&id);
    }
}

/// Removes settled entries whose activation ended at least
/// [`ENDED_CAPSULE_RETENTION`] before `now`, and unsettled entries past
/// [`UNSETTLED_ENDED_CAP`]. The settled end schedules its own removal with
/// the [`RETENTION_SWEEPER`]; a reader still prunes, so the boundary can be
/// read at an injected instant.
pub(super) fn prune_ended(
    capsules: &mut HashMap<String, RunningCapsuleInfo>,
    now: std::time::Instant,
) -> Vec<String> {
    let mut removed = Vec::new();
    capsules.retain(|id, info| match info.ended_at {
        Some(ended_at) if info.authority_settled => {
            let keep = now.duration_since(ended_at) < ENDED_CAPSULE_RETENTION;
            if !keep {
                removed.push(id.clone());
            }
            keep
        }
        _ => true,
    });
    removed.extend(prune_unsettled_over_cap(capsules));
    removed
}
