//! Starting and stopping a resident guest.

use super::*;
use crate::{CapsuleHandle, ComputeProvider, ResidentLifecycle};

#[async_trait]
impl ResidentLifecycle for ComponentProvider {
    /// Starts a loaded activation and returns once the guest is ready. A v1
    /// guest runs on a blocking thread. A v2 guest runs on its own thread, so
    /// a request worker is not the one inside the guest. Dropping the handle
    /// does not end the guest. The worker publishes the outcome and removes
    /// the activation entry when the run ends.
    async fn start_resident(&self, handle: &CapsuleHandle) -> Result<ResidentActivation> {
        self.reap_joined_residents().await;
        let principal_id = self
            .bridge_principals
            .read()
            .await
            .get(&handle.id)
            .cloned()
            .flatten();
        let entries = self.instances.read().await;
        let entry = entries
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
        let is_v2 = entry.manifest.uses_bounded_bus();
        let in_worker = matches!(entry.execution, Execution::Worker(_));
        let halt = (
            entry.stop_requested.clone(),
            entry.cancel_requested.clone(),
            entry.wake.clone(),
        );
        drop(entries);
        let place = match is_v2 && in_worker {
            true => {
                let place = self.place_for(&handle.id, principal_id.clone());
                tokio::select! {
                    biased;
                    () = wait_for_flag(&halt.0, &halt.1, &halt.2) => {
                        return Err(ElastosError::Compute(STOPPED_DURING_START.into()));
                    }
                    place = place => Some(Arc::new(place?)),
                }
            }
            false => None,
        };
        let mut entries = self.instances.write().await;
        // It may have been stopped while it waited for its place.
        let Some(entry) = entries.get_mut(&handle.id) else {
            return Err(ElastosError::Compute(STOPPED_DURING_START.into()));
        };
        if let Execution::Worker(worker) = &mut entry.execution {
            let order = entry.exit_order.clone().ok_or_else(|| {
                ElastosError::Compute("worker activation order is missing".into())
            })?;
            let send = worker
                .start
                .take()
                .ok_or_else(|| ElastosError::Compute("worker already claimed".into()))?;
            let (reply, started) = oneshot::channel();
            let mut cancel = CancelStart(Some(worker.stop.clone()));
            let mut activation = ResidentActivation::worker(handle.clone(), worker.outcome.clone());
            entry.starting = true;
            let (sender, receiver) = mpsc::unbounded_channel();
            Self::queue_launch(entry, &sender);
            let share = self.host_state.share(principal_id.clone());
            let state = self.activation_state(entry, &handle.id, principal_id, &sender);
            entry.events = Some(sender);
            let revoked_all = self.host_state.revoked_all.subscribe();
            let bus = app_bus::WorkerBus::new(
                state,
                &entry.manifest,
                share,
                receiver,
                revoked_all,
                place,
            );
            drop(entries);
            let _ = send.send((order, reply, bus));
            let ready = started.await.is_ok();
            cancel.0 = None;
            if ready {
                return Ok(activation);
            }
            let ended = activation.ended().await;
            // The app's own program can be too large. Any other end of its
            // process, such as one that had no more time, is not the app's.
            let refused = match &ended {
                ActivationOutcome::Driver(DriverCause::Failed(why))
                    if why.starts_with("app_too_large") =>
                {
                    ElastosError::Compute
                }
                ActivationOutcome::Driver(_) => ElastosError::Unavailable,
                _ => ElastosError::Compute,
            };
            return Err(refused(match ended {
                ActivationOutcome::Trapped(_) => {
                    "its program could not be compiled, or failed while it started".into()
                }
                ActivationOutcome::Limited(message) => message,
                ActivationOutcome::Driver(cause) => cause.to_string(),
                _ if is_v2 => STOPPED_DURING_START.into(),
                _ => STOPPED_BEFORE_RUN.into(),
            }));
        }
        drop(entries);
        if is_v2 {
            return self.start_v2_resident(handle).await;
        }
        let hostcall = self.bus_hostcall.read().unwrap().clone();
        #[cfg(any(test, feature = "test-hooks"))]
        let v1_cleanup_hold;
        let ((engine, component), sealed, stop_requested, fuel, run_deadline, exit_order) = {
            let mut instances = self.instances.write().await;
            let instance = instances
                .get_mut(&handle.id)
                .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
            if instance.status != CapsuleStatus::Loading {
                return Err(ElastosError::Compute(format!(
                    "component {} is already running",
                    handle.id.0
                )));
            }
            instance.status = CapsuleStatus::Running;
            #[cfg(any(test, feature = "test-hooks"))]
            {
                v1_cleanup_hold = instance.v1_cleanup_hold.take();
            }
            (
                instance.execution.local(),
                instance.sealed,
                instance.stop_requested.clone(),
                instance.fuel,
                instance.run_deadline,
                instance.exit_order.clone(),
            )
        };

        let state = ComponentState {
            sealed,
            fuel,
            run_deadline,
            stop_requested,
            ..ComponentState::new(hostcall, handle.id.0.clone(), principal_id)
        };

        let (started, started_rx) = tokio::sync::oneshot::channel();
        let (outcome_tx, outcome_rx) = tokio::sync::watch::channel(None);
        let id = handle.id.clone();
        let instances = self.instances.clone();
        let task = tokio::task::spawn_blocking(move || {
            // Keep the entry until the run ends, then take it away before the
            // outcome is visible, so an observer of the outcome never sees a
            // running entry.
            let entry = ActivationEntryGuard { instances, id };
            let outcome =
                match Self::instantiate_component(&engine, &component, state, Some(started)) {
                    Ok(()) => ActivationOutcome::Returned,
                    Err(outcome) => outcome,
                };
            if let Some(order) = exit_order {
                order.observe_outcome(Some(&outcome));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(hold) = v1_cleanup_hold {
                let _ = hold.blocking_recv();
            }
            drop(entry);
            let _ = outcome_tx.send(Some(outcome));
        });

        match started_rx.await {
            Ok(()) => Ok(ResidentActivation::new(handle.clone(), outcome_rx)),
            Err(_) => {
                // The worker ended before entering `run`: an instantiation
                // error, an early trap, or a panic.
                let joined = task.await;
                let outcome = outcome_rx.borrow().clone();
                match joined {
                    Err(err) => Err(ElastosError::Compute(format!(
                        "Component task join error: {err}"
                    ))),
                    Ok(()) => match outcome {
                        Some(
                            ActivationOutcome::Trapped(message)
                            | ActivationOutcome::Limited(message),
                        ) => Err(ElastosError::Compute(message)),
                        Some(ActivationOutcome::Stopped) => {
                            Err(ElastosError::Compute(STOPPED_BEFORE_RUN.into()))
                        }
                        _ => Err(ElastosError::Compute(
                            "component run ended before the guest started".into(),
                        )),
                    },
                }
            }
        }
    }

    async fn stop_resident(&self, handle: &CapsuleHandle) -> Result<()> {
        <Self as ComputeProvider>::stop(self, handle).await
    }
}
