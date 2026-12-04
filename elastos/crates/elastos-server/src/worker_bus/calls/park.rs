#[cfg(test)]
use std::collections::HashMap;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::{Mutex, OnceLock};
#[cfg(test)]
use std::time::Duration;

pub fn park_activation() -> Option<(String, u64)> {
    super::PARK.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|scope| (scope.activation.clone(), scope.generation))
    })
}

pub fn park_cancelled() -> bool {
    super::PARK.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|scope| scope.cancel.load(Ordering::Acquire))
    })
}

pub fn park_ended() -> bool {
    super::PARK.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|scope| scope.ended.load(Ordering::Acquire))
    })
}

pub fn park_stopped() -> bool {
    super::PARK.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|scope| scope.stop.load(Ordering::Acquire))
    })
}

#[cfg(test)]
pub use hooks::*;

pub fn clear_home(home: &Path) {
    let home_key = crate::auth_state_files::home_key(home);
    let mut table = super::live().lock().unwrap_or_else(|err| err.into_inner());
    table.calls.retain(|id, _| id.0 != home_key);
    table.ended.retain(|id, _| id.0 != home_key);
    table.stop.retain(|id, _| id.0 != home_key);
    #[cfg(test)]
    hooks::pauses()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(&home_key);
}

#[cfg(test)]
mod hooks {
    use super::*;
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum ParkPause {
        Admit,
        BeforePark,
    }

    #[derive(Clone, Copy)]
    struct Gate {
        armed: bool,
        arrived: bool,
    }

    pub(super) struct Pause {
        admit: Gate,
        before_park: Gate,
        panic: bool,
    }

    fn fresh_pause() -> Pause {
        let gate = Gate {
            armed: false,
            arrived: false,
        };
        Pause {
            admit: gate,
            before_park: gate,
            panic: false,
        }
    }

    pub(super) fn pauses() -> &'static Mutex<HashMap<PathBuf, Pause>> {
        static CELL: OnceLock<Mutex<HashMap<PathBuf, Pause>>> = OnceLock::new();
        CELL.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn arm_pause(home: &Path, pause: ParkPause) {
        let mut map = pauses().lock().unwrap_or_else(|err| err.into_inner());
        let entry = map
            .entry(crate::auth_state_files::home_key(home))
            .or_insert_with(fresh_pause);
        match pause {
            ParkPause::Admit => {
                entry.admit.armed = true;
                entry.admit.arrived = false;
            }
            ParkPause::BeforePark => {
                entry.before_park.armed = true;
                entry.before_park.arrived = false;
            }
        }
    }

    pub fn pause_arrived(home: &Path, pause: ParkPause) -> bool {
        let map = pauses().lock().unwrap_or_else(|err| err.into_inner());
        map.get(&crate::auth_state_files::home_key(home))
            .is_some_and(|entry| match pause {
                ParkPause::Admit => entry.admit.arrived,
                ParkPause::BeforePark => entry.before_park.arrived,
            })
    }

    pub fn release_pause(home: &Path, pause: ParkPause) {
        let mut map = pauses().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(entry) = map.get_mut(&crate::auth_state_files::home_key(home)) {
            match pause {
                ParkPause::Admit => entry.admit.armed = false,
                ParkPause::BeforePark => entry.before_park.armed = false,
            }
        }
    }

    pub fn arm_park_panic(home: &Path) {
        let mut map = pauses().lock().unwrap_or_else(|err| err.into_inner());
        map.entry(crate::auth_state_files::home_key(home))
            .or_insert_with(fresh_pause)
            .panic = true;
    }

    pub fn wait_park_pause(home: &Path, pause: ParkPause) {
        let home_key = crate::auth_state_files::home_key(home);
        loop {
            let armed = {
                let mut map = pauses().lock().unwrap_or_else(|err| err.into_inner());
                let Some(entry) = map.get_mut(&home_key) else {
                    return;
                };
                match pause {
                    ParkPause::Admit => {
                        if !entry.admit.armed {
                            return;
                        }
                        entry.admit.arrived = true;
                        true
                    }
                    ParkPause::BeforePark => {
                        if !entry.before_park.armed {
                            return;
                        }
                        entry.before_park.arrived = true;
                        true
                    }
                }
            };
            if !armed || park_cancelled() || park_ended() || park_stopped() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn take_park_panic(home: &Path) -> bool {
        let mut map = pauses().lock().unwrap_or_else(|err| err.into_inner());
        map.get_mut(&crate::auth_state_files::home_key(home))
            .is_some_and(|entry| {
                let was = entry.panic;
                entry.panic = false;
                was
            })
    }
}
