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

struct V2Task {
    abort: tokio::task::AbortHandle,
    message_sent: bool,
    // Installed at the Ready decision, before the guest can enter run.
    events: Option<mpsc::UnboundedSender<super::v2::elastos::bus::types::Event>>,
}

#[derive(Default)]
pub struct WorkerStop {
    pub port: Option<Arc<super::worker_bus::WorkerPort>>,
    requested: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    deadline: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
    task: Mutex<Option<V2Task>>,
}

impl WorkerStop {
    /// One launch Message per task, even if the guest never polls its stream.
    pub fn deliver_message(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut slot = self.task.lock().expect("worker task");
        let task = slot
            .as_mut()
            .filter(|task| !task.message_sent && !task.abort.is_finished())
            .ok_or(io::ErrorKind::InvalidData)?;
        let events = task.events.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        task.message_sent = true;
        events
            .send(super::v2::elastos::bus::types::Event::Message(bytes))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    pub fn request_stop(self: &Arc<Self>) -> io::Result<()> {
        let mut slot = self.task.lock().expect("worker task");
        super::raise_flag(&self.requested, &self.wake);
        if let Some(port) = &self.port {
            port.close();
        }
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

fn sealed_state(stop: &WorkerStop) -> ComponentState {
    let mut state = ComponentState::new(None, String::new(), None);
    state.sealed = true;
    state.port = stop.port.clone();
    state.stop_requested = stop.requested.clone();
    state.cancel_requested = stop.cancel.clone();
    state.wake = stop.wake.clone();
    state
}

pub fn run_v1(bytes: Vec<u8>, stop: &WorkerStop, ready: impl FnOnce() -> bool) -> Outcome {
    let Ok((engine, component)) = ComponentProvider::compile_component(&bytes, false) else {
        return Outcome::Trapped;
    };
    drop(bytes);
    let state = sealed_state(stop);
    let mut linker = Linker::new(&engine);
    if state.port.is_some() {
        if super::ProductCapsuleV1::add_to_linker::<_, super::HasSelf<_>>(&mut linker, |s| s)
            .is_err()
        {
            return Outcome::Trapped;
        }
    } else if linker.instance("elastos:bus/types@1.0.0").is_err() {
        return Outcome::Trapped;
    }
    if stop.requested.load(Ordering::Acquire) {
        return Outcome::Stopped;
    }
    let publish = || {
        // This atomic read orders Ready against the reader's Stop store.
        if stop.requested.load(Ordering::Acquire) {
            return Err(ActivationOutcome::Stopped);
        }
        ready().then_some(()).ok_or(ActivationOutcome::Stopped)?;
        if let Some(port) = &stop.port {
            port.open();
        }
        Ok(())
    };
    match ComponentProvider::run_linked(&engine, &component, state, linker, publish) {
        Err(ActivationOutcome::Stopped) => Outcome::Stopped,
        Ok(()) => Outcome::Returned,
        Err(ActivationOutcome::Limited(_)) => Outcome::Limited,
        Err(_) => Outcome::Trapped,
    }
}

pub fn run_v2_guest(
    bytes: Vec<u8>,
    stop: &WorkerStop,
    ready: impl FnOnce() -> bool,
) -> io::Result<Outcome> {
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
    if stop.port.is_some() {
        if super::v2::ProductCapsuleV2::add_to_linker::<_, super::HasSelf<_>>(&mut linker, |s| s)
            .is_err()
        {
            return Ok(Outcome::Trapped);
        }
    } else if linker.instance("elastos:bus/types@2.0.0").is_err() {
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
    let cancel = control.cancel_requested.clone();
    let deadline = control.stop_deadline_elapsed.clone();
    // Dropping the sender would close the stream under a parked guest.
    let (events, receiver) = mpsc::unbounded_channel();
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
    // A current-thread runtime first polls the guest inside block_on.
    {
        let mut slot = stop.task.lock().expect("worker task");
        if stop.requested.load(Ordering::Acquire) {
            return Ok(Outcome::Stopped);
        }
        *slot = Some(V2Task {
            abort: task.abort_handle(),
            message_sent: false,
            events: None,
        });
    }
    rt.block_on(async {
        // Keep run suspended until the writer confirms the Ready flush.
        if let Ok(flushed) = start.await {
            {
                let mut slot = stop.task.lock().expect("worker task");
                let Some(task) = slot.as_mut() else {
                    return Ok(Outcome::Stopped);
                };
                task.events = Some(events);
            }
            if !ready() {
                return Ok(Outcome::Stopped);
            }
            if let Some(port) = &stop.port {
                port.open();
            }
            if flushed.send(()).is_err() && !deadline.load(Ordering::Acquire) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
        let result = task.await;
        let cancelled_by_stop =
            cancel.load(Ordering::Acquire) && stop.requested.load(Ordering::Acquire);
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
