use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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
        let mut table = super::live().lock().unwrap_or_else(|err| err.into_inner());
        let id = super::key(home, activation, generation);
        remember(&mut table, &id, true);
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
        let mut table = super::live().lock().unwrap_or_else(|err| err.into_inner());
        let id = super::key(home, activation, generation);
        remember(&mut table, &id, false);
        table.stop.get(&id).cloned()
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

fn remember(table: &mut super::Live, id: &(std::path::PathBuf, String, u64), ended: bool) {
    let count = table.ended.len() + table.stop.len();
    let map = if ended {
        &mut table.ended
    } else {
        &mut table.stop
    };
    if let Some(flag) = map.get(id) {
        flag.store(true, Ordering::Release);
    } else if count < super::MAX_ACTIVATIONS {
        map.insert(id.clone(), Arc::new(AtomicBool::new(true)));
    } else {
        table.full = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r2_m3_signal_retention_is_bounded_and_fails_closed() {
        let mut table = super::super::Live {
            full: false,
            calls: Default::default(),
            ended: Default::default(),
            stop: Default::default(),
        };
        for generation in 1..=super::super::MAX_ACTIVATIONS as u64 + 1 {
            remember(
                &mut table,
                &(
                    std::path::PathBuf::from("home"),
                    "activation".into(),
                    generation,
                ),
                true,
            );
        }
        assert_eq!(table.ended.len(), super::super::MAX_ACTIVATIONS);
        assert!(table.full);
    }

    #[test]
    fn r2_m3_completed_calls_release_unset_flags() {
        let home = std::env::temp_dir().join(format!("r2-call-release-{}", rand::random::<u64>()));
        let call =
            super::super::start_call(&home, "a", 1, 1, false, || serde_json::Value::Null).unwrap();
        assert!(call.recv(std::time::Duration::from_secs(1)).is_some());
        drop(call);
        let table = super::super::live().lock().unwrap();
        let id = super::super::key(&home, "a", 1);
        assert!(!table.calls.contains_key(&id));
        assert!(!table.ended.contains_key(&id));
        assert!(!table.stop.contains_key(&id));
    }
}
