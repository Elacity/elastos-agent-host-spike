use super::*;

pub(super) struct ActivationContextHeld {
    bundle_apps: BundleApps,
    pub(super) id: elastos_common::CapsuleId,
    handle: CapsuleHandle,
    pub(super) component: Arc<ComponentProvider>,
    registry: Arc<RwLock<HashMap<String, RunningCapsuleInfo>>>,
    manifest_capabilities: Arc<StdRwLock<HashMap<String, Vec<AuthorityBound>>>>,
    principal_dids: Arc<StdRwLock<HashMap<String, RunningIdentity>>>,
    model_token_ceilings: Arc<StdRwLock<HashMap<String, AgentModelCeiling>>>,
    activation_stops: Arc<StdRwLock<HashMap<String, Arc<ActivationStop>>>>,
    unwiped_guests: UnwipedGuests,
    /// The launch contents, by capsule id: a content launch's program reads
    /// its content from here until its end, and no other activation does.
    launch_contents: Arc<StdRwLock<HashMap<String, Arc<LaunchContent>>>>,
    shared_files: Arc<crate::shared_files::SharedFiles>,
    runs_left: Arc<crate::model_runs::RunsLeft>,
    /// This activation's stop request, the same value the bridge and the stop
    /// route hold.
    pub(super) stop: Arc<ActivationStop>,
    pub(super) authority: Option<InstanceAuthority>,
    /// Start records for agent sessions. The one end reads the tuple onto
    /// its stop audit, then removes the record once `ended_at` is visible.
    agent_sessions: Arc<tokio::sync::Mutex<AgentLaunchState>>,
    pub(super) plan_book: Arc<StdMutex<PlanBook>>,
    /// This activation's live-run token. The ending releases it after the
    /// plan end is decided and the row records `ended_at`. An effect already
    /// in flight keeps the token until that effect is settled or its record
    /// is unknown. A start that never reaches the ending drops it here.
    pub(super) live_run: Option<AgentLiveRun>,
    /// The same turns the start holds until the session record is stored.
    launch_turns: Arc<StdMutex<HashMap<String, LaunchTurn>>>,
    /// How long the ended entry stays before the sweeper removes it:
    /// [`ENDED_CAPSULE_RETENTION`], which only a unit row shortens.
    retention: std::time::Duration,
    /// The end is owed until the registry entry records it.
    armed: bool,
    /// This plant's data folder, copied when the activation is held, so a
    /// watcher pause matches the plant that armed it.
    #[cfg(test)]
    pub(super) plant_key: String,
    owed: OwedEnd,
    /// Preserve the guest outcome and the authority result across a lost task.
    settled: Option<(String, String, bool)>,
    audited: bool,
}

impl ActivationContextHeld {
    pub(super) fn new(
        runtime: &Runtime,
        handle: &CapsuleHandle,
        component: Arc<ComponentProvider>,
        live_run: Option<AgentLiveRun>,
        members: BundleMembers,
    ) -> Self {
        let authority = runtime
            .instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        // The stop request lives as long as the activation: the bridge looks
        // it up by capsule id on every call, and the stop route by instance id.
        let mut stop = ActivationStop::new(
            authority
                .as_ref()
                .map(|authority| authority.data_dir.clone()),
        );
        stop.members = members;
        // The flag is this start's own until the line below shares it.
        if let Some(flag) = Arc::get_mut(&mut stop.flag) {
            flag.release_app = runtime.release_app_of(handle);
            flag.bundle_app = runtime.bundle_app_of(&handle.id.0);
        }
        let stop = Arc::new(stop);
        runtime
            .activation_stops
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(handle.id.0.clone(), stop.clone());
        Self {
            id: handle.id.clone(),
            handle: handle.clone(),
            component,
            registry: runtime.running_capsules.clone(),
            retention: ENDED_CAPSULE_RETENTION,
            bundle_apps: runtime.bundle_apps.clone(),
            manifest_capabilities: runtime.bridge_manifest_capabilities.clone(),
            principal_dids: runtime.bridge_principal_dids.clone(),
            model_token_ceilings: runtime.bridge_model_token_ceilings.clone(),
            activation_stops: runtime.activation_stops.clone(),
            unwiped_guests: runtime.unwiped_guests.clone(),
            launch_contents: runtime.launch_contents.clone(),
            shared_files: runtime.shared_files.clone(),
            runs_left: runtime.runs_left.clone(),
            stop,
            authority,
            agent_sessions: runtime.agent_launches.clone(),
            plan_book: Arc::clone(&runtime.plan_book),
            live_run,
            launch_turns: Arc::clone(&runtime.launch_turns),
            armed: true,
            owed: OwedEnd::Task,
            settled: None,
            audited: false,
            #[cfg(test)]
            plant_key: runtime.plant_key(),
        }
    }

    /// The reason a stop was requested with, if it was.
    pub(super) fn requested_stop(&self) -> Option<String> {
        self.stop.cause()
    }

    // Join an open stop until its first cause commits, all tickets withdraw,
    // or the bounded cleanup window expires.
    pub(super) async fn wait_for_open_stops(&self, stop_related: bool) {
        let bound = std::time::Duration::from_secs(if stop_related { 40 } else { 2 });
        let deadline = tokio::time::Instant::now() + bound;
        #[cfg(test)]
        let started = std::time::Instant::now();
        #[cfg(test)]
        let mut parked = false;
        loop {
            let notified = self.stop.settled.notified();
            let open = self.stop.any_open();
            if !open || self.stop.cause().is_some() {
                #[cfg(test)]
                if parked {
                    note_stop_ticket_wait_done(&self.id.0, started.elapsed());
                }
                return;
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                #[cfg(test)]
                note_stop_ticket_wait_done(&self.id.0, started.elapsed());
                return;
            }
            #[cfg(test)]
            {
                parked = true;
                note_stop_ticket_wait(&self.id.0);
            }
            if tokio::time::timeout(left, notified).await.is_err() {
                #[cfg(test)]
                note_stop_ticket_wait_done(&self.id.0, started.elapsed());
                return;
            }
        }
    }

    /// Whether the bridge left the guest's call because of its stop.
    pub(super) fn stop_cancelled_guest(&self) -> bool {
        self.stop.cancelled()
    }

    /// The turn this agent's start holds until the session record is stored.
    /// The end takes it before reading that record, so the read cannot pass
    /// the insert.
    async fn hold_launch_turn(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let agent_id = self.live_run.as_ref()?.agent_id.clone();
        let turn = self
            .launch_turns
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&agent_id)?
            .clone();
        Some(turn.lock_owned().await)
    }

    /// Takes away what the start put in place: the provider's activation
    /// entry and the principal the guest ran for, the manifest ceiling, the
    /// model-token ceiling and the launch content. It is called at the one
    /// end of every detached activation, before the entry records the end,
    /// so nothing of the instance is left for a reader or a late bridge call.
    /// The stop request is not this method's: the entry's end takes it away
    /// after the write, so a racing stop still finds it.
    async fn release(&mut self) {
        crate::resource_bridge::forget_agent_plan_dispatch_authority(
            self.authority
                .as_ref()
                .map(|authority| authority.data_dir.as_path()),
            &self.id.0,
        );
        self.component.forget_instance(&self.id).await;
        forget_bundle_app(&self.bundle_apps, &self.id);
        crate::app_answers::run_ended(&self.id.0);
        if let Ok(mut bounds) = self.manifest_capabilities.write() {
            bounds.remove(&self.id.0);
        }
        self.principal_dids
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&self.id.0);
        self.model_token_ceilings
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&self.id.0);
        self.launch_contents
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&self.id.0);
    }

    /// The one ending of a detached activation (M1-R A11-R). `status` is
    /// `failed` with this `cause`, or `stopped` with its own. The session's
    /// pending requests are denied by the Runtime and its grants revoked
    /// before the context goes; the stop is audited once; and the entry is
    /// written last. A revoke the store could not save ends the entry
    /// `failed`, with a cause that names it, and keeps the stop request so a
    /// later sweep still matches its members. A settled end takes the stop
    /// request away only after the entry records the end, so a stop that
    /// finds the entry not ended also finds its request. A settled end's
    /// removal goes to the [`RETENTION_SWEEPER`] from that write. An end
    /// whose revocation is not saved is not scheduled and is not pruned by
    /// age. The registry keeps at most [`UNSETTLED_ENDED_CAP`] of those rows,
    /// and at most that many activation stops whose row is already gone.
    /// The mark at the start of [`Self::end_instance`] has decided the end.
    /// An effect already in flight keeps the token on the plan book until
    /// that effect is settled or its record is unknown. Otherwise the token
    /// drops now, after the end is visible.
    fn release_live_run_after_end(&mut self) {
        let session = self.id.0.clone();
        let mut book = plan_book(&self.plan_book);
        if book
            .inflight
            .values()
            .any(|flight| flight.session_id == session)
        {
            if let Some(run) = self.live_run.take() {
                book.held_runs.insert(session, run);
            }
            return;
        }
        drop(book);
        drop(self.live_run.take());
    }

    /// Audit records outlive a guest's files, so they name none of them.
    pub(super) fn leave_file_names_out(&self, on: bool) {
        if let Some(authority) = &self.authority {
            let logs = [
                authority.pending_store.audit_log(),
                authority.capability_manager.audit_log().clone(),
            ];
            for log in logs {
                log.leave_file_names_out(&self.id.0, on);
            }
        }
    }

    pub(super) async fn end_instance(self, status: &str, cause: &str) {
        self.finish_instance(status, cause, false).await;
    }

    pub(super) async fn finish_instance(mut self, status: &str, cause: &str, during_launch: bool) {
        // The end of this session is decided here, under the plan lock, before
        // the entry records `ended_at`. `begin_agent_stop` does not decide it.
        plan_book(&self.plan_book).mark_stopping(&self.id.0);
        // Publish the end before removing the launch or revoking any tokens.
        // A late wait checks this flag under the lock that removes the launch.
        self.stop.flag.requested.store(true, Ordering::Release);
        #[cfg(unix)]
        crate::api::home_door::launch_ended(&self.id.0);
        // `release` drops a step's admission. A dispatch after that drop
        // cannot see this mark, so a row reads the refusal in between.
        #[cfg(all(test, unix))]
        pause_after_plan_end_mark(&self.id.0).await;
        let (status, cause, authority_settled) = match self.settled.clone() {
            Some(settled) => settled,
            None => {
                // An activation that already ended has no entry to stop; an
                // ending one keeps it until its worker sees the stop flag.
                let _ = self.component.stop(&self.handle).await;
                // A run can cost money. This end is not said before its runs end.
                let runs = &self.stop.flag.model_runs;
                let runs_ended = runs.end().await;
                if !runs_ended {
                    let row = self.registry.read().await.get(&self.id.0).cloned();
                    let (session, principal) = row.map_or_else(
                        || (self.id.0.clone(), None),
                        |row| (row.session_id, row.principal),
                    );
                    self.runs_left.keep(runs, session, principal);
                }
                let settled = settle_instance_authority(
                    self.authority.as_ref(),
                    &self.id.0,
                    cause,
                    Some(self.component.as_ref()),
                    self.stop.flag.guest.as_ref(),
                )
                .await;
                self.shared_files.forget(&self.id.0);
                let ended = match settled {
                    Ok(()) => (status.to_string(), cause.to_string(), true),
                    Err(miss) => {
                        let grants_settled = miss.unlisted.is_none();
                        if let Some(unlisted) = miss.unlisted {
                            *self
                                .stop
                                .unlisted
                                .lock()
                                .unwrap_or_else(|err| err.into_inner()) = unlisted;
                        }
                        (
                            CAPSULE_FAILED.to_string(),
                            format!("{cause}; {}", miss.detail),
                            grants_settled,
                        )
                    }
                };
                let ended = match runs_ended {
                    true => ended,
                    false => (
                        CAPSULE_FAILED.to_string(),
                        format!("{}; {RUN_GOES_ON}", ended.1),
                        ended.2,
                    ),
                };
                self.settled = Some(ended.clone());
                ended
            }
        };
        self.release().await;
        // The app makes no more calls.
        #[cfg(unix)]
        crate::collaboration_direct_messages::commands::launch_ended(&self.id.0);
        #[cfg(test)]
        let ended_key = self.live_run.is_some().then(|| self.plant_key.clone());
        // A refusal before spawn runs inside start_agent_once. It already
        // owns this turn and will never publish a session for this instance.
        let _turn = if during_launch {
            None
        } else {
            self.hold_launch_turn().await
        };
        if let (Some(authority), false) = (&self.authority, self.audited) {
            let record = self
                .agent_sessions
                .lock()
                .await
                .sessions
                .get(&self.id.0)
                .cloned();
            let reason = stop_reason(&status, &cause);
            let log = authority.capability_manager.audit_log();
            match record {
                Some(record) => log.emit(AuditEvent::CapsuleStop {
                    timestamp: SecureTimestamp::now(),
                    capsule_id: self.id.0.clone(),
                    reason,
                    agent_id: Some(record.agent_id),
                    owner: Some(record.owner),
                    cid: Some(record.host_cid),
                    launch_id: Some(record.launch_id),
                    session_id: Some(record.session_id),
                }),
                None => log.capsule_stop(&self.id.0, reason),
            }
            self.audited = true;
        }
        let guest = self.stop.flag.guest.as_ref();
        if let Some(guest) = guest.filter(|guest| guest.is_unwiped()) {
            let left = (self.handle.manifest.name.clone(), guest.clone());
            let unwiped = self.unwiped_guests.lock();
            unwiped.unwrap_or_else(|e| e.into_inner()).push(left);
        }
        #[cfg(test)]
        if guest.is_some() {
            note_guest_step("ended");
        }
        let ended_at = std::time::Instant::now();
        let mut capsules = self.registry.write().await;
        let recorded = if let Some(info) = capsules.get_mut(&self.id.0) {
            if info.ended_at.is_none() {
                info.status = status.to_string();
                info.cause = Some(cause.to_string());
                info.authority_settled = authority_settled;
                info.wipe_failed = self
                    .stop
                    .flag
                    .guest
                    .as_ref()
                    .is_some_and(|g| g.wipe_failed());
                info.ended_at = Some(ended_at);
                true
            } else {
                false
            }
        } else {
            false
        };
        drop(capsules);
        CAPSULE_ENDED.notify_waiters();

        // Order: `mark_stopping` above decides the end, before this row is
        // visible and before the token is released. An effect already in
        // flight keeps the token until that effect is settled or its record
        // is unknown. With nothing in flight, the token drops here. Clearing
        // it before this write would admit a second run while this row is
        // still live. A start that never records a row still drops it here.
        #[cfg(test)]
        if let Some(key) = ended_key {
            await_live_run_gate(&key, "ended").await;
        }
        self.release_live_run_after_end();

        // The start record goes after `ended_at` is visible. A reader that
        // finds no record also finds the session ended, so a second stop does
        // not treat a live guest as a missing record.
        self.agent_sessions.lock().await.sessions.remove(&self.id.0);

        // The stop request is taken away only after the entry records the
        // end, so a stop that finds the entry not ended also finds its
        // request. An end that could not save its revocations keeps that
        // request: its members still name the bundles a later sweep matches.
        if authority_settled {
            self.activation_stops
                .write()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&self.id.0);
        } else {
            *self
                .stop
                .unsettled_at
                .lock()
                .unwrap_or_else(|err| err.into_inner()) = Some(ended_at);
        }
        self.leave_file_names_out(false);
        self.armed = false;

        // A saved revocation is removed on the retention clock. An unsaved one
        // stays, so a later sweep can write it, up to the cap.
        if recorded && authority_settled {
            RETENTION_SWEEPER.schedule(
                &self.registry,
                &self.id.0,
                ended_at,
                ended_at + self.retention,
                &self.plan_book,
            );
        } else if !authority_settled {
            let removed = {
                let mut capsules = self.registry.write().await;
                prune_unsettled_over_cap(&mut capsules)
            };
            if !removed.is_empty() {
                let mut book = plan_book(&self.plan_book);
                for id in &removed {
                    purge_unknown_session(&mut book, id);
                }
            }
            cap_orphan_stops(&self.registry, &self.activation_stops).await;
        }
    }

    /// This guard's owed end, moved into a new guard; this one is left
    /// disarmed.
    fn take_owed(&mut self) -> Self {
        self.armed = false;
        ActivationContextHeld {
            id: self.id.clone(),
            handle: self.handle.clone(),
            component: self.component.clone(),
            registry: self.registry.clone(),
            retention: self.retention,
            bundle_apps: self.bundle_apps.clone(),
            manifest_capabilities: self.manifest_capabilities.clone(),
            principal_dids: self.principal_dids.clone(),
            model_token_ceilings: self.model_token_ceilings.clone(),
            activation_stops: self.activation_stops.clone(),
            unwiped_guests: self.unwiped_guests.clone(),
            launch_contents: self.launch_contents.clone(),
            shared_files: self.shared_files.clone(),
            runs_left: self.runs_left.clone(),
            stop: self.stop.clone(),
            authority: self.authority.clone(),
            agent_sessions: self.agent_sessions.clone(),
            plan_book: Arc::clone(&self.plan_book),
            live_run: self.live_run.take(),
            launch_turns: Arc::clone(&self.launch_turns),
            armed: true,
            owed: self.owed,
            settled: self.settled.take(),
            audited: self.audited,
            #[cfg(test)]
            plant_key: self.plant_key.clone(),
        }
    }

    /// Test only: a retention short enough for a row to wait out in real
    /// time, since the sweeper runs on the real clock.
    #[cfg(test)]
    pub(super) fn retained_for(mut self, retention: std::time::Duration) -> Self {
        self.retention = retention;
        self
    }
}

/// The audit reason one ending carries. A trap is the activation's error; a
/// natural return completed; anything else was stopped.
fn stop_reason(status: &str, cause: &str) -> elastos_runtime::primitives::audit::StopReason {
    use elastos_runtime::primitives::audit::StopReason;
    match status {
        CAPSULE_STOPPED if cause == CAUSE_COMPLETED => StopReason::Completed,
        CAPSULE_STOPPED => StopReason::Requested,
        _ => StopReason::Error(cause.to_string()),
    }
}

/// Whether a start that failed is the stop's doing: the stop took the loading
/// component away, or the epoch callback interrupted its start function. Any
/// other failed start is the guest's own.
pub(super) fn start_ended_by_stop(err: &ElastosError) -> bool {
    match err {
        ElastosError::CapsuleNotFound(_) => true,
        ElastosError::Compute(message) => {
            message == STOPPED_BEFORE_RUN || message == STOPPED_DURING_START
        }
        _ => false,
    }
}

impl Drop for ActivationContextHeld {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.owed == OwedEnd::Lost {
            self.armed = false;
            tracing::error!("activation {}: its end could not run", self.id.0);
            return;
        }
        // The watcher, or the task running the end, went away before the end
        // was recorded. The end still runs, once, from where it got to: in a
        // task first, and on a thread of its own if that task is dropped too.
        // The new guard stays armed until its end is recorded.
        let mut end = self.take_owed();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) if end.owed == OwedEnd::Task => {
                end.owed = OwedEnd::Thread;
                runtime.spawn(end.end_instance(CAPSULE_FAILED, CAUSE_TASK_LOST));
            }
            _ => {
                end.owed = OwedEnd::Lost;
                let thread = std::thread::Builder::new().name("activation-end".into());
                let spawned = thread.spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    if let Ok(runtime) = runtime {
                        runtime.block_on(end.end_instance(CAPSULE_FAILED, CAUSE_TASK_LOST));
                    }
                });
                if let Err(error) = spawned {
                    tracing::error!(%error, "activation {}: no thread for its end", self.id.0);
                }
            }
        }
    }
}
