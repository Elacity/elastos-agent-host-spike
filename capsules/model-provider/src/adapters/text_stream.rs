//! The words of an answer on their way from the model to the page.
//!
//! The record of an answer gets them once a second. Meanwhile they are here, and
//! a look at the answer brings them too.
use super::*;
use crate::journal::StoredRun;

/// The words of a running answer that are not on record yet. The worker adds what
/// the model sends, and recording takes the same words from the front. So these
/// always go on where the last recorded word ends.
#[derive(Clone, Default)]
pub(crate) struct LiveText(Arc<Mutex<String>>);

impl LiveText {
    pub(super) fn push(&self, words: &str) {
        self.0.lock().unwrap().push_str(words);
    }

    fn recorded(&self, bytes: usize) {
        let mut words = self.0.lock().unwrap();
        let end = words.floor_char_boundary(bytes);
        words.drain(..end);
    }

    /// One huge piece of a model is shown once it is on record, in events of the
    /// right size: written out, one character can take six bytes, and the answer
    /// to a look has a fixed largest size.
    fn shown(&self) -> Option<String> {
        let words = self.0.lock().unwrap();
        (!words.is_empty() && words.len() <= LOCAL_TEXT_DELTA_FLUSH_BYTES).then(|| words.clone())
    }
}

impl LiveAdapterExecutor {
    // Snapshot only the unacknowledged suffix. Unlike a live preview this may
    // include a large last piece, so use the normal journal chunk boundary.
    pub(crate) fn pending_words(&self, run_id: &str) -> Option<String> {
        let workers = self.workers.lock().unwrap();
        let WorkerControl::LocalText { live_text, .. } = &workers.get(run_id)?.control else {
            return None;
        };
        let words = live_text.0.lock().unwrap();
        (!words.is_empty()).then(|| words.clone())
    }

    /// The first `bytes` of a run's live words are on record now.
    pub(crate) fn live_text_recorded(&self, run_id: &str, bytes: usize) {
        let workers = self.workers.lock().unwrap();
        if let Some(WorkerControl::LocalText { live_text, .. }) =
            workers.get(run_id).map(|record| &record.control)
        {
            live_text.recorded(bytes);
        }
    }

    /// Adds the live words to a page that has no events, as `live_text`. They come
    /// after the last event, and the next `text_delta` begins with them. After
    /// Stop there are none. A page with events can fill the frame by itself.
    pub(crate) fn add_live_text(&self, run_id: &str, page: &mut Value) {
        let Some(page) = page.get_mut("data") else {
            return;
        };
        if !page["events"].as_array().is_some_and(Vec::is_empty) {
            return;
        }
        let workers = self.workers.lock().unwrap();
        if let Some(WorkerControl::LocalText {
            live_text,
            cancel_tx,
            ..
        }) = workers.get(run_id).map(|record| &record.control)
        {
            if let Some(words) = live_text.shown().filter(|_| !*cancel_tx.borrow()) {
                page["live_text"] = words.into();
            }
        }
    }
}

impl ReconcileResult {
    /// How much of the answer's live text needs no showing once this is applied.
    pub(crate) fn text_bytes(&self) -> usize {
        let Self::StillRunning { events, .. } = self else {
            return usize::MAX;
        };
        events
            .iter()
            .filter(|event| event.kind == "text_delta")
            .filter_map(|event| event.data["text"].as_str())
            .map(str::len)
            .sum()
    }

    pub(crate) fn is_nothing_new(&self, run: &StoredRun) -> bool {
        matches!(self, Self::StillRunning { events, backend_state, status }
            if events.is_empty()
                && *status == run.status
                && Some(backend_state) == run.backend_state.as_ref())
    }
}

pub(super) struct LocalTextStreamState {
    pub(super) output_text: String,
    pub(super) delta_buffer: String,
    pub(super) consumed_response_bytes: u64,
}

impl LocalTextStreamState {
    pub(super) fn new() -> Self {
        Self {
            output_text: String::new(),
            delta_buffer: String::new(),
            consumed_response_bytes: 0,
        }
    }
}

pub(super) fn append_local_text_delta(
    state: &mut LocalTextStreamState,
    offer: &ConfiguredOffer,
    delta: &str,
) -> std::result::Result<(), AdapterFault> {
    let mut next_output = state.output_text.clone();
    next_output.push_str(delta);
    let output = json!({
        "schema": RUN_OUTPUT_TEXT_SCHEMA,
        "text": next_output,
    });
    sanitize_output(&output, offer)?;
    state.output_text = next_output;
    state.delta_buffer.push_str(delta);
    Ok(())
}

pub(super) fn consume_local_text_stream_bytes(
    state: &mut LocalTextStreamState,
    bytes: usize,
) -> std::result::Result<(), AdapterFault> {
    let next_total = state.consumed_response_bytes.saturating_add(bytes as u64);
    if next_total > MAX_BACKEND_BODY_BYTES {
        return Err(AdapterFault::malformed(
            "model backend returned invalid data",
            "text stream body exceeds provider limits",
        ));
    }
    state.consumed_response_bytes = next_total;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_look_brings_live_words_only_when_they_fit_and_belong() {
        let executor = LiveAdapterExecutor::new(Handle::current(), mpsc::channel(1).0);
        let piece = "\u{1}".repeat(LOCAL_TEXT_DELTA_FLUSH_BYTES);
        let live_text = LiveText::default();
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        executor.workers.lock().unwrap().insert(
            "run".into(),
            WorkerRecord {
                generation: 1,
                control: WorkerControl::LocalText {
                    cancel_tx: cancel_tx.clone(),
                    deadline_ms: None,
                    live_text: live_text.clone(),
                    in_line: false,
                },
                join_handle: None,
                retired_handles: Vec::new(),
            },
        );
        let look = |run: &str, events: Value| {
            let mut page = json!({"status": "ok", "data": {"events": events}});
            executor.add_live_text(run, &mut page);
            page["data"]["live_text"].take()
        };
        assert_eq!(look("run", json!([])), Value::Null);
        live_text.push(&piece);
        live_text.push("é");
        assert_eq!(look("run", json!([])), Value::Null, "too large");
        executor.live_text_recorded("run", piece.len());
        assert_eq!(look("run", json!([])), "é");
        assert_eq!(look("run", json!([{"sequence": 1}])), Value::Null);
        assert_eq!(look("another run", json!([])), Value::Null);
        let mut refused = json!({"status": "error", "code": "run_not_found"});
        executor.add_live_text("run", &mut refused);
        assert_eq!(refused, json!({"status": "error", "code": "run_not_found"}));
        // After Stop nothing more is shown.
        cancel_tx.send(true).unwrap();
        assert_eq!(look("run", json!([])), Value::Null);
    }
}
