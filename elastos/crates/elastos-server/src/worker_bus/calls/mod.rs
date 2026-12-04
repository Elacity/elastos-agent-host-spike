//! Home's call table. One plan wait per activation. Sixteen v2 calls. One v1 call.

mod park;
mod signals;

#[cfg(test)]
pub use park::{
    arm_park_panic, arm_pause, pause_arrived, release_pause, take_park_panic, wait_park_pause,
    ParkPause,
};
pub use park::{clear_home, park_activation, park_cancelled, park_ended, park_stopped};
pub use signals::{call_is_cancelled, cancel_call, end_activation, request_stop};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

const MAX_ACTIVATIONS: usize = 1024;

struct Live {
    full: bool,
    calls: HashMap<(PathBuf, String, u64), HashMap<u64, Arc<AtomicBool>>>,
    ended: HashMap<(PathBuf, String, u64), Arc<AtomicBool>>,
    stop: HashMap<(PathBuf, String, u64), Arc<AtomicBool>>,
}

fn live() -> &'static Mutex<Live> {
    static CELL: OnceLock<Mutex<Live>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(Live {
            full: false,
            calls: HashMap::new(),
            ended: HashMap::new(),
            stop: HashMap::new(),
        })
    })
}

fn key(home: &Path, activation: &str, generation: u64) -> (PathBuf, String, u64) {
    (
        crate::auth_state_files::home_key(home),
        activation.to_string(),
        generation,
    )
}

struct ParkScope {
    cancel: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    activation: String,
    generation: u64,
}

std::thread_local! {
    static PARK: std::cell::RefCell<Option<ParkScope>> = const { std::cell::RefCell::new(None) };
}

pub struct RunningCall {
    home: PathBuf,
    activation: String,
    generation: u64,
    call_id: u64,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    answer: std::sync::mpsc::Receiver<Value>,
}

impl RunningCall {
    pub fn call_id(&self) -> u64 {
        self.call_id
    }

    pub fn recv(&self, limit: Duration) -> Option<Value> {
        self.answer.recv_timeout(limit).ok()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

impl Drop for RunningCall {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        crate::resource_bridge::notify_plan_waiters(Some(&self.home));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        release_slot(&self.home, &self.activation, self.generation, self.call_id);
    }
}

fn release_slot(home: &Path, activation: &str, generation: u64, call_id: u64) {
    let mut table = live().lock().unwrap_or_else(|err| err.into_inner());
    let id = key(home, activation, generation);
    if let Some(calls) = table.calls.get_mut(&id) {
        calls.remove(&call_id);
        if calls.is_empty() {
            table.calls.remove(&id);
            if table
                .ended
                .get(&id)
                .is_some_and(|flag| !flag.load(Ordering::Acquire))
            {
                table.ended.remove(&id);
            }
            if table
                .stop
                .get(&id)
                .is_some_and(|flag| !flag.load(Ordering::Acquire))
            {
                table.stop.remove(&id);
            }
        }
    }
}

pub fn start_call(
    home: &Path,
    activation: &str,
    generation: u64,
    call_id: u64,
    v1: bool,
    work: impl FnOnce() -> Value + Send + 'static,
) -> Result<RunningCall, &'static str> {
    if call_id == 0 || generation == 0 || activation.is_empty() {
        return Err("call");
    }
    let id = key(home, activation, generation);
    let cancel = Arc::new(AtomicBool::new(false));
    let (ended, stop) = {
        let mut table = live().lock().unwrap_or_else(|err| err.into_inner());
        if table.full {
            return Err("activation_full");
        }
        if table
            .ended
            .get(&id)
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err("ended");
        }
        if table
            .stop
            .get(&id)
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err("stopped");
        }
        if table.ended.len() + table.stop.len() + 2 > MAX_ACTIVATIONS {
            return Err("activation_full");
        }
        let v1_busy = v1
            && table
                .calls
                .iter()
                .any(|(item, calls)| item.0 == id.0 && item.1 == activation && !calls.is_empty());
        if v1_busy {
            return Err("v1");
        }
        let calls = table.calls.entry(id.clone()).or_default();
        if calls.len() >= super::codec::MAX_CALLS {
            return Err("full");
        }
        if calls.contains_key(&call_id) {
            return Err("reserved");
        }
        calls.insert(call_id, Arc::clone(&cancel));
        let ended = table
            .ended
            .entry(id.clone())
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone();
        let stop = table
            .stop
            .entry(id)
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone();
        (ended, stop)
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let scope = ParkScope {
        cancel: Arc::clone(&cancel),
        ended,
        stop,
        activation: activation.to_string(),
        generation,
    };
    let home_buf = home.to_path_buf();
    let thread = match std::thread::Builder::new()
        .name("worker-call".into())
        .spawn(move || {
            PARK.with(|slot| *slot.borrow_mut() = Some(scope));
            let value = work();
            PARK.with(|slot| *slot.borrow_mut() = None);
            let _ = tx.send(value);
        }) {
        Ok(thread) => thread,
        Err(_) => {
            release_slot(home, activation, generation, call_id);
            return Err("spawn");
        }
    };
    Ok(RunningCall {
        home: home_buf,
        activation: activation.to_string(),
        generation,
        call_id,
        cancel,
        thread: Some(thread),
        answer: rx,
    })
}

/// Called by the pipe owner after its activation tasks have joined.
/// A new pipe uses a new generation.
pub fn remove_activation(home: &Path, activation: &str, generation: u64) {
    let mut table = live().lock().unwrap_or_else(|err| err.into_inner());
    let id = key(home, activation, generation);
    if !table.calls.contains_key(&id) {
        table.ended.remove(&id);
        table.stop.remove(&id);
    }
}
