use std::path::Path;
use std::sync::atomic::Ordering;

pub fn cancel_call(home: &Path, activation: &str, generation: u64, call_id: u64) -> bool {
    let flag = {
        let table = super::live().lock().unwrap_or_else(|err| err.into_inner());
        table
            .calls
            .get(&super::key(home, activation, generation))
            .and_then(|calls| calls.get(&call_id))
            .cloned()
    };
    let Some(flag) = flag else {
        return false;
    };
    flag.store(true, Ordering::Release);
    crate::resource_bridge::notify_plan_waiters(Some(home));
    true
}

pub fn end_activation(home: &Path, activation: &str, generation: u64) {
    let (ended, flags) = {
        let table = super::live().lock().unwrap_or_else(|err| err.into_inner());
        let id = super::key(home, activation, generation);
        let ended = table.ended.get(&id).cloned();
        let flags = table
            .calls
            .get(&id)
            .map(|calls| calls.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        (ended, flags)
    };
    if let Some(ended) = ended {
        ended.store(true, Ordering::Release);
    }
    for flag in flags {
        flag.store(true, Ordering::Release);
    }
    crate::resource_bridge::notify_plan_waiters(Some(home));
}

pub fn request_stop(home: &Path, activation: &str, generation: u64) {
    let flag = {
        let table = super::live().lock().unwrap_or_else(|err| err.into_inner());
        table
            .stop
            .get(&super::key(home, activation, generation))
            .cloned()
    };
    if let Some(flag) = flag {
        flag.store(true, Ordering::Release);
    }
    crate::resource_bridge::notify_plan_waiters(Some(home));
}

pub fn call_is_cancelled(home: &Path, activation: &str, generation: u64, call_id: u64) -> bool {
    let table = super::live().lock().unwrap_or_else(|err| err.into_inner());
    table
        .calls
        .get(&super::key(home, activation, generation))
        .and_then(|calls| calls.get(&call_id))
        .is_some_and(|flag| flag.load(Ordering::Acquire))
}
