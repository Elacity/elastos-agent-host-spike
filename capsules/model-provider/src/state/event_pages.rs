//! Paging and byte counts for the events of a model run.

use super::*;

pub(super) fn page_run_events(
    run: &StoredRun,
    after_sequence: u64,
) -> Result<RunEventsPage, ProviderFault> {
    let current_cursor = run.next_sequence.saturating_sub(1);
    if after_sequence >= current_cursor {
        return Ok(RunEventsPage {
            schema: RUN_EVENTS_SCHEMA.to_string(),
            run_id: run.run_id.clone(),
            next_cursor: current_cursor,
            has_more: false,
            events: Vec::new(),
        });
    }

    let mut events = Vec::new();
    let mut total_bytes = 0u64;
    let mut next_cursor = after_sequence;
    let mut has_more = false;

    for event in run
        .events
        .iter()
        .filter(|event| event.sequence > after_sequence)
    {
        let encoded_len = encoded_run_event_len(event)?;
        if !events.is_empty()
            && (events.len() >= MAX_RUN_EVENTS_PAGE_COUNT_LIMIT
                || total_bytes.saturating_add(encoded_len) > MAX_RUN_EVENTS_PAGE_BYTES_LIMIT)
        {
            has_more = true;
            break;
        }
        if encoded_len > MAX_RUN_EVENTS_PAGE_BYTES_LIMIT {
            return Err(ProviderFault::internal(
                "stored model event exceeds provider page limit",
            ));
        }
        total_bytes = total_bytes.saturating_add(encoded_len);
        next_cursor = event.sequence;
        events.push(event.clone());
    }

    Ok(RunEventsPage {
        schema: RUN_EVENTS_SCHEMA.to_string(),
        run_id: run.run_id.clone(),
        next_cursor,
        has_more,
        events,
    })
}

pub(super) fn encoded_run_event_len(event: &RunEvent) -> Result<u64, ProviderFault> {
    Ok(serde_json::to_vec(event)
        .map_err(|err| ProviderFault::internal(format!("failed to encode run event: {err}")))?
        .len() as u64)
}

pub(super) fn run_event_bytes_total(events: &[RunEvent]) -> Result<u64, ProviderFault> {
    events.iter().try_fold(0u64, |total, event| {
        encoded_run_event_len(event).map(|bytes| total.saturating_add(bytes))
    })
}
