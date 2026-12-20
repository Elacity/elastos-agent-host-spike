//! Single-use engine entry for the confined worker.
use super::{ActivationOutcome, ComponentProvider, ComponentState, Linker};
use elastos_common::worker_load::Outcome;

pub fn run_v1(bytes: Vec<u8>, ready: impl FnOnce()) -> Outcome {
    run_with_state(bytes, ready, ComponentState::new(None, String::new(), None))
}

/// Only the epoch test executable uses these limits. Its spin cannot end on fuel.
#[cfg(feature = "test-hooks")]
pub fn run_v1_epoch_test(bytes: Vec<u8>, ready: impl FnOnce()) -> Outcome {
    let mut state = ComponentState::new(None, String::new(), None);
    state.fuel = u64::MAX;
    state.run_deadline = std::time::Duration::from_millis(200);
    run_with_state(bytes, ready, state)
}

fn run_with_state(bytes: Vec<u8>, ready: impl FnOnce(), mut state: ComponentState) -> Outcome {
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, false) else {
        return Outcome::Trapped;
    };
    drop(bytes);
    state.sealed = true;
    let mut linker = Linker::new(&engine);
    if linker.instance("elastos:bus/types@1.0.0").is_err() {
        return Outcome::Trapped;
    }
    match ComponentProvider::run_linked(&engine, &component, state, linker, ready) {
        Ok(()) => Outcome::Returned,
        Err(ActivationOutcome::Limited(_)) => Outcome::Limited,
        Err(_) => Outcome::Trapped,
    }
}
