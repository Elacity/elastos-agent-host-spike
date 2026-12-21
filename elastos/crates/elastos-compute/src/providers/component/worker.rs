//! Single-use engine entry for the confined worker.
use super::{
    ActivationOutcome, ComponentProvider, ComponentState, EngineProfile, Linker, V2End,
    V2RunControl, V2_FUEL_SLICE,
};
use elastos_common::worker_load::Outcome;
use elastos_common::ElastosError;
use std::io;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::{mpsc, oneshot};
use wasmtime::component::Component;
use wasmtime::Engine;

#[cfg(test)]
std::thread_local! {
    static REFUSE_ENGINE_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Admitted bytes that carry this marker sleep for the v2 stop grace after
/// GuestReady. The confined worker test measures that wait. A normal build
/// leaves `test-hooks` off, so this scan is absent.
#[cfg(feature = "test-hooks")]
pub const STOP_GRACE_MARKER: &[u8] = b"elastos-worker-stop-grace";

fn sealed_state() -> ComponentState {
    let mut state = ComponentState::new(None, String::new(), None);
    state.sealed = true;
    state
}

pub fn run_v1(bytes: Vec<u8>, ready: impl FnOnce()) -> io::Result<Outcome> {
    run_with_state(bytes, ready, sealed_state())
}

/// Only the epoch test executable uses these limits. Its spin cannot end on fuel.
#[cfg(feature = "test-hooks")]
pub fn run_v1_epoch_test(bytes: Vec<u8>, ready: impl FnOnce()) -> io::Result<Outcome> {
    let mut state = sealed_state();
    state.fuel = u64::MAX;
    state.run_deadline = std::time::Duration::from_millis(200);
    run_with_state(bytes, ready, state)
}

fn run_with_state(
    bytes: Vec<u8>,
    ready: impl FnOnce(),
    state: ComponentState,
) -> io::Result<Outcome> {
    let (engine, component) = match guest_bytes(&bytes, false)? {
        GuestBytes::Compiled(engine, component) => (engine, component),
        GuestBytes::Rejected => {
            if exports_lifecycle(&bytes, true, "elastos:bus/lifecycle@2.0.0")? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Outcome::Trapped);
        }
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
    let mut linker = Linker::new(&engine);
    if linker.instance("elastos:bus/types@1.0.0").is_err() {
        return Ok(Outcome::Trapped);
    }
    Ok(
        match ComponentProvider::run_linked(&engine, &component, state, linker, ready) {
            Ok(()) => Outcome::Returned,
            Err(ActivationOutcome::Limited(_)) => Outcome::Limited,
            Err(_) => Outcome::Trapped,
        },
    )
}

pub fn run_v2_guest(bytes: Vec<u8>, ready: impl FnOnce() -> io::Result<()>) -> io::Result<Outcome> {
    #[cfg(feature = "test-hooks")]
    let prove_stop_grace = bytes
        .windows(STOP_GRACE_MARKER.len())
        .any(|window| window == STOP_GRACE_MARKER);
    let (engine, component) = match guest_bytes(&bytes, true)? {
        GuestBytes::Compiled(engine, component) => (engine, component),
        GuestBytes::Rejected => {
            if exports_lifecycle(&bytes, false, "elastos:bus/lifecycle@1.0.0")? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Outcome::Trapped);
        }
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
    let state = sealed_state();
    let limited = Arc::new(AtomicBool::new(false));
    let control = V2RunControl {
        exit_order: None,
        runtime_limit: limited.clone(),
        stop_requested: state.stop_requested.clone(),
        cancel_requested: state.cancel_requested.clone(),
        stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
        #[cfg(not(any(test, feature = "test-hooks")))]
        max_ticks: super::V2_EPOCH_TICKS,
        #[cfg(any(test, feature = "test-hooks"))]
        max_ticks: super::V2_TEST_EPOCH_TICKS,
        #[cfg(not(any(test, feature = "test-hooks")))]
        fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
        #[cfg(any(test, feature = "test-hooks"))]
        fuel: super::V2_TEST_FUEL,
        fuel_slice: V2_FUEL_SLICE,
        #[cfg(test)]
        pending_read: Arc::new(AtomicBool::new(false)),
        #[cfg(test)]
        wall_clock: true,
        #[cfg(test)]
        delivered_ticks: None,
        #[cfg(feature = "test-fixtures")]
        observed_inputs: None,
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
            // GuestReady is already flushed. The first sleep lets the test
            // start its clock. The second sleep is the stop grace, in full.
            #[cfg(feature = "test-hooks")]
            if prove_stop_grace {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::thread::sleep(super::V2_STOP_GRACE);
            }
            flushed.send(()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        let result = task.await;
        let stop_armed = stop.load(Ordering::Acquire);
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

enum GuestBytes {
    Compiled(Engine, Component),
    Rejected,
}

fn resolve_engine(v2: bool) -> elastos_common::Result<Engine> {
    #[cfg(test)]
    if REFUSE_ENGINE_INIT.with(std::cell::Cell::get) {
        return Err(ElastosError::Compute("component engine init failed".into()));
    }
    let profile = if cfg!(target_os = "linux") {
        EngineProfile::LinuxWorker
    } else {
        EngineProfile::Standard
    };
    if v2 {
        ComponentProvider::v2_engine_for(profile)
    } else {
        ComponentProvider::engine_for(profile)
    }
}

/// Engine setup failure stays an I/O error. Rejected bytes are not a setup failure.
fn guest_bytes(bytes: &[u8], v2: bool) -> io::Result<GuestBytes> {
    let engine = resolve_engine(v2).map_err(io::Error::other)?;
    Ok(match Component::from_binary(&engine, bytes) {
        Ok(component) => GuestBytes::Compiled(engine, component),
        Err(_) => GuestBytes::Rejected,
    })
}

/// A lifecycle export compiled for the other engine. Used when the requested
/// engine rejects the bytes, so a mismatch still exits without Ended.
/// Setup failure of that engine is an I/O error, not a missing export.
fn exports_lifecycle(bytes: &[u8], as_v2: bool, export: &str) -> io::Result<bool> {
    match guest_bytes(bytes, as_v2)? {
        GuestBytes::Compiled(_, component) => {
            Ok(component.get_export_index(None, export).is_some())
        }
        GuestBytes::Rejected => Ok(false),
    }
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
    fn only_linux_workers_copy_static_memory() {
        use super::ComponentProvider;

        for (bus, v2, resident) in [
            ("v1", false, ComponentProvider::engine()),
            ("v2", true, ComponentProvider::v2_engine()),
        ] {
            let worker = super::resolve_engine(v2).expect("worker engine");
            let resident = resident.expect("resident engine");
            assert!(resident.get_memory_init_cow(), "{bus} resident");
            assert_eq!(
                worker.get_memory_init_cow(),
                !cfg!(target_os = "linux"),
                "{bus} worker"
            );
        }
    }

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

    struct HoldEngineRefusal;

    impl HoldEngineRefusal {
        fn enter() -> Self {
            super::REFUSE_ENGINE_INIT.with(|slot| slot.set(true));
            Self
        }
    }

    impl Drop for HoldEngineRefusal {
        fn drop(&mut self) {
            super::REFUSE_ENGINE_INIT.with(|slot| slot.set(false));
        }
    }

    fn returning_v1_bytes() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string)
                  (case "invalid" string) (case "unavailable" string)
                  (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("returning v1 guest")
    }

    fn returning_v2_bytes() -> Vec<u8> {
        let source = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
        let parked = concat!(
            "local.get $stream global.set $events\n",
            "      call $new global.set $set\n",
            "      call $next",
        );
        let guest = source.replacen(
            parked,
            "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0",
            1,
        );
        assert_ne!(guest, source, "the returning edit missed the parked guest");
        wat::parse_str(guest).expect("returning v2 guest")
    }

    #[test]
    fn engine_init_failure_is_not_a_guest_trap() {
        let _hold = HoldEngineRefusal::enter();
        let v1 = super::run_v1(returning_v1_bytes(), || {});
        let v2 = super::run_v2_guest(returning_v2_bytes(), || Ok(()));
        for (bus, result) in [("v1", v1), ("v2", v2)] {
            let err = result.unwrap_err();
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::Other,
                "{bus} engine init must fail the worker, got {err}"
            );
            assert!(
                err.to_string().contains("engine"),
                "{bus} engine init error must name the engine, got {err}"
            );
        }
    }

    #[test]
    fn byte_compile_failure_stays_a_guest_trap() {
        let junk = b"not-a-component".to_vec();
        assert_eq!(
            super::run_v1(junk.clone(), || {}).unwrap(),
            Outcome::Trapped
        );
        assert_eq!(
            super::run_v2_guest(junk, || Ok(())).unwrap(),
            Outcome::Trapped
        );
    }
}
