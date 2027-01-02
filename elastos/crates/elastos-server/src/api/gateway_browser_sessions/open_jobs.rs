//! How an open of Browser stands, and for how long it answers for the next one.
use super::*;

impl BrowserOpenJobRecord {
    /// Whether this job still answers for the next open of its launch. Once
    /// Runtime has the proof that nothing of it is left, it does not: whoever
    /// asks for its result still reads it, and the next open starts anew.
    pub(super) fn answers_next_open(&self) -> bool {
        self.state.coalesces_open()
            && (!self.instance_release_proven || matches!(self.state, BrowserOpenJobState::Pending))
    }
}

#[derive(Debug, Clone)]
pub(super) enum BrowserOpenJobState {
    Pending,
    Completed(serde_json::Value),
    Failed(serde_json::Value),
}

impl BrowserOpenJobState {
    pub(super) fn coalesces_open(&self) -> bool {
        matches!(self, Self::Pending | Self::Completed(_))
            || matches!(
                self,
                Self::Failed(error)
                    if error.pointer("/outcome/state").and_then(serde_json::Value::as_str)
                        == Some("cleanup_pending")
            )
    }
}

/// Ends a launch that left nothing behind, and lets its window open the next.
pub(in crate::api::gateway) async fn end_browser_launch(
    data_dir: &Path,
    reservation: &BrowserLaunchReservation,
) {
    let registry = BROWSER_SESSION_REGISTRY.get_or_init(Default::default);
    let ended = take_browser_launch(&mut *registry.lock().await, reservation);
    if let Some(BrowserSessionRecord {
        principal_id,
        owner_launch_id,
        ..
    }) = ended
    {
        release_browser_open_job_instance_for_owner(data_dir, &principal_id, &owner_launch_id)
            .await;
    }
}

/// Gives a failed launch that could not end at once to the queue that goes on
/// ending it. Nobody else would: it kept Browser shut until Home started anew.
pub(in crate::api::gateway) async fn hand_over_failed_browser_launch(
    state: &GatewayState,
    reservation: &BrowserLaunchReservation,
    stream: Option<&BrowserStreamCleanup>,
    dispatched: bool,
    only_its_stream_is_open: bool,
) {
    let data_dir = &state.data_dir;
    let Some(stream) = stream else { return };
    // The stream queue closes what is left of a launch on this computer.
    if only_its_stream_is_open
        && gateway_browser_remote::consumer_reservation_absent(data_dir, reservation)
            .unwrap_or(false)
        && discard_browser_vz_transport_preparation(data_dir, reservation)
            .await
            .is_ok()
    {
        let key = browser_stream_cleanup_key(&browser_session_scope(data_dir), &stream.stream_id);
        let registry = BROWSER_SESSION_REGISTRY.get_or_init(Default::default);
        let mut registry = registry.lock().await;
        if registry.pending_stream_cleanups.contains_key(&key) {
            if let Some(ended) = take_browser_launch(&mut registry, reservation) {
                let launch = ended.owner_launch_id;
                registry.launches_left_to_streams.insert(key, launch);
            }
            return;
        }
        // The queue was faster.
        drop(registry);
        return end_browser_launch(data_dir, reservation).await;
    }
    if let Err(error) = record_browser_launch_reconciliation_obligation(
        data_dir,
        reservation,
        &stream.stream_id,
        Some(stream.clone()),
        dispatched,
    )
    .await
    {
        tracing::error!(%error, generation = reservation.generation(), "Browser could not keep what is left of a failed launch");
    }
}

fn take_browser_launch(
    registry: &mut BrowserSessionRegistry,
    reservation: &BrowserLaunchReservation,
) -> Option<BrowserSessionRecord> {
    let record = registry.sessions.get(&reservation.id)?;
    if !reservation.matches_record(record) {
        return None;
    }
    registry.sessions.remove(&reservation.id)
}
