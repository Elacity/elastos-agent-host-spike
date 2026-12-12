//! Single-use engine entry for the confined worker.
use super::{
    ActivationOutcome, ComponentProvider, ComponentState, Linker, V2End, V2RunControl,
    V2_FUEL_SLICE,
};
use elastos_common::worker_load::Outcome;
use elastos_common::ElastosError;
use std::io;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::{mpsc, oneshot};

fn sealed_state() -> ComponentState {
    let mut state = ComponentState::new(None, String::new(), None);
    state.sealed = true;
    state
}

pub fn run_v1(bytes: Vec<u8>, ready: impl FnOnce()) -> Outcome {
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, false) else {
        return Outcome::Trapped;
    };
    drop(bytes);
    let state = sealed_state();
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

pub fn run_v2_guest(bytes: Vec<u8>, ready: impl FnOnce() -> io::Result<()>) -> io::Result<Outcome> {
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, true) else {
        return Ok(Outcome::Trapped);
    };
    drop(bytes);
    // A v1 lifecycle paired with a v2 Run is a protocol mismatch.
    if component
        .get_export_index(None, "elastos:bus/lifecycle@1.0.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut linker = Linker::new(&engine);
    if linker.instance("elastos:bus/types@2.0.0").is_err() {
        return Ok(Outcome::Trapped);
    }
    let state = sealed_state();
    let limited = Arc::new(AtomicBool::new(false));
    let control = V2RunControl {
        exit_order: None,
        runtime_limit: limited.clone(),
        stop_requested: state.stop_requested.clone(),
        cancel_requested: state.cancel_requested.clone(),
        stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
        #[cfg(not(test))]
        max_ticks: super::V2_EPOCH_TICKS,
        #[cfg(test)]
        max_ticks: super::V2_TEST_EPOCH_TICKS,
        fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
        fuel_slice: V2_FUEL_SLICE,
        #[cfg(test)]
        pending_read: Arc::new(AtomicBool::new(false)),
        #[cfg(test)]
        wall_clock: true,
        #[cfg(test)]
        delivered_ticks: None,
        #[cfg(feature = "test-fixtures")]
        observed_presses: None,
    };
    let stop = control.stop_requested.clone();
    let cancel = control.cancel_requested.clone();
    let deadline = control.stop_deadline_elapsed.clone();
    // Dropping the sender would close the stream under a parked guest.
    let (_events, receiver) = mpsc::unbounded_channel();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (started, start) = oneshot::channel();
    let task = rt.spawn(ComponentProvider::run_v2_linked(
        engine,
        component,
        state,
        receiver,
        control,
        linker,
        async move |result| {
            result?;
            let (flushed, wait) = oneshot::channel();
            let closed = || ElastosError::Compute("worker Ready channel closed".into());
            started.send(flushed).map_err(|_| closed())?;
            wait.await.map_err(|_| closed())
        },
    ));
    rt.block_on(async {
        // The caller owns the locked stdout. Keep run suspended until the flush succeeds.
        if let Ok(flushed) = start.await {
            ready()?;
            flushed.send(()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        let result = task.await;
        let cancelled_by_stop = cancel.load(Ordering::Acquire) && stop.load(Ordering::Acquire);
        let cancellation = || {
            if deadline.load(Ordering::Acquire) {
                Outcome::StopDeadline
            } else {
                Outcome::Stopped
            }
        };
        match result {
            Ok(Ok(V2End::Returned)) => Ok(Outcome::Returned),
            Ok(Ok(V2End::Stopped)) => Ok(Outcome::Stopped),
            Ok(Ok(V2End::StopDeadline)) => Ok(Outcome::StopDeadline),
            Err(err) if err.is_cancelled() && cancelled_by_stop => Ok(cancellation()),
            Err(err) => Err(io::Error::other(err)),
            Ok(Err(_)) if cancelled_by_stop => Ok(cancellation()),
            Ok(Err(_)) if limited.load(Ordering::Acquire) => Ok(Outcome::Limited),
            Ok(Err(_)) => Ok(Outcome::Trapped),
        }
    })
}
