//! A gate for executor-progress tests, in place of a wall clock.
//!
//! Blocking work under test stops at [`ProgressGate::wait`] until a sibling
//! task on the test's one-thread runtime opens the gate. Work that ran on the
//! runtime's only thread would keep that sibling from running; a watchdog then
//! opens the gate so the test ends, and the test sees who opened it.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

/// How long work waits at a gate before the watchdog opens it.
const WATCHDOG: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct ProgressGate {
    state: Mutex<GateState>,
    changed: Condvar,
    arrived: tokio::sync::Notify,
}

#[derive(Default)]
struct GateState {
    open: bool,
    by_watchdog: bool,
}

impl ProgressGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }

    /// The blocking work's side: say it arrived, then wait until the gate is
    /// opened, or the watchdog opens it. An open gate stays open.
    pub(crate) fn wait(&self) {
        self.arrived.notify_one();
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut state, waited) = self
            .changed
            .wait_timeout_while(state, WATCHDOG, |state| !state.open)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            state.open = true;
            state.by_watchdog = true;
        }
    }

    /// Resolves once work has reached the gate.
    pub(crate) async fn arrived(&self) {
        self.arrived.notified().await;
    }

    pub(crate) fn open(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open = true;
        self.changed.notify_all();
    }

    /// Spawns the sibling task: it opens the gate once work reaches it. It
    /// can run only while the test's own task is waiting, not blocking. Work
    /// that never reaches the gate leaves it closed, and the sibling ends.
    pub(crate) fn spawn_sibling(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let gate = self.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(2 * WATCHDOG, gate.arrived())
                .await
                .is_ok()
            {
                gate.open();
            }
        })
    }

    /// True when the gate was opened by [`ProgressGate::open`], not by the
    /// watchdog.
    pub(crate) fn opened_before_watchdog(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.open && !state.by_watchdog
    }
}
