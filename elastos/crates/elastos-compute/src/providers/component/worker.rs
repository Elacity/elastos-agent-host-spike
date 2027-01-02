//! Single-use engine entry for the confined worker.
use super::super::module_instantiate::{compile_part, ModuleBundle};
use super::app_bus::{AppPort, EventPipe};
use super::{
    ActivationOutcome, ComponentProvider, ComponentState, EngineProfile, Linker, V2End,
    V2RunControl, V2_FUEL_SLICE,
};
use elastos_common::worker_load::WireError;
use elastos_common::worker_load::{
    app::{pack, unpack, Program, Source},
    MadeFor, Outcome, MAX_TOTAL_BYTES,
};
use elastos_common::{ElastosError, Form};
use std::collections::BTreeMap;
use std::io;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use tokio::sync::{mpsc, oneshot, Semaphore};
use wasmtime::component::Component;
use wasmtime::{Engine, Module};

#[cfg(test)]
std::thread_local! {
    static REFUSE_ENGINE_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Admitted bytes that carry this marker sleep for the v2 stop grace after
/// GuestReady. The worker measures that wait and ends with `StopDeadline` when
/// it was whole. A normal build leaves `test-hooks` off, so this scan is absent.
#[cfg(feature = "test-hooks")]
pub const STOP_GRACE_MARKER: &[u8] = b"elastos-worker-stop-grace";

/// Every interface the worker gives an app. Home refuses an app that needs
/// another one, by name: a missing interface must never look like a crash.
/// Who adds an interface to a linker below adds it here.
pub const LINKED_INTERFACES: &[&str] = &[
    "elastos:bus/types@1.0.0",
    "elastos:bus/runtime@1.0.0",
    "elastos:bus/identity@1.0.0",
    "elastos:bus/capabilities@1.0.0",
    "elastos:bus/providers@1.0.0",
    "elastos:core/types@0.1.0",
    "elastos:core/runtime@0.1.0",
    "elastos:core/identity@0.1.0",
    "elastos:core/handles@0.1.0",
    // Only for the earlier form, see `elastos_common::Form`.
    "elastos:core/capabilities@0.1.0",
    "elastos:core/providers@0.1.0",
    "elastos:core/clock@0.1.0",
    "elastos:core/random@0.1.0",
    "elastos:ui/ui@0.2.0",
    "elastos:ui/types@0.3.0",
    "elastos:ui/elements@0.3.0",
    "elastos:ui/screen@0.3.0",
    "elastos:ui/texts@0.3.0",
    "elastos:ui/pictures@0.3.0",
    "elastos:ui/files@0.3.0",
    "elastos:ui/tasks@0.3.0",
    "elastos:ui/home@0.3.0",
    "elastos:ui/desk@0.3.0",
    "elastos:ui/media@0.3.0",
    "elastos:modules/modules@0.1.0",
    "elastos:messaging/types@0.1.0",
    "elastos:messaging/inbox@0.1.0",
    // Only for the agreed form.
    "elastos:messaging/people@0.1.0",
    "elastos:home-view/desk@0.1.0",
    "elastos:webspace/files@0.1.0",
    "elastos:carrier/call@0.1.0",
];
/// Given beside them to an app whose signed manifest names a paid item.
pub const PAID_INTERFACE: &str = "elastos:access/proof@0.1.0";

struct V2Task {
    abort: tokio::task::AbortHandle,
    // Installed at the Ready decision, before the guest can enter run.
    events: Option<mpsc::UnboundedSender<super::Told>>,
}

#[derive(Default)]
pub struct WorkerStop {
    requested: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    deadline: Arc<AtomicBool>,
    wake: Arc<tokio::sync::Notify>,
    task: Mutex<Option<V2Task>>,
    /// Set for an app whose calls Home answers. Stop ends the open ones.
    port: OnceLock<Arc<AppPort>>,
    /// Set for an app that has to get all that a release gives it. The test
    /// build of the worker gives the others less, so that a spin ends soon.
    #[cfg(any(test, feature = "test-hooks"))]
    as_released: bool,
}

impl WorkerStop {
    /// For an app that runs with the limits of a release, in a test build too.
    #[cfg(any(test, feature = "test-release-limits"))]
    pub fn as_released() -> Self {
        Self {
            #[cfg(any(test, feature = "test-hooks"))]
            as_released: true,
            ..Self::default()
        }
    }

    /// The ticks and the fuel of one run.
    fn limits(&self) -> (u64, u64) {
        #[cfg(any(test, feature = "test-hooks"))]
        if !self.as_released {
            return (super::V2_TEST_EPOCH_TICKS, super::V2_TEST_FUEL);
        }
        let fuel = crate::providers::fuel_bucket::V2_BUCKET_CAPACITY;
        (super::V2_EPOCH_TICKS, fuel)
    }

    /// A guest that fails after Stop took its call away was stopped. Any other
    /// failure is its own.
    fn failed(&self) -> Outcome {
        match self.port.get() {
            Some(port) if port.cut_by_stop() => Outcome::Stopped,
            _ => Outcome::Trapped,
        }
    }

    pub fn request_stop(self: &Arc<Self>) -> io::Result<()> {
        let mut slot = self.task.lock().expect("worker task");
        super::raise_flag(&self.requested, &self.wake);
        let task = slot.take();
        if let Some(port) = self.port.get() {
            port.close();
        }
        let Some(task) = task else {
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
        let form = self.port.get().map_or(Form::Earlier, |port| port.form());
        let _ = events.send(super::last_event(form).into());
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

/// Shipped v1 fuel matches a local activation. `stop-test-fuel` is a
/// test-only build: the separate stop-target worker uses the same ceiling
/// `prepare_stop_target_for_test` sets on a local entry. A release worker
/// leaves the feature off. See the component-worker README.
#[cfg(not(feature = "stop-test-fuel"))]
fn v1_fuel() -> u64 {
    super::COMPONENT_FUEL
}

#[cfg(feature = "stop-test-fuel")]
fn v1_fuel() -> u64 {
    // Names this build. The acceptance test refuses a program that holds it.
    #[used]
    static MARK: [u8; 29] = *b"elastos-worker-stop-test-fuel";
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

/// Take Home's answers for this run. The port is set once per process.
fn app_state(stop: &WorkerStop, port: &Arc<AppPort>) -> ComponentState {
    let mut state = sealed_state(stop);
    port.attach(&mut state);
    let _ = stop.port.set(port.clone());
    if stop.requested.load(Ordering::Acquire) {
        port.close();
    }
    state
}

/// One Bus v1 app with the whole bus linked. Home answers each call.
pub fn run_v1_app(
    code: AppCode,
    stop: &WorkerStop,
    port: &Arc<AppPort>,
    ready: impl FnOnce(),
) -> io::Result<Outcome> {
    let mut state = app_state(stop, port);
    state.fuel = v1_fuel();
    run_with_state(code, stop, ready, state)
}

/// One Bus v2 app with the whole bus linked. Home answers each call.
pub fn run_v2_app(
    code: AppCode,
    stop: &WorkerStop,
    port: &Arc<AppPort>,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<Outcome> {
    let state = app_state(stop, port);
    let events = port.events().ok_or(io::ErrorKind::InvalidInput)?;
    run_v2(code, stop, ready, state, Some(events))
}

pub fn run_v1(bytes: Vec<u8>, stop: &WorkerStop, ready: impl FnOnce()) -> io::Result<Outcome> {
    let mut state = sealed_state(stop);
    state.fuel = v1_fuel();
    run_with_state(AppCode::Component(bytes), stop, ready, state)
}

/// Only the epoch test executable uses these limits. Its spin cannot end on fuel.
#[cfg(feature = "test-hooks")]
pub fn run_v1_epoch_test(
    bytes: Vec<u8>,
    stop: &WorkerStop,
    ready: impl FnOnce(),
) -> io::Result<Outcome> {
    let mut state = sealed_state(stop);
    state.fuel = u64::MAX;
    state.run_deadline = std::time::Duration::from_millis(200);
    run_with_state(AppCode::Component(bytes), stop, ready, state)
}

fn run_with_state(
    code: AppCode,
    stop: &WorkerStop,
    ready: impl FnOnce(),
    state: ComponentState,
) -> io::Result<Outcome> {
    let creators = state
        .port
        .as_ref()
        .map_or(Vec::new(), |port| port.creators());
    let (GuestBytes::Compiled(engine, component), _) = code.load(false, creators)? else {
        return Ok(Outcome::Trapped);
    };
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
    if component
        .get_export_index(None, "elastos:core/lifecycle@0.1.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut linker = Linker::new(&engine);
    let linked = match &state.port {
        Some(_) => super::link_v1(&mut linker),
        None => linker.instance("elastos:bus/types@1.0.0").map(drop),
    };
    if linked.is_err() {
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
            Err(ActivationOutcome::Trapped(why)) => {
                // The app gave this reason itself, as a v2 app can.
                if let Some(port) = stop
                    .port
                    .get()
                    .filter(|_| why.starts_with(super::V1_REFUSED))
                {
                    port.ended_saying(&why);
                }
                stop.failed()
            }
            Err(_) => stop.failed(),
        },
    )
}

pub fn run_v2_guest(
    bytes: Vec<u8>,
    stop: &WorkerStop,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<Outcome> {
    let code = AppCode::Component(bytes);
    run_v2(code, stop, ready, sealed_state(stop), None)
}

fn run_v2(
    code: AppCode,
    stop: &WorkerStop,
    ready: impl FnOnce() -> io::Result<()>,
    state: ComponentState,
    pipe: Option<EventPipe>,
) -> io::Result<Outcome> {
    #[cfg(not(feature = "test-hooks"))]
    let fuel_slice = V2_FUEL_SLICE;
    #[cfg(feature = "test-hooks")]
    let (prove_stop_grace, fuel_slice, pause_ms) = {
        let marked = |tag: &[u8]| code.bytes().windows(tag.len()).any(|window| window == tag);
        // Pace only the two spins. At 250 ms per yield the 30 ticks outlast
        // both Home observation windows. At 40 ms the guest keeps spinning
        // well past the 200 ms grace. Both retain the test fuel and tick caps.
        let (slice, pause) = if marked(b"worker-spin-home_start") {
            (10_000, 250)
        } else if marked(b"worker-spin-ignore") {
            (10_000, 40)
        } else {
            (V2_FUEL_SLICE, 0)
        };
        (marked(STOP_GRACE_MARKER), slice, pause)
    };
    let creators = state
        .port
        .as_ref()
        .map_or(Vec::new(), |port| port.creators());
    let (GuestBytes::Compiled(engine, component), parts) = code.load(true, creators)? else {
        return Ok(Outcome::Trapped);
    };
    // The other bus's lifecycle export is a protocol mismatch. The process
    // exits without an Ended record. Any other failed start still sends Ended.
    if component
        .get_export_index(None, "elastos:bus/lifecycle@1.0.0")
        .is_some()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut state = state;
    // Every part has its program or its refusal, so nothing compiles here.
    let compiler = Arc::new(Semaphore::new(0));
    compiler.close();
    state.modules = parts.map(|parts| (parts, compiler));
    // Without a port nobody answers, so the guest gets no call at all. Its last
    // event has the form in which a stop tells it.
    let (pins, form) = match &state.port {
        Some(port) => (port.pins(), port.form()),
        None => (&[][..], Form::Earlier),
    };
    let paid = state.paid;
    let named = |id: &str| pins.iter().any(|pin| pin == id) && (paid || id != super::ACCESS_PIN);
    match super::modular::prepare(&component, form, named) {
        Ok(pinned) => state.modular = Some(pinned),
        Err(_) => return Ok(Outcome::Trapped),
    }
    let limited = Arc::new(AtomicBool::new(false));
    let (max_ticks, fuel) = stop.limits();
    let control = V2RunControl {
        exit_order: None,
        runtime_limit: limited.clone(),
        stop_requested: state.stop_requested.clone(),
        cancel_requested: state.cancel_requested.clone(),
        stop_deadline_elapsed: stop.deadline.clone(),
        max_ticks,
        fuel,
        fuel_slice,
        #[cfg(test)]
        pending_read: Arc::new(AtomicBool::new(false)),
        #[cfg(test)]
        wall_clock: true,
        #[cfg(test)]
        delivered_ticks: None,
        #[cfg(feature = "test-fixtures")]
        observed_inputs: None,
    };
    let cancel = control.cancel_requested.clone();
    let deadline = control.stop_deadline_elapsed.clone();
    // Dropping the sender would close the stream under a parked guest.
    let (events, receiver) = pipe.unwrap_or_else(mpsc::unbounded_channel);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let (started, start) = oneshot::channel();
    let port = state.port.clone();
    let held = state.guest_memory.held();
    let guest =
        ComponentProvider::run_v2_linked(engine, state, receiver, control, async move |result| {
            result?;
            let (flushed, wait) = oneshot::channel();
            let closed = || ElastosError::Compute("worker Ready channel closed".into());
            started.send(flushed).map_err(|_| closed())?;
            wait.await.map_err(|_| closed())
        });
    // Only an app of a Home has a place there, and so may have to rest.
    let guest = async move {
        match port {
            Some(port) => port.hold(held, guest).await,
            None => guest.await,
        }
    };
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
            // GuestReady is already flushed. Who reads it may come late, so
            // only the worker can measure its wait. Nobody has sent a Stop: a
            // `StopDeadline` can come from here alone.
            #[cfg(feature = "test-hooks")]
            if prove_stop_grace {
                let began = std::time::Instant::now();
                std::thread::sleep(super::V2_STOP_GRACE);
                if began.elapsed() >= std::time::Duration::from_millis(200) {
                    return Ok(Outcome::StopDeadline);
                }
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
            Ok(Err(error)) => {
                #[cfg(test)]
                GUEST_ERROR.set(Some(error.to_string()));
                if let (ElastosError::Compute(why), Some(port)) = (&error, stop.port.get()) {
                    if let Some(why) = why.strip_prefix(super::APP_ENDED) {
                        port.ended_saying(why);
                    }
                }
                let failed = if limited.load(Ordering::Acquire) {
                    Outcome::Limited
                } else {
                    stop.failed()
                };
                Ok(cancellation(stop_armed, cancel_armed, deadline_armed).unwrap_or(failed))
            }
        }
    })
}

#[cfg(test)]
std::thread_local! {
    /// What the last v2 guest of this thread returned. The outcome drops it.
    pub(super) static GUEST_ERROR: std::cell::Cell<Option<String>> =
        const { std::cell::Cell::new(None) };
}

enum GuestBytes {
    Compiled(Engine, Component),
    Rejected,
}

/// What a worker is given to run.
pub enum AppCode {
    /// A component to compile here. No app of a Home comes this way: Home's
    /// Run for an app is refused without a compiled program.
    Component(Vec<u8>),
    /// A program that a worker of its own compiled from the app that Home
    /// names here, together with what that worker said it is.
    Compiled(Vec<u8>, MadeFor),
}

impl AppCode {
    #[cfg(feature = "test-hooks")]
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Component(bytes) | Self::Compiled(bytes, _) => bytes,
        }
    }

    /// `creators` signed the app's parts. Home named them to this worker.
    fn load(self, v2: bool, creators: Vec<String>) -> io::Result<(GuestBytes, Parts)> {
        match self {
            Self::Component(bytes) => Ok((component_for(&bytes, v2)?, None)),
            Self::Compiled(message, app) => load_compiled(message, &app, v2, creators),
        }
    }
}

/// Compiles bytes for the bus that Home named. Bytes that only the other bus
/// takes are a mismatch, which ends the process without an Ended record.
fn component_for(bytes: &[u8], v2: bool) -> io::Result<GuestBytes> {
    let guest = guest_bytes(bytes, v2)?;
    let other = match v2 {
        true => "elastos:bus/lifecycle@1.0.0",
        false => "elastos:core/lifecycle@0.1.0",
    };
    if matches!(guest, GuestBytes::Rejected) && exports_lifecycle(bytes, !v2, other)? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(guest)
}

/// Names the engine and every setting that compiled code depends on. The same
/// worker program on the same machine gives the same name.
fn engine_name(engine: &Engine) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The parts an app may call, with their programs.
type Parts = Option<Arc<ModuleBundle>>;

fn invalid<E>(_: E) -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// Takes the next `size` bytes off `bytes`.
fn take<'a>(bytes: &mut &'a [u8], size: usize) -> io::Result<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(size).ok_or_else(|| invalid(()))?;
    *bytes = rest;
    Ok(taken)
}

/// An app's own bytes with its parts, for the worker that compiles them.
pub fn pack_source<'a>(
    app: &[u8],
    parts: impl Iterator<Item = (&'a str, &'a [u8])>,
) -> std::result::Result<Vec<u8>, WireError> {
    let (mut source, mut bytes) = (Source { parts: Vec::new() }, app.to_vec());
    for (name, part) in parts {
        source.parts.push((name.to_owned(), part.len()));
        bytes.extend(part);
    }
    pack(&source, &bytes)
}

/// Compiles an app and its parts for a worker of its own to run, and says what
/// they were made from. `None` when no compiler takes the app. A part that no
/// compiler takes is refused when the app calls it, as it always was.
pub fn compile_app(message: Vec<u8>, v2: bool) -> io::Result<Option<Vec<u8>>> {
    let (source, bytes): (Source, _) = unpack(message).map_err(invalid)?;
    let again = pack(&source, &bytes).map_err(io::Error::other)?;
    let parts = source
        .parts
        .iter()
        .try_fold(0usize, |sum, (_, size)| sum.checked_add(*size));
    let app = parts.and_then(|parts| bytes.len().checked_sub(parts));
    let app = app.filter(|size| (1..=MAX_TOTAL_BYTES).contains(&(*size as u64)));
    let mut rest = bytes.as_slice();
    let app = take(&mut rest, app.ok_or_else(|| invalid(()))?)?;
    let GuestBytes::Compiled(engine, component) = component_for(app, v2)? else {
        return Ok(None);
    };
    let digest = elastos_module_record::content_sha256(app);
    let mut programs = component.serialize().map_err(io::Error::other)?;
    let mut program = Program {
        made: MadeFor {
            app: elastos_module_record::encode_lower_hex(&digest),
            engine: engine_name(&engine),
        },
        size: programs.len(),
        parts: Vec::new(),
        too_large: false,
    };
    for (name, size) in source.parts {
        let part = take(&mut rest, size)?;
        let engine = resolve_engine(false).map_err(io::Error::other)?;
        let made = match compile_part(&engine, part) {
            Ok(module) => {
                let part = module.serialize().map_err(io::Error::other)?;
                programs.extend(&part);
                Ok(part.len())
            }
            Err(why) => Err(why.to_owned()),
        };
        program.parts.push((name, made));
    }
    if !program.parts.is_empty() {
        // The app may ask for its own source, and its worker checks the parts.
        programs.extend(again);
    }
    match pack(&program, &programs) {
        Err(WireError::Oversize) => {
            program.too_large = true;
            program.parts.clear();
            pack(&program, &[])
        }
        packed => packed,
    }
    .map(Some)
    .map_err(io::Error::other)
}

/// Loads a compiled program, and only the one Home asked for: made from this
/// app, by this engine with these settings. Its bytes are the ones Home noted
/// when the compiling worker handed them over; custody has checked that.
fn load_compiled(
    message: Vec<u8>,
    app: &MadeFor,
    v2: bool,
    creators: Vec<String>,
) -> io::Result<(GuestBytes, Parts)> {
    let (program, bytes): (Program, _) = unpack(message).map_err(invalid)?;
    let engine = resolve_engine(v2).map_err(io::Error::other)?;
    if program.made != *app || program.made.engine != engine_name(&engine) {
        return Err(invalid(()));
    }
    let mut rest = bytes.as_slice();
    let code = take(&mut rest, program.size)?;
    // SAFETY: `deserialize` runs machine code, so the bytes must come from
    // `serialize` of this engine. Home got them over a pipe of its own from a
    // worker with this very program file, and the checks above and in custody
    // hold them to that worker's answer. An app that takes over its compiler
    // could still answer with code of its own. That code is only ever loaded
    // here, in the confined worker of the same app, where it can do what the
    // app could do by taking over a compiler in this process.
    let component = unsafe { Component::deserialize(&engine, code) }.map_err(io::Error::other)?;
    let guest = GuestBytes::Compiled(engine, component);
    if program.parts.is_empty() {
        return Ok((guest, None));
    }
    let engine = resolve_engine(false).map_err(io::Error::other)?;
    let (mut compiled, mut refused) = (BTreeMap::new(), BTreeMap::new());
    for (name, made) in program.parts {
        match made {
            Ok(size) => {
                let code = take(&mut rest, size)?;
                // SAFETY: as above. A part's program comes in the same answer.
                let part = unsafe { Module::deserialize(&engine, code) };
                compiled.insert(name, part.map_err(io::Error::other)?);
            }
            Err(why) => drop(refused.insert(name, why)),
        }
    }
    // The source is checked like Home did: the app is the one Home named, and
    // its signed record names these parts by their bytes.
    let (source, bytes): (Source, _) = unpack(rest.to_vec()).map_err(invalid)?;
    let mut rest = bytes.as_slice();
    let mut sizes = source.parts.iter().map(|(_, size)| *size);
    let parts = sizes.try_fold(0usize, usize::checked_add);
    let parts = parts.ok_or_else(|| invalid(()))?;
    let root = take(
        &mut rest,
        bytes.len().checked_sub(parts).ok_or_else(|| invalid(()))?,
    )?;
    let digest = elastos_module_record::content_sha256(root);
    if elastos_module_record::encode_lower_hex(&digest) != app.app {
        return Err(invalid(()));
    }
    let mut parts = Vec::with_capacity(source.parts.len());
    for (name, size) in source.parts {
        parts.push((name, take(&mut rest, size)?.to_vec()));
    }
    let bundle = ModuleBundle::new(root.to_vec(), creators, parts).map_err(invalid)?;
    Ok((guest, Some(Arc::new(bundle.ready_made(compiled, refused)))))
}

pub(in crate::providers) fn resolve_engine(v2: bool) -> elastos_common::Result<Engine> {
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
    use super::{cancellation, guest_end, Form};
    use elastos_common::worker_load::Outcome;

    /// The list Home checks is what the two linkers hold, no more. A linker
    /// refuses a second definition, so one real function tells for each.
    #[test]
    fn the_listed_interfaces_are_the_linked_ones() {
        use super::Linker;
        use wasmtime::component::ResourceType;
        let linked = |name: &str, function: &str| {
            let mut linker = Linker::new(&super::resolve_engine(false).unwrap());
            super::super::link_v1(&mut linker).unwrap();
            let mut interface = linker.instance(name).unwrap();
            let any = ResourceType::host::<()>();
            interface.resource(function, any, |_, _| Ok(())).is_err()
        };
        let mut probed = vec![];
        for (interface, function, expected) in [
            ("runtime", "info", true),
            ("identity", "context", true),
            ("capabilities", "request", true),
            ("providers", "invoke", true),
            ("ui", "present", false),
        ] {
            let name = format!("elastos:bus/{interface}@1.0.0");
            assert_eq!(linked(&name, function), expected, "{name}");
            probed.extend(expected.then_some(name));
        }
        // Pinned packages have a linker of their own, one import at a time. An
        // import with no type of its own never fits, and the refusal tells a
        // function that is there from one that is not.
        let engine = super::resolve_engine(true).unwrap();
        let refusal = |form: Form, name: &str, function: &str, pins: &[&str]| {
            let guest = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
            let odd = r#"(param "odd" (tuple u8 char))"#;
            let import = format!(
                r#"(component (import "{name}" (instance (export "{function}" (func {odd}))))"#
            );
            let guest = wat::parse_str(guest.replacen("(component", &import, 1)).unwrap();
            let app = super::Component::new(&engine, guest).unwrap();
            let error = super::super::modular::prepare(&app, form, |id| pins.contains(&id)).err();
            format!("{:#}", error.expect("an import that does not fit"))
        };
        let pins = [
            "elastos:core@0.1",
            "elastos:ui@0.2",
            "elastos:ui@0.3",
            "elastos:modules@0.1",
            "elastos:messaging@0.1",
            "elastos:home-view@0.1",
            "elastos:webspace@0.1",
            "elastos:carrier@0.1",
        ];
        let (handles, earlier) = (Form::Handles, Form::Earlier);
        for (interface, function, forms) in [
            ("core/runtime@0.1.0", "info", &[handles, earlier][..]),
            ("core/identity@0.1.0", "context", &[handles, earlier]),
            ("core/handles@0.1.0", "request", &[handles]),
            ("core/capabilities@0.1.0", "request", &[earlier]),
            ("core/providers@0.1.0", "invoke", &[handles, earlier]),
            ("core/clock@0.1.0", "now-ms", &[handles, earlier]),
            ("core/random@0.1.0", "fill", &[handles, earlier]),
            ("ui/ui@0.2.0", "present", &[handles, earlier]),
            ("ui/screen@0.3.0", "present", &[handles, earlier]),
            ("ui/texts@0.3.0", "read", &[handles, earlier]),
            ("ui/pictures@0.3.0", "put", &[handles, earlier]),
            ("ui/files@0.3.0", "read", &[handles, earlier]),
            ("ui/tasks@0.3.0", "start", &[handles, earlier]),
            ("ui/home@0.3.0", "ask", &[handles, earlier]),
            ("ui/desk@0.3.0", "copy", &[handles, earlier]),
            ("ui/media@0.3.0", "show", &[handles, earlier]),
            ("modules/modules@0.1.0", "inputs", &[handles, earlier]),
            ("modules/modules@0.1.0", "instantiate", &[handles, earlier]),
            ("messaging/inbox@0.1.0", "send", &[handles, earlier]),
            ("messaging/inbox@0.1.0", "next-event", &[handles, earlier]),
            ("messaging/inbox@0.1.0", "look-up", &[handles]),
            ("messaging/inbox@0.1.0", "shown", &[handles]),
            ("messaging/people@0.1.0", "choose", &[handles]),
            ("messaging/people@0.1.0", "again", &[handles]),
            ("home-view/desk@0.1.0", "show", &[handles, earlier]),
            ("webspace/files@0.1.0", "read", &[handles]),
            ("webspace/files@0.1.0", "write", &[handles]),
            ("webspace/files@0.1.0", "list", &[handles]),
            ("webspace/files@0.1.0", "remove", &[handles]),
            ("carrier/call@0.1.0", "ask", &[handles]),
            ("carrier/call@0.1.0", "next", &[handles]),
            ("carrier/call@0.1.0", "answer", &[handles]),
        ] {
            let name = format!("elastos:{interface}");
            let missing = "implementation is missing";
            for form in forms {
                let there = refusal(*form, &name, function, &pins);
                assert!(!there.contains(missing), "{name} {function}: {there}");
                let absent = refusal(*form, &name, "no-such-function", &pins);
                assert!(absent.contains(missing), "{name}: {absent}");
            }
            probed.push(name);
        }
        // A right as a text is no right in the form of handles.
        let text = refusal(handles, "elastos:core/capabilities@0.1.0", "request", &pins);
        assert!(text.contains("is not pinned"), "{text}");
        for form in [handles, earlier] {
            let unpinned = refusal(
                form,
                "elastos:ui/ui@0.2.0",
                "present",
                &["elastos:core@0.1"],
            );
            assert!(unpinned.contains("is not pinned"), "{unpinned}");
        }
        // These have no earlier form.
        for (name, function) in [
            ("elastos:webspace/files@0.1.0", "read"),
            ("elastos:carrier/call@0.1.0", "ask"),
            ("elastos:messaging/people@0.1.0", "choose"),
        ] {
            for (form, pins) in [(handles, &pins[..1]), (earlier, &pins[..])] {
                let refused = refusal(form, name, function, pins);
                assert!(refused.contains("is not pinned"), "{name}: {refused}");
            }
        }
        // The proof comes with its package, which only a paid app may name.
        let proof = super::PAID_INTERFACE;
        for function in ["holder", "check"] {
            for form in [handles, earlier] {
                let there = refusal(form, proof, function, &["elastos:access@0.1"]);
                assert!(!there.contains("implementation is missing"), "{there}");
            }
            let unpinned = refusal(handles, proof, function, &pins);
            assert!(unpinned.contains("is not pinned"), "{unpinned}");
        }
        // An interface of types only has nothing to link.
        let mut listed = super::LINKED_INTERFACES.to_vec();
        listed.retain(|name| !name.contains("/types@") && *name != "elastos:ui/elements@0.3.0");
        listed.sort_unstable();
        probed.sort_unstable();
        probed.dedup();
        assert_eq!(probed, listed);
    }

    /// The sizes of an app's parts come from the worker that compiled it. Ones
    /// that no message can have are refused like any other wrong answer.
    #[test]
    fn a_compiled_app_with_impossible_sizes_of_parts_is_refused() {
        use super::{pack, unpack, MadeFor, Program, Source};
        let app = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
        let app = wat::parse_str(app).unwrap();
        let part = wat::parse_str("(module)").unwrap();
        let source = super::pack_source(&app, [("part", &part[..])].into_iter()).unwrap();
        let made = super::compile_app(source, true).unwrap().unwrap();
        let (program, bytes): (Program, _) = unpack(made).unwrap();
        let parts = program.parts.iter();
        let programs = parts
            .filter_map(|(_, made)| made.as_ref().ok())
            .sum::<usize>();
        let (programs, source) = bytes.split_at(program.size + programs);
        let (_, own): (Source, _) = unpack(source.to_vec()).unwrap();
        let parts = vec![("part".into(), usize::MAX), ("other".into(), 1)];
        let source = pack(&Source { parts }, &own).unwrap();
        let message = pack(&program, &[programs, &source].concat()).unwrap();
        let MadeFor { app, engine } = program.made;
        let refused = super::load_compiled(message, &MadeFor { app, engine }, true, vec![]);
        let refused = refused.err().expect("sizes that nothing has");
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
    }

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
        let v1 = super::run_v1(returning_v1_bytes(), &super::WorkerStop::default(), || {});
        let v2 = super::run_v2_guest(returning_v2_bytes(), &super::WorkerStop::default(), || {
            Ok(())
        });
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
            super::run_v1(junk.clone(), &super::WorkerStop::default(), || {}).unwrap(),
            Outcome::Trapped
        );
        assert_eq!(
            super::run_v2_guest(junk, &super::WorkerStop::default(), || Ok(())).unwrap(),
            Outcome::Trapped
        );
    }
}
