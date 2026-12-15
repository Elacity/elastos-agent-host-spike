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
    Arc, Mutex,
};
use tokio::sync::{mpsc, oneshot};

/// Admitted bytes that carry this marker sleep for the v2 stop grace after
/// GuestReady. The confined worker test measures that wait. A normal build
/// leaves `test-hooks` off, so this scan is absent.
#[cfg(feature = "test-hooks")]
pub const STOP_GRACE_MARKER: &[u8] = b"elastos-worker-stop-grace";

struct V2Task {
    abort: tokio::task::AbortHandle,
    // Installed at the Ready decision, before the guest can enter run.
    events: Option<mpsc::UnboundedSender<super::v2::elastos::bus::types::Event>>,
}

#[derive(Default)]
pub struct WorkerStop {
    requested: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    deadline: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
    task: Mutex<Option<V2Task>>,
}

impl WorkerStop {
    pub fn request_stop(self: &Arc<Self>) -> io::Result<()> {
        let mut slot = self.task.lock().expect("worker task");
        super::raise_flag(&self.requested, &self.wake);
        let Some(task) = slot.take() else {
            return Ok(()); // compiling or synchronous v1
        };
        if task.abort.is_finished() {
            return Ok(());
        }
        let Some(events) = task.events else {
            super::raise_flag(&self.cancel, &self.wake);
            task.abort.abort();
            return Ok(());
        };
        let grace = std::time::Instant::now() + super::V2_STOP_GRACE;
        let _ = events.send(super::v2::elastos::bus::types::Event::Closed);
        drop(events);
        // Neither guest execution nor the pipe reader owns the grace wait.
        let stop = self.clone();
        std::thread::Builder::new().spawn(move || {
            std::thread::sleep(grace.saturating_duration_since(std::time::Instant::now()));
            if !task.abort.is_finished() {
                stop.deadline.store(true, Ordering::Release);
                super::raise_flag(&stop.cancel, &stop.wake);
                task.abort.abort();
            }
        })?;
        Ok(())
    }
}

/// Shipped v1 fuel matches a local activation. The installed stop test
/// builds the worker with `stop-target-fuel`, the same ceiling
/// `prepare_stop_target_for_test` sets on a local entry.
#[cfg(not(feature = "stop-target-fuel"))]
fn v1_fuel() -> u64 {
    super::COMPONENT_FUEL
}

#[cfg(feature = "stop-target-fuel")]
fn v1_fuel() -> u64 {
    u64::MAX
}

fn sealed_state(stop: &WorkerStop) -> ComponentState {
    let mut state = ComponentState::new(None, String::new(), None);
    state.sealed = true;
    state.stop_requested = stop.requested.clone();
    state.cancel_requested = stop.cancel.clone();
    state.wake = stop.wake.clone();
    state
}

pub fn run_v1(bytes: Vec<u8>, stop: &WorkerStop, ready: impl FnOnce()) -> io::Result<Outcome> {
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, false) else {
        if exports_lifecycle(&bytes, true, "elastos:bus/lifecycle@2.0.0") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        return Ok(Outcome::Trapped);
    };
    drop(bytes);
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
    if component
        .get_export_index(None, "elastos:bus/lifecycle@2.0.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut state = sealed_state(stop);
    state.fuel = v1_fuel();
    let mut linker = Linker::new(&engine);
    if linker.instance("elastos:bus/types@1.0.0").is_err() {
        return Ok(Outcome::Trapped);
    }
    if stop.requested.load(Ordering::Acquire) {
        return Ok(Outcome::Stopped);
    }
    let publish = || {
        if stop.requested.load(Ordering::Acquire) {
            return Err(ActivationOutcome::Stopped);
        }
        ready();
        Ok(())
    };
    Ok(
        match ComponentProvider::run_linked(&engine, &component, state, linker, publish) {
            Err(ActivationOutcome::Stopped) => Outcome::Stopped,
            Ok(()) => Outcome::Returned,
            Err(ActivationOutcome::Limited(_)) => Outcome::Limited,
            Err(_) => Outcome::Trapped,
        },
    )
}

pub fn run_v2_guest(
    bytes: Vec<u8>,
    stop: &WorkerStop,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<Outcome> {
    #[cfg(not(feature = "test-hooks"))]
    let fuel_slice = V2_FUEL_SLICE;
    #[cfg(feature = "test-hooks")]
    let (prove_stop_grace, fuel_slice, pause_ms) = {
        let marked = |tag: &[u8]| bytes.windows(tag.len()).any(|window| window == tag);
        // Pace only the two spins. At 250 ms per yield the 30 ticks outlast
        // both Home observation windows. At 5 ms the guest keeps spinning
        // through the 200 ms grace. Both retain the test fuel and tick caps.
        let (slice, pause) = if marked(b"worker-spin-home_start") {
            (10_000, 250)
        } else if marked(b"worker-spin-ignore") {
            (10_000, 5)
        } else {
            (V2_FUEL_SLICE, 0)
        };
        (marked(STOP_GRACE_MARKER), slice, pause)
    };
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, true) else {
        if exports_lifecycle(&bytes, false, "elastos:bus/lifecycle@1.0.0") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        return Ok(Outcome::Trapped);
    };
    drop(bytes);
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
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
    let state = sealed_state(stop);
    let limited = Arc::new(AtomicBool::new(false));
    let control = V2RunControl {
        exit_order: None,
        runtime_limit: limited.clone(),
        stop_requested: state.stop_requested.clone(),
        cancel_requested: state.cancel_requested.clone(),
        stop_deadline_elapsed: stop.deadline.clone(),
        #[cfg(not(any(test, feature = "test-hooks")))]
        max_ticks: super::V2_EPOCH_TICKS,
        #[cfg(any(test, feature = "test-hooks"))]
        max_ticks: super::V2_TEST_EPOCH_TICKS,
        #[cfg(not(any(test, feature = "test-hooks")))]
        fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
        #[cfg(any(test, feature = "test-hooks"))]
        fuel: super::V2_TEST_FUEL,
        fuel_slice,
        #[cfg(test)]
        pending_read: Arc::new(AtomicBool::new(false)),
        #[cfg(test)]
        wall_clock: true,
        #[cfg(test)]
        delivered_ticks: None,
        #[cfg(feature = "test-fixtures")]
        observed_presses: None,
    };
    let cancel = control.cancel_requested.clone();
    let deadline = control.stop_deadline_elapsed.clone();
    // Dropping the sender would close the stream under a parked guest.
    let (events, receiver) = mpsc::unbounded_channel();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (started, start) = oneshot::channel();
    let guest = ComponentProvider::run_v2_linked(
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
    );
    #[cfg(feature = "test-hooks")]
    let guest = async move {
        use std::future::{poll_fn, Future};
        let mut guest = std::pin::pin!(guest);
        poll_fn(|cx| {
            let result = guest.as_mut().poll(cx);
            if pause_ms > 0 && result.is_pending() {
                std::thread::sleep(std::time::Duration::from_millis(pause_ms));
            }
            result
        })
        .await
    };
    let task = rt.spawn(guest);
    // A current-thread runtime first polls the guest inside block_on.
    {
        let mut slot = stop.task.lock().expect("worker task");
        if stop.requested.load(Ordering::Acquire) {
            return Ok(Outcome::Stopped);
        }
        *slot = Some(V2Task {
            abort: task.abort_handle(),
            events: None,
        });
    }
    rt.block_on(async {
        // The caller owns the locked stdout. Keep run suspended until the flush succeeds.
        if let Ok(flushed) = start.await {
            {
                let mut slot = stop.task.lock().expect("worker task");
                let Some(task) = slot.as_mut() else {
                    return Ok(Outcome::Stopped);
                };
                // Keep the Ready write and the running Stop path in the same order.
                ready()?;
                task.events = Some(events);
            }
            // GuestReady is already flushed. The first sleep lets the test
            // start its clock. The second sleep is the stop grace, in full.
            #[cfg(feature = "test-hooks")]
            if prove_stop_grace {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::thread::sleep(super::V2_STOP_GRACE);
            }
            if flushed.send(()).is_err() && !deadline.load(Ordering::Acquire) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
        let result = task.await;
        let stop_armed = stop.requested.load(Ordering::Acquire);
        let cancel_armed = cancel.load(Ordering::Acquire);
        let deadline_armed = deadline.load(Ordering::Acquire);
        match result {
            Ok(Ok(end)) => Ok(guest_end(end, stop_armed, deadline_armed)),
            Err(err) if err.is_cancelled() => {
                match cancellation(stop_armed, cancel_armed, deadline_armed) {
                    Some(outcome) => Ok(outcome),
                    None => Err(io::Error::other(err)),
                }
            }
            Err(err) => Err(io::Error::other(err)),
            Ok(Err(_)) => Ok(
                cancellation(stop_armed, cancel_armed, deadline_armed).unwrap_or(
                    if limited.load(Ordering::Acquire) {
                        Outcome::Limited
                    } else {
                        Outcome::Trapped
                    },
                ),
            ),
        }
    })
}

/// A lifecycle export compiled for the other engine. Used when the requested
/// engine rejects the bytes, so a mismatch still exits without Ended.
fn exports_lifecycle(bytes: &[u8], as_v2: bool, export: &str) -> bool {
    let Ok((_, component)) = ComponentProvider::compile_component(bytes, as_v2) else {
        return false;
    };
    component.get_export_index(None, export).is_some()
}

/// Stop outcomes are reported only when this run armed the matching flag.
/// An unarmed flag stays trapped, so a later stop path has to arm the flag
/// before a cancellation can be trusted as a stop.
fn guest_end(end: V2End, stop: bool, deadline: bool) -> Outcome {
    match end {
        V2End::Returned => Outcome::Returned,
        V2End::Stopped if stop => Outcome::Stopped,
        V2End::StopDeadline if stop && deadline => Outcome::StopDeadline,
        V2End::Stopped | V2End::StopDeadline => Outcome::Trapped,
    }
}

fn cancellation(stop: bool, cancel: bool, deadline: bool) -> Option<Outcome> {
    if !(cancel && stop) {
        return None;
    }
    Some(if deadline {
        Outcome::StopDeadline
    } else {
        Outcome::Stopped
    })
}

#[cfg(test)]
mod tests {
    use super::super::V2End;
    use super::{cancellation, guest_end};
    use elastos_common::worker_load::Outcome;

    #[test]
    fn stop_outcomes_require_the_armed_flag() {
        assert_eq!(guest_end(V2End::Returned, false, false), Outcome::Returned);
        assert_eq!(guest_end(V2End::Stopped, false, false), Outcome::Trapped);
        assert_eq!(guest_end(V2End::Stopped, true, false), Outcome::Stopped);
        assert_eq!(
            guest_end(V2End::StopDeadline, true, false),
            Outcome::Trapped
        );
        assert_eq!(
            guest_end(V2End::StopDeadline, false, true),
            Outcome::Trapped
        );
        assert_eq!(
            guest_end(V2End::StopDeadline, true, true),
            Outcome::StopDeadline
        );
        assert_eq!(cancellation(false, true, true), None);
        assert_eq!(cancellation(true, false, true), None);
        assert_eq!(cancellation(true, true, false), Some(Outcome::Stopped));
        assert_eq!(cancellation(true, true, true), Some(Outcome::StopDeadline));
    }
}
