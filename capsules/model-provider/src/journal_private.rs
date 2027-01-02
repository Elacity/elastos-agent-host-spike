//! Runs whose answer stays in the memory of this process.
//!
//! The disk gets the run without the model's words. A read in the same process
//! puts them back. After a restart only the record without them is left.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde_json::{json, Value};

use super::{
    encode_bounded, hashed_path, validate_run_id, ProviderFault, RunJournal, StoredRun,
    MAX_RECOVERY_JOURNAL_ENTRIES,
};
use crate::adapters::{
    is_local_text_backend_state, local_text_cancel_requested, AdapterFault,
    LOCAL_TEXT_BACKEND_STATE_SCHEMA,
};
use crate::contract::BackendReport;

const KEPT_BACK: &str = "the model did not finish this run";

type Held = Mutex<HashMap<String, StoredRun>>;

/// The private runs of each journal of this process.
static HELD: Mutex<Vec<Weak<Held>>> = Mutex::new(Vec::new());

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Whether this process holds the words of a private run. The log leaves out
/// details while it does. Runs whose time is over are let go here.
pub(crate) fn keeps_private_words() -> bool {
    still_held(&mut locked(&HELD), super::now_ms())
}

fn still_held(journals: &mut Vec<Weak<Held>>, now: u64) -> bool {
    let mut any = false;
    journals.retain(|journal| {
        let Some(held) = journal.upgrade() else {
            return false;
        };
        let mut runs = locked(&held);
        runs.retain(|_, run| !super::is_expired_terminal_run(run, now));
        any |= !runs.is_empty();
        true
    });
    any
}

impl AdapterFault {
    pub fn log(&self) {
        if let Some(detail) = &self.detail {
            if keeps_private_words() {
                eprintln!("[model-provider] adapter {}", self.error.code);
                return;
            }
            eprintln!("[model-provider] adapter {}: {}", self.error.code, detail);
        }
    }
}

fn is_private(run: &StoredRun) -> bool {
    elastos_model_contract::is_private_model_request(&run.runtime_binding.request_id)
}

/// The bytes of this run's record on the disk.
pub(super) fn encode_run(run: &StoredRun, limit: u64) -> Result<Vec<u8>, ProviderFault> {
    let bytes = encode_bounded(run, limit)?;
    if is_private(run) {
        let kept = PrivateRuns::for_disk(run)?;
        let here = std::path::Path::new(".");
        let path = hashed_path(here, &kept.run_id);
        super::validate_stored_run(&path, here, Some(&kept.run_id), &kept)?;
        return encode_bounded(&kept, limit);
    }
    Ok(bytes)
}

impl RunJournal {
    pub fn load_run_if_present(&self, run_id: &str) -> Result<Option<StoredRun>, ProviderFault> {
        validate_run_id(run_id).map_err(|_| ProviderFault::invalid_request("invalid run_id"))?;
        let path = hashed_path(&self.runs_dir, run_id);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => self.load_run(run_id).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if self.is_archived_run(run_id)? {
                    self.load_run(run_id).map(Some)
                } else {
                    Ok(None)
                }
            }
            Err(err) => Err(ProviderFault::corrupt_journal(format!(
                "failed to inspect model run journal {}: {err}",
                path.display()
            ))),
        }
    }
}

#[derive(Default)]
pub(super) struct PrivateRuns(Arc<Held>);

impl PrivateRuns {
    fn runs(&self) -> MutexGuard<'_, HashMap<String, StoredRun>> {
        locked(&self.0)
    }

    /// What goes to the disk for this run.
    pub(super) fn for_disk(run: &StoredRun) -> Result<StoredRun, ProviderFault> {
        let mut kept = run.clone();
        kept.output = None;
        if let Some(error) = kept.error.as_mut() {
            error.message = KEPT_BACK.to_string();
            if !plain_code(&error.code) {
                error.code = "backend_failed".to_string();
            }
        }
        if let Some(state) = kept.backend_state.as_ref() {
            if !is_local_text_backend_state(state) {
                return Err(ProviderFault::invalid_request(
                    "a private model run needs a text model",
                ));
            }
            kept.backend_state = Some(json!({
                "schema": LOCAL_TEXT_BACKEND_STATE_SCHEMA,
                "cancel_requested": local_text_cancel_requested(state),
            }));
        }
        for event in &mut kept.events {
            event.data = Value::Object(Default::default());
            if !plain_code(&event.kind) {
                event.kind = "progress".to_string();
            }
            if event.backend_report.is_some() {
                event.backend_report = Some(BackendReport::unknown());
            }
        }
        Ok(kept)
    }

    /// Holds the whole run once its record without words is on the disk.
    pub(super) fn hold(&self, run: &StoredRun) {
        if !is_private(run) {
            return;
        }
        {
            let mut journals = locked(&HELD);
            let this = Arc::downgrade(&self.0);
            journals.retain(|journal| journal.strong_count() > 0);
            if !journals.iter().any(|journal| journal.ptr_eq(&this)) {
                journals.push(this);
            }
        }
        let mut runs = self.runs();
        let now = super::now_ms();
        runs.retain(|_, held| !super::is_expired_terminal_run(held, now));
        if runs.len() >= MAX_RECOVERY_JOURNAL_ENTRIES && !runs.contains_key(&run.run_id) {
            let oldest = runs
                .values()
                .min_by_key(|held| held.updated_at_ms)
                .map(|held| held.run_id.clone());
            if let Some(oldest) = oldest {
                runs.remove(&oldest);
            }
        }
        runs.insert(run.run_id.clone(), run.clone());
    }

    /// The run with its words, when this process still has them for exactly
    /// this record.
    pub(super) fn whole(&self, stored: StoredRun) -> StoredRun {
        if !is_private(&stored) {
            return stored;
        }
        let runs = self.runs();
        match runs.get(&stored.run_id) {
            Some(held)
                if Self::for_disk(held).is_ok_and(|kept| {
                    serde_json::to_value(kept).ok() == serde_json::to_value(&stored).ok()
                }) =>
            {
                held.clone()
            }
            _ => stored,
        }
    }
}

fn plain_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
impl PrivateRuns {
    /// What the log would hear at `now` if this were the only journal.
    pub(super) fn alone_at(&self, now: u64) -> bool {
        still_held(&mut vec![Arc::downgrade(&self.0)], now)
    }
}
