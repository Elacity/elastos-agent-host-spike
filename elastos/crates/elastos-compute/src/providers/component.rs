//! WASM Component Model provider for the ElastOS component ABI.

use async_trait::async_trait;
use elastos_common::worker_load::Outcome;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc as thread_mpsc;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Condvar, Mutex, OnceLock,
};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch, RwLock, Semaphore};
use wasmtime::component::{
    bindgen, Component, Destination, HasSelf, Linker, Source, StreamConsumer, StreamProducer,
    StreamReader, StreamResult,
};
use wasmtime::{
    Config, Engine, Store, StoreContextMut, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline,
    WasmFeatures,
};

use elastos_common::{
    CapsuleId, CapsuleManifest, CapsuleRuntimeAbi, CapsuleStatus, CapsuleType, ElastosError,
    Result, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_guest::{
    bus as guest_bus,
    runtime::{ResponseEnvelope, RuntimeRequest, RuntimeResponse},
};

use crate::providers::bus2_ui::{Block, Choice, Frame, InputKind};
use crate::{CapsuleHandle, CapsuleInfo, ComputeProvider, ResidentLifecycle};

type HostAnswer = std::result::Result<String, String>;
use super::module_instantiate::{PartRun, PART_FUEL, PART_MEMORY};
use super::ModuleBundle;
use super::{BridgeHostcall, BridgeHostcallAsync, BridgeLegGuard, ComponentBridgeLeg, EndLetGo};

bindgen!({
    path: "../../wit",
    world: "product-capsule-v1",
});

mod access;
pub(super) mod app_bus;
pub(super) mod guest_clock;
pub(super) mod worker;

mod v2 {
    wasmtime::component::bindgen!({
        path: "../../wit-bus-v2",
        world: "product-capsule-v2",
        imports: {
            "elastos:bus/random.fill": store | trappable,
            "elastos:bus/modules.inputs": store | trappable,
        },
    });
}

mod v2_messaging {
    wasmtime::component::bindgen!({
        path: "../../wit-bus-v2",
        world: "messaging-host",
    });
}

type V2MessagingError = v2_messaging::elastos::messaging::types::MessagingError;
type V2InboxEvent = v2_messaging::elastos::messaging::types::InboxEvent;

/// Nested deadlines for `elastos:messaging/inbox@0.1.0` hostcalls:
/// - `send`: outer 10 s > 9 s at Home's door > 7.5 s for the whole delivery.
/// - `next-event`: outer 30 s > inner inbox park (25 s).
const V2_MESSAGING_SEND_DEADLINE: Duration = Duration::from_secs(10);
const V2_MESSAGING_NEXT_EVENT_DEADLINE: Duration = Duration::from_secs(30);
const V2_MESSAGING_BODY_MAX: usize = 32 * 1024;
const V2_MESSAGING_ATTACHMENTS_MAX: usize = 16;
const V2_MESSAGING_ATTACHMENT_BYTES_MAX: usize = 512;
/// Refuses the generic call for a backend with an interface of its own.
const OWN_INTERFACE: &str = "this service has its own interface; the app must pin it";
const MESSAGING_SEND_URI: &str = "elastos://messaging/inbox/send";
const MESSAGING_NEXT_EVENT_URI: &str = "elastos://messaging/inbox/next_event";
const MESSAGING_PIN: &str = "elastos:messaging@0.1";

mod modular {
    use super::v2_messaging::elastos::messaging;
    use super::{v2::elastos::bus, Component, ComponentState, HasSelf, Linker};
    wasmtime::component::bindgen!({
        path: ["../../wit/packages/core-0.1", "../../wit/packages/ui-0.2"],
        inline: "package elastos:host; world pinned { import elastos:ui/ui@0.2.0; export elastos:core/lifecycle@0.1.0; }",
        world: "elastos:host/pinned",
        with: { "elastos:core/types": super::v2::elastos::bus::types },
    });

    pub(super) enum Bindings {
        Pinned(Pinned),
        Legacy(super::v2::ProductCapsuleV2),
    }

    impl Bindings {
        pub(super) async fn instantiate_async(
            store: &mut wasmtime::Store<ComponentState>,
            component: &Component,
            linker: &Linker<ComponentState>,
        ) -> wasmtime::Result<Self> {
            match store.data().modular.clone() {
                Some(pre) => pre.instantiate_async(store).await.map(Self::Pinned),
                None => super::v2::ProductCapsuleV2::instantiate_async(store, component, linker)
                    .await
                    .map(Self::Legacy),
            }
        }
    }

    // Bind the same host functions (including trappable random.fill) under
    // exact package names. Wasmtime alone accepts absent empty instances.
    pub(super) fn prepare(
        component: &Component,
        pinned: impl Fn(&str) -> bool,
    ) -> wasmtime::Result<PinnedPre<ComponentState>> {
        let mut linker = Linker::<ComponentState>::new(component.engine());
        let ty = component.component_type();
        let lifecycle = "elastos:core/lifecycle@0.1.0";
        if !ty.exports(component.engine()).any(|(n, _)| n == lifecycle) {
            wasmtime::bail!("component must export {lifecycle}");
        }
        for (name, _) in ty.imports(component.engine()) {
            macro_rules! bind {
                ($module:ident) => {
                    bus::$module::add_to_linker_instance::<_, HasSelf<_>>(
                        &mut linker.instance(name)?,
                        |s| s,
                    )?
                };
            }
            match name {
                "elastos:core/types@0.1.0" => bind!(types),
                "elastos:core/runtime@0.1.0" => bind!(runtime),
                "elastos:core/identity@0.1.0" => bind!(identity),
                "elastos:core/capabilities@0.1.0" => bind!(capabilities),
                "elastos:core/providers@0.1.0" => bind!(providers),
                "elastos:core/clock@0.1.0" => bind!(clock),
                "elastos:core/random@0.1.0" => bind!(random),
                "elastos:ui/ui@0.2.0" if pinned("elastos:ui@0.2") => {
                    elastos::ui::ui::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?
                }
                "elastos:modules/modules@0.1.0" if pinned("elastos:modules@0.1") => bind!(modules),
                "elastos:messaging/types@0.1.0" if pinned("elastos:messaging@0.1") => {
                    messaging::types::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?
                }
                "elastos:messaging/inbox@0.1.0" if pinned("elastos:messaging@0.1") => {
                    messaging::inbox::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s)?
                }
                _ => wasmtime::bail!("component import {name} is not pinned"),
            }
        }
        PinnedPre::new(linker.instantiate_pre(component)?)
    }
}

/// The one place each bus is linked, for this process and for a worker.
fn link_v1(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {
    ProductCapsuleV1::add_to_linker::<_, HasSelf<_>>(linker, |state| state)
}

fn link_v2(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {
    v2::ProductCapsuleV2::add_to_linker::<_, HasSelf<_>>(linker, |state| state)
}

/// Only an app whose signed manifest names a paid item gets this one.
fn link_access(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {
    access::add_to_linker(linker)
}

pub(super) type V2BusError = v2::elastos::bus::types::BusError;
type V2Result<T> = std::result::Result<T, V2BusError>;

const COMPONENT_FUEL: u64 = 100_000_000;
/// Yield the executor this often so one busy guest does not hold the thread.
/// The token bucket, not this slice, is the fuel bound.
const V2_FUEL_SLICE: u64 = 10_000_000;
const COMPONENT_MEMORY_SIZE: usize = 128 * 1024 * 1024;
/// The largest component file the Runtime reads or compiles. The largest
/// component in this repository is under 1 MiB.
pub const COMPONENT_MAX_BYTES: usize = 8 * 1024 * 1024;
/// How long a load waits for the one compile slot before it gives up.
pub(super) const COMPONENT_COMPILE_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
/// One deadline tick. Wasmtime calls this the engine "epoch"; this code says
/// "tick", because "epoch" already names the capability revocation epoch.
const DEADLINE_TICK: Duration = Duration::from_millis(10);
/// Shortest positive sleep. The guest clock is whole milliseconds, so a 1 ms
/// loop parks for at least this long: the thread yields, and the bucket
/// refills for that parked time.
const V2_SLEEP_FLOOR: Duration = Duration::from_millis(1);
/// How long one activation's own code may run. Time inside Bus calls is not
/// counted, so a run that waits on the Runtime is not ended for waiting.
/// Two things this is not: it is not exact (a ticker thread that is starved
/// makes the limit late, never early by more than one tick), and it cannot
/// stop a Bus call that never returns, because host code has no tick checks.
/// Fuel counts instructions, and how long an instruction takes depends on the
/// instruction and the machine; this bounds the time itself.
const COMPONENT_RUN_DEADLINE: Duration = Duration::from_secs(10);
/// Stop closes events and joins immediately if the guest returns. At grace
/// expiry, the next epoch check or fuel yield interrupts the guest.
#[cfg(not(test))]
const V2_STOP_GRACE: Duration = Duration::from_millis(200);
#[cfg(test)]
const V2_STOP_GRACE: Duration = Duration::from_millis(20);
/// Every v2 read and every v2 bridge call that is not a person's approval.
/// The guest waits this long, then the call is a timeout. A stop joins within
/// this too. Host code that blocks cannot be cut, the same limit
/// `COMPONENT_RUN_DEADLINE` carries: the timeout lands on the next yield.
const V2_HOST_DEADLINE: Duration = Duration::from_secs(2);
/// How long the frame route's client waits. A frame read that cannot check
/// the book in this time answers empty, never the stored frame.
pub const V2_FRAME_ROUTE_DEADLINE: Duration = Duration::from_secs(2);

static MEDIA_FRAME_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// Some app has painted its first frame.
static FIRST_FRAME: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// A person's approval. The bridge polls the shell for 30 s; this is that
/// same limit, so an answer inside it still reaches the guest.
const V2_APPROVAL_DEADLINE: Duration = Duration::from_secs(30);
/// One plan park is 30 s and starts after the audit, so this wait is longer.
const V2_PLAN_PARK_SECS: u64 = 30;
const V2_PLAN_HOST_DEADLINE: Duration = Duration::from_secs(V2_PLAN_PARK_SECS + 5);
/// The bridge frame is 1 MiB (`MAX_RESOURCE_FRAME_BYTES` in the resource
/// bridge). A body at this size does not fit once the envelope wraps it.
/// A 192 KiB journal of JSON numbers does fit.
const V2_INVOKE_BODY_MAX: usize = 1_048_576;
const V2_BRIDGE_FRAME_MAX: usize = V2_INVOKE_BODY_MAX;
// The local bridge measures the workspace body separately from its envelope.
const WORKSPACE_URI: &str = "localhost://assistant/workspace-v2";
const WORKSPACE_PUT_MAX: usize = 8 * 1024 * 1024;

fn workspace_put(request: &v2::elastos::bus::types::InvokeRequest) -> bool {
    one_name(&request.resource) == WORKSPACE_URI && request.operation == "put"
}

fn invoke_body_limit(request: &v2::elastos::bus::types::InvokeRequest) -> usize {
    if workspace_put(request) {
        WORKSPACE_PUT_MAX
    } else {
        V2_INVOKE_BODY_MAX
    }
}
const V2_EPOCH_TICKS: u64 = 1_000;
/// Tick cap for compute tests and for the worker binary's test build.
/// `test-hooks` is off in a normal build, which keeps the 1_000 tick cap.
#[cfg(any(test, feature = "test-hooks"))]
const V2_TEST_EPOCH_TICKS: u64 = 30;
/// Fuel for that same test build. One yield slice ends a spin without the
/// production bucket, and a short guest still finishes.
#[cfg(any(test, feature = "test-hooks"))]
const V2_TEST_FUEL: u64 = V2_FUEL_SLICE;
/// The named ending of a run that the deadline stopped.
const ENDING_EPOCH_DEADLINE: &str = "epoch-deadline";
/// The named ending of a run whose spent fuel added up to the tick budget.
const ENDING_EXECUTION_BOUND: &str = "execution-bound";
/// How many v2 guests may run at once. One shell plus migrated apps used to
/// fill 8. Sixteen covers that set and leaves headroom. The refusal names
/// this cap. A test that needs a smaller ceiling sets it on the provider.
const V2_RESIDENT_CAP_PRODUCTION: usize = 16;

fn v2_resident_start_refused(running: usize, cap: usize) -> bool {
    running >= cap
}
/// The named ending of a run that used up its fuel.
const ENDING_FUEL_EXHAUSTED: &str = "fuel-exhausted";
/// The named ending of a run that a stop request ended.
const ENDING_STOPPED: &str = "stopped";
const ENDING_STOP_DEADLINE: &str = "interrupted-at-stop-deadline";

/// A test blocks one thread here and releases it from another.
#[cfg(test)]
pub struct TestGate {
    entered: Mutex<bool>,
    enter: Condvar,
    release: Mutex<bool>,
    go: Condvar,
}

#[cfg(test)]
impl TestGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Mutex::new(false),
            enter: Condvar::new(),
            release: Mutex::new(false),
            go: Condvar::new(),
        })
    }

    fn wait(&self) {
        let mut entered = self.entered.lock().expect("gate");
        *entered = true;
        self.enter.notify_all();
        drop(entered);
        let guard = self.release.lock().expect("gate");
        let _guard = self.go.wait_while(guard, |open| !*open).expect("gate");
    }

    pub fn entered(&self) {
        let guard = self.entered.lock().expect("gate");
        let _guard = self
            .enter
            .wait_while(guard, |entered| !*entered)
            .expect("gate");
    }

    pub fn open(&self) {
        *self.release.lock().expect("gate") = true;
        self.go.notify_all();
    }
}

/// One read of the document Runtime placed on this activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchRead {
    Granted,
    Spent,
    Absent,
}

#[derive(Clone, Default)]
struct LaunchContext {
    /// The public identity of whoever this app runs for.
    principal_did: Option<String>,
    /// It runs for an agent. Its program is the agent itself, so it knows its
    /// own identity. An app that runs for a person has to ask that person.
    is_the_agent: bool,
    cid: Option<String>,
    session: String,
    device: Option<String>,
    /// Set for a paid app: its person, as only this start names them.
    holder: Option<String>,
    document_uri: Option<String>,
    spent_document: Option<String>,
}

enum Execution {
    Local(Engine, Component),
    Worker(Endpoint),
}

impl Execution {
    fn owns_worker(&self, stop: &Arc<ProcessStop>) -> bool {
        matches!(self, Self::Worker(worker) if Arc::ptr_eq(&worker.stop, stop))
    }

    fn local(&self) -> (Engine, Component) {
        let Self::Local(engine, component) = self else {
            unreachable!("worker already dispatched")
        };
        (engine.clone(), component.clone())
    }
}

type StopTime = oneshot::Receiver<tokio::time::Instant>;
type WorkerClaim = (
    Arc<ActivationOrder>,
    oneshot::Sender<()>,
    app_bus::WorkerBus,
);

/// One admitted app, handed to the driver that owns its process.
pub struct WorkerJob {
    pub bytes: Vec<u8>,
    pub manifest: CapsuleManifest,
    pub ready: oneshot::Sender<()>,
    pub stop: oneshot::Receiver<tokio::time::Instant>,
    pub order: Arc<ActivationOrder>,
    pub bus: app_bus::WorkerBus,
}

type WorkerEnd = std::result::Result<Outcome, DriverCause>;
/// Starts the one process a load was given, and returns after its reap.
pub type WorkerStart =
    Box<dyn FnOnce(WorkerJob) -> Pin<Box<dyn Future<Output = WorkerEnd> + Send>> + Send>;
/// Finds and checks the installed worker for one app. `Err` refuses the load.
pub type WorkerLauncher = Arc<
    dyn Fn(
            &[u8],
            &CapsuleManifest,
        )
            -> Pin<Box<dyn Future<Output = std::result::Result<WorkerStart, String>> + Send>>
        + Send
        + Sync,
>;

/// Compiled programs that wait in memory for the apps a person will open.
pub trait AppPreparer: Send + Sync {
    /// Compiles this folder's app in a worker of its own and keeps the program,
    /// if there is room. Nothing to do when it is kept already. `source` is the
    /// app, of this digest, with its parts.
    fn prepare(
        self: Arc<Self>,
        folder: PathBuf,
        app: [u8; 32],
        source: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>>;
    /// Drops the programs of every folder for which this is false. `None` is
    /// a program that an early press left, which no folder has taken yet.
    fn keep(&self, folder: &dyn Fn(Option<&Path>) -> bool);
    /// A person pressed, and the app is being checked now. A worker may be made
    /// ready beside that. It ends with what this returns if no app that passed
    /// its checks has claimed it by then.
    fn expect(self: Arc<Self>) -> Option<Box<dyn Send + Sync>> {
        None
    }
}

/// Only a test build may run an app inside the calling process. A program
/// people install has no such path: with no worker, the load is refused.
const LOCAL_ENGINE: bool = cfg!(any(test, feature = "test-fixtures", feature = "test-hooks"));

/// One worker result. A guest trap is a clean reap. A driver failure names
/// its cause, and Stop reports only that failure.
#[derive(Clone)]
enum WorkerFinish {
    Guest(ActivationOutcome),
    Driver(DriverCause),
}

impl WorkerFinish {
    fn activation(&self) -> ActivationOutcome {
        match self {
            Self::Guest(outcome) => outcome.clone(),
            Self::Driver(cause) => ActivationOutcome::Driver(cause.clone()),
        }
    }
}

struct Endpoint {
    start: Option<oneshot::Sender<WorkerClaim>>,
    stop: Arc<ProcessStop>,
    outcome: watch::Receiver<Option<WorkerFinish>>,
}

struct ProcessStop {
    send: Mutex<Option<oneshot::Sender<tokio::time::Instant>>>,
    host: Arc<HostState>,
    id: CapsuleId,
}

impl ProcessStop {
    fn request(&self) {
        if let Some(send) = self
            .send
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
        {
            let _ = send.send(tokio::time::Instant::now());
            self.host.close_guest(&self.id);
        }
    }
}

struct CancelStart(Option<Arc<ProcessStop>>);
impl Drop for CancelStart {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop.request();
        }
    }
}

#[cfg(test)]
type ObservedContext = (Option<String>, String, Option<String>, Option<String>);

struct ComponentActivation {
    modular: Option<modular::PinnedPre<ComponentState>>,
    root_hash: [u8; 32],
    bundle: Option<Arc<ModuleBundle>>,
    launch: LaunchContext,
    #[cfg(test)]
    observed_context: Option<ObservedContext>,
    execution: Execution,
    status: CapsuleStatus,
    manifest: CapsuleManifest,
    /// Loaded with no bridge: see [`ComponentProvider::load_admitted_sealed`].
    sealed: bool,
    exit_order: Option<Arc<ActivationOrder>>,
    /// Set by [`ComputeProvider::stop`] for a running v1 activation and read
    /// by the guest's epoch callback, which traps the guest as `stopped`.
    stop_requested: Arc<AtomicBool>,
    /// This activation's own-code limits; the shipped values unless a test
    /// sets them on the entry before start.
    fuel: u64,
    /// Fuel a v2 resident starts with. v1 keeps `fuel`.
    v2_fuel: u64,
    run_deadline: Duration,
    #[cfg(any(test, feature = "test-hooks"))]
    v1_cleanup_hold: Option<tokio::sync::oneshot::Receiver<()>>,
    events: Option<mpsc::UnboundedSender<v2::elastos::bus::types::Event>>,
    pending_selectors: Vec<Vec<u8>>,
    /// The person the first selector on this activation named.
    selector_principal: Option<String>,
    queued_selectors: Arc<AtomicUsize>,
    cancel_requested: Arc<AtomicBool>,
    task: Option<tokio::task::AbortHandle>,
    worker: Option<std::thread::JoinHandle<()>>,
    /// The one join of this guest's worker. A later stop waits on it and does
    /// not free the slot while the worker has not ended.
    join: Option<Arc<V2Join>>,
    /// The join is stored and this slot counts toward the cap, before status
    /// is Running. Set under the start lock, before that lock is dropped.
    starting: bool,
    /// How long a stop waits for that join before it answers "still running".
    join_bound: Duration,
    /// Wakes every clock sleep and bridge wait. Stop stores the flag, then notifies.
    wake: Arc<tokio::sync::Notify>,
    /// Set for the wait inside `sleep-until`. A test reads it.
    #[cfg(test)]
    in_clock_sleep: Arc<AtomicBool>,
    /// Records a clock timer reaching its deadline, for cancellation tests.
    #[cfg(test)]
    clock_sleep_completed: Arc<AtomicBool>,
    /// The test asks the next join to skip spawning its owner thread.
    #[cfg(test)]
    refuse_join_owner: bool,
    /// The test holds start here until it has the task, before the worker is published.
    #[cfg(test)]
    publish_gate: Option<Arc<TestGate>>,
    #[cfg(feature = "test-fixtures")]
    publish_hold: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    #[cfg(feature = "test-fixtures")]
    observed_inputs: Option<mpsc::UnboundedSender<ObservedInput>>,
    #[cfg(test)]
    attach_gate: Option<Arc<TestGate>>,
    /// The test holds a natural exit here after the worker has signalled done.
    #[cfg(test)]
    exit_gate: Option<Arc<TestGate>>,
    /// Present waits here while it still holds the book lock.
    #[cfg(test)]
    present_gate: Option<Arc<TestGate>>,
    #[cfg(test)]
    test_max_ticks: u64,
    #[cfg(test)]
    wake_probe: Option<Arc<WakeProbe>>,
    #[cfg(test)]
    pending_read: Arc<AtomicBool>,
    #[cfg(test)]
    test_wall_clock: bool,
    /// After a host wait arms the deadline, sleep this many ms before the
    /// guest runs. Proves an unburned tick is not charged.
    #[cfg(test)]
    host_deadline_tail_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Grants this activation's guest already holds. `capabilities.request`
    /// on the v1 seam and a successful v2 read record them. Present reads
    /// the record and does not ask for a new grant.
    grants: Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
}

/// Takes an activation's entry away when the run ends, including on unwind,
/// so a panicked worker cannot leave a `Running` entry behind.
struct ActivationEntryGuard {
    instances: Arc<RwLock<HashMap<CapsuleId, ComponentActivation>>>,
    id: CapsuleId,
}

impl Drop for ActivationEntryGuard {
    fn drop(&mut self) {
        self.instances.blocking_write().remove(&self.id);
    }
}

/// Why the worker driver failed. This is not a guest trap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverCause {
    /// The child or its driver task is gone.
    LostChild,
    /// The process exited with a status other than zero.
    AbnormalExit,
    /// Any other driver failure. The text is the driver's own message.
    Failed(String),
}

impl std::fmt::Display for DriverCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LostChild => f.write_str("lost child"),
            Self::AbnormalExit => f.write_str("abnormal worker exit"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for DriverCause {}

/// How one resident activation ended, published by its worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationOutcome {
    /// The guest's `run` export returned success.
    Returned,
    /// The guest trapped; the message leads with its cause.
    Trapped(String),
    /// Wasmtime enforced a fuel or epoch limit.
    Limited(String),
    /// The guest returned on Stop, or a v1 stop interrupted the guest.
    Stopped,
    /// A v2 guest did not finish before its Stop deadline.
    InterruptedAtStopDeadline,
    /// The worker driver failed. `ended` and `outcome` carry the cause.
    Driver(DriverCause),
}

/// One sequence orders Runtime stop intents and the worker's observed exit.
/// The worker records the exit before publishing its result or removing its slot.
#[derive(Default)]
pub struct ActivationOrder(Mutex<ActivationSequence>);

#[derive(Default)]
struct ActivationSequence {
    next: u64,
    // A successful wait can precede the last buffered frame. Reserve its
    // position immediately, but never freeze an invented non-limit result.
    draining: Option<u64>,
    exit: Option<(u64, bool)>,
}

impl ActivationSequence {
    fn advance(&mut self) -> u64 {
        let sequence = self.next;
        self.next = sequence
            .checked_add(1)
            .expect("activation sequence exhausted");
        sequence
    }

    fn boundary(&self) -> Option<u64> {
        self.exit.map(|(sequence, _)| sequence).or(self.draining)
    }
}

impl ActivationOrder {
    /// Record a stop intent before the provider can end the guest.
    pub fn stop_intent(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .advance()
    }

    /// Record the first observed exit, including a failed start.
    pub fn observe_exit(&self) {
        self.observe_outcome(None);
    }

    fn observe_outcome(&self, outcome: Option<&ActivationOutcome>) {
        self.observe_end(outcome.is_some_and(ActivationOutcome::is_runtime_limit));
    }

    /// Reserve the first exit sequence before a drain, without the limit bit.
    pub fn observe_process_exit(&self) {
        let mut order = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if order.boundary().is_none() {
            order.draining = Some(order.advance());
        }
    }

    /// Freeze the limit bit from an end that EOF and a zero exit validated.
    /// The first recorded exit keeps its sequence.
    pub fn observe_worker_end(&self, outcome: Outcome) {
        self.observe_end(outcome == Outcome::Limited);
    }

    fn observe_end(&self, runtime_limit: bool) {
        let mut order = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if order.exit.is_none() {
            let sequence = order.draining.take().unwrap_or_else(|| order.advance());
            order.exit = Some((sequence, runtime_limit));
        }
    }

    /// Retain typed engine provenance when instantiation fails before `run`.
    pub fn ended_by_runtime_limit(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .exit
            .is_some_and(|(_, limit)| limit)
    }

    /// A late stop answers the outcome that the worker already recorded.
    pub fn precedes_exit(&self, intent: u64) -> bool {
        let order = self.0.lock().unwrap_or_else(|err| err.into_inner());
        order.boundary().is_none_or(|exit| intent < exit)
    }
}

impl ActivationOutcome {
    /// Only engine traps create this variant; guest text carries no authority.
    pub fn is_runtime_limit(&self) -> bool {
        matches!(self, Self::Limited(_))
    }
}

impl std::fmt::Display for ActivationOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Returned => write!(f, "returned"),
            Self::Trapped(message) | Self::Limited(message) => {
                write!(f, "Compute error: {message}")
            }
            Self::Stopped => write!(f, "Compute error: stopped by request"),
            Self::InterruptedAtStopDeadline => f.write_str(ENDING_STOP_DEADLINE),
            Self::Driver(cause) => write!(f, "Compute error: {cause}"),
        }
    }
}

/// A started resident activation. The guest runs on a blocking
/// thread; dropping this handle does not end it.
pub struct ResidentActivation {
    pub handle: CapsuleHandle,
    outcome: ResidentWatch,
}

enum ResidentWatch {
    Local(tokio::sync::watch::Receiver<Option<ActivationOutcome>>),
    Worker(tokio::sync::watch::Receiver<Option<WorkerFinish>>),
}

impl ResidentActivation {
    /// Bind a provider's outcome channel to its loaded activation.
    pub fn new(
        handle: CapsuleHandle,
        outcome: tokio::sync::watch::Receiver<Option<ActivationOutcome>>,
    ) -> Self {
        Self {
            handle,
            outcome: ResidentWatch::Local(outcome),
        }
    }

    fn worker(
        handle: CapsuleHandle,
        outcome: tokio::sync::watch::Receiver<Option<WorkerFinish>>,
    ) -> Self {
        Self {
            handle,
            outcome: ResidentWatch::Worker(outcome),
        }
    }

    fn missing_outcome() -> ActivationOutcome {
        ActivationOutcome::Trapped("Component run ended without publishing an outcome".into())
    }

    /// Waits for the worker to publish this activation's outcome.
    pub async fn ended(&mut self) -> ActivationOutcome {
        match &mut self.outcome {
            ResidentWatch::Local(outcome) => loop {
                if let Some(outcome) = outcome.borrow_and_update().clone() {
                    return outcome;
                }
                if outcome.changed().await.is_err() {
                    // The worker is gone without an outcome (a panic or a dropped
                    // store); report it as a trap rather than waiting for ever.
                    return Self::missing_outcome();
                }
            },
            ResidentWatch::Worker(outcome) => loop {
                if let Some(end) = outcome.borrow_and_update().clone() {
                    return end.activation();
                }
                if outcome.changed().await.is_err() {
                    return Self::missing_outcome();
                }
            },
        }
    }

    /// The outcome if the worker has already published it.
    pub fn outcome(&self) -> Option<ActivationOutcome> {
        match &self.outcome {
            ResidentWatch::Local(outcome) => outcome.borrow().clone(),
            ResidentWatch::Worker(outcome) => {
                outcome.borrow().as_ref().map(WorkerFinish::activation)
            }
        }
    }
}

struct V2RunControl {
    exit_order: Option<Arc<ActivationOrder>>,
    runtime_limit: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    stop_deadline_elapsed: Arc<AtomicBool>,
    max_ticks: u64,
    fuel: u64,
    fuel_slice: u64,
    #[cfg(test)]
    pending_read: Arc<AtomicBool>,
    #[cfg(test)]
    wall_clock: bool,
    #[cfg(test)]
    delivered_ticks: Option<Arc<Mutex<Vec<u64>>>>,
    #[cfg(feature = "test-fixtures")]
    observed_inputs: Option<mpsc::UnboundedSender<ObservedInput>>,
}

enum V2End {
    Returned,
    Stopped,
    StopDeadline,
}

/// What a sealed component gets for any call to the bridge.
pub const SEALED_BRIDGE: &str = "this capsule was started with no authority: it has no bridge";

/// The start error of an activation whose stop interrupted its start function.
pub const STOPPED_BEFORE_RUN: &str = "component was stopped before its run began";
/// A v2 start that a stop interrupted before the guest was published.
pub const STOPPED_DURING_START: &str = "v2 guest was stopped before it was published";
/// A v2 start task that ended without answering. No stop was requested.
const START_TASK_ENDED: &str = "v2 guest start task ended without answering";
const BOOK_CLOSED: &str = "the grant book is closed";

/// Private to one resident. The test advances the wait clock independently
/// of the engine epoch and observes the guest's next blocked read.
#[cfg(test)]
struct WakeProbe {
    origin: Instant,
    elapsed_ms: AtomicU64,
    tick_on_resume: AtomicBool,
    delivered: AtomicUsize,
    read: tokio::sync::watch::Sender<Option<(usize, u64)>>,
}

struct ComponentState {
    /// Set only inside a worker process: Home answers this guest's calls.
    port: Option<Arc<app_bus::AppPort>>,
    /// One wait for a message at a time, and the last loan the app received.
    /// The next wait names it, and Home then knows the app is finished.
    event_wait: Arc<AtomicBool>,
    received_loan: Option<u64>,
    modular: Option<modular::PinnedPre<ComponentState>>,
    modules: Option<(Arc<ModuleBundle>, Arc<Semaphore>)>,
    #[cfg(test)]
    wake_probe: Option<Arc<WakeProbe>>,
    /// A sealed activation's call to the bridge is refused here, before any
    /// handler is looked at.
    sealed: bool,
    /// The signed manifest names a paid item, so the app may ask for a proof.
    paid: bool,
    hostcall: Option<BridgeHostcall>,
    capsule_id: String,
    principal_id: Option<String>,
    launch: LaunchContext,
    limits: StoreLimits,
    fuel: u64,
    run_deadline: Duration,
    run_started: Instant,
    in_bus: Duration,
    /// Shared with the activation entry; `stop` sets it and the epoch
    /// callback traps the guest as `stopped`.
    stop_requested: Arc<AtomicBool>,
    /// Set by the epoch callback when it interrupts *because* of a stop
    /// request, so a trap is named `stopped` only when the stop caused it.
    ended_by_stop: bool,
    /// The v2 activation's cancel flag. v1 leaves this unset.
    cancel_requested: Arc<AtomicBool>,
    /// Wakes a v2 clock sleep. v1 does not wait on it.
    wake: Arc<tokio::sync::Notify>,
    /// Set while a v2 clock sleep is waiting.
    #[cfg(test)]
    in_clock_sleep: Arc<AtomicBool>,
    /// Records a clock timer reaching its deadline, for cancellation tests.
    #[cfg(test)]
    clock_sleep_completed: Arc<AtomicBool>,
    /// The v2 token bucket. v1 has none.
    fuel_bucket: Option<Arc<Mutex<crate::providers::fuel_bucket::FuelBucket>>>,
    /// v2's own limiter. v1 keeps [`ComponentState::limits`].
    guest_memory: super::fuel_bucket::GuestMemory,
    grants: Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
    /// The one presented frame, keyed by capsule id, with the principal who
    /// presented it. A second present replaces it.
    frames: Arc<Mutex<HashMap<String, StoredFrame>>>,
    /// This guest's provider budget. Guests of one provider share it.
    reads: Arc<super::bus2_stream::ReadBudget>,
    /// v2 bridge. Awaited on the guest runtime. v1 leaves this empty.
    async_hostcall: Option<BridgeHostcallAsync>,
    end_let_go: Option<EndLetGo>,
    /// Present pauses here while it still holds the book lock.
    #[cfg(test)]
    present_gate: Option<Arc<TestGate>>,
    /// See [`ComponentActivation::host_deadline_tail_ms`].
    #[cfg(test)]
    host_deadline_tail_ms: Arc<std::sync::atomic::AtomicU64>,
    queued_selectors: Arc<AtomicUsize>,
    /// The guest's event stream, weakly: the first stored frame says
    /// `opened`. It does not keep the stream open after stop drops it.
    ui_events: Option<mpsc::WeakUnboundedSender<v2::elastos::bus::types::Event>>,
}

// Process-wide revisions keep a replacement activation distinct from its old frame.
type IssuePickerGrant<'a> =
    dyn Fn(&str) -> std::result::Result<(String, String), &'static str> + Sync + 'a;

pub enum PickerInput<'a> {
    Browse,
    Cancel,
    Select {
        resource: &'a str,
        issue: &'a IssuePickerGrant<'a>,
    },
}

enum FrameInput<'a> {
    Press,
    Submit(&'a str),
    Change(&'a serde_json::Value),
    Picker(PickerInput<'a>),
}

static NEXT_FRAME_REVISION: AtomicU64 = AtomicU64::new(1);

/// The host's copy of one presented frame. The principal is the caller the
/// shell read must match.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StoredFrame {
    revision: u64,
    pressed: HashSet<String>,
    principal: Option<String>,
    frame: crate::providers::bus2_ui::Frame,
}

/// Home's authority and frame projection. Books are shared with hostcalls.
/// Lock order: copy a book under `books`, release it, then book → frames.
#[derive(Default)]
pub struct HostState {
    books: Mutex<HashMap<CapsuleId, Arc<Mutex<crate::providers::bus2_ui::GrantBook>>>>,
    frames: Arc<Mutex<HashMap<String, StoredFrame>>>,
    /// Moves on every revoke-all, so each worker ends its open streams too.
    revoked_all: watch::Sender<u64>,
    /// What the workers of each person's apps may hold here, all together.
    shares: Mutex<HashMap<Option<String>, std::sync::Weak<app_bus::Share>>>,
}

impl HostState {
    fn share(&self, person: Option<String>) -> Arc<app_bus::Share> {
        let mut shares = self.shares.lock().expect("shares");
        shares.retain(|_, share| share.strong_count() > 0);
        if let Some(share) = shares.get(&person).and_then(std::sync::Weak::upgrade) {
            return share;
        }
        let share = Arc::default();
        shares.insert(person, Arc::downgrade(&share));
        share
    }

    pub fn new() -> Self {
        Self::default()
    }

    fn book(&self, id: &CapsuleId) -> Option<Arc<Mutex<crate::providers::bus2_ui::GrantBook>>> {
        self.books.lock().expect("books").get(id).cloned()
    }

    fn register_guest(
        &self,
        id: CapsuleId,
        book: Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
    ) {
        self.books.lock().expect("books").insert(id, book);
    }

    fn close_guest(&self, id: &CapsuleId) {
        let book = self.books.lock().expect("books").remove(id);
        if let Some(book) = book {
            book.lock().expect("grant book").clear();
        }
        if self
            .frames
            .lock()
            .expect("frames")
            .remove(&id.0)
            .is_some_and(|old| old.frame.has_live_media())
        {
            MEDIA_FRAME_CHANGED.notify_waiters();
        }
    }

    pub fn guest_holds_grant(&self, id: &CapsuleId, grant: &str) -> bool {
        self.book(id).is_some_and(|book| {
            let book = book.lock().expect("grant book");
            book.holds_unexpired(book.name_of(grant))
        })
    }

    /// Whether this guest runs, so that there is somebody to tell.
    pub fn has_guest(&self, id: &CapsuleId) -> bool {
        self.book(id)
            .is_some_and(|book| !book.lock().expect("grant book").closed)
    }

    /// What the guest calls this grant. See [`GrantBook::name_of`].
    pub fn guest_grant_name(&self, id: &CapsuleId, grant: &str) -> String {
        self.book(id).map_or_else(
            || grant.to_owned(),
            |book| book.lock().expect("grant book").name_of(grant).to_owned(),
        )
    }

    pub fn revoke_grant(&self, id: &CapsuleId, grant: &str) {
        let book = self.book(id);
        let _held = book.as_ref().map(|book| {
            let mut held = book.lock().expect("grant book");
            let name = held.name_of(grant).to_owned();
            held.revoke(&name);
            blank_named(&self.frames, &id.0, &name);
            held
        });
        blank_named(&self.frames, &id.0, grant);
    }

    pub fn revoke_all(&self) {
        let books: Vec<_> = self
            .books
            .lock()
            .expect("books")
            .iter()
            .map(|(id, book)| (id.clone(), book.clone()))
            .collect();
        for (id, book) in books {
            let mut book = book.lock().expect("grant book");
            book.revoke_all_held();
            if self
                .frames
                .lock()
                .expect("frames")
                .remove(&id.0)
                .is_some_and(|old| old.frame.has_live_media())
            {
                MEDIA_FRAME_CHANGED.notify_waiters();
            }
        }
        self.revoked_all.send_modify(|count| *count += 1);
    }

    /// Wait briefly for replacement or loss of the live surface, then recheck
    /// the caller and grant. Register before reading so a revoke cannot be lost.
    pub async fn watch_v2_media(&self, principal: &str, app: &str, after: u64) {
        let wait = async {
            loop {
                let notified = MEDIA_FRAME_CHANGED.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !self
                    .read_v2_frame(Some(principal), app)
                    .is_some_and(|frame| frame.revision == after && frame.has_live_media())
                {
                    return;
                }
                notified.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_millis(900), wait).await;
    }

    pub fn read_v2_frame(
        &self,
        caller: Option<&str>,
        id: &str,
    ) -> Option<crate::providers::bus2_ui::Frame> {
        self.try_read_v2_frame(caller, id).ok()
    }

    /// Whether `id` has painted anything yet. This reads no frame; reading one
    /// checks the caller.
    pub fn has_v2_frame(&self, id: &str) -> bool {
        self.frames.lock().expect("frames").contains_key(id)
    }

    /// Returns when `id` has painted something, at once if it has already. An
    /// app that ends unpainted never returns: the caller looks for that.
    pub async fn painted_v2_frame(&self, id: &str) {
        loop {
            let painted = FIRST_FRAME.notified();
            tokio::pin!(painted);
            painted.as_mut().enable();
            if self.has_v2_frame(id) {
                return;
            }
            painted.await;
        }
    }

    /// Keep the refusal cause for input to components without a Runtime registry entry.
    pub fn try_read_v2_frame(
        &self,
        caller: Option<&str>,
        id: &str,
    ) -> std::result::Result<Frame, &'static str> {
        let book = self
            .book(&CapsuleId::new(id))
            .ok_or("the app was not found")?;
        // Book, then frames: the same order as stop, forget, and the exit task.
        let book = book.lock().expect("grant book");
        if book.closed {
            return Err("the app is not running");
        }
        let stored = {
            let frames = self.frames.lock().expect("frames");
            let stored = frames.get(id).ok_or("the app has no frame")?;
            if stored.principal.as_deref() != caller {
                return Err("the frame belongs to another principal");
            }
            stored.frame.clone()
        };
        // Authorised at present. Spending the last use on that present
        // leaves the picture. Revoke, eviction, and expiry leave its named
        // empty place. The other blocks stay.
        let mut frame = stored;
        let grants = crate::providers::bus2_ui::image_grants(&frame)
            .into_iter()
            .map(|(id, _)| id)
            .chain(crate::providers::bus2_ui::button_grants(&frame.nodes));
        for grant in grants {
            if book.blocks_presented_image(&grant) {
                crate::providers::bus2_ui::blank_grant(&mut frame, &grant);
            }
        }
        Ok(frame)
    }

    /// The grant behind the picture of `resource` that `app` shows `caller`
    /// now: the grant id written on that picture, checked in that app's own
    /// live book. A stopped app has no book. Another app's book is not used.
    /// This returns the grant id only. It reads no bytes.
    pub fn presented_picture_grant(
        &self,
        caller: Option<&str>,
        app: &str,
        resource: &str,
    ) -> Option<String> {
        let book = self.book(&CapsuleId::new(app))?;
        // Book, then frames: the same order as revoke and stop.
        let book = book.lock().expect("grant book");
        let frames = self.frames.lock().expect("frames");
        let stored = frames.get(app)?;
        if stored.principal.as_deref() != caller {
            return None;
        }
        let grant =
            crate::providers::bus2_ui::presented_image_grant(&stored.frame.nodes, resource)?;
        book.backs_picture(grant, resource)
            .then(|| grant.to_string())
    }
}

type CachedEngine = OnceLock<std::result::Result<Engine, String>>;

enum EngineProfile {
    Standard,
    LinuxWorker,
}

impl EngineProfile {
    fn configure_memory(&self, config: &mut Config) {
        if matches!(self, Self::LinuxWorker) {
            // The Linux worker cannot create a memfd. Copy static data directly
            // so a component with data segments can instantiate before GuestReady.
            config.memory_init_cow(false);
        }
    }
}

/// Component compute provider.
///
/// This runner exposes no WASI, environment, filesystem preopen, FIFO, raw
/// socket, or gateway authority. Every guest effect goes through the Bus
/// hostcall configured by Runtime.
pub struct ComponentProvider {
    instances: Arc<RwLock<HashMap<CapsuleId, ComponentActivation>>>,
    #[cfg(test)]
    endings: Arc<RwLock<HashMap<CapsuleId, String>>>,
    bus_hostcall: std::sync::RwLock<Option<BridgeHostcall>>,
    bus_hostcall_async: std::sync::RwLock<Option<BridgeHostcallAsync>>,
    end_let_go: std::sync::RwLock<Option<EndLetGo>>,
    /// Revoke-all pauses here before it sweeps live guests.
    #[cfg(test)]
    revoke_gate: Mutex<Option<Arc<TestGate>>>,
    bridge_principals: Arc<RwLock<HashMap<CapsuleId, Option<String>>>>,
    host_state: Arc<HostState>,
    /// How many v2 guests may run at once. `new` uses the production ceiling.
    v2_resident_cap: usize,
    /// Test only: a frame read waits this long instead of the route deadline.
    #[cfg(test)]
    frame_read_bound: Mutex<Option<Duration>>,
    read_budget: Arc<super::bus2_stream::ReadBudget>,
    compile_slot: Arc<Semaphore>,
    /// Every load goes to a process from here once it is set.
    worker_launcher: OnceLock<WorkerLauncher>,
    preparer: OnceLock<Arc<dyn AppPreparer>>,
    /// The app of each launch that waits for the compiler or uses it.
    launching: watch::Sender<Vec<[u8; 32]>>,
    /// Test only: holds the next compile job just after its worker has taken
    /// the compile slot, so a test can act while a compile is in progress.
    #[cfg(test)]
    worker_gate: std::sync::Mutex<Option<tests::WorkerGate>>,
    /// The next v2 start task panics. Tests and the server's fixture feature set it.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub panic_next_v2: AtomicBool,
    #[cfg(feature = "test-fixtures")]
    pub close_next_picker_pipe: AtomicBool,
    /// v2 guest threads that have entered their run and not left it.
    #[cfg(test)]
    threads_live: Arc<AtomicUsize>,
}

#[cfg(any(test, feature = "test-fixtures"))]
pub struct TestingOpenRead {
    window: crate::providers::bus2_stream::WindowRead,
    trailer: tokio::sync::oneshot::Receiver<std::result::Result<(), String>>,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl TestingOpenRead {
    pub fn pull(&mut self, n: usize) -> Option<Vec<u8>> {
        self.window.pull(n)
    }

    pub fn trailer(&mut self) -> Option<std::result::Result<(), String>> {
        self.trailer.try_recv().ok()
    }
}

/// Leads the words that an app itself gave for its end.
pub const APP_ENDED: &str = "the app ended: ";
/// Leads the error that a v1 app returned from its run.
const V1_REFUSED: &str = "Component capsule denied: ";

/// A person reads this one: the app's own words, on one line.
fn app_ended(why: &str) -> String {
    let why = why.replace(char::is_control, " ");
    format!("{APP_ENDED}{why}")
}

/// One launch that needs the compiler. Preparing another app waits for it.
struct Launching(watch::Sender<Vec<[u8; 32]>>, [u8; 32]);

impl Launching {
    fn new(launches: watch::Sender<Vec<[u8; 32]>>, app: [u8; 32]) -> Self {
        launches.send_modify(|apps| apps.push(app));
        Self(launches, app)
    }
}

impl Drop for Launching {
    fn drop(&mut self) {
        self.0.send_modify(|apps| {
            if let Some(mine) = apps.iter().position(|app| *app == self.1) {
                apps.swap_remove(mine);
            }
        });
    }
}

impl ComponentProvider {
    /// Every app gets its own process, started by `launcher`. This is the only
    /// provider a program people install can build.
    pub fn in_workers(launcher: WorkerLauncher) -> Self {
        let provider = Self::with_host_state(Arc::default());
        let _ = provider.worker_launcher.set(launcher);
        provider
    }

    /// Prepares apps with the same workers.
    pub fn preparing(self, preparer: Arc<dyn AppPreparer>) -> Self {
        let _ = self.preparer.set(preparer);
        self
    }

    /// Prepares one app. It waits while a launch needs the compiler, and one
    /// that comes meanwhile takes it: the half-made program is given up. A
    /// launch of the very app that is being prepared waits for it instead,
    /// because that program is the one it needs.
    pub async fn compile_ahead(
        &self,
        folder: &Path,
        app: &[u8],
        parts: &[(&str, &[u8])],
        manifest: CapsuleManifest,
    ) -> std::result::Result<(), String> {
        let digest = elastos_module_record::content_sha256(app);
        let source =
            worker::pack_source(app, parts.iter().copied()).map_err(|err| err.to_string())?;
        let Some(preparer) = self.preparer.get() else {
            return Ok(());
        };
        let mut launching = self.launching.subscribe();
        loop {
            let _ = launching.wait_for(Vec::is_empty).await;
            let permit = self.compile_slot.clone().acquire_owned().await;
            let _permit = permit.map_err(|err| err.to_string())?;
            tokio::select! {
                biased;
                _ = launching.wait_for(|apps| !apps.is_empty() && !apps.contains(&digest)) => {}
                made = preparer.clone().prepare(folder.into(), digest, source.clone(), manifest.clone()) => {
                    return made;
                }
            }
        }
    }

    /// Makes a worker ready for an app that is still being checked. Hold what
    /// this returns until those checks have ended.
    pub fn expect_app(&self) -> Option<Box<dyn Send + Sync>> {
        self.preparer.get()?.clone().expect()
    }

    /// Drops the prepared programs of every folder for which this is false.
    pub fn keep_prepared(&self, folder: &dyn Fn(Option<&Path>) -> bool) {
        if let Some(preparer) = self.preparer.get() {
            preparer.keep(folder);
        }
    }

    /// Runs apps inside the calling process. Test builds only, so a product
    /// path that forgets the launcher does not compile.
    #[cfg(any(test, feature = "test-fixtures", feature = "test-hooks"))]
    pub fn new() -> Self {
        Self::with_host_state(Arc::default())
    }

    fn with_host_state(host_state: Arc<HostState>) -> Self {
        Self {
            instances: Arc::new(RwLock::new(HashMap::new())),
            #[cfg(test)]
            endings: Arc::new(RwLock::new(HashMap::new())),
            bus_hostcall: std::sync::RwLock::new(None),
            bus_hostcall_async: std::sync::RwLock::new(None),
            end_let_go: std::sync::RwLock::new(None),
            #[cfg(test)]
            revoke_gate: Mutex::new(None),
            bridge_principals: Arc::new(RwLock::new(HashMap::new())),
            host_state,
            v2_resident_cap: V2_RESIDENT_CAP_PRODUCTION,
            #[cfg(test)]
            frame_read_bound: Mutex::new(None),
            read_budget: super::bus2_stream::ReadBudget::new(),
            // One compile at a time: a burst of loads queues instead of
            // starting competing compiler jobs.
            compile_slot: Arc::new(Semaphore::new(1)),
            worker_launcher: OnceLock::new(),
            preparer: OnceLock::new(),
            launching: watch::Sender::new(Vec::new()),
            #[cfg(test)]
            worker_gate: std::sync::Mutex::new(None),
            #[cfg(any(test, feature = "test-fixtures"))]
            panic_next_v2: AtomicBool::new(false),
            #[cfg(feature = "test-fixtures")]
            close_next_picker_pipe: AtomicBool::new(false),
            #[cfg(test)]
            threads_live: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// A test ceiling. Production `new` stays on [`V2_RESIDENT_CAP_PRODUCTION`].
    #[cfg(test)]
    fn with_resident_cap(mut self, cap: usize) -> Self {
        self.v2_resident_cap = cap;
        self
    }

    pub fn set_bus_hostcall(&self, hostcall: BridgeHostcall) {
        *self.bus_hostcall.write().unwrap() = Some(hostcall);
    }

    /// v2 awaits this future on the guest runtime. No thread is started for the call.
    pub fn set_bus_hostcall_async(&self, hostcall: BridgeHostcallAsync) {
        *self.bus_hostcall_async.write().unwrap() = Some(hostcall);
    }

    /// Called after a grant that an app asked for pushed out a shared file.
    pub fn set_end_let_go(&self, end: EndLetGo) {
        *self.end_let_go.write().unwrap() = Some(end);
    }

    #[cfg(feature = "test-fixtures")]
    pub async fn testing_hold_publish(
        &self,
        id: &elastos_common::CapsuleId,
    ) -> Arc<(tokio::sync::Notify, tokio::sync::Notify)> {
        let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        if let Some(instance) = self.instances.write().await.get_mut(id) {
            instance.publish_hold = Some(hold.clone());
        }
        hold
    }

    /// Holds the one activation that is still loading, before its guest is published.
    /// Selectors queued in that window stay unread until the test releases the hold.
    #[cfg(feature = "test-fixtures")]
    pub async fn testing_hold_loading_publish(
        &self,
    ) -> Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>> {
        let mut instances = self.instances.write().await;
        let instance = instances.values_mut().find(|instance| {
            instance.status == CapsuleStatus::Loading && instance.publish_hold.is_none()
        })?;
        let hold = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
        instance.publish_hold = Some(Arc::clone(&hold));
        Some(hold)
    }

    /// Records `grant` on a loaded guest. A test uses this before the guest runs.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn testing_hold_grant(
        &self,
        id: &CapsuleId,
        grant: &str,
        resource: &str,
        action: &str,
    ) {
        if let Some(instance) = self.instances.read().await.get(id) {
            instance
                .grants
                .lock()
                .expect("grant book")
                .hold(grant, resource, action);
        }
    }

    /// Observe typed inputs at the guest stream, not at the route or queue.
    #[cfg(feature = "test-fixtures")]
    pub async fn testing_observe_inputs(
        &self,
        id: &CapsuleId,
    ) -> mpsc::UnboundedReceiver<ObservedInput> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.instances
            .write()
            .await
            .get_mut(id)
            .expect("guest")
            .observed_inputs = Some(tx);
        rx
    }

    #[cfg(feature = "test-fixtures")]
    pub async fn testing_expire_grant(&self, id: &CapsuleId, grant: &str) {
        self.instances
            .read()
            .await
            .get(id)
            .expect("guest")
            .grants
            .lock()
            .expect("grant book")
            .testing_expire(grant);
    }

    /// Records completed read bytes in an isolated host-state fixture.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn testing_note_read(&self, id: &CapsuleId, grant: &str, bytes: &[u8]) {
        if let Some(instance) = self.instances.read().await.get(id) {
            instance
                .grants
                .lock()
                .expect("grant book")
                .note_bytes(grant, bytes);
        }
    }

    pub fn host_state(&self) -> Arc<HostState> {
        self.host_state.clone()
    }

    pub async fn guest_holds_grant(&self, id: &CapsuleId, grant: &str) -> bool {
        self.host_state.guest_holds_grant(id, grant)
    }

    pub async fn deliver_revoke_all(&self) {
        #[cfg(test)]
        if let Some(gate) = self.revoke_gate.lock().expect("revoke gate").clone() {
            gate.wait();
        }
        self.host_state.revoke_all();
    }

    pub async fn read_v2_frame(
        &self,
        caller: Option<&str>,
        id: &str,
    ) -> Option<crate::providers::bus2_ui::Frame> {
        let bound = {
            #[cfg(test)]
            {
                self.frame_read_bound
                    .lock()
                    .expect("frame bound")
                    .unwrap_or(V2_FRAME_ROUTE_DEADLINE)
            }
            #[cfg(not(test))]
            {
                V2_FRAME_ROUTE_DEADLINE
            }
        };
        drop(
            tokio::time::timeout(bound, self.instances.read())
                .await
                .ok()?,
        );
        self.host_state.read_v2_frame(caller, id)
    }

    pub async fn pick_v2_frame(
        &self,
        caller: &str,
        app: &str,
        revision: u64,
        action: &str,
        picker: PickerInput<'_>,
    ) -> std::result::Result<(), &'static str> {
        self.send_v2_frame_input(
            Some(caller),
            app,
            revision,
            action,
            FrameInput::Picker(picker),
        )
        .await
    }

    /// Consumes one declared action in the caller's current frame and sends
    /// it to that activation's event pipe. Each effect still needs its own grant.
    pub async fn press_v2_frame(
        &self,
        caller: Option<&str>,
        app: &str,
        revision: u64,
        action: &str,
    ) -> std::result::Result<(), &'static str> {
        self.send_v2_frame_input(caller, app, revision, action, FrameInput::Press)
            .await
    }

    pub async fn submit_v2_frame(
        &self,
        caller: Option<&str>,
        app: &str,
        revision: u64,
        action: &str,
        text: &str,
    ) -> std::result::Result<(), &'static str> {
        if text.len() > crate::providers::bus2_ui::MAX_TEXT_BYTES {
            return Err("text exceeds 1000 UTF-8 bytes");
        }
        self.send_v2_frame_input(caller, app, revision, action, FrameInput::Submit(text))
            .await
    }

    pub async fn change_v2_frame(
        &self,
        caller: Option<&str>,
        app: &str,
        revision: u64,
        action: &str,
        value: &serde_json::Value,
    ) -> std::result::Result<(), &'static str> {
        self.send_v2_frame_input(caller, app, revision, action, FrameInput::Change(value))
            .await
    }

    async fn send_v2_frame_input(
        &self,
        caller: Option<&str>,
        app: &str,
        revision: u64,
        action: &str,
        input: FrameInput<'_>,
    ) -> std::result::Result<(), &'static str> {
        let instances = self.instances.read().await;
        let instance = instances
            .get(&CapsuleId::new(app))
            .ok_or("the app has stopped")?;
        let mut book = instance.grants.lock().expect("grant book");
        if book.closed
            || instance.stop_requested.load(Ordering::Acquire)
            || instance.cancel_requested.load(Ordering::Acquire)
        {
            return Err("the app has stopped");
        }
        let sender = instance
            .events
            .as_ref()
            .filter(|sender| !sender.is_closed())
            .ok_or("the guest event pipe is closed")?;
        // Exercise the real send error after issue, without stopping the test guest.
        #[cfg(feature = "test-fixtures")]
        let (pipe, receiver) = (matches!(input, FrameInput::Picker(PickerInput::Select { .. }))
            && self.close_next_picker_pipe.swap(false, Ordering::Relaxed))
        .then(mpsc::unbounded_channel)
        .unzip();
        #[cfg(feature = "test-fixtures")]
        let sender = pipe.as_ref().unwrap_or(sender);
        let mut frames = self.host_state.frames.lock().expect("frames");
        let stored = frames.get_mut(app).ok_or("the app has no frame")?;
        if stored.principal.as_deref() != caller {
            return Err("the frame belongs to another principal");
        }
        let (kind, name) = match input {
            FrameInput::Press => (InputKind::Press, "button"),
            FrameInput::Submit(_) => (InputKind::Submit, "composer"),
            FrameInput::Change(_) => (InputKind::Change, "choice"),
            FrameInput::Picker(_) => (InputKind::Picker, "button"),
        };
        let control = crate::providers::bus2_ui::control(&stored.frame.nodes, action, kind);
        let disabled = control.is_some_and(|(grant, disabled, _)| {
            disabled || grant.is_some_and(|id| !book.holds_unexpired(id))
        });
        if revision == stored.revision
            && disabled
            && control.is_some_and(|(grant, disabled, _)| {
                !disabled && grant.is_some_and(|id| book.held_grant_expired(id))
            })
        {
            return Err(match kind {
                InputKind::Press | InputKind::Picker => "the button grant has expired",
                InputKind::Submit => "the composer grant has expired",
                InputKind::Change => "the choice grant has expired",
            });
        }
        if let Some(why) = elastos_frame_rules::input_refusal(
            revision,
            stored.revision,
            control.is_some(),
            disabled,
            stored.pressed.contains(action),
            name,
        ) {
            return Err(
                if matches!(input, FrameInput::Picker(_)) && why == "the button was already pressed"
                {
                    "the file picker request was already answered"
                } else {
                    why
                },
            );
        }
        use crate::providers::bus2_ui::ControlKind;
        let kind = control.map(|(_, _, kind)| kind);
        if matches!(kind, Some(ControlKind::Picker)) != matches!(input, FrameInput::Picker(_)) {
            return Err("the action type does not match the file picker");
        }
        use v2::elastos::bus::types::Event;
        let action = action.to_owned();
        let mut picked = None;
        let event = match (input, control.map(|(_, _, kind)| kind)) {
            (FrameInput::Picker(PickerInput::Browse), Some(ControlKind::Picker))
                if !instance.sealed =>
            {
                return Ok(());
            }
            (FrameInput::Picker(PickerInput::Cancel), Some(ControlKind::Picker)) => {
                Event::Cancelled(action.clone())
            }
            (
                FrameInput::Picker(PickerInput::Select { resource, issue }),
                Some(ControlKind::Picker),
            ) if !instance.sealed => {
                let (grant, exact) = issue(resource)?;
                let name = crate::providers::bus2_ui::shared_name();
                picked = Some((name.clone(), grant, exact));
                Event::FilePicked((action.clone(), name))
            }
            (FrameInput::Picker(_), _) => return Err("this app cannot use the file picker"),
            (FrameInput::Press, Some(ControlKind::Tab)) => Event::TabSelected(action.clone()),
            (FrameInput::Press, Some(ControlKind::Confirm)) => Event::Confirmed(action.clone()),
            (FrameInput::Press, Some(ControlKind::Press)) => Event::Pressed(action.clone()),
            (FrameInput::Submit(text), Some(ControlKind::Submit)) => {
                Event::TextSubmitted((action.clone(), text.to_owned()))
            }
            (FrameInput::Change(value), Some(ControlKind::Change(state))) => match state {
                Choice::Toggle(_) => Event::ToggleChanged((
                    action.clone(),
                    value.as_bool().ok_or("a toggle value must be a boolean")?,
                )),
                Choice::Select { options, .. } => {
                    let option = value
                        .as_str()
                        .filter(|id| options.iter().any(|declared| declared == id))
                        .ok_or("the select does not declare this option")?;
                    Event::SelectChanged((action.clone(), option.to_owned()))
                }
            },
            _ => return Err("the control is not declared"),
        };
        #[cfg(feature = "test-fixtures")]
        drop(receiver);
        sender
            .send(event)
            .map_err(|_| "the guest event pipe is closed")?;
        // A guest read takes this same book lock, so it sees the issued grant.
        if let Some((name, grant, resource)) = picked {
            book.hold_picked(&name, &grant, &resource);
        }
        stored.pressed.insert(action);
        Ok(())
    }

    /// The grant behind the picture of `resource` that `app` shows `caller`
    /// now: the grant id written on that picture, checked in that app's own
    /// live book. A stopped app has no book. Another app's book is not used.
    /// This returns the grant id only. It reads no bytes.
    pub async fn presented_picture_grant(
        &self,
        caller: Option<&str>,
        app: &str,
        resource: &str,
    ) -> Option<String> {
        self.host_state
            .presented_picture_grant(caller, app, resource)
    }

    /// Stores one frame so a same-process test can read it back through a
    /// live guest. A guest present is the production writer. This store does
    /// not answer a read: [`Self::read_v2_frame`] requires that guest's book.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn testing_store_v2_frame(
        &self,
        id: &str,
        principal: Option<&str>,
        nodes: Vec<crate::providers::bus2_ui::Block>,
    ) {
        let mut frames = self.host_state.frames.lock().expect("frames");
        let revision = frames.get(id).map_or(1, |stored| {
            stored.revision.checked_add(1).expect("revision")
        });
        let previous = frames.insert(
            id.to_string(),
            StoredFrame {
                revision,
                pressed: HashSet::new(),
                principal: principal.map(str::to_string),
                frame: crate::providers::bus2_ui::Frame { revision, nodes },
            },
        );
        if previous.is_none() {
            FIRST_FRAME.notify_waiters();
        }
    }

    /// Exercise the guest read path against a running activation's book and Runtime bridge.
    #[cfg(feature = "test-fixtures")]
    pub async fn testing_picker_read(
        &self,
        id: &CapsuleId,
        grant: &str,
        resource: &str,
    ) -> std::result::Result<Vec<u8>, String> {
        let principal = self.bridge_principal(id).await.unwrap();
        let mut state = ComponentState::new(None, id.0.clone(), principal);
        {
            let instances = self.instances.read().await;
            let instance = &instances[id];
            state.sealed = instance.sealed;
            state.grants = instance.grants.clone();
            state.stop_requested = instance.stop_requested.clone();
            state.cancel_requested = instance.cancel_requested.clone();
        }
        state.reads = self.read_budget.clone();
        state.async_hostcall = self.bus_hostcall_async.read().unwrap().clone();
        let request = v2::elastos::bus::types::InvokeRequest {
            operation: "read".into(),
            resource: resource.into(),
            grant: Some(self.host_state.guest_grant_name(id, grant)),
            params: br#"{"max_bytes":64}"#.to_vec(),
        };
        let describe = |error| match error {
            V2BusError::Denied(reason) => format!("denied: {reason}"),
            other => format!("{other:?}"),
        };
        let pending = state.begin_read(&request, false).map_err(describe)?;
        let raw = await_v2_bridge(&pending.bridge, V2_HOST_DEADLINE).await;
        state
            .finish_read(pending, raw)
            .map(|read| read.bytes)
            .map_err(describe)
    }

    /// The guest asks for an ordinary grant, and its owner allowed it as `token`.
    #[cfg(feature = "test-fixtures")]
    pub async fn testing_allowed_request(&self, id: &CapsuleId, token: &str, resource: &str) {
        let mut state = ComponentState::new(None, id.0.clone(), None);
        state.grants = self.instances.read().await[id].grants.clone();
        state.end_let_go = self.end_let_go.read().unwrap().clone();
        let answer = serde_json::json!({ "type": "capability_token", "token": token });
        let line = serde_json::json!({ "id": 1, "response": answer }).to_string();
        state.async_hostcall = Some(Arc::new(move |_, _, _| {
            let line = line.clone();
            Box::pin(async move { Ok(line) })
        }));
        let mut store = Store::new(&Self::v2_engine().unwrap(), state);
        let resource = resource.to_owned();
        store
            .run_concurrent(async |accessor| {
                use v2::elastos::bus::capabilities::HostWithStore;
                <HasSelf<ComponentState> as HostWithStore<ComponentState>>::request(
                    accessor,
                    resource,
                    vec!["read".into()],
                    "test".into(),
                )
                .await
            })
            .await
            .unwrap()
            .unwrap();
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn testing_open_read(
        &self,
        id: &CapsuleId,
        grant: &str,
        bytes: &[u8],
    ) -> Option<TestingOpenRead> {
        let instances = self.instances.read().await;
        let instance = instances.get(id)?;
        let stop = instance.stop_requested.clone();
        let cancel = instance.cancel_requested.clone();
        let grants = instance.grants.clone();
        drop(instances);
        use crate::providers::bus2_stream::{ReadHold, WindowRead};
        let hold = ReadHold::try_reserve(&self.read_budget, bytes.len())?;
        let (tx, trailer) = tokio::sync::oneshot::channel();
        let grant = grant.to_string();
        let end = Arc::new(move || v2_read_stopped(&stop, &cancel, &grants, &grant));
        let window = WindowRead::new(bytes.to_vec(), tx, hold).stop_when(end);
        Some(TestingOpenRead { window, trailer })
    }

    /// Revokes `grant` in the guest's book and blanks a picture that names it,
    /// then tells the guest. The book changes here, not when the guest polls.
    /// Lock order is the book, then the frames. The other blocks stay.
    pub async fn deliver_grant_revoked(&self, id: &CapsuleId, grant: &str) -> Result<()> {
        self.host_state.revoke_grant(id, grant);
        self.notify_grant_revoked(id, grant).await
    }

    /// Best-effort event delivery after Home has changed its projection.
    pub async fn notify_grant_revoked(&self, id: &CapsuleId, grant: &str) -> Result<()> {
        let sender = self
            .instances
            .read()
            .await
            .get(id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(id.0.clone()))?
            .events
            .clone();
        let Some(sender) = sender else {
            tracing::warn!(capsule_id = %id, "grant revoke delivery had no event stream");
            return Ok(());
        };
        let name = self.host_state.guest_grant_name(id, grant);
        if let Err(error) = sender.send(v2::elastos::bus::types::Event::GrantRevoked(name)) {
            tracing::warn!(%error, capsule_id = %id, "grant revoke delivery");
            return Err(ElastosError::Compute(
                "the guest is not reading events".into(),
            ));
        }
        Ok(())
    }

    /// The hostcall a dependent's tests call. This crate's tests compile it,
    /// and so does `test-hooks`, which only a dev-dependency enables.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn call_bus_hostcall_for_test(
        &self,
        line: &str,
        capsule_id: &str,
        principal_id: Option<&str>,
    ) -> std::result::Result<String, String> {
        let hostcall = self
            .bus_hostcall
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
            .ok_or_else(|| "component bridge is not configured".to_string())?;
        hostcall(line, capsule_id, principal_id)
    }

    pub async fn set_bridge_principal(&self, capsule_id: &CapsuleId, principal_id: Option<String>) {
        self.bridge_principals
            .write()
            .await
            .insert(capsule_id.clone(), principal_id);
    }

    pub async fn set_module_bundle(&self, id: &CapsuleId, bundle: ModuleBundle) -> Result<()> {
        let hash = elastos_module_record::content_sha256(&bundle.root);
        let mut entries = self.instances.write().await;
        let Some(entry) = entries.get_mut(id) else {
            return Err(ElastosError::CapsuleNotFound(id.0.clone()));
        };
        if entry.status != CapsuleStatus::Loading || entry.starting {
            return Err(ElastosError::Compute("module bundle is in use".into()));
        }
        if entry.root_hash != hash {
            return Err(ElastosError::Compute("module bundle root mismatch".into()));
        }
        entry.bundle = Some(Arc::new(bundle));
        Ok(())
    }

    /// Runtime binds the admitted launch before the activation can start.
    pub async fn set_launch_context(
        &self,
        id: &CapsuleId,
        cid: Option<String>,
        device: Option<String>,
        principal_did: Option<String>,
        is_the_agent: bool,
    ) -> Result<()> {
        if let Some(did) = &principal_did {
            if Some(did) == device.as_ref() {
                return Err(ElastosError::Compute(
                    "a person or an agent cannot have this computer's identity".into(),
                ));
            }
            elastos_common::parse_did_shape(did)
                .map_err(|err| ElastosError::Compute(err.to_string()))?;
        }
        let mut entries = self.instances.write().await;
        let instance = entries
            .get_mut(id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(id.0.clone()))?;
        if instance.status != CapsuleStatus::Loading || instance.starting {
            return Err(ElastosError::Compute(
                "launch context is already in use".into(),
            ));
        }
        instance.launch = LaunchContext {
            principal_did,
            is_the_agent,
            cid,
            session: id.0.clone(),
            device,
            holder: None,
            document_uri: None,
            spent_document: None,
        };
        Ok(())
    }

    /// Whom a paid app that is not started yet will name as its holder. An app
    /// that is told nobody accepts no proof.
    pub async fn set_launch_holder(&self, id: &CapsuleId, holder: String) {
        if let Some(instance) = self.instances.write().await.get_mut(id) {
            instance.launch.holder = Some(holder);
        }
    }

    /// Navigation does not enter the launch document or its read grant.
    /// `principal_id` is the person Runtime admitted for this activation.
    pub async fn deliver_launch_selector(
        &self,
        id: &CapsuleId,
        principal_id: &str,
        message: Vec<u8>,
    ) -> Result<()> {
        let unavailable = || ElastosError::Compute("launch selector unavailable".into());
        let refused = || ElastosError::Compute("launch selector refused".into());
        if principal_id.is_empty() {
            return Err(refused());
        }
        // `Some(None)` is an activation bound to nobody. Absence of a row is not.
        match self.bridge_principals.read().await.get(id).cloned() {
            Some(None) => return Err(refused()),
            Some(Some(person)) if person != principal_id => return Err(refused()),
            Some(Some(_)) | None => {}
        }
        let mut entries = self.instances.write().await;
        let instance = entries
            .get_mut(id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(id.0.clone()))?;
        if instance
            .selector_principal
            .as_deref()
            .is_some_and(|person| person != principal_id)
        {
            return Err(refused());
        }
        if !instance.manifest.uses_bounded_bus() {
            return Err(refused());
        }
        if instance.stop_requested.load(Ordering::Acquire)
            || instance.cancel_requested.load(Ordering::Acquire)
            || instance.grants.lock().expect("grant book").closed
        {
            return Err(unavailable());
        }
        if instance.selector_principal.is_none() {
            instance.selector_principal = Some(principal_id.to_string());
        }
        // The instances lock serializes producers. Keep the slot until the guest reads it.
        let queued = &instance.queued_selectors;
        if queued.load(Ordering::Relaxed) >= 8 {
            return Err(ElastosError::Compute("launch selector queue full".into()));
        }
        if instance.status == CapsuleStatus::Loading {
            queued.fetch_add(1, Ordering::Relaxed);
            instance.pending_selectors.push(message);
            return Ok(());
        }
        let sender = instance.events.as_ref().ok_or_else(unavailable)?;
        queued.fetch_add(1, Ordering::Relaxed);
        sender.send(selector_event(message)).map_err(|_| {
            queued.fetch_sub(1, Ordering::Relaxed);
            unavailable()
        })
    }

    /// A test closes the grant book so delivery refuses while the resident is still listed.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub async fn testing_close_selector_grants(&self, id: &CapsuleId) {
        let instances = self.instances.read().await;
        let Some(instance) = instances.get(id) else {
            return;
        };
        instance.grants.lock().expect("grant book").closed = true;
    }

    /// Runtime supplies only the document selected by its verified launch grant.
    pub async fn set_launch_document(&self, id: &CapsuleId, uri: String) -> Result<()> {
        let mut entries = self.instances.write().await;
        let instance = entries
            .get_mut(id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(id.0.clone()))?;
        if instance.status != CapsuleStatus::Loading || instance.starting {
            return Err(ElastosError::Compute(
                "launch context is already in use".into(),
            ));
        }
        instance.launch.document_uri = Some(uri);
        instance.launch.spent_document = None;
        Ok(())
    }

    /// Consume the launch document on its first matching read. A second read of
    /// that same URI is spent. Any other resource is absent.
    pub async fn claim_launch_read(&self, id: &CapsuleId, resource: &str) -> LaunchRead {
        let mut entries = self.instances.write().await;
        let Some(instance) = entries.get_mut(id) else {
            return LaunchRead::Absent;
        };
        if instance.launch.document_uri.as_deref() == Some(resource) {
            instance.launch.spent_document = instance.launch.document_uri.take();
            return LaunchRead::Granted;
        }
        if instance.launch.spent_document.as_deref() == Some(resource) {
            return LaunchRead::Spent;
        }
        LaunchRead::Absent
    }

    /// Whether this activation is the app of this name. Home reserves the names
    /// of its own apps, so no other publisher's app has one of them.
    pub async fn runs_as(&self, id: &CapsuleId, name: &str) -> bool {
        let instances = self.instances.read().await;
        let instance = instances.get(id);
        instance.is_some_and(|instance| instance.manifest.name == name)
    }

    /// The exact document selected by Runtime's verified launch, for this activation.
    pub async fn launch_document(&self, id: &CapsuleId) -> Option<String> {
        self.instances
            .read()
            .await
            .get(id)?
            .launch
            .document_uri
            .clone()
    }

    pub async fn clear_bridge_principal(&self, capsule_id: &CapsuleId) {
        self.bridge_principals.write().await.remove(capsule_id);
    }

    /// The principal this capsule's activation runs for, if one is bound:
    /// `Some(None)` is an activation bound to no principal, `None` that the
    /// provider holds no binding for it. The Runtime's one end takes it away
    /// with the activation entry ([`Self::forget_instance`]).
    pub async fn bridge_principal(&self, capsule_id: &CapsuleId) -> Option<Option<String>> {
        self.bridge_principals.read().await.get(capsule_id).cloned()
    }

    /// Takes this capsule's activation entry away, with the principal it ran
    /// for. The Runtime's one end path calls this, so a stopped, cancelled or
    /// failed activation leaves nothing the provider could still run, ask
    /// with, or hand a late call. An active process keeps its Stopping
    /// entry until the supervisor observes reap.
    pub async fn forget_instance(&self, capsule_id: &CapsuleId) {
        let join = {
            let mut instances = self.instances.write().await;
            let Some(instance) = instances.get_mut(capsule_id) else {
                drop(instances);
                self.host_state.close_guest(capsule_id);
                self.clear_bridge_principal(capsule_id).await;
                return;
            };
            raise_flag(&instance.stop_requested, &instance.wake);
            self.host_state.close_guest(capsule_id);
            drop(instance.events.take());
            if let Execution::Worker(worker) = &instance.execution {
                worker.stop.request();
                if instance.starting {
                    instance.status = CapsuleStatus::Stopping;
                } else {
                    instances.remove(capsule_id);
                }
                drop(instances);
                self.clear_bridge_principal(capsule_id).await;
                return;
            }
            let join = begin_v2_join(instance);
            if join.is_none() {
                instances.remove(capsule_id);
            }
            join
        };
        self.clear_bridge_principal(capsule_id).await;
        let Some(join) = join else {
            self.host_state.close_guest(capsule_id);
            return;
        };
        let id = capsule_id.clone();
        let bound = self
            .instances
            .read()
            .await
            .get(&id)
            .map(|instance| instance.join_bound)
            .unwrap_or(V2_HOST_DEADLINE);
        if wait_v2_join(join, bound).await {
            self.instances.write().await.remove(&id);
            self.host_state.close_guest(&id);
        } else {
            tracing::error!(capsule_id = %id, "forget left a guest thread running");
        }
    }

    /// Attach the Runtime's ordering record before the activation starts.
    pub async fn set_activation_order(&self, id: &CapsuleId, order: Arc<ActivationOrder>) {
        if let Some(instance) = self.instances.write().await.get_mut(id) {
            instance.exit_order = Some(order);
        }
    }

    /// A long fuel budget, and when `v2` the stop path that removes a running
    /// v2 entry. Server tests reach this through the `test-hooks` feature.
    #[cfg(any(test, feature = "test-hooks"))]
    pub async fn prepare_stop_target_for_test(&self, id: &CapsuleId, v2: bool) -> bool {
        let mut instances = self.instances.write().await;
        let Some(entry) = instances.get_mut(id) else {
            return false;
        };
        entry.fuel = u64::MAX;
        entry.run_deadline = Duration::from_secs(30);
        if v2 {
            entry.status = CapsuleStatus::Running;
            if !entry.manifest.is_modular_bus() {
                entry.manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
            }
        }
        true
    }

    /// Keep the v1 worker from removing its entry until the test drops the sender.
    /// Arm this before starting the worker.
    #[cfg(any(test, feature = "test-hooks"))]
    pub async fn hold_v1_cleanup_for_test(
        &self,
        id: &CapsuleId,
    ) -> Option<tokio::sync::oneshot::Sender<()>> {
        let mut instances = self.instances.write().await;
        let entry = instances.get_mut(id)?;
        let (release, hold) = tokio::sync::oneshot::channel();
        entry.v1_cleanup_hold = Some(hold);
        Some(release)
    }

    /// The shared engine for in-process v1 components.
    /// The v1 ABI uses none of these proposals, so they are off here as well as
    /// compiled out of the build (`threads`, `gc`, `stack-switching` in Cargo.toml).
    pub(super) fn engine() -> Result<Engine> {
        Self::engine_for(EngineProfile::Standard)
    }

    fn engine_for(profile: EngineProfile) -> Result<Engine> {
        static STANDARD: CachedEngine = OnceLock::new();
        static LINUX_WORKER: CachedEngine = OnceLock::new();
        let cache = match profile {
            EngineProfile::Standard => &STANDARD,
            EngineProfile::LinuxWorker => &LINUX_WORKER,
        };
        cache
            .get_or_init(|| {
                let mut config = Config::new();
                config.wasm_component_model(true);
                // The Cargo feature makes async the Wasmtime default; v1 opts out.
                config.wasm_component_model_async(false);
                config.concurrency_support(false);
                config.consume_fuel(true).max_wasm_stack(512 * 1024);
                config.epoch_interruption(true);
                config.wasm_features(
                    WasmFeatures::THREADS
                        | WasmFeatures::SHARED_EVERYTHING_THREADS
                        | WasmFeatures::GC
                        | WasmFeatures::STACK_SWITCHING,
                    false,
                );
                // Wasmtime's macOS Mach handler thread aborts the process on an
                // interrupted receive; the Unix signal handler traps on the
                // faulting thread instead. Signals-based traps stay on.
                config.macos_use_mach_ports(false);
                profile.configure_memory(&mut config);
                let engine = Engine::new(&config).map_err(|err| err.to_string())?;
                guest_clock::start(&engine, "component-deadline-tick")
                    .map_err(|err| format!("deadline ticker: {err}"))?;
                Ok(engine)
            })
            .clone()
            .map_err(|err| {
                ElastosError::Compute(format!("Failed to configure component engine: {err}"))
            })
    }

    /// Bus v2 has its own engine so its async ABI cannot change v1 admission.
    pub(crate) fn v2_engine() -> Result<Engine> {
        Self::v2_engine_for(EngineProfile::Standard)
    }

    fn v2_engine_for(profile: EngineProfile) -> Result<Engine> {
        static STANDARD: CachedEngine = OnceLock::new();
        static LINUX_WORKER: CachedEngine = OnceLock::new();
        let cache = match profile {
            EngineProfile::Standard => &STANDARD,
            EngineProfile::LinuxWorker => &LINUX_WORKER,
        };
        cache
            .get_or_init(|| {
                let mut config = Self::v2_config();
                // The same signal-trap choice as v1: the two engines are in one
                // process and wasmtime's global trap handler must agree.
                config.macos_use_mach_ports(false);
                profile.configure_memory(&mut config);
                let engine = Engine::new(&config).map_err(|err| err.to_string())?;
                guest_clock::start(&engine, "component-v2-deadline-tick")
                    .map_err(|err| format!("v2 deadline ticker: {err}"))?;
                Ok(engine)
            })
            .clone()
            .map_err(|err| {
                ElastosError::Compute(format!("Failed to configure v2 component engine: {err}"))
            })
    }

    fn v2_config() -> Config {
        let mut config = Config::new();
        config
            .wasm_component_model(true)
            .wasm_component_model_async(true)
            .concurrency_support(true)
            .consume_fuel(true)
            .epoch_interruption(true)
            // A guest's own calls stop at this stack and trap. The host
            // scanner does not borrow that stack. 512 KiB is Wasmtime's own
            // default, named here so a later config cannot leave it open.
            .max_wasm_stack(512 * 1024)
            .wasm_features(
                WasmFeatures::THREADS
                    | WasmFeatures::SHARED_EVERYTHING_THREADS
                    | WasmFeatures::GC
                    | WasmFeatures::STACK_SWITCHING,
                false,
            );
        config
    }

    /// Reads a component file once, and never more than one byte past the cap.
    pub async fn read_component(path: &Path) -> std::io::Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        let file = tokio::fs::File::open(path).await?;
        file.take(COMPONENT_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > COMPONENT_MAX_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("component file is larger than the {COMPONENT_MAX_BYTES} byte limit"),
            ));
        }
        Ok(bytes)
    }

    /// Lets go of an app that was loaded and that nothing has started. Its
    /// bytes and its grant book go with it. A started app is not touched.
    pub async fn drop_unstarted(&self, id: &CapsuleId) {
        let mut instances = self.instances.write().await;
        let unclaimed = instances.get(id).is_some_and(|instance| {
            matches!(&instance.execution, Execution::Worker(worker) if worker.start.is_some())
        });
        if unclaimed {
            instances.remove(id);
        }
    }

    /// How many apps and grant books this provider holds.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn testing_held(&self) -> (usize, usize) {
        let books = self.host_state.books.lock().expect("books").len();
        (self.instances.read().await.len(), books)
    }

    /// Whether apps run in processes of their own. Then an app compiles when it
    /// starts and not when it loads.
    pub fn compiles_at_start(&self) -> bool {
        self.worker_launcher.get().is_some()
    }

    /// Compiles the bytes the caller already checked. The Runtime passes the
    /// same buffer its signature and import checks read, so a file replaced
    /// after those checks cannot change what runs.
    pub async fn load_admitted(
        &self,
        bytes: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Result<CapsuleHandle> {
        self.load_checked(bytes, manifest, false).await
    }

    /// [`ComponentProvider::load_admitted`] for a capsule that is given no
    /// authority. The activation is sealed: when it runs, every call it makes
    /// to the bridge is refused by this provider, and no handler sees it,
    /// whichever handler is installed and whenever. The seal is a mark on
    /// this one activation's entry and on nothing else, so it can never seal
    /// another capsule. The entry is taken away when the run ends, by the
    /// worker that ran it; a cancelled v1 start leaves that worker running
    /// until its end. `stop` removes a loading entry or asks a running v1
    /// guest to end at its next epoch check. A resident v2 entry stays until
    /// its task ends or stop closes its events stream.
    pub async fn load_admitted_sealed(
        &self,
        bytes: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Result<CapsuleHandle> {
        self.load_checked(bytes, manifest, true).await
    }

    async fn load_checked(
        &self,
        bytes: Vec<u8>,
        manifest: CapsuleManifest,
        sealed: bool,
    ) -> Result<CapsuleHandle> {
        Self::require_component_manifest(&manifest)?;
        if bytes.len() > COMPONENT_MAX_BYTES {
            return Err(ElastosError::Compute(format!(
                "component is larger than the {COMPONENT_MAX_BYTES} byte limit"
            )));
        }
        if let Some(launcher) = self.worker_launcher.get().cloned() {
            let start = launcher(&bytes, &manifest).await.map_err(|why| {
                ElastosError::Unavailable(format!(
                    "app_worker_unavailable: this app did not start in a process of its own: {why}"
                ))
            })?;
            let root_hash = elastos_module_record::content_sha256(&bytes);
            let app = manifest.clone();
            return self
                .register_worker(
                    manifest,
                    sealed,
                    root_hash,
                    move |ready, stop, order, bus| {
                        start(WorkerJob {
                            bytes,
                            manifest: app,
                            ready,
                            stop,
                            order,
                            bus,
                        })
                    },
                )
                .await;
        }
        if !LOCAL_ENGINE {
            return Err(ElastosError::Unavailable(
                "app_worker_unavailable: this Home has no program to run apps separately".into(),
            ));
        }
        // Compiling can take a long time, so it runs off the async workers and
        // one at a time. The wait for the slot is bounded. The compile job owns
        // its slot until it ends, also when its caller was cancelled.
        let compile_permit = Self::compile_permit(self.compile_slot.clone())
            .await
            .map_err(ElastosError::Compute)?;
        #[cfg(test)]
        let worker_gate = self.worker_gate.lock().unwrap().take();
        let is_v2 = manifest.uses_bounded_bus();
        let (engine, component, root_hash) =
            tokio::task::spawn_blocking(move || -> Result<(Engine, Component, [u8; 32])> {
                let _compile_permit = compile_permit;
                #[cfg(test)]
                if let Some(gate) = worker_gate {
                    gate.hold();
                }
                let root_hash = elastos_module_record::content_sha256(&bytes);
                let (engine, component) = Self::compile_component(&bytes, is_v2)?;
                Ok((engine, component, root_hash))
            })
            .await
            .map_err(|err| {
                ElastosError::Compute(format!("Component load task join error: {err}"))
            })??;
        let modular = manifest
            .is_modular_bus()
            .then(|| modular::prepare(&component, |id| manifest.wit_interfaces.contains_key(id)))
            .transpose()
            .map_err(|err| ElastosError::InvalidManifest(err.to_string()))?;
        let local = Execution::Local(engine, component);
        let handle = self
            .register(Self::activation_id(), manifest, sealed, root_hash, local)
            .await?;
        if let Some(entry) = self.instances.write().await.get_mut(&handle.id) {
            entry.modular = modular;
        }
        Ok(handle)
    }

    fn activation_id() -> CapsuleId {
        CapsuleId::new(format!("component-{}", uuid::Uuid::new_v4()))
    }

    async fn compile_permit(
        slot: Arc<Semaphore>,
    ) -> std::result::Result<tokio::sync::OwnedSemaphorePermit, String> {
        tokio::time::timeout(COMPONENT_COMPILE_WAIT_TIMEOUT, slot.acquire_owned())
            .await
            .map_err(|_| "Timed out waiting for the component compiler".to_owned())?
            .map_err(|_| "Component compiler is unavailable".to_owned())
    }

    /// Keep the admitted load in Home's driver until this entry is claimed.
    /// The driver returns only after reap, including on a failed start.
    pub async fn register_worker<D, F>(
        &self,
        manifest: CapsuleManifest,
        sealed: bool,
        root_hash: [u8; 32],
        launch: D,
    ) -> Result<CapsuleHandle>
    where
        D: FnOnce(oneshot::Sender<()>, StopTime, Arc<ActivationOrder>, app_bus::WorkerBus) -> F
            + Send
            + 'static,
        F: Future<Output = WorkerEnd> + Send + 'static,
    {
        Self::require_component_manifest(&manifest)?;
        let id = Self::activation_id();
        let (start, claim) = oneshot::channel::<WorkerClaim>();
        let (send, mut control) = oneshot::channel();
        let (done, outcome) = watch::channel(None);
        let stop = Arc::new(ProcessStop {
            send: Mutex::new(Some(send)),
            host: self.host_state.clone(),
            id: id.clone(),
        });
        let endpoint = Endpoint {
            start: Some(start),
            stop: stop.clone(),
            outcome,
        };
        let handle = self
            .register(
                id.clone(),
                manifest,
                sealed,
                root_hash,
                Execution::Worker(endpoint),
            )
            .await?;
        #[cfg(test)]
        let endings = self.endings.clone();
        let instances = self.instances.clone();
        let slot = self.compile_slot.clone();
        let launching = self.launching.clone();
        tokio::spawn(async move {
            let Ok((order, reply, bus)) = claim.await else {
                stop.host.close_guest(&id);
                return;
            };
            let said = bus.said();
            let run = async {
                let waits = Launching::new(launching, root_hash);
                let permit = tokio::select! {
                    biased;
                    _ = &mut control => return Ok(Outcome::Stopped),
                    permit = Self::compile_permit(slot) => permit.map_err(DriverCause::Failed)?,
                };
                let (ready, started) = oneshot::channel();
                let driver = tokio::spawn(launch(ready, control, order.clone(), bus));
                let started = started.await;
                drop(waits);
                if started.is_ok() {
                    let mut entries = instances.write().await;
                    let live = stop.send.lock().unwrap_or_else(|err| err.into_inner());
                    if let Some(entry) = entries
                        .get_mut(&id)
                        .filter(|entry| entry.execution.owns_worker(&stop))
                    {
                        let reserved = order
                            .0
                            .lock()
                            .unwrap_or_else(|err| err.into_inner())
                            .boundary()
                            .is_some();
                        if live.is_some() && !reserved {
                            entry.status = CapsuleStatus::Running;
                            // An open can reuse the activation while it starts.
                            for message in entry.pending_selectors.drain(..) {
                                if let Some(events) = &entry.events {
                                    let _ = events.send(selector_event(message));
                                }
                            }
                            // A live guest runs without the compile slot; a
                            // reserved exit keeps it until the driver reaps.
                            drop(permit);
                        }
                        // GuestReady confirms the start even if Stop or exit won the race here.
                        let _ = reply.send(());
                    }
                }
                match driver.await {
                    Ok(Ok(outcome)) => Ok(outcome),
                    Ok(Err(cause)) => Err(cause),
                    Err(_) => Err(DriverCause::LostChild),
                }
            };
            let result = run.await;
            let end = match result {
                Ok(Outcome::Returned) => WorkerFinish::Guest(ActivationOutcome::Returned),
                Ok(Outcome::Trapped) => {
                    let why = match said.get() {
                        Some(why) => app_ended(why),
                        None => "worker guest trapped".into(),
                    };
                    WorkerFinish::Guest(ActivationOutcome::Trapped(why))
                }
                Ok(Outcome::Limited) => {
                    WorkerFinish::Guest(ActivationOutcome::Limited("worker execution limit".into()))
                }
                Ok(Outcome::Stopped) => WorkerFinish::Guest(ActivationOutcome::Stopped),
                Ok(Outcome::StopDeadline) => {
                    WorkerFinish::Guest(ActivationOutcome::InterruptedAtStopDeadline)
                }
                Err(cause) => WorkerFinish::Driver(cause),
            };
            #[cfg(test)]
            if let WorkerFinish::Driver(DriverCause::Failed(text)) = &end {
                endings.write().await.insert(id.clone(), text.clone());
            }
            let published = end.activation();
            order.observe_outcome(Some(&published));
            let mut entries = instances.write().await;
            if entries
                .get(&id)
                .is_some_and(|e| e.execution.owns_worker(&stop))
            {
                stop.host.close_guest(&id);
                entries.remove(&id);
            }
            done.send_replace(Some(end));
        });
        Ok(handle)
    }

    async fn register(
        &self,
        id: CapsuleId,
        manifest: CapsuleManifest,
        sealed: bool,
        root_hash: [u8; 32],
        execution: Execution,
    ) -> Result<CapsuleHandle> {
        let mut instances = self.instances.write().await;
        let grants = Arc::new(Mutex::new(crate::providers::bus2_ui::GrantBook::default()));
        if manifest.uses_bounded_bus() {
            self.host_state.register_guest(id.clone(), grants.clone());
        }
        instances.insert(
            id.clone(),
            ComponentActivation {
                modular: None,
                root_hash,
                bundle: None,
                launch: LaunchContext {
                    session: id.0.clone(),
                    ..LaunchContext::default()
                },
                #[cfg(test)]
                observed_context: None,
                execution,
                status: CapsuleStatus::Loading,
                manifest: manifest.clone(),
                sealed,
                exit_order: None,
                stop_requested: Arc::new(AtomicBool::new(false)),
                fuel: COMPONENT_FUEL,
                v2_fuel: super::fuel_bucket::V2_BUCKET_CAPACITY,
                run_deadline: COMPONENT_RUN_DEADLINE,
                #[cfg(any(test, feature = "test-hooks"))]
                v1_cleanup_hold: None,
                events: None,
                pending_selectors: Vec::new(),
                selector_principal: None,
                queued_selectors: Arc::default(),
                cancel_requested: Arc::new(AtomicBool::new(false)),
                task: None,
                worker: None,
                join: None,
                starting: false,
                join_bound: V2_HOST_DEADLINE,
                wake: Arc::new(tokio::sync::Notify::new()),
                #[cfg(test)]
                in_clock_sleep: Arc::new(AtomicBool::new(false)),
                #[cfg(test)]
                clock_sleep_completed: Arc::new(AtomicBool::new(false)),
                #[cfg(test)]
                refuse_join_owner: false,
                #[cfg(test)]
                publish_gate: None,
                #[cfg(feature = "test-fixtures")]
                publish_hold: None,
                #[cfg(feature = "test-fixtures")]
                observed_inputs: None,
                #[cfg(test)]
                attach_gate: None,
                #[cfg(test)]
                exit_gate: None,
                #[cfg(test)]
                present_gate: None,
                #[cfg(test)]
                test_max_ticks: V2_TEST_EPOCH_TICKS,
                #[cfg(test)]
                wake_probe: None,
                #[cfg(test)]
                pending_read: Arc::new(AtomicBool::new(false)),
                #[cfg(test)]
                test_wall_clock: false,
                #[cfg(test)]
                host_deadline_tail_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
                grants,
            },
        );

        Ok(CapsuleHandle {
            id,
            manifest,
            args: Vec::new(),
        })
    }

    /// What Home holds for one activation: its identity, grants, frame, read
    /// budget and bridge. A worker's guest is answered from this same state.
    fn activation_state(
        &self,
        instance: &ComponentActivation,
        id: &CapsuleId,
        principal_id: Option<String>,
        sender: &mpsc::UnboundedSender<v2::elastos::bus::types::Event>,
    ) -> ComponentState {
        let hostcall = self.bus_hostcall.read().unwrap().clone();
        let slot = self.compile_slot.clone();
        ComponentState {
            modular: instance.modular.clone(),
            modules: instance.bundle.clone().map(|bundle| (bundle, slot)),
            launch: instance.launch.clone(),
            sealed: instance.sealed,
            paid: instance.manifest.access.is_some(),
            grants: instance.grants.clone(),
            frames: self.host_state.frames.clone(),
            reads: self.read_budget.clone(),
            stop_requested: instance.stop_requested.clone(),
            cancel_requested: instance.cancel_requested.clone(),
            wake: instance.wake.clone(),
            async_hostcall: self.bus_hostcall_async.read().unwrap().clone(),
            end_let_go: self.end_let_go.read().unwrap().clone(),
            #[cfg(test)]
            in_clock_sleep: instance.in_clock_sleep.clone(),
            #[cfg(test)]
            wake_probe: instance.wake_probe.clone(),
            #[cfg(test)]
            clock_sleep_completed: instance.clock_sleep_completed.clone(),
            #[cfg(test)]
            present_gate: instance.present_gate.clone(),
            #[cfg(test)]
            host_deadline_tail_ms: instance.host_deadline_tail_ms.clone(),
            queued_selectors: instance.queued_selectors.clone(),
            ui_events: Some(sender.downgrade()),
            ..ComponentState::new(hostcall, id.0.clone(), principal_id)
        }
    }

    /// Tell the guest that each picture it shows is over.
    fn revoke_shown(
        &self,
        id: &CapsuleId,
        sender: &mpsc::UnboundedSender<v2::elastos::bus::types::Event>,
    ) {
        let shown = self
            .host_state
            .frames
            .lock()
            .expect("frames")
            .get(&id.0)
            .map(|stored| crate::providers::bus2_ui::image_grant_ids(&stored.frame))
            .unwrap_or_default();
        for grant in shown {
            let _ = sender.send(v2::elastos::bus::types::Event::GrantRevoked(grant));
        }
    }

    /// Queue the launch before the app or any app event producer exists.
    fn queue_launch(
        instance: &mut ComponentActivation,
        sender: &mpsc::UnboundedSender<v2::elastos::bus::types::Event>,
    ) {
        if let Some(uri) = &instance.launch.document_uri {
            sender
                .send(v2::elastos::bus::types::Event::Message(
                    uri.as_bytes().to_vec(),
                ))
                .expect("resident event receiver");
        }
        for message in instance.pending_selectors.drain(..) {
            sender
                .send(selector_event(message))
                .expect("resident event receiver");
        }
    }

    /// A v2 guest on its own thread. The call returns when the guest is ready.
    /// The thread publishes the ending, and this task turns that ending into
    /// the activation's outcome.
    async fn start_v2_resident(&self, handle: &CapsuleHandle) -> Result<ResidentActivation> {
        let (sender, receiver) = mpsc::unbounded_channel();
        let principal_id = self
            .bridge_principals
            .read()
            .await
            .get(&handle.id)
            .cloned()
            .flatten();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let (outcome_tx, outcome_rx) = tokio::sync::watch::channel(None);
        let instances = self.instances.clone();
        #[cfg(test)]
        let endings = self.endings.clone();
        let mut entries = self.instances.write().await;
        let running = entries.values().filter(|item| v2_slot(item)).count();
        let cap = self.v2_resident_cap;
        if v2_resident_start_refused(running, cap) {
            return Err(ElastosError::Compute(format!("v2 resident cap {cap}")));
        }
        let instance = entries
            .get_mut(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
        if instance.status != CapsuleStatus::Loading || instance.starting || instance.join.is_some()
        {
            return Err(ElastosError::Compute(
                "v2 component is already running".into(),
            ));
        }
        Self::queue_launch(instance, &sender);
        #[cfg(test)]
        let publish_gate = instance.publish_gate.clone();
        #[cfg(feature = "test-fixtures")]
        let publish_hold = instance.publish_hold.take();
        #[cfg(test)]
        let exit_gate = instance.exit_gate.clone();
        let state = self.activation_state(instance, &handle.id, principal_id, &sender);
        #[cfg(test)]
        let state = {
            let mut state = state;
            let info = v2::elastos::bus::runtime::Host::info(&mut state);
            let identity = v2::elastos::bus::identity::Host::context(&mut state);
            let who = identity.principal_did;
            instance.observed_context =
                Some((info.capsule_cid, identity.session, identity.device, who));
            state
        };
        let (engine, component) = instance.execution.local();
        let control = V2RunControl {
            exit_order: instance.exit_order.clone(),
            runtime_limit: Arc::new(AtomicBool::new(false)),
            stop_requested: instance.stop_requested.clone(),
            cancel_requested: instance.cancel_requested.clone(),
            stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            max_ticks: instance.test_max_ticks,
            #[cfg(not(test))]
            max_ticks: V2_EPOCH_TICKS,
            fuel: instance.v2_fuel,
            fuel_slice: V2_FUEL_SLICE,
            #[cfg(test)]
            pending_read: instance.pending_read.clone(),
            #[cfg(test)]
            wall_clock: instance.test_wall_clock,
            #[cfg(test)]
            delivered_ticks: None,
            #[cfg(feature = "test-fixtures")]
            observed_inputs: instance.observed_inputs.take(),
        };
        let ending_limit = control.runtime_limit.clone();
        let ending_cancel = control.cancel_requested.clone();
        let ending_stop = control.stop_requested.clone();
        let stop_deadline_elapsed = control.stop_deadline_elapsed.clone();
        let ending_deadline = stop_deadline_elapsed.clone();
        let exit_order = instance.exit_order.clone();
        #[cfg(any(test, feature = "test-fixtures"))]
        let panic_now = self.panic_next_v2.swap(false, Ordering::AcqRel);
        #[cfg(not(any(test, feature = "test-fixtures")))]
        let panic_now = false;
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel();
        let (worker_done_tx, worker_done_rx) = thread_mpsc::channel();
        #[cfg(test)]
        let threads_live = self.threads_live.clone();
        let spawned_worker = std::thread::Builder::new()
            .name("component-v2".into())
            .spawn(move || {
                // Disconnect on every exit, after the guest runtime is dropped.
                let _worker_done = worker_done_tx;
                #[cfg(test)]
                struct LiveGuard(Arc<AtomicUsize>);
                #[cfg(test)]
                impl Drop for LiveGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(ElastosError::Compute(format!(
                            "v2 guest runtime: {err}"
                        ))));
                        return;
                    }
                };
                #[cfg(test)]
                threads_live.fetch_add(1, Ordering::AcqRel);
                #[cfg(test)]
                let _live = LiveGuard(threads_live);
                let task = rt.spawn(async move {
                    #[cfg(any(test, feature = "test-fixtures"))]
                    if panic_now {
                        panic!("injected v2 task panic");
                    }
                    #[cfg(not(any(test, feature = "test-fixtures")))]
                    let _ = panic_now;
                    Self::run_v2(engine, component, state, receiver, control, ready_tx).await
                });
                let _ = abort_tx.send(task.abort_handle());
                let ending = match rt.block_on(task) {
                    Ok(Ok(ending)) => ending.to_string(),
                    Ok(Err(_)) if ending_cancel.load(Ordering::Acquire) => "cancelled".to_string(),
                    Ok(Err(error)) => error.to_string(),
                    Err(error) if error.is_cancelled() => {
                        if ending_deadline.load(Ordering::Acquire)
                            && ending_stop.load(Ordering::Acquire)
                        {
                            ENDING_STOP_DEADLINE.to_string()
                        } else {
                            "cancelled".to_string()
                        }
                    }
                    Err(error) => format!("panicked: {error}"),
                };
                let limited = ending_limit.load(Ordering::Acquire);
                if let Some(order) = exit_order {
                    let outcome = if limited {
                        ActivationOutcome::Limited(ending.clone())
                    } else {
                        ActivationOutcome::Trapped(ending.clone())
                    };
                    order.observe_outcome(Some(&outcome));
                }
                let _ = done_tx.send((ending, limited));
                // The natural-exit task joins this thread before it frees the slot.
                #[cfg(test)]
                if let Some(gate) = exit_gate {
                    gate.wait();
                }
            });
        let worker = match spawned_worker {
            Ok(worker) => worker,
            Err(err) => {
                drop(entries);
                if let Some(instance) = self.instances.write().await.remove(&handle.id) {
                    instance.grants.lock().expect("grant book").clear();
                }
                self.host_state.close_guest(&handle.id);
                return Err(ElastosError::Compute(format!("v2 guest thread: {err}")));
            }
        };
        // The join owns the worker before this lock is dropped. A second start
        // sees `starting`, and a stop in the gap joins this thread.
        let join = {
            let instance = entries.get_mut(&handle.id).expect("entry");
            #[cfg(test)]
            let refuse_spawn = instance.refuse_join_owner;
            #[cfg(test)]
            let attach_gate = instance.attach_gate.clone();
            let join = V2Join::prepare(
                None,
                Some(worker),
                Some(V2WorkerExit {
                    done: worker_done_rx,
                    stop_deadline_elapsed,
                }),
                instance.cancel_requested.clone(),
                instance.wake.clone(),
                #[cfg(test)]
                refuse_spawn,
                #[cfg(test)]
                attach_gate,
            );
            instance.join = Some(join.clone());
            instance.starting = true;
            join
        };
        drop(entries);
        let abort = match abort_rx.await {
            Ok(abort) => abort,
            Err(_) => {
                join.start();
                let join_for_wait = join.clone();
                let _ = tokio::task::spawn_blocking(move || join_for_wait.wait_finished()).await;
                drop(join);
                self.instances.write().await.remove(&handle.id);
                self.host_state.close_guest(&handle.id);
                return Err(ElastosError::Compute(
                    "v2 guest thread ended before it started".into(),
                ));
            }
        };
        join.attach_task(abort.clone());
        #[cfg(test)]
        if let Some(gate) = publish_gate {
            gate.wait();
        }
        #[cfg(feature = "test-fixtures")]
        if let Some(hold) = publish_hold {
            hold.0.notify_one();
            hold.1.notified().await;
        }
        {
            let mut entries = self.instances.write().await;
            let Some(instance) = entries.get_mut(&handle.id) else {
                drop(entries);
                join.abort_task(&abort);
                drop(sender);
                return Err(ElastosError::Compute(STOPPED_DURING_START.into()));
            };
            if instance
                .join
                .as_ref()
                .is_some_and(|held| held.was_started())
            {
                drop(entries);
                join.abort_task(&abort);
                drop(sender);
                return Err(ElastosError::Compute(STOPPED_DURING_START.into()));
            }
            instance.task = Some(abort);
            instance.starting = false;
            instance.status = CapsuleStatus::Running;
            // An open can reuse the activation while its worker starts.
            for message in instance.pending_selectors.drain(..) {
                let event = selector_event(message);
                if sender.send(event).is_err() {
                    instance.queued_selectors.fetch_sub(1, Ordering::Relaxed);
                    tracing::warn!(capsule_id = %handle.id, "guest closed before selector delivery");
                }
            }
            instance.events = Some(sender);
        }

        let id_for_end = handle.id.clone();
        let host_state_for_end = self.host_state.clone();
        tokio::spawn(async move {
            let (ending, limited) = done_rx
                .await
                .unwrap_or_else(|_| ("v2 guest thread ended".to_string(), false));
            tracing::info!(capsule_id = %id_for_end, %ending, "component v2 run ended");
            let outcome = match ending.as_str() {
                "returned" => ActivationOutcome::Returned,
                ENDING_STOPPED | "cancelled" => ActivationOutcome::Stopped,
                ENDING_STOP_DEADLINE => ActivationOutcome::InterruptedAtStopDeadline,
                _ if limited => ActivationOutcome::Limited(ending.clone()),
                _ => ActivationOutcome::Trapped(ending.clone()),
            };
            let _ = outcome_tx.send(Some(outcome));
            // Publish the join under the same lock that takes the worker.
            // A stop that arrives here waits on that join, so the slot stays
            // until the worker has been joined.
            let (join, exit_owns_slot) = {
                let mut held = instances.write().await;
                match held.get_mut(&id_for_end) {
                    Some(instance)
                        if instance
                            .join
                            .as_ref()
                            .is_none_or(|join| !join.was_started()) =>
                    {
                        // The book and the frame go before the join wait, so a
                        // read during that wait does not answer the old frame.
                        host_state_for_end.close_guest(&id_for_end);
                        (begin_v2_join(instance), true)
                    }
                    _ => (None, false),
                }
            };
            if let Some(join) = join {
                let _ = tokio::task::spawn_blocking(move || join.wait_finished()).await;
            }
            if exit_owns_slot {
                instances.write().await.remove(&id_for_end);
            }
            #[cfg(test)]
            endings.write().await.insert(id_for_end, ending);
        });
        match ready_rx.await {
            Ok(result) => result?,
            Err(_) => {
                let stopped = self
                    .instances
                    .read()
                    .await
                    .get(&handle.id)
                    .is_some_and(|instance| instance.stop_requested.load(Ordering::Acquire));
                let message = if stopped {
                    STOPPED_DURING_START
                } else {
                    START_TASK_ENDED
                };
                return Err(ElastosError::Compute(message.into()));
            }
        }
        Ok(ResidentActivation::new(handle.clone(), outcome_rx))
    }

    /// Drops entries whose worker has joined after a stop window timed out.
    /// Each entry's frame goes with it. A guest that is still stopping stays
    /// and keeps its slot.
    pub async fn reap_joined_residents(&self) {
        let finished: Vec<CapsuleId> = {
            let instances = self.instances.read().await;
            instances
                .iter()
                .filter(|(_, instance)| instance.join.as_ref().is_some_and(|join| join.finished()))
                .map(|(id, _)| id.clone())
                .collect()
        };
        if finished.is_empty() {
            return;
        }
        let mut removed = Vec::new();
        {
            let mut instances = self.instances.write().await;
            for id in finished {
                let done = instances
                    .get(&id)
                    .and_then(|instance| instance.join.as_ref())
                    .is_some_and(|join| join.finished());
                if !done {
                    continue;
                }
                if let Some(instance) = instances.remove(&id) {
                    instance.grants.lock().expect("grant book").clear();
                    removed.push(id);
                }
            }
        }
        for id in removed {
            self.host_state.close_guest(&id);
        }
    }

    fn require_component_manifest(manifest: &CapsuleManifest) -> Result<()> {
        if manifest.validate().is_err() || !Self::is_component_manifest(manifest) {
            return Err(ElastosError::Compute(
                "ComponentProvider only accepts elastos.component/v1 manifests".into(),
            ));
        }
        for id in manifest.wit_interfaces.keys() {
            if !matches!(
                id.as_str(),
                "elastos:core@0.1"
                    | "elastos:ui@0.2"
                    | "elastos:modules@0.1"
                    | "elastos:messaging@0.1"
            ) {
                let reason = format!("This Runtime cannot link {id}");
                return Err(ElastosError::InvalidManifest(reason));
            }
        }
        Ok(())
    }

    fn store_limits() -> StoreLimits {
        StoreLimitsBuilder::new()
            .memory_size(COMPONENT_MEMORY_SIZE)
            .instances(16)
            .tables(32)
            .memories(4)
            .trap_on_grow_failure(true)
            .build()
    }

    fn is_component_manifest(manifest: &CapsuleManifest) -> bool {
        manifest.runtime_abi.as_ref() == Some(&CapsuleRuntimeAbi::ElastosComponentV1)
    }

    fn compile_component(bytes: &[u8], is_v2: bool) -> Result<(Engine, Component)> {
        let engine = if is_v2 {
            Self::v2_engine()?
        } else {
            Self::engine()?
        };
        let component = Component::from_binary(&engine, bytes).map_err(|err| {
            ElastosError::Compute(format!("Failed to compile component capsule: {err}"))
        })?;
        Ok((engine, component))
    }

    /// Whether an app of these admitted bytes opens. It compiles and starts in a
    /// worker of its own, as at every launch, and is stopped as soon as it is
    /// ready to run. It is sealed, so it reaches nothing meanwhile.
    pub async fn check_startable(
        self: Arc<Self>,
        bytes: Vec<u8>,
        manifest: CapsuleManifest,
        parts: Option<ModuleBundle>,
    ) -> Result<()> {
        if LOCAL_ENGINE && !self.compiles_at_start() {
            return Self::check_v2_startable(bytes).await;
        }
        // A task of its own: a caller that goes away leaves no app behind.
        let check = tokio::spawn(async move {
            let handle = self.load_admitted_sealed(bytes, manifest).await?;
            self.set_activation_order(&handle.id, Arc::default()).await;
            let attached = match parts {
                Some(parts) => self.set_module_bundle(&handle.id, parts).await,
                None => Ok(()),
            };
            let checked = match attached {
                Ok(()) => match self.start_resident(&handle).await {
                    Ok(_ready) => self.stop(&handle).await,
                    Err(err) => Err(err),
                },
                Err(err) => Err(err),
            };
            self.forget_instance(&handle.id).await;
            checked
        });
        check.await.map_err(|err| {
            ElastosError::Unavailable(format!("Component check task join error: {err}"))
        })?
    }

    /// The same check inside this process, which only a test build has: the
    /// bytes compile, link, export the lifecycle call and finish opening within
    /// a run's memory, table and fuel limits. The app's `run` is never called.
    async fn check_v2_startable(bytes: Vec<u8>) -> Result<()> {
        if bytes.len() > COMPONENT_MAX_BYTES {
            return Err(ElastosError::Compute(format!(
                "component is larger than the {COMPONENT_MAX_BYTES} byte limit"
            )));
        }
        let (engine, component) =
            tokio::task::spawn_blocking(move || Self::compile_component(&bytes, true))
                .await
                .map_err(|err| {
                    ElastosError::Compute(format!("Component check task join error: {err}"))
                })??;
        let refused = |err| run_error("Component does not match the v2 contract", err);
        let ready = Self::v2_linker(&engine)?
            .instantiate_pre(&component)
            .and_then(v2::ProductCapsuleV2Pre::new)
            .map_err(refused)?;
        let mut state = ComponentState::new(None, String::new(), None);
        state.sealed = true;
        let mut store = Store::new(&engine, state);
        store.limiter(|state| &mut state.guest_memory);
        store
            .set_fuel(super::fuel_bucket::V2_BUCKET_CAPACITY)
            .map_err(refused)?;
        store.set_epoch_deadline(u64::from(u32::MAX));
        guest_clock::counted(ready.instantiate_async(&mut store))
            .await
            .map(|_| ())
            .map_err(refused)
    }

    fn instantiate_component(
        engine: &Engine,
        component: &Component,
        state: ComponentState,
        started: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> std::result::Result<(), ActivationOutcome> {
        let mut linker = Linker::new(engine);
        link_v1(&mut linker).map_err(|err| {
            ActivationOutcome::Trapped(format!("Failed to link bus imports: {err}"))
        })?;
        Self::run_linked(engine, component, state, linker, || {
            if let Some(started) = started {
                let _ = started.send(());
            }
            Ok(())
        })
    }

    fn run_linked(
        engine: &Engine,
        component: &Component,
        mut state: ComponentState,
        linker: Linker<ComponentState>,
        ready: impl FnOnce() -> std::result::Result<(), ActivationOutcome>,
    ) -> std::result::Result<(), ActivationOutcome> {
        // The deadline is armed before instantiation: a start function is guest code.
        let _guest = guest_clock::enter();
        state.run_started = Instant::now();
        // One tick at a time: the callback is the only place a stop request is
        // seen, so it must run every tick rather than only at the deadline.
        let mut store = Store::new(engine, state);
        store.limiter(|state| &mut state.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|mut context| Ok(context.data_mut().deadline_update()));
        store.set_fuel(store.data().fuel).map_err(|err| {
            ActivationOutcome::Trapped(format!("Failed to set component fuel: {err}"))
        })?;

        let bindings =
            ProductCapsuleV1::instantiate(&mut store, component, &linker).map_err(|err| {
                activation_trap(
                    "Failed to instantiate component capsule",
                    err,
                    store.data().ended_by_stop,
                )
            })?;
        ready()?;
        #[cfg(test)]
        tests::V1_START_GATE.with(|slot| assert!(slot.get().is_none(), "unexpected run"));
        bindings
            .elastos_bus_lifecycle()
            .call_run(&mut store)
            .map_err(|err| {
                activation_trap(
                    "Component lifecycle run failed",
                    err,
                    store.data().ended_by_stop,
                )
            })?
            .map_err(|err| ActivationOutcome::Trapped(format!("{V1_REFUSED}{err:?}")))?;

        Ok(())
    }

    /// What a Bus v2 app can reach.
    fn v2_linker(engine: &Engine) -> Result<Linker<ComponentState>> {
        let mut linker = Linker::new(engine);
        link_v2(&mut linker).map_err(|err| run_error("Failed to link v2 bus imports", err))?;
        Ok(linker)
    }

    async fn run_v2(
        engine: Engine,
        component: Component,
        state: ComponentState,
        receiver: mpsc::UnboundedReceiver<v2::elastos::bus::types::Event>,
        control: V2RunControl,
        ready: tokio::sync::oneshot::Sender<Result<()>>,
    ) -> Result<&'static str> {
        let mut linker = Linker::new(&engine);
        if state.modular.is_none() {
            link_v2(&mut linker).map_err(|err| run_error("Failed to link v2 bus imports", err))?;
        }
        if state.paid {
            link_access(&mut linker)
                .map_err(|err| run_error("Failed to link the access proof", err))?;
        }
        let end = Self::run_v2_linked(
            engine,
            component,
            state,
            receiver,
            control,
            linker,
            async move |result| {
                let _ = ready.send(result);
                Ok(())
            },
        )
        .await?;
        Ok(match end {
            V2End::Returned => "returned",
            V2End::Stopped => ENDING_STOPPED,
            V2End::StopDeadline => ENDING_STOP_DEADLINE,
        })
    }

    async fn run_v2_linked(
        engine: Engine,
        component: Component,
        state: ComponentState,
        receiver: mpsc::UnboundedReceiver<v2::elastos::bus::types::Event>,
        control: V2RunControl,
        linker: Linker<ComponentState>,
        ready: impl AsyncFnOnce(Result<()>) -> Result<()>,
    ) -> Result<V2End> {
        guest_clock::counted(Self::drive_v2_linked(
            engine, component, state, receiver, control, linker, ready,
        ))
        .await
    }

    /// Call it through `run_v2_linked`, which keeps the deadline ticks going.
    async fn drive_v2_linked(
        engine: Engine,
        component: Component,
        mut state: ComponentState,
        receiver: mpsc::UnboundedReceiver<v2::elastos::bus::types::Event>,
        control: V2RunControl,
        linker: Linker<ComponentState>,
        ready: impl AsyncFnOnce(Result<()>) -> Result<()>,
    ) -> Result<V2End> {
        let fuel = crate::providers::fuel_bucket::FuelBucket::full(control.fuel, Instant::now());
        #[cfg(test)]
        let fuel = arm_test_wall(fuel, control.wall_clock);
        let bucket = Arc::new(Mutex::new(fuel));
        state.fuel_bucket = Some(bucket.clone());
        let grants = state.grants.clone();
        let frames = state.frames.clone();
        let capsule_id = state.capsule_id.clone();
        let mut store = Store::new(&engine, state);
        store.limiter(|state| &mut state.guest_memory);
        store
            .fuel_async_yield_interval(Some(control.fuel_slice))
            .map_err(|err| run_error("v2 fuel slice", err))?;
        store
            .set_fuel(control.fuel)
            .map_err(|err| run_error("v2 fuel", err))?;
        // Epochs enforce the Stop deadline and the guest wall-clock budget.
        // A guest parked in a host wait does not spend its execution budget.
        store.set_epoch_deadline(1);
        let cancel_requested = control.cancel_requested.clone();
        let stop_deadline_elapsed = control.stop_deadline_elapsed.clone();
        let max_ticks = control.max_ticks;
        store.epoch_deadline_callback(move |mut context| {
            if cancel_requested.load(Ordering::Acquire) {
                let state = context.data_mut();
                state.ended_by_stop = stop_deadline_elapsed.load(Ordering::Acquire)
                    && state.stop_requested.load(Ordering::Acquire);
                return Ok(UpdateDeadline::Interrupt);
            }
            let remaining = context.get_fuel().ok();
            let Some(bucket) = context.data().fuel_bucket.clone() else {
                return Ok(UpdateDeadline::Continue(1));
            };
            let mut bucket = bucket.lock().expect("fuel");
            if bucket.fault.is_some() {
                return Ok(UpdateDeadline::Interrupt);
            }
            // A parked guest does not spend a tick. An arm after a host wait
            // with no guest burn is host or scheduler time on a slow machine,
            // not guest running time: skip it. `wake_from_park` is the one
            // refill, and only while `parked` is still set.
            if bucket.parked {
                return Ok(UpdateDeadline::Continue(1));
            }
            if let Some(left) = remaining {
                if bucket.take_host_arm_if_unburned(left) {
                    return Ok(UpdateDeadline::Continue(1));
                }
            } else {
                bucket.host_arm = None;
            }
            bucket.parked = false;
            bucket.note_guest_ran();
            let used = bucket.window_ticks.saturating_add(1);
            bucket.window_ticks = used;
            if used >= max_ticks {
                Ok(UpdateDeadline::Interrupt)
            } else {
                Ok(UpdateDeadline::Continue(1))
            }
        });
        let bindings =
            match modular::Bindings::instantiate_async(&mut store, &component, &linker).await {
                Ok(bindings) => bindings,
                Err(err) => {
                    if let Some(order) = &control.exit_order {
                        order.observe_end(engine_limit(&err));
                    }
                    control
                        .runtime_limit
                        .store(engine_limit(&err), Ordering::Release);
                    let error = run_error("Failed to instantiate v2 component", err);
                    ready(Err(ElastosError::Compute(error.to_string()))).await?;
                    return Err(error);
                }
            };
        let events = StreamReader::new(
            &mut store,
            V2EventFeed(
                receiver,
                grants,
                frames,
                capsule_id,
                bucket,
                #[cfg(test)]
                control.pending_read.clone(),
                #[cfg(test)]
                control.delivered_ticks.clone(),
                #[cfg(feature = "test-fixtures")]
                control.observed_inputs,
            ),
        )
        .map_err(|err| run_error("Failed to open v2 events", err))?;
        ready(Ok(())).await?;
        use modular::Bindings::*;
        let ran = store
            .run_concurrent(async move |accessor| match bindings {
                Pinned(g) => g.elastos_core_lifecycle().call_run(accessor, events).await,
                Legacy(g) => g.elastos_bus_lifecycle().call_run(accessor, events).await,
            })
            .await;
        if store.data().ended_by_stop {
            return Ok(V2End::StopDeadline);
        }
        let fault = store
            .data()
            .fuel_bucket
            .as_ref()
            .and_then(|bucket| bucket.lock().expect("fuel").fault);
        let guest = ran
            .map_err(|err| {
                control
                    .runtime_limit
                    .store(fault.is_some() || engine_limit(&err), Ordering::Release);
                if let Some(name) = fault {
                    return ElastosError::Compute(format!(
                        "V2 lifecycle run failed: (ending: {name})"
                    ));
                }
                if out_of_fuel(&err) {
                    ElastosError::Compute(format!(
                        "V2 lifecycle run failed: (ending: {ENDING_EXECUTION_BOUND})"
                    ))
                } else {
                    run_error("V2 lifecycle run failed", err)
                }
            })?
            .map_err(|err| {
                control
                    .runtime_limit
                    .store(engine_limit(&err), Ordering::Release);
                run_error("V2 lifecycle run failed", err)
            })?;
        // A stop wakes the parked bridge before the Runtime records the stop.
        // The guest then returns the closed book as Denied. That is a stop,
        // not a failed run. Any other denial stays a failure.
        let stopped = control.stop_requested.load(Ordering::Acquire);
        match guest {
            Err(V2BusError::Denied(_)) if stopped => Ok(V2End::Stopped),
            Err(err) => {
                let (kind, message) = match err {
                    V2BusError::Denied(message) => ("denied", message),
                    V2BusError::NotFound(message) => ("not found", message),
                    V2BusError::Invalid(message) => ("invalid", message),
                    V2BusError::Unavailable(message) => ("unavailable", message),
                    V2BusError::Timeout(message) => ("timed out", message),
                    V2BusError::Conflict(message) => ("conflict", message),
                    V2BusError::Internal(message) => ("internal error", message),
                };
                let why = format!("{kind}: {message}");
                Err(ElastosError::Compute(app_ended(&why)))
            }
            Ok(()) if stopped => Ok(V2End::Stopped),
            Ok(()) => Ok(V2End::Returned),
        }
    }
}

#[cfg(feature = "test-fixtures")]
type ObservedInput = (String, Option<serde_json::Value>);

struct V2EventFeed(
    mpsc::UnboundedReceiver<v2::elastos::bus::types::Event>,
    Arc<Mutex<crate::providers::bus2_ui::GrantBook>>,
    Arc<Mutex<HashMap<String, StoredFrame>>>,
    String,
    Arc<Mutex<crate::providers::fuel_bucket::FuelBucket>>,
    #[cfg(test)] Arc<AtomicBool>,
    #[cfg(test)] Option<Arc<Mutex<Vec<u64>>>>,
    #[cfg(feature = "test-fixtures")] Option<mpsc::UnboundedSender<ObservedInput>>,
);

impl StreamProducer<ComponentState> for V2EventFeed {
    type Item = v2::elastos::bus::types::Event;
    type Buffer = Option<Self::Item>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, ComponentState>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        // One read per suspension. A spurious wake leaves the loan alone.
        // The wait itself ends when stop drops the sender, or when stop
        // aborts the task after [`V2_STOP_GRACE`].
        if let Err(name) = charge_bucket(&self.4, &mut store) {
            return Poll::Ready(Err(wasmtime::format_err!("{name}")));
        }
        match self.0.poll_recv(cx) {
            Poll::Ready(Some(event)) => {
                end_event_wait(&self.4, store.data());
                close_wait_loan(&self.4, &mut store);
                // Epochs that passed while the guest was parked are not ticks.
                store.set_epoch_deadline(1);
                let (event, selector) = guest_selector(event);
                if selector {
                    let queued = &store.data().queued_selectors;
                    if queued.load(Ordering::Relaxed) > 0 {
                        queued.fetch_sub(1, Ordering::Relaxed);
                    }
                    if let Some(port) = &store.data().port {
                        port.selector_read();
                    }
                }
                note_delivered_event(&self.1, &self.2, &self.3, &event);
                #[cfg(feature = "test-fixtures")]
                if let Some(observed) = {
                    #[cfg(test)]
                    let observed = &self.7;
                    #[cfg(not(test))]
                    let observed = &self.5;
                    observed
                } {
                    let input = match &event {
                        Self::Item::Pressed(action)
                        | Self::Item::TabSelected(action)
                        | Self::Item::Confirmed(action) => Some((action.clone(), None)),
                        Self::Item::TextSubmitted((action, text)) => {
                            Some((action.clone(), Some(serde_json::json!(text))))
                        }
                        Self::Item::ToggleChanged((action, checked)) => {
                            Some((action.clone(), Some(serde_json::json!(checked))))
                        }
                        Self::Item::SelectChanged((action, option)) => {
                            Some((action.clone(), Some(serde_json::json!(option))))
                        }
                        _ => None,
                    };
                    if let Some(input) = input {
                        let _ = observed.send(input);
                    }
                }
                destination.set_buffer(Some(event));
                #[cfg(test)]
                if let Some(probe) = &store.data().wake_probe {
                    probe.delivered.fetch_add(1, Ordering::Relaxed);
                    // The deadline is armed. The next Wasm entry now has to
                    // run the real epoch callback before its next read.
                    if probe.tick_on_resume.swap(false, Ordering::Relaxed) {
                        store.engine().increment_epoch();
                    }
                }
                #[cfg(test)]
                if let Some(delivered_ticks) = &self.6 {
                    delivered_ticks
                        .lock()
                        .expect("delivered ticks")
                        .push(self.4.lock().expect("fuel").window_ticks);
                }
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(None) => {
                end_event_wait(&self.4, store.data());
                close_wait_loan(&self.4, &mut store);
                store.set_epoch_deadline(1);
                Poll::Ready(Ok(StreamResult::Dropped))
            }
            Poll::Pending if finish => {
                end_event_wait(&self.4, store.data());
                close_wait_loan(&self.4, &mut store);
                store.set_epoch_deadline(1);
                Poll::Ready(Ok(StreamResult::Cancelled))
            }
            Poll::Pending => {
                // Not parked yet. The guest may still be burning, and the
                // event that arrives then must not refill `window_ticks`.
                // A gap where the guest never runs is marked parked when it ends.
                self.4
                    .lock()
                    .expect("fuel")
                    .begin_event_wait(store.data().event_time());
                #[cfg(test)]
                if let Some(probe) = &store.data().wake_probe {
                    let count = probe.delivered.load(Ordering::Relaxed);
                    let ticks = self.4.lock().expect("fuel").window_ticks;
                    let _ = probe.read.send_replace(Some((count, ticks)));
                }
                #[cfg(test)]
                self.5.store(true, Ordering::Release);
                Poll::Pending
            }
        }
    }
}

impl Drop for V2EventFeed {
    fn drop(&mut self) {
        self.4.lock().expect("fuel").resume();
    }
}

/// The message of a run that trapped: it leads with the cause Wasmtime gave
/// (the root of its error chain: the outer error alone only says "error while
/// executing"), names the ending of a run that a limit or a stop ended, and
/// keeps the outer text, the wasm backtrace, after it.
fn run_ending(stage: &str, err: wasmtime::Error, stopped: bool) -> String {
    let ending = match err.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) if stopped => format!(" (ending: {ENDING_STOPPED})"),
        Some(Trap::Interrupt) => format!(" (ending: {ENDING_EPOCH_DEADLINE})"),
        Some(Trap::OutOfFuel) => format!(" (ending: {ENDING_FUEL_EXHAUSTED})"),
        _ => String::new(),
    };
    let mut chain: Vec<String> = err.chain().map(|link| link.to_string()).collect();
    let cause = chain.pop().unwrap_or_default();
    let context: String = chain.iter().map(|outer| format!("\n{outer}")).collect();
    format!("{stage}: {cause}{ending}{context}")
}

fn engine_limit(err: &wasmtime::Error) -> bool {
    matches!(
        err.downcast_ref::<Trap>(),
        Some(Trap::Interrupt | Trap::OutOfFuel)
    )
}

fn activation_trap(stage: &str, err: wasmtime::Error, stopped: bool) -> ActivationOutcome {
    match err.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) if stopped => ActivationOutcome::Stopped,
        Some(Trap::Interrupt | Trap::OutOfFuel) => {
            ActivationOutcome::Limited(run_ending(stage, err, stopped))
        }
        _ => ActivationOutcome::Trapped(run_ending(stage, err, stopped)),
    }
}

fn run_error(stage: &str, err: wasmtime::Error) -> ElastosError {
    ElastosError::Compute(run_ending(stage, err, false))
}

fn out_of_fuel(err: &wasmtime::Error) -> bool {
    err.chain()
        .any(|link| matches!(link.downcast_ref::<Trap>(), Some(Trap::OutOfFuel)))
}

struct JoinedTask {
    task: Option<tokio::task::AbortHandle>,
    aborted: bool,
}

struct V2WorkerExit {
    done: thread_mpsc::Receiver<()>,
    stop_deadline_elapsed: Arc<AtomicBool>,
}

/// One owner of a v2 worker. Later stops wait on this completion. The slot
/// stays until `wait` reports the worker has ended.
struct V2Join {
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    worker_done: Mutex<Option<V2WorkerExit>>,
    task: Mutex<JoinedTask>,
    cancel: Arc<AtomicBool>,
    done: Mutex<bool>,
    cv: Condvar,
    started: AtomicBool,
    /// The owner thread was spawned. False when the caller joins inline.
    spawned: AtomicBool,
    /// One caller runs `own`. A second caller waits until that one sets `done`.
    owning: AtomicBool,
    /// The owner thread was not spawned. `wait` joins on its caller.
    inline: AtomicBool,
    /// The guest's clock-sleep wake. Cancel notifies it.
    wake: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    refuse_spawn: AtomicBool,
    #[cfg(test)]
    join_on_exit: OnceLock<AtomicBool>,
    #[cfg(test)]
    attach_gate: Option<Arc<TestGate>>,
}

impl V2Join {
    fn prepare(
        task: Option<tokio::task::AbortHandle>,
        worker: Option<std::thread::JoinHandle<()>>,
        worker_done: Option<V2WorkerExit>,
        cancel: Arc<AtomicBool>,
        wake: Arc<tokio::sync::Notify>,
        #[cfg(test)] refuse_spawn: bool,
        #[cfg(test)] attach_gate: Option<Arc<TestGate>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            worker: Mutex::new(worker),
            worker_done: Mutex::new(worker_done),
            task: Mutex::new(JoinedTask {
                task,
                aborted: false,
            }),
            cancel,
            done: Mutex::new(false),
            cv: Condvar::new(),
            started: AtomicBool::new(false),
            spawned: AtomicBool::new(false),
            owning: AtomicBool::new(false),
            inline: AtomicBool::new(false),
            wake,
            #[cfg(test)]
            refuse_spawn: AtomicBool::new(refuse_spawn),
            #[cfg(test)]
            join_on_exit: OnceLock::new(),
            #[cfg(test)]
            attach_gate,
        })
    }

    /// Stop reads the flag after start has stored this join.
    #[cfg(test)]
    fn note_refuse(&self, refuse: bool) {
        self.refuse_spawn.store(refuse, Ordering::Release);
    }

    fn was_started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    fn abort_task(&self, task: &tokio::task::AbortHandle) {
        raise_flag(&self.cancel, &self.wake);
        task.abort();
    }

    fn attach_task(&self, task: tokio::task::AbortHandle) {
        #[cfg(test)]
        if let Some(gate) = &self.attach_gate {
            gate.wait();
        }
        let mut slot = self.task.lock().expect("join");
        let late = slot.aborted;
        if !late {
            slot.task = Some(task.clone());
        }
        drop(slot);
        if late {
            self.abort_task(&task);
        }
    }

    #[cfg(test)]
    fn is_aborted(&self) -> bool {
        self.task.lock().expect("join").aborted
    }

    /// Starts the single owner thread. A second call does nothing. When the
    /// owner thread cannot be spawned, the caller of `wait` joins instead.
    fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        #[cfg(test)]
        let refuse = self.refuse_spawn.load(Ordering::Acquire);
        #[cfg(not(test))]
        let refuse = false;
        if refuse {
            tracing::error!("join-owner");
            self.inline.store(true, Ordering::Release);
            return;
        }
        let join = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("component-v2-join".into())
            .spawn(move || join.own());
        if spawned.is_ok() {
            self.spawned.store(true, Ordering::Release);
        } else {
            tracing::error!("join-owner");
            self.inline.store(true, Ordering::Release);
        }
    }

    fn own(&self) {
        if self.owning.swap(true, Ordering::AcqRel) {
            let guard = self.done.lock().expect("join");
            let _guard = self.cv.wait_while(guard, |done| !*done).expect("join");
            return;
        }
        let worker_done = self.worker_done.lock().expect("join").take();
        #[cfg(test)]
        let mode = self.join_on_exit.get();
        let grace_expired = match worker_done {
            // Cooperative tests go straight to worker.join() below.
            #[cfg(test)]
            Some(_) if mode.is_some_and(|armed| armed.swap(false, Ordering::AcqRel)) => false,
            Some(exit) => {
                let expired = exit.done.recv_timeout(V2_STOP_GRACE)
                    == Err(thread_mpsc::RecvTimeoutError::Timeout);
                if expired {
                    exit.stop_deadline_elapsed.store(true, Ordering::Release);
                }
                expired
            }
            None => {
                std::thread::sleep(V2_STOP_GRACE);
                true
            }
        };
        if grace_expired {
            // The epoch callback can interrupt even before start attaches the
            // task handle. Abort also wakes a task suspended in a host wait.
            raise_flag(&self.cancel, &self.wake);
            let mut slot = self.task.lock().expect("join");
            slot.aborted = true;
            if let Some(task) = slot.task.take() {
                task.abort();
            }
        }
        if let Some(worker) = self.worker.lock().expect("join").take() {
            let _ = worker.join();
        }
        *self.done.lock().expect("join") = true;
        self.cv.notify_all();
    }

    /// Wait until the worker has been joined. A natural exit uses this so a
    /// timeout cannot free the slot while the thread is still running.
    fn wait_finished(&self) {
        if self.inline.load(Ordering::Acquire) {
            self.own();
            return;
        }
        let guard = self.done.lock().expect("join");
        let _guard = self.cv.wait_while(guard, |done| !*done).expect("join");
    }

    fn wait(&self, bound: Duration) -> bool {
        if self.inline.load(Ordering::Acquire) {
            self.own();
            return self.finished();
        }
        let guard = self.done.lock().expect("join");
        let (guard, _) = self
            .cv
            .wait_timeout_while(guard, bound, |done| !*done)
            .expect("join");
        *guard
    }

    fn owns_thread(&self) -> bool {
        self.spawned.load(Ordering::Acquire)
    }

    /// The worker has been joined. A later stop does not need to wait again.
    fn finished(&self) -> bool {
        *self.done.lock().expect("join")
    }
}

/// Stores a stop or cancel flag and wakes every clock sleep and bridge wait.
fn raise_flag(flag: &AtomicBool, wake: &tokio::sync::Notify) {
    flag.store(true, Ordering::Release);
    wake.notify_waiters();
}

async fn wait_for_flag(stop: &AtomicBool, cancel: &AtomicBool, wake: &tokio::sync::Notify) {
    loop {
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if stop.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
            return;
        }
        notified.await;
    }
}

/// Moves this guest's worker into the one join, or returns the join a stop
/// already owns. `None` means there is no worker to join.
fn begin_v2_join(instance: &mut ComponentActivation) -> Option<Arc<V2Join>> {
    if let Some(join) = instance.join.clone() {
        instance.starting = false;
        #[cfg(test)]
        join.note_refuse(instance.refuse_join_owner);
        if !join.was_started() {
            instance.status = CapsuleStatus::Stopping;
            join.start();
        }
        return Some(join);
    }
    let task = instance.task.take();
    let worker = instance.worker.take();
    if task.is_none() && worker.is_none() {
        return None;
    }
    #[cfg(test)]
    let refuse_spawn = instance.refuse_join_owner;
    #[cfg(test)]
    let attach_gate = instance.attach_gate.clone();
    let wake = instance.wake.clone();
    let join = V2Join::prepare(
        task,
        worker,
        None,
        instance.cancel_requested.clone(),
        wake,
        #[cfg(test)]
        refuse_spawn,
        #[cfg(test)]
        attach_gate,
    );
    instance.join = Some(join.clone());
    instance.status = CapsuleStatus::Stopping;
    join.start();
    Some(join)
}

async fn wait_v2_join(join: Arc<V2Join>, bound: Duration) -> bool {
    tokio::task::spawn_blocking(move || join.wait(bound))
        .await
        .unwrap_or(false)
}

fn read_fuel(store: &impl wasmtime::AsContext) -> std::result::Result<u64, &'static str> {
    store.as_context().get_fuel().map_err(|_| "get_fuel")
}

fn write_fuel(
    store: &mut impl wasmtime::AsContextMut,
    fuel: u64,
) -> std::result::Result<(), &'static str> {
    store
        .as_context_mut()
        .set_fuel(fuel)
        .map_err(|_| "set_fuel")
}

/// Charges the loan once. A bucket that is already open is left unread.
/// A fuel error is named `get_fuel` or `set_fuel` and stored on the bucket.
fn charge_bucket(
    bucket: &Mutex<crate::providers::fuel_bucket::FuelBucket>,
    store: &mut impl wasmtime::AsContextMut,
) -> std::result::Result<bool, &'static str> {
    let mut slot = bucket.lock().expect("fuel");
    if let Some(name) = slot.fault {
        return Err(name);
    }
    if slot.open {
        return Ok(false);
    }
    let remaining = match read_fuel(store) {
        Ok(value) => value,
        Err(name) => {
            slot.fault = Some(name);
            return Err(name);
        }
    };
    let lend = slot.settle(remaining, Instant::now()).unwrap_or(0);
    drop(slot);
    if let Err(name) = write_fuel(store, lend) {
        bucket.lock().expect("fuel").fault = Some(name);
        return Err(name);
    }
    Ok(true)
}

/// Clears `open` if the host future is dropped. A drop is not a park.
struct ResumeOnDrop(Option<Arc<Mutex<crate::providers::fuel_bucket::FuelBucket>>>);

impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        if let Some(bucket) = self.0.take() {
            let mut slot = bucket.lock().expect("fuel");
            slot.open = false;
            slot.clear_sleep_wait();
        }
    }
}

/// Test-only: clears the `in_clock_sleep` probe when the sleep future is
/// dropped. An epoch interrupt drops the future while it is suspended in the
/// select, so the ordinary clear at the end of the sleep never runs.
#[cfg(test)]
struct SleepFlagGuard(Arc<AtomicBool>);

#[cfg(test)]
impl Drop for SleepFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn resume_guard(
    bucket: &Option<Arc<Mutex<crate::providers::fuel_bucket::FuelBucket>>>,
) -> ResumeOnDrop {
    ResumeOnDrop(bucket.clone())
}

/// The wait is over. Settle the loan from the moment it was opened, write
/// that fuel, and wake. A dropped guard still clears `open` without a store.
/// The event read ended. An idle gap becomes a parked wait so
/// [`FuelBucket::wake_from_park`] can refill the window. A burn does not.
fn end_event_wait(
    bucket: &Mutex<crate::providers::fuel_bucket::FuelBucket>,
    state: &ComponentState,
) {
    bucket
        .lock()
        .expect("fuel")
        .end_event_wait(state.event_time(), DEADLINE_TICK);
}

fn close_wait_loan(
    bucket: &Mutex<crate::providers::fuel_bucket::FuelBucket>,
    store: &mut impl wasmtime::AsContextMut,
) {
    let lend = {
        let mut slot = bucket.lock().expect("fuel");
        let remaining = match read_fuel(store) {
            Ok(value) => value,
            Err(name) => {
                slot.fault = Some(name);
                return;
            }
        };
        if slot.open {
            slot.open = false;
        }
        let lend = slot.settle(remaining, Instant::now()).unwrap_or(0);
        slot.resume();
        lend
    };
    if let Err(name) = write_fuel(store, lend) {
        bucket.lock().expect("fuel").fault = Some(name);
    }
}

fn charge_access(access: &mut impl wasmtime::AsContextMut<Data = ComponentState>) -> bool {
    let Some(bucket) = access.as_context().data().fuel_bucket.clone() else {
        return false;
    };
    charge_bucket(&bucket, access).unwrap_or(false)
}

fn release_access(access: &mut impl wasmtime::AsContextMut<Data = ComponentState>) {
    if let Some(bucket) = access.as_context().data().fuel_bucket.clone() {
        close_wait_loan(&bucket, access);
        if let Ok(fuel) = read_fuel(access) {
            bucket.lock().expect("fuel").arm_after_host(fuel);
        }
    }
    // Host and scheduler time after this arm is not guest time: the epoch
    // callback skips a tick with no burn since the arm.
    access.as_context_mut().set_epoch_deadline(1);
    #[cfg(test)]
    {
        let ms = access
            .as_context()
            .data()
            .host_deadline_tail_ms
            .load(Ordering::Acquire);
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
}

/// The guard clears `open` if the future is dropped before it resumes.
/// The call does not park. Ticks count time the guest ran. The resume
/// settles fuel and resets the deadline, even when an events read holds `open`.
fn arm_host_wait(
    opened: bool,
    bucket: &Option<Arc<Mutex<crate::providers::fuel_bucket::FuelBucket>>>,
) -> ResumeOnDrop {
    resume_guard(&if opened { bucket.clone() } else { None })
}

/// Charge the burn of a call that does not wait. `open` ends clear, and
/// `window_ticks` and the epoch deadline are left as they are.
fn settle_guest_burn(
    bucket: &Mutex<crate::providers::fuel_bucket::FuelBucket>,
    store: &mut impl wasmtime::AsContextMut,
) {
    let lend = {
        let mut slot = bucket.lock().expect("fuel");
        if slot.fault.is_some() {
            return;
        }
        slot.open = false;
        let remaining = match read_fuel(store) {
            Ok(value) => value,
            Err(name) => {
                slot.fault = Some(name);
                return;
            }
        };
        let lend = slot.settle(remaining, Instant::now()).unwrap_or(0);
        slot.open = false;
        lend
    };
    if let Err(name) = write_fuel(store, lend) {
        bucket.lock().expect("fuel").fault = Some(name);
    }
}

/// A v2 bridge on the guest runtime. The list stops at the first refusal, so
/// the Runtime never counts a grant after it. An async host call is awaited and dropped
/// when `deadline` passes, so a timeout keeps no thread. A call that blocks
/// this poll runs to the end first. A sync host call, used by tests, runs on
/// this thread and adds none.
#[rustfmt::skip]
async fn await_bridges(bridges: &[OpenBridge], deadline: std::time::Instant, spend: bool) -> Vec<HostAnswer> {
    let mut raws = Vec::with_capacity(bridges.len());
    for bridge in bridges {
        raws.push(await_v2_bridge(bridge, deadline.saturating_duration_since(std::time::Instant::now())).await);
        if raws.last().is_some_and(|raw| grant_counted(raw, spend).is_err()) { break; }
    }
    raws
}

async fn await_bridge_stop(bridge: &OpenBridge) {
    let (Some(stop_requested), Some(cancel_requested), Some(wake)) = (
        bridge.stop_requested.as_ref(),
        bridge.cancel_requested.as_ref(),
        bridge.wake.as_ref(),
    ) else {
        std::future::pending::<()>().await;
        return;
    };
    wait_for_flag(stop_requested, cancel_requested, wake).await;
}

async fn await_v2_bridge(bridge: &OpenBridge, deadline: Duration) -> HostAnswer {
    let stopped = |flag: &Option<Arc<AtomicBool>>| {
        flag.as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    };
    if stopped(&bridge.stop_requested) || stopped(&bridge.cancel_requested) {
        return Err("stopped".into());
    }
    let line = bridge.line.as_str();
    let capsule_id = bridge.capsule_id.as_str();
    let principal = bridge.principal.as_deref();
    if let Some(call) = &bridge.async_host {
        let call = call(line, capsule_id, principal);
        tokio::pin!(call);
        let halt = await_bridge_stop(bridge);
        tokio::pin!(halt);
        return tokio::select! {
            biased;
            _ = &mut halt => Err("stopped".into()),
            result = tokio::time::timeout(deadline, &mut call) => match result {
                Ok(answer) => answer,
                Err(_) => Err("timeout".into()),
            },
        };
    }
    let Some(call) = &bridge.sync_host else {
        return Err("component bridge is not configured".into());
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        call(line, capsule_id, principal)
    })) {
        Ok(result) => result,
        Err(_) => Err("panicked".into()),
    }
}

#[cfg(test)]
async fn test_bridge(
    async_host: Option<BridgeHostcallAsync>,
    sync_host: Option<BridgeHostcall>,
    deadline: Duration,
) -> HostAnswer {
    await_v2_bridge(
        &OpenBridge {
            line: String::new(),
            async_host,
            sync_host,
            capsule_id: "capsule".into(),
            principal: None,
            stop_requested: None,
            cancel_requested: None,
            wake: None,
        },
        deadline,
    )
    .await
}

fn bridge_failure(err: String) -> elastos::bus::types::BusError {
    if err == "timeout" {
        elastos::bus::types::BusError::Timeout(err)
    } else {
        bus_error("internal", err)
    }
}

/// A v2 guest that is running, stopping, or still has a worker that has not
/// joined. A stop/start loop cannot pass the cap by leaving the thread up.
fn v2_slot(item: &ComponentActivation) -> bool {
    item.manifest.uses_bounded_bus()
        && (item.starting
            || item.join.is_some()
            || matches!(
                item.status,
                CapsuleStatus::Running | CapsuleStatus::Stopping
            )
            || item.worker.is_some()
            || item.task.is_some())
}

impl Drop for ComponentProvider {
    fn drop(&mut self) {
        let bound = Instant::now() + V2_HOST_DEADLINE;
        let mut instances = loop {
            if let Ok(guard) = self.instances.try_write() {
                break guard;
            }
            if Instant::now() >= bound {
                // The lock is still held. Keep the map so each worker's join
                // handle is not dropped and the thread is not detached.
                tracing::error!(
                    "drop waited {} ms and the instance lock was still held; worker handles are kept",
                    V2_HOST_DEADLINE.as_millis()
                );
                let kept =
                    std::mem::replace(&mut self.instances, Arc::new(RwLock::new(HashMap::new())));
                std::mem::forget(kept);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let mut joins = Vec::new();
        for (id, instance) in instances.iter_mut() {
            if let Execution::Worker(worker) = &mut instance.execution {
                raise_flag(&instance.cancel_requested, &instance.wake);
                raise_flag(&instance.stop_requested, &instance.wake);
                worker.stop.request();
                worker.start.take();
                continue;
            }
            drop(instance.events.take());
            raise_flag(&instance.cancel_requested, &instance.wake);
            raise_flag(&instance.stop_requested, &instance.wake);
            self.host_state.close_guest(id);
            let Some(join) = begin_v2_join(instance) else {
                continue;
            };
            joins.push((id.clone(), join));
        }
        drop(instances);
        for (id, join) in joins {
            if join.wait(V2_HOST_DEADLINE) {
                self.host_state.close_guest(&id);
                continue;
            }
            tracing::error!(capsule_id = %id, "drop left a guest thread running");
            // The owner thread holds the join handle until the worker ends.
            // With no owner, the handle must stay allocated so the thread is
            // not detached while it still runs.
            if !join.owns_thread() {
                std::mem::forget(join);
            }
        }
    }
}

#[cfg(any(test, feature = "test-fixtures", feature = "test-hooks"))]
impl Default for ComponentProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ResidentLifecycle for ComponentProvider {
    /// Starts a loaded activation and returns once the guest is ready. A v1
    /// guest runs on a blocking thread. A v2 guest runs on its own thread, so
    /// a request worker is not the one inside the guest. Dropping the handle
    /// does not end the guest. The worker publishes the outcome and removes
    /// the activation entry when the run ends.
    async fn start_resident(&self, handle: &CapsuleHandle) -> Result<ResidentActivation> {
        self.reap_joined_residents().await;
        let principal_id = self
            .bridge_principals
            .read()
            .await
            .get(&handle.id)
            .cloned()
            .flatten();
        let mut entries = self.instances.write().await;
        let entry = entries
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
        let is_v2 = entry.manifest.uses_bounded_bus();
        if is_v2
            && matches!(entry.execution, Execution::Worker(_))
            && v2_resident_start_refused(
                entries.values().filter(|item| v2_slot(item)).count(),
                self.v2_resident_cap,
            )
        {
            return Err(ElastosError::Unavailable(format!(
                "v2 resident cap {}",
                self.v2_resident_cap
            )));
        }
        let entry = entries.get_mut(&handle.id).unwrap();
        if let Execution::Worker(worker) = &mut entry.execution {
            let order = entry.exit_order.clone().ok_or_else(|| {
                ElastosError::Compute("worker activation order is missing".into())
            })?;
            let send = worker
                .start
                .take()
                .ok_or_else(|| ElastosError::Compute("worker already claimed".into()))?;
            let (reply, started) = oneshot::channel();
            let mut cancel = CancelStart(Some(worker.stop.clone()));
            let mut activation = ResidentActivation::worker(handle.clone(), worker.outcome.clone());
            entry.starting = true;
            let (sender, receiver) = mpsc::unbounded_channel();
            Self::queue_launch(entry, &sender);
            let share = self.host_state.share(principal_id.clone());
            let state = self.activation_state(entry, &handle.id, principal_id, &sender);
            entry.events = Some(sender);
            let revoked_all = self.host_state.revoked_all.subscribe();
            let bus = app_bus::WorkerBus::new(state, &entry.manifest, share, receiver, revoked_all);
            drop(entries);
            let _ = send.send((order, reply, bus));
            let ready = started.await.is_ok();
            cancel.0 = None;
            if ready {
                return Ok(activation);
            }
            let ended = activation.ended().await;
            // The app's own program can be too large. Any other end of its
            // process, such as one that had no more time, is not the app's.
            let refused = match &ended {
                ActivationOutcome::Driver(DriverCause::Failed(why))
                    if why.starts_with("app_too_large") =>
                {
                    ElastosError::Compute
                }
                ActivationOutcome::Driver(_) => ElastosError::Unavailable,
                _ => ElastosError::Compute,
            };
            return Err(refused(match ended {
                ActivationOutcome::Trapped(_) => {
                    "its program could not be compiled, or failed while it started".into()
                }
                ActivationOutcome::Limited(message) => message,
                ActivationOutcome::Driver(cause) => cause.to_string(),
                _ if is_v2 => STOPPED_DURING_START.into(),
                _ => STOPPED_BEFORE_RUN.into(),
            }));
        }
        drop(entries);
        if is_v2 {
            return self.start_v2_resident(handle).await;
        }
        let hostcall = self.bus_hostcall.read().unwrap().clone();
        #[cfg(any(test, feature = "test-hooks"))]
        let v1_cleanup_hold;
        let ((engine, component), sealed, stop_requested, fuel, run_deadline, exit_order) = {
            let mut instances = self.instances.write().await;
            let instance = instances
                .get_mut(&handle.id)
                .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;
            if instance.status != CapsuleStatus::Loading {
                return Err(ElastosError::Compute(format!(
                    "component {} is already running",
                    handle.id.0
                )));
            }
            instance.status = CapsuleStatus::Running;
            #[cfg(any(test, feature = "test-hooks"))]
            {
                v1_cleanup_hold = instance.v1_cleanup_hold.take();
            }
            (
                instance.execution.local(),
                instance.sealed,
                instance.stop_requested.clone(),
                instance.fuel,
                instance.run_deadline,
                instance.exit_order.clone(),
            )
        };

        let reads = self.read_budget.clone();
        let state = ComponentState {
            sealed,
            fuel,
            run_deadline,
            stop_requested,
            reads,
            ..ComponentState::new(hostcall, handle.id.0.clone(), principal_id)
        };

        let (started, started_rx) = tokio::sync::oneshot::channel();
        let (outcome_tx, outcome_rx) = tokio::sync::watch::channel(None);
        let id = handle.id.clone();
        let instances = self.instances.clone();
        let task = tokio::task::spawn_blocking(move || {
            // Keep the entry until the run ends, then take it away before the
            // outcome is visible, so an observer of the outcome never sees a
            // running entry.
            let entry = ActivationEntryGuard { instances, id };
            let outcome =
                match Self::instantiate_component(&engine, &component, state, Some(started)) {
                    Ok(()) => ActivationOutcome::Returned,
                    Err(outcome) => outcome,
                };
            if let Some(order) = exit_order {
                order.observe_outcome(Some(&outcome));
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(hold) = v1_cleanup_hold {
                let _ = hold.blocking_recv();
            }
            drop(entry);
            let _ = outcome_tx.send(Some(outcome));
        });

        match started_rx.await {
            Ok(()) => Ok(ResidentActivation::new(handle.clone(), outcome_rx)),
            Err(_) => {
                // The worker ended before entering `run`: an instantiation
                // error, an early trap, or a panic.
                let joined = task.await;
                let outcome = outcome_rx.borrow().clone();
                match joined {
                    Err(err) => Err(ElastosError::Compute(format!(
                        "Component task join error: {err}"
                    ))),
                    Ok(()) => match outcome {
                        Some(
                            ActivationOutcome::Trapped(message)
                            | ActivationOutcome::Limited(message),
                        ) => Err(ElastosError::Compute(message)),
                        Some(ActivationOutcome::Stopped) => {
                            Err(ElastosError::Compute(STOPPED_BEFORE_RUN.into()))
                        }
                        _ => Err(ElastosError::Compute(
                            "component run ended before the guest started".into(),
                        )),
                    },
                }
            }
        }
    }

    async fn stop_resident(&self, handle: &CapsuleHandle) -> Result<()> {
        <Self as ComputeProvider>::stop(self, handle).await
    }
}

#[async_trait]
impl ComputeProvider for ComponentProvider {
    async fn load(&self, path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
        Self::require_component_manifest(&manifest)?;
        let component_path = path.join(&manifest.entrypoint);
        let bytes =
            Self::read_component(&component_path)
                .await
                .map_err(|err| match err.kind() {
                    std::io::ErrorKind::NotFound => ElastosError::CapsuleNotFound(format!(
                        "component file not found: {}",
                        component_path.display()
                    )),
                    _ => ElastosError::Compute(format!("Failed to read component capsule: {err}")),
                })?;
        self.load_admitted(bytes, manifest).await
    }

    /// Starts the guest and waits for it to end, as a bounded activation. A
    /// v2 guest stays up: this returns when that guest is ready. A resident
    /// caller uses [`ComponentProvider::start_resident`] and waits for the end.
    async fn start(&self, handle: &CapsuleHandle) -> Result<()> {
        // A bounded start has no watcher to bring its own ordering record.
        if let Some(instance) = self.instances.write().await.get_mut(&handle.id) {
            instance.exit_order.get_or_insert_with(Arc::default);
        }
        let mut resident = self.start_resident(handle).await?;
        if resident.handle.manifest.uses_bounded_bus() {
            return Ok(());
        }
        match resident.ended().await {
            ActivationOutcome::Trapped(message) | ActivationOutcome::Limited(message) => {
                Err(ElastosError::Compute(message))
            }
            ActivationOutcome::Driver(cause) => Err(ElastosError::Compute(cause.to_string())),
            // A natural return and an intentional stop both end well.
            ActivationOutcome::Returned
            | ActivationOutcome::Stopped
            | ActivationOutcome::InterruptedAtStopDeadline => Ok(()),
        }
    }

    async fn stop(&self, handle: &CapsuleHandle) -> Result<()> {
        self.reap_joined_residents().await;
        // One lock for the look and the action: a start cannot mark the
        // entry running between the two.
        let mut instances = self.instances.write().await;
        let Some(instance) = instances.get_mut(&handle.id) else {
            drop(instances);
            self.host_state.close_guest(&handle.id);
            return Ok(());
        };
        let id = handle.id.clone();
        if let Execution::Worker(worker) = &instance.execution {
            // The worker itself tells the guest the surface closed.
            if let Some(sender) = instance.events.take() {
                self.revoke_shown(&id, &sender);
            }
            // Ask first, then refuse the open calls: the worker must know of
            // the stop before the app can end on a refusal of it.
            worker.stop.request();
            raise_flag(&instance.stop_requested, &instance.wake);
            if !instance.starting {
                instances.remove(&id);
                return Ok(());
            }
            instance.status = CapsuleStatus::Stopping;
            let mut activation = ResidentActivation::worker(handle.clone(), worker.outcome.clone());
            drop(instances);
            let outcome = activation.ended().await;
            if let ActivationOutcome::Driver(cause) = outcome {
                return Err(ElastosError::Compute(cause.to_string()));
            }
            return Ok(());
        }
        let v2 = instance.manifest.uses_bounded_bus();
        if !v2 && instance.status == CapsuleStatus::Running {
            // A resident v1 activation is ended by its own epoch callback; the
            // worker removes the entry when the run ends.
            raise_flag(&instance.stop_requested, &instance.wake);
            return Ok(());
        }
        if !v2 {
            instances.remove(&id);
            drop(instances);
            self.host_state.close_guest(&id);
            return Ok(());
        }
        raise_flag(&instance.stop_requested, &instance.wake);
        // The surface closes: each picture it showed is revoked, then closed.
        if let Some(sender) = instance.events.as_ref() {
            self.revoke_shown(&id, sender);
            let _ = sender.send(v2::elastos::bus::types::Event::Closed);
        }
        self.host_state.close_guest(&id);
        drop(instance.events.take());
        let bound = instance.join_bound;
        let join = begin_v2_join(instance);
        if join.is_none() {
            instances.remove(&id);
        }
        drop(instances);
        let Some(join) = join else {
            self.host_state.close_guest(&id);
            return Ok(());
        };
        if wait_v2_join(join.clone(), bound).await {
            let mut instances = self.instances.write().await;
            if instances
                .get(&id)
                .and_then(|instance| instance.join.as_ref())
                .is_some_and(|current| Arc::ptr_eq(current, &join))
            {
                instances.remove(&id);
            }
            Ok(())
        } else {
            tracing::error!(capsule_id = %id, "stop left a guest thread running");
            Err(ElastosError::Compute(format!(
                "guest {id} is still running"
            )))
        }
    }

    async fn status(&self, handle: &CapsuleHandle) -> Result<CapsuleStatus> {
        self.reap_joined_residents().await;
        self.instances
            .read()
            .await
            .get(&handle.id)
            .map(|instance| instance.status)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))
    }

    async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
        self.reap_joined_residents().await;
        let instances = self.instances.read().await;
        let instance = instances
            .get(&handle.id)
            .ok_or_else(|| ElastosError::CapsuleNotFound(handle.id.0.clone()))?;

        Ok(CapsuleInfo {
            id: handle.id.clone(),
            name: instance.manifest.name.clone(),
            status: instance.status,
            memory_used_mb: 0,
        })
    }

    fn supports(&self, capsule_type: &CapsuleType) -> bool {
        matches!(capsule_type, CapsuleType::Wasm)
    }
}

/// The trailer's only wait. It ends when the stream is drained or dropped.
async fn await_read_trailer(
    rx: tokio::sync::oneshot::Receiver<std::result::Result<(), String>>,
) -> std::result::Result<(), String> {
    rx.await
        .map_err(|_| "the provider ended without a result".to_string())?
}

fn v2_error(err: elastos::bus::types::BusError) -> V2BusError {
    use elastos::bus::types::BusError as V1;
    match err {
        V1::Denied(message) => V2BusError::Denied(message),
        V1::NotFound(message) => V2BusError::NotFound(message),
        V1::Invalid(message) => V2BusError::Invalid(message),
        V1::Unavailable(message) => V2BusError::Unavailable(message),
        V1::Timeout(message) => V2BusError::Timeout(message),
        V1::Internal(message) => V2BusError::Internal(message),
    }
}

/// The Runtime's refusal can spell out which file it was. A guest that was
/// handed one shared file may not know.
fn without_details(error: V2BusError) -> V2BusError {
    let why = "Home could not read the shared file".to_owned();
    match error {
        V2BusError::Denied(_) => V2BusError::Denied(why),
        V2BusError::NotFound(_) => V2BusError::NotFound(why),
        V2BusError::Invalid(_) => V2BusError::Invalid(why),
        V2BusError::Unavailable(_) => V2BusError::Unavailable(why),
        V2BusError::Timeout(_) => V2BusError::Timeout(why),
        V2BusError::Conflict(_) => V2BusError::Conflict(why),
        V2BusError::Internal(_) => V2BusError::Internal(why),
    }
}

fn window_bytes(data: &serde_json::Value) -> V2Result<Vec<u8>> {
    let Some(content) = data.get("content") else {
        return Err(V2BusError::Invalid("read result has no content".into()));
    };
    if let Some(text) = content.as_str() {
        return Ok(text.as_bytes().to_vec());
    }
    if let Some(encoded) = content.get("b64").and_then(|value| value.as_str()) {
        return decode_b64(encoded)
            .ok_or_else(|| V2BusError::Invalid("read content is not bytes".into()));
    }
    Err(V2BusError::Invalid("read content is not bytes".into()))
}

/// Standard base64, with padding. A JSON array of one number per byte is refused.
pub(super) fn decode_b64(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let bytes = text.as_bytes();
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 {
            return None;
        }
        let mut bits = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if index < 4 - pad {
                    return None;
                }
                continue;
            }
            bits = (bits << 6) | u32::from(value(*byte)?);
        }
        bits <<= 6 * pad as u32;
        let produced = 3 - pad;
        for shift in (3 - produced..3).rev() {
            out.push((bits >> (8 * shift)) as u8);
        }
    }
    Some(out)
}

pub(super) fn encode_b64(bytes: &[u8]) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let packed = (u32::from(bytes[index]) << 16)
            | (u32::from(bytes[index + 1]) << 8)
            | u32::from(bytes[index + 2]);
        for shift in [18u32, 12, 6, 0] {
            out.push(ALPHA[((packed >> shift) & 63) as usize] as char);
        }
        index += 3;
    }
    let rest = bytes.len() - index;
    if rest > 0 {
        let mut packed = u32::from(bytes[index]) << 16;
        if rest == 2 {
            packed |= u32::from(bytes[index + 1]) << 8;
        }
        out.push(ALPHA[((packed >> 18) & 63) as usize] as char);
        out.push(ALPHA[((packed >> 12) & 63) as usize] as char);
        if rest == 2 {
            out.push(ALPHA[((packed >> 6) & 63) as usize] as char);
            out.push('=');
        } else {
            out.push('=');
            out.push('=');
        }
    }
    out
}

fn bus_error(code: &str, message: impl Into<String>) -> elastos::bus::types::BusError {
    let message = message.into();
    match code {
        // The hosted owner gate refuses before any provider dispatch. The
        // guest keeps this sentence only when the bridge calls it a denial.
        "denied"
        | "capability_denied"
        | "missing_token"
        | "invalid_token"
        | "hosted_agent_run_refused" => elastos::bus::types::BusError::Denied(message),
        "not_found" => elastos::bus::types::BusError::NotFound(message),
        "timeout" => elastos::bus::types::BusError::Timeout(message),
        "unavailable" => elastos::bus::types::BusError::Unavailable(message),
        // The bridge refuses these before storage, so nothing was written: the
        // guest may treat them as a refusal, not an unknown result.
        "invalid"
        | "invalid_action"
        | "invalid_resource_invoke"
        | "root_not_offered"
        | "revision_required"
        | "revision_conflict"
        | "principal_root_protection_required"
        | "invalid_localhost_path"
        | "append_not_allowed"
        | "operation_not_allowed"
        | "invalid_content" => elastos::bus::types::BusError::Invalid(message),
        _ => elastos::bus::types::BusError::Internal(message),
    }
}

fn response_error(response: &RuntimeResponse) -> elastos::bus::types::BusError {
    match response {
        RuntimeResponse::Error { code, message } => bus_error(code, message.clone()),
        other => bus_error(
            "internal",
            format!("unexpected component bridge response: {other:?}"),
        ),
    }
}

fn json_body(
    bytes: &[u8],
) -> std::result::Result<serde_json::Value, elastos::bus::types::BusError> {
    if bytes.is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_slice(bytes).map_err(|err| {
        elastos::bus::types::BusError::Invalid(format!("component invoke body must be JSON: {err}"))
    })
}

/// One v2 host call that has not run yet. The guest awaits it, then checks
/// the grant again. Dropping it drops the call.
#[derive(Clone)]
struct OpenBridge {
    line: String,
    async_host: Option<BridgeHostcallAsync>,
    sync_host: Option<BridgeHostcall>,
    capsule_id: String,
    principal: Option<String>,
    stop_requested: Option<Arc<AtomicBool>>,
    cancel_requested: Option<Arc<AtomicBool>>,
    wake: Option<Arc<tokio::sync::Notify>>,
}

struct PendingRead {
    ranged: bool,
    bridge: OpenBridge,
    cap: usize,
    grant: String,
    hold: super::bus2_stream::ReadHold,
}

struct PendingInvoke {
    bridge: OpenBridge,
    grant: String,
    workspace: bool,
    /// Holds the encoded request until the result replaces it.
    hold: super::bus2_stream::ReadHold,
}

struct PreparedInvoke {
    bytes: Vec<u8>,
    audit: Option<String>,
    status: String,
    hold: super::bus2_stream::ReadHold,
}

struct PendingGrant {
    bridge: OpenBridge,
    resource: String,
    action: String,
    epoch: u64,
}

impl ComponentState {
    fn event_time(&self) -> Instant {
        #[cfg(test)]
        if let Some(probe) = &self.wake_probe {
            return probe.origin + Duration::from_millis(probe.elapsed_ms.load(Ordering::Relaxed));
        }
        Instant::now()
    }

    fn new(
        hostcall: Option<BridgeHostcall>,
        capsule_id: String,
        principal_id: Option<String>,
    ) -> Self {
        Self {
            port: None,
            event_wait: Arc::default(),
            received_loan: None,
            modular: None,
            modules: None,
            sealed: false,
            #[cfg(test)]
            wake_probe: None,
            paid: false,
            hostcall,
            launch: LaunchContext {
                session: capsule_id.clone(),
                ..LaunchContext::default()
            },
            capsule_id,
            principal_id,
            limits: ComponentProvider::store_limits(),
            fuel: COMPONENT_FUEL,
            run_deadline: COMPONENT_RUN_DEADLINE,
            run_started: Instant::now(),
            in_bus: Duration::ZERO,
            stop_requested: Arc::new(AtomicBool::new(false)),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(tokio::sync::Notify::new()),
            #[cfg(test)]
            in_clock_sleep: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            clock_sleep_completed: Arc::new(AtomicBool::new(false)),
            ended_by_stop: false,
            fuel_bucket: None,
            guest_memory: super::fuel_bucket::GuestMemory::default(),
            grants: Arc::new(Mutex::new(crate::providers::bus2_ui::GrantBook::default())),
            frames: Arc::new(Mutex::new(HashMap::new())),
            reads: super::bus2_stream::ReadBudget::new(),
            async_hostcall: None,
            end_let_go: None,
            #[cfg(test)]
            present_gate: None,
            #[cfg(test)]
            host_deadline_tail_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            queued_selectors: Arc::default(),
            ui_events: None,
        }
    }

    /// Called every tick: stop when a stop was requested, or when this run's
    /// own running time is used up; otherwise go on for one more tick. Time
    /// this run spent inside Bus calls does not count as its own running.
    fn deadline_update(&mut self) -> UpdateDeadline {
        #[cfg(test)]
        tests::V1_START_GATE.with(|slot| {
            if let Some(gate) = slot.get() {
                gate.wait();
            }
        });
        if self.stop_requested.load(Ordering::Acquire) {
            self.ended_by_stop = true;
            return UpdateDeadline::Interrupt;
        }
        let ran = self.run_started.elapsed().saturating_sub(self.in_bus);
        match self.run_deadline.checked_sub(ran) {
            Some(left) if left >= DEADLINE_TICK => UpdateDeadline::Continue(1),
            _ => UpdateDeadline::Interrupt,
        }
    }

    /// v1 only. The call stays on this thread and has no cap. v2 uses
    /// [`Self::await_v2_bridge`] so a call adds no thread.
    fn call_bridge(
        &mut self,
        request: RuntimeRequest,
    ) -> std::result::Result<RuntimeResponse, elastos::bus::types::BusError> {
        if self.sealed {
            return Err(bus_error("denied", SEALED_BRIDGE));
        }
        let hostcall = self.hostcall.clone();
        if self.port.is_none() && hostcall.is_none() {
            return Err(bus_error(
                "unavailable",
                "component bridge is not configured",
            ));
        }
        let line = guest_bus::bridge_envelope_json(1, request)
            .map_err(|err| bus_error("internal", err.to_string()))?;
        let asked = Instant::now();
        let _leg = BridgeLegGuard::enter(ComponentBridgeLeg::Caller);
        let raw = match (&self.port, hostcall) {
            (Some(port), _) => port.line(&line),
            (None, Some(call)) => call(&line, &self.capsule_id, self.principal_id.as_deref()),
            (None, None) => Err("component bridge is not configured".into()),
        };
        self.in_bus += asked.elapsed();
        let raw = raw.map_err(|err| bus_error("internal", err))?;
        let envelope: ResponseEnvelope =
            serde_json::from_str(&raw).map_err(|err| bus_error("internal", err.to_string()))?;
        if matches!(&envelope.response, RuntimeResponse::Error { .. }) {
            return Err(response_error(&envelope.response));
        }
        Ok(envelope.response)
    }

    /// Checks, then one line that asks for `cap + 1` bytes. The call itself
    /// happens after this returns, and the grant is checked again after it.
    fn begin_read(
        &self,
        request: &v2::elastos::bus::types::InvokeRequest,
        had_body: bool,
    ) -> V2Result<PendingRead> {
        if self.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        if elastos_common::localhost::is_system_only_backend_resource(&request.resource) {
            return Err(V2BusError::Denied("Runtime owns this backend".into()));
        }
        if elastos_common::localhost::has_own_interface(&request.resource) {
            return Err(V2BusError::Denied(OWN_INTERFACE.into()));
        }
        if elastos_common::localhost::service_name(&request.resource) == Some("peer") {
            return Err(V2BusError::Unavailable(
                "Carrier-by-DID is not yet available".into(),
            ));
        }
        if request.operation != "read" {
            return Err(V2BusError::Unavailable(
                "providers are not available in this slice".into(),
            ));
        }
        if had_body {
            return Err(V2BusError::Invalid("a read takes no body".into()));
        }
        let (cap, offset, ranged, if_revision) =
            super::bus2_stream::parse_read_params(&request.params).map_err(V2BusError::Invalid)?;
        let grant = request
            .grant
            .clone()
            .filter(|grant| !grant.is_empty())
            .ok_or_else(|| {
                V2BusError::Denied("resource invoke requires a capability grant".into())
            })?;
        let (token, resource) = {
            let book = self.grants.lock().expect("grant book");
            if book.blocks_read(&grant) {
                // Spent is the one refusal that still holds the grant. A
                // revoke, an eviction, an expiry, or a closed book is closed.
                let why = if book.blocks_presented_image(&grant) {
                    "closed"
                } else {
                    "spent"
                };
                return Err(V2BusError::Denied(format!("the grant is {why}")));
            }
            let resource = book
                .read_resource(&grant, &request.resource)
                .ok_or_else(|| {
                    V2BusError::Denied("the grant does not read that resource".into())
                })?;
            (book.token_of(&grant).to_owned(), resource.to_owned())
        };
        let hold = super::bus2_stream::ReadHold::try_reserve(&self.reads, cap)
            .ok_or_else(|| V2BusError::Unavailable("the host read cap is already in use".into()))?;
        let mut body = serde_json::json!({
            "path": resource,
            "offset": offset,
            "length": cap as u64 + u64::from(!ranged),
            "check_revision": true,
        });
        if ranged {
            body["ranged"] = true.into();
            if let Some(revision) = if_revision {
                body["if_revision"] = revision.into();
            }
        }
        let line = guest_bus::bridge_envelope_json(
            1,
            guest_bus::invoke_request(guest_bus::InvokeRequest {
                resource,
                operation: "read".into(),
                body,
                grant: Some(token),
            }),
        )
        .map_err(|err| V2BusError::Internal(err.to_string()))?;
        Ok(PendingRead {
            ranged,
            bridge: self.open_bridge(line),
            cap,
            grant,
            hold,
        })
    }

    /// The host answer is refused when the grant or the stop arrived during the call.
    fn finish_read(
        &mut self,
        mut pending: PendingRead,
        raw: std::result::Result<String, String>,
    ) -> V2Result<super::bus2_stream::PreparedRead> {
        if self.book_closed() {
            return Err(V2BusError::Denied(BOOK_CLOSED.into()));
        }
        let book = Arc::clone(&self.grants);
        let spent = matches!(raw.as_ref(), Ok(text) if runtime_spent_use(text));
        let grant = pending.grant.clone();
        let (shares, name) = (Arc::clone(&self.grants), pending.grant.clone());
        let said = move |error| {
            let book = shares.lock().expect("grant book");
            match book.is_picked(&name) {
                true if book.blocks_read(&name) => V2BusError::Denied("the grant is closed".into()),
                true => without_details(error),
                false => error,
            }
        };
        let finished = (move || {
            let response = decode_bridge(raw).map_err(|error| said(v2_error(error)))?;
            let (result, audit) = match response {
                RuntimeResponse::ResourceResult { result, audit } => (result, audit),
                other => return Err(said(v2_error(response_error(&other)))),
            };
            if result.get("status").and_then(|value| value.as_str()) != Some("ok") {
                let code = result
                    .get("code")
                    .and_then(|value| value.as_str())
                    .unwrap_or("invalid");
                let message = result
                    .get("message")
                    .and_then(|value| value.as_str())
                    .unwrap_or("read failed");
                // A ranged read's revision mismatch is a conflict, as on the proof host; legacy reads keep Invalid.
                if code == "stale_revision" || (pending.ranged && code == "revision_conflict") {
                    return Err(said(V2BusError::Conflict(format!("{code}: {message}"))));
                }
                return Err(said(v2_error(bus_error(code, message))));
            }
            let data = result.get("data").unwrap_or(&result);
            if book.lock().expect("grant book").blocks_read(&pending.grant) {
                return Err(V2BusError::Denied("the grant is closed".into()));
            }
            let revision = data
                .get("revision")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if pending.ranged && revision.is_none() {
                return Err(V2BusError::Invalid("ranged read needs revision".into()));
            }
            let bytes = window_bytes(data)?;
            if bytes.len() > pending.cap {
                return Err(V2BusError::Invalid(format!(
                    "object is {} bytes, over the cap of {}",
                    bytes.len(),
                    pending.cap
                )));
            }
            pending.hold.shrink(bytes.len());
            {
                let mut book = book.lock().expect("grant book");
                book.spend(&pending.grant);
                if !pending.ranged {
                    book.note_bytes(&pending.grant, &bytes);
                }
            }
            Ok(super::bus2_stream::PreparedRead {
                bytes,
                audit,
                revision: revision.filter(|_| pending.ranged),
                hold: pending.hold,
            })
        })();
        if spent && finished.is_err() {
            self.grants.lock().expect("grant book").spend(&grant);
        }
        finished
    }

    /// A v2 read on this thread. Tests use it. The guest awaits [`Self::begin_read`].
    #[cfg(test)]
    fn windowed_read(
        &mut self,
        request: &v2::elastos::bus::types::InvokeRequest,
        had_body: bool,
    ) -> V2Result<super::bus2_stream::PreparedRead> {
        let pending = self.begin_read(request, had_body)?;
        let raw = sync_bridge(&pending.bridge);
        self.finish_read(pending, raw)
    }

    fn book_closed(&self) -> bool {
        self.stop_requested.load(Ordering::Acquire) || self.cancel_requested.load(Ordering::Acquire)
    }

    /// A stop or cancel during present is the closed book. The bridge's own
    /// error stays when the book is still open.
    fn closed_book_or(&self, err: V2BusError) -> V2BusError {
        if self.book_closed() {
            V2BusError::Denied(BOOK_CLOSED.into())
        } else {
            err
        }
    }

    fn present_parts(&self, blocks: Vec<Block>) -> V2Result<(Frame, Vec<OpenBridge>)> {
        if self.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        if self.book_closed() {
            return Err(V2BusError::Denied(BOOK_CLOSED.into()));
        }
        let book = self.grants.lock().expect("grant book");
        let now = crate::providers::bus2_ui::wall_ms();
        let frame =
            crate::providers::bus2_ui::present_blocks(blocks, &book, now).map_err(present_error)?;
        let grants = crate::providers::bus2_ui::image_grants(&frame);
        let mut bridges = Vec::new();
        for spend in [false, true] {
            for (grant, resource) in &grants {
                let token = book.token_of(grant);
                bridges.push(self.open_bridge(grant_line(token, resource, spend)));
            }
        }
        Ok((frame, bridges))
    }

    fn store_present(&mut self, frame: Frame, raws: &[HostAnswer], checks: usize) -> V2Result<()> {
        for raw in &raws[..checks] {
            if let Err(err) = grant_counted(raw, false) {
                return Err(self.closed_book_or(err));
            }
        }
        // The guest book follows the Runtime: every answer that says
        // `use_spent` is spent here, even after an earlier refusal.
        let mut counted: Vec<String> = Vec::new();
        let mut refused = None;
        for (raw, (grant, _)) in raws[checks..]
            .iter()
            .zip(&crate::providers::bus2_ui::image_grants(&frame))
        {
            if raw.as_deref().is_ok_and(runtime_spent_use) {
                counted.push(grant.clone());
            }
            if let Err(err) = grant_counted(raw, true) {
                refused.get_or_insert(err);
            }
        }
        if let Some(err) = refused {
            let mut book = self.grants.lock().expect("grant book");
            for id in &counted {
                book.spend(id);
            }
            return Err(self.closed_book_or(err));
        }
        let mut book = self.grants.lock().expect("grant book");
        #[cfg(test)]
        if let Some(gate) = &self.present_gate {
            gate.wait();
        }
        let stopped = self.book_closed();
        let blocked = counted.iter().any(|id| book.blocks_presented_image(id))
            || crate::providers::bus2_ui::button_grants(&frame.nodes)
                .iter()
                .any(|id| !book.holds_unexpired(id));
        for id in &counted {
            book.spend(id);
        }
        if stopped || blocked {
            let why = [BOOK_CLOSED, "the grant is spent"][usize::from(!stopped)];
            return Err(V2BusError::Denied(why.into()));
        }
        let mut frames = self.frames.lock().expect("frames");
        let revision = NEXT_FRAME_REVISION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| V2BusError::Unavailable("frame revisions exhausted".into()))?;
        let mut frame = frame;
        frame.revision = revision;
        let previous = frames.insert(
            self.capsule_id.clone(),
            StoredFrame {
                revision,
                pressed: HashSet::new(),
                principal: self.principal_id.clone(),
                frame,
            },
        );
        drop(frames);
        if previous.is_none() {
            FIRST_FRAME.notify_waiters();
        }
        if previous
            .as_ref()
            .is_some_and(|old| old.frame.has_live_media())
        {
            MEDIA_FRAME_CHANGED.notify_waiters();
        }
        // The first stored frame tells the guest the surface opened.
        if let Some(events) = self.ui_events.as_ref().and_then(|weak| weak.upgrade()) {
            if previous.is_none() {
                let _ = events.send(v2::elastos::bus::types::Event::Opened);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn present_document(&mut self, blocks: Vec<Block>) -> V2Result<()> {
        let (frame, bridges) = self.present_parts(blocks)?;
        let half = bridges.len() / 2;
        let mut raws: Vec<_> = bridges[..half].iter().map(sync_bridge).collect();
        let checks = raws.len();
        if !raws.iter().any(|raw| grant_counted(raw, false).is_err()) {
            for bridge in &bridges[half..] {
                raws.push(sync_bridge(bridge));
                if grant_counted(&raws[raws.len() - 1], true).is_err() {
                    break;
                }
            }
        }
        self.store_present(frame, &raws, checks)
    }

    fn open_bridge(&self, line: String) -> OpenBridge {
        OpenBridge {
            line,
            async_host: self.async_hostcall.clone(),
            sync_host: self.hostcall.clone(),
            capsule_id: self.capsule_id.clone(),
            principal: self.principal_id.clone(),
            stop_requested: Some(self.stop_requested.clone()),
            cancel_requested: Some(self.cancel_requested.clone()),
            wake: Some(self.wake.clone()),
        }
    }

    fn provider_invoke_grant(
        &self,
        request: &v2::elastos::bus::types::InvokeRequest,
    ) -> V2Result<String> {
        if self.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        if self.book_closed() {
            return Err(V2BusError::Denied(BOOK_CLOSED.into()));
        }
        if elastos_common::localhost::is_system_only_backend_resource(&request.resource) {
            return Err(V2BusError::Denied("Runtime owns this backend".into()));
        }
        if elastos_common::localhost::has_own_interface(&request.resource) {
            return Err(V2BusError::Denied(OWN_INTERFACE.into()));
        }
        if elastos_common::localhost::service_name(&request.resource) == Some("peer") {
            return Err(V2BusError::Unavailable(
                "peer calls are not available".into(),
            ));
        }
        let Some(grant) = request.grant.clone().filter(|grant| !grant.is_empty()) else {
            return Err(V2BusError::Denied(
                "resource invoke requires a capability grant".into(),
            ));
        };
        let book = self.grants.lock().expect("grant book");
        if book.blocks_read(&grant) {
            let why = if book.blocks_presented_image(&grant) {
                "closed"
            } else {
                "spent"
            };
            return Err(V2BusError::Denied(format!("the grant is {why}")));
        }
        Ok(grant)
    }

    fn begin_provider_invoke(
        &self,
        request: &v2::elastos::bus::types::InvokeRequest,
        body: serde_json::Value,
        input: super::bus2_stream::ReadHold,
    ) -> V2Result<PendingInvoke> {
        let grant = self.provider_invoke_grant(request)?;
        let encode = |body| {
            guest_bus::bridge_envelope_json(
                1,
                guest_bus::invoke_request(guest_bus::InvokeRequest {
                    resource: request.resource.clone(),
                    operation: request.operation.clone(),
                    body,
                    grant: Some(grant.clone()),
                }),
            )
            .map_err(|_| V2BusError::Internal("provider invoke was not encoded".into()))
        };
        let workspace_put = workspace_put(request);
        let oversized = || V2BusError::Invalid("provider invoke is over the bridge frame".into());
        // Measure the actual encoded envelope, including JSON escapes in the grant.
        // Replacing null with the body changes only those four bytes.
        let frame_limit = if workspace_put {
            let envelope = encode(serde_json::Value::Null)?.len() - "null".len();
            if envelope > V2_BRIDGE_FRAME_MAX {
                return Err(oversized());
            }
            envelope + WORKSPACE_PUT_MAX
        } else {
            V2_BRIDGE_FRAME_MAX
        };
        let line = encode(body)?;
        if line.len() > frame_limit {
            return Err(oversized());
        }
        // Runtime borrows the line. A workspace save transfers the input
        // reservation to the encoded frame under the same 16 MiB budget.
        let hold = if workspace_put {
            settle_invoke_hold(
                &self.reads,
                input,
                line.len().saturating_add(request.params.len()),
            )?
        } else {
            super::bus2_stream::ReadHold::try_reserve(
                &self.reads,
                provider_invoke_reservation(line.len(), request.params.len()),
            )
            .ok_or_else(|| V2BusError::Unavailable("the host read cap is already in use".into()))?
        };
        Ok(PendingInvoke {
            workspace: one_name(&request.resource) == WORKSPACE_URI
                && matches!(request.operation.as_str(), "get" | "put"),
            bridge: self.open_bridge(line),
            grant,
            hold,
        })
    }

    fn finish_provider_invoke(
        &mut self,
        pending: PendingInvoke,
        raw: HostAnswer,
    ) -> V2Result<PreparedInvoke> {
        let spent = matches!(raw.as_ref(), Ok(text) if runtime_spent_use(text));
        let PendingInvoke {
            grant,
            hold,
            workspace,
            ..
        } = pending;
        let finished = (|| {
            if self.book_closed() {
                return Err(V2BusError::Denied(BOOK_CLOSED.into()));
            }
            let response = bridge_response(raw).map_err(v2_error)?;
            let (result, audit) = match response {
                RuntimeResponse::ResourceResult { result, audit } => (result, audit),
                RuntimeResponse::Error { code, message } if workspace => {
                    let detail = || format!("{code}: {message}");
                    return Err(match code.as_str() {
                        "assistant_workspace_revision_conflict"
                        | "assistant_workspace_migration_conflict" => {
                            V2BusError::Conflict(detail())
                        }
                        "protected_record_kept_elsewhere" | "principal_context_required" => {
                            V2BusError::Denied(detail())
                        }
                        "invalid_workspace" => V2BusError::Invalid(detail()),
                        "workspace_unavailable" => V2BusError::Unavailable(detail()),
                        _ => v2_error(bus_error(&code, message)),
                    });
                }
                other => return Err(v2_error(response_error(&other))),
            };
            if self.grants.lock().expect("grant book").blocks_read(&grant) {
                return Err(V2BusError::Denied("the grant is closed".into()));
            }
            let bytes = serde_json::to_vec(&result)
                .map_err(|_| V2BusError::Internal("provider result is not JSON".into()))?;
            let hold = settle_invoke_hold(&self.reads, hold, bytes.len())?;
            let found = result
                .get("status")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let status = if found.is_empty() { "ok" } else { found }.to_string();
            Ok(PreparedInvoke {
                bytes,
                audit,
                status,
                hold,
            })
        })();
        if spent {
            self.grants.lock().expect("grant book").spend(&grant);
        }
        finished
    }
}

/// Ordinary invokes retain their existing allowance for a second copy
/// and the caller's params throughout the call.
fn provider_invoke_reservation(line_len: usize, params_len: usize) -> usize {
    line_len.saturating_mul(2).saturating_add(params_len)
}

/// Transfer the input hold to the frame or the frame hold to the result.
/// A released hold is replaced by a new one on `budget`.
fn settle_invoke_hold(
    budget: &std::sync::Arc<super::bus2_stream::ReadBudget>,
    mut hold: super::bus2_stream::ReadHold,
    bytes: usize,
) -> V2Result<super::bus2_stream::ReadHold> {
    if hold.resize(bytes) {
        return Ok(hold);
    }
    drop(hold);
    super::bus2_stream::ReadHold::try_reserve(budget, bytes)
        .ok_or_else(|| V2BusError::Unavailable("the host read cap is already in use".into()))
}

#[cfg(test)]
fn sync_bridge(bridge: &OpenBridge) -> std::result::Result<String, String> {
    let Some(call) = &bridge.sync_host else {
        return Err("component bridge is not configured".into());
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        call(
            &bridge.line,
            &bridge.capsule_id,
            bridge.principal.as_deref(),
        )
    })) {
        Ok(result) => result,
        Err(_) => Err("panicked".into()),
    }
}

#[rustfmt::skip]
fn grant_line(grant: &str, resource: &str, spend: bool) -> String {
    let mark = ["\"count_use\":false", "\"use_grant\":true"][usize::from(spend)];
    let (resource, grant) = (serde_json::Value::from(resource), serde_json::Value::from(grant));
    format!(r#"{{"id":1,"request":{{"type":"resource_invoke","uri":{resource},"operation":"read","token":{grant},"body":{{"path":{resource},{mark}}}}}}}"#) }

#[rustfmt::skip]
fn grant_counted(raw: &HostAnswer, spend: bool) -> V2Result<()> {
    let text = raw.as_ref().map_err(|err| V2BusError::Internal(err.clone()))?;
    let response = decode_bridge(Ok(text.clone())).map_err(v2_error)?;
    let RuntimeResponse::ResourceResult { result, .. } = &response else { return Err(v2_error(response_error(&response))); };
    if result.get("status").and_then(|v| v.as_str()) == Some("ok") && (!spend || runtime_spent_use(text)) { return Ok(()); }
    Err(V2BusError::Denied(["present failed", "the runtime did not count the grant"][usize::from(spend)].into()))
}

/// The bridge spent this use. The stamp is `response.use_spent` on the
/// envelope, a JSON bool. The same text inside the body is file content.
fn runtime_spent_use(raw: &str) -> bool {
    let Ok(envelope) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    matches!(
        envelope
            .get("response")
            .and_then(|response| response.get("use_spent")),
        Some(serde_json::Value::Bool(true))
    )
}

fn bridge_response(
    raw: HostAnswer,
) -> std::result::Result<RuntimeResponse, elastos::bus::types::BusError> {
    let raw = raw.map_err(bridge_failure)?;
    let envelope: ResponseEnvelope =
        serde_json::from_str(&raw).map_err(|err| bus_error("internal", err.to_string()))?;
    Ok(envelope.response)
}

fn decode_bridge(
    raw: HostAnswer,
) -> std::result::Result<RuntimeResponse, elastos::bus::types::BusError> {
    let response = bridge_response(raw)?;
    if matches!(&response, RuntimeResponse::Error { .. }) {
        return Err(response_error(&response));
    }
    Ok(response)
}

impl elastos::bus::types::Host for ComponentState {}

impl elastos::bus::runtime::Host for ComponentState {
    fn info(&mut self) -> elastos::bus::types::RuntimeInfo {
        elastos::bus::types::RuntimeInfo {
            abi: "elastos.component/v1".to_string(),
            runtime_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

impl elastos::bus::identity::Host for ComponentState {
    fn context(&mut self) -> elastos::bus::types::IdentityContext {
        elastos::bus::types::IdentityContext {
            principal: self.principal_id.clone(),
            capsule: self.capsule_id.clone(),
            session: self.capsule_id.clone(),
            device: None,
        }
    }
}

impl ComponentState {
    /// v1. The call stays on this thread. A refused hold still returns the token.
    fn capability_request(
        &mut self,
        request: elastos::bus::types::CapabilityRequest,
    ) -> std::result::Result<elastos::bus::types::CapabilityGrant, elastos::bus::types::BusError>
    {
        if request.actions.len() != 1 {
            return Err(elastos::bus::types::BusError::Invalid(
                "component capability requests currently require exactly one action".into(),
            ));
        }
        let resource = request.resource;
        refuse_odd_name(&resource).map_err(|why| bus_error("invalid", why))?;
        let action = request.actions[0].clone();
        let response = self.call_bridge(
            guest_bus::capability_request(guest_bus::CapabilityRequest {
                resource: resource.clone(),
                actions: vec![action.clone()],
                reason: request.reason,
            })
            .map_err(|err| bus_error("invalid", err))?,
        )?;
        let token = match response {
            RuntimeResponse::CapabilityToken { token, .. } => token,
            response => return Err(response_error(&response)),
        };
        let _held = self
            .grants
            .lock()
            .expect("grant book")
            .hold(&token, &resource, &action);
        Ok(elastos::bus::types::CapabilityGrant {
            id: token,
            resource,
            actions: vec![action],
            expires_at_ms: None,
        })
    }
}

impl elastos::bus::capabilities::Host for ComponentState {
    fn request(
        &mut self,
        request: elastos::bus::types::CapabilityRequest,
    ) -> std::result::Result<elastos::bus::types::CapabilityGrant, elastos::bus::types::BusError>
    {
        self.capability_request(request)
    }
}

impl ComponentState {
    /// The epoch is the book's generation. Revoke-all moves it, so a grant
    /// that arrives after that move is refused even when the host minted it.
    fn begin_grant(
        &self,
        request: elastos::bus::types::CapabilityRequest,
    ) -> std::result::Result<PendingGrant, elastos::bus::types::BusError> {
        if self.sealed {
            return Err(bus_error("denied", SEALED_BRIDGE));
        }
        if self.stop_requested.load(Ordering::Acquire)
            || self.cancel_requested.load(Ordering::Acquire)
        {
            return Err(elastos::bus::types::BusError::Denied(
                "the grant book is closed".into(),
            ));
        }
        if request.actions.len() != 1 {
            return Err(elastos::bus::types::BusError::Invalid(
                "component capability requests currently require exactly one action".into(),
            ));
        }
        let epoch = self.grants.lock().expect("grant book").epoch();
        let resource = request.resource;
        refuse_odd_name(&resource).map_err(|why| bus_error("invalid", why))?;
        let action = request.actions[0].clone();
        let line = guest_bus::bridge_envelope_json(
            1,
            guest_bus::capability_request(guest_bus::CapabilityRequest {
                resource: resource.clone(),
                actions: vec![action.clone()],
                reason: request.reason,
            })
            .map_err(|err| bus_error("invalid", err))?,
        )
        .map_err(|err| bus_error("internal", err.to_string()))?;
        Ok(PendingGrant {
            bridge: self.open_bridge(line),
            resource,
            action,
            epoch,
        })
    }

    fn finish_grant(
        &mut self,
        pending: PendingGrant,
        raw: std::result::Result<String, String>,
    ) -> std::result::Result<elastos::bus::types::CapabilityGrant, elastos::bus::types::BusError>
    {
        if self.stop_requested.load(Ordering::Acquire)
            || self.cancel_requested.load(Ordering::Acquire)
        {
            return Err(elastos::bus::types::BusError::Denied(
                "the grant book is closed".into(),
            ));
        }
        let response = decode_bridge(raw)?;
        let (token, max_uses, expires_at_ms) = match response {
            RuntimeResponse::CapabilityToken {
                token,
                max_uses,
                expires_at_ms,
            } => (token, max_uses, expires_at_ms),
            response => return Err(response_error(&response)),
        };
        let mut book = self.grants.lock().expect("grant book");
        if book.epoch() != pending.epoch
            || !book.hold_limited(
                &token,
                &pending.resource,
                &pending.action,
                max_uses,
                expires_at_ms,
            )
        {
            return Err(elastos::bus::types::BusError::Denied(
                "the grant was revoked".into(),
            ));
        }
        Ok(elastos::bus::types::CapabilityGrant {
            id: token,
            resource: pending.resource,
            actions: vec![pending.action],
            expires_at_ms,
        })
    }
}

impl elastos::bus::providers::Host for ComponentState {
    fn invoke(
        &mut self,
        request: elastos::bus::types::InvokeRequest,
    ) -> std::result::Result<elastos::bus::types::InvokeResponse, elastos::bus::types::BusError>
    {
        if elastos_common::localhost::is_system_only_backend_resource(&request.resource) {
            return Err(elastos::bus::types::BusError::Denied(
                "Runtime owns this backend".into(),
            ));
        }
        if elastos_common::localhost::has_own_interface(&request.resource) {
            return Err(elastos::bus::types::BusError::Denied(OWN_INTERFACE.into()));
        }
        let Some(grant) = request.grant.filter(|grant| !grant.is_empty()) else {
            return Err(elastos::bus::types::BusError::Denied(
                "resource invoke requires a capability grant".into(),
            ));
        };
        refuse_odd_name(&request.resource).map_err(|why| bus_error("invalid", why))?;
        let body = json_body(&request.body)?;
        let response = self.call_bridge(guest_bus::invoke_request(guest_bus::InvokeRequest {
            resource: request.resource,
            operation: request.operation,
            body,
            grant: Some(grant),
        }))?;
        let (result, audit) = match response {
            RuntimeResponse::ResourceResult { result, audit } => (result, audit),
            response => return Err(response_error(&response)),
        };
        let status = result
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("ok")
            .to_string();
        let body = serde_json::to_vec(&result).map_err(|err| {
            bus_error(
                "internal",
                format!("failed to encode provider result: {err}"),
            )
        })?;
        Ok(elastos::bus::types::InvokeResponse {
            status,
            body,
            audit,
        })
    }
}

impl v2::elastos::bus::types::Host for ComponentState {}

impl v2::elastos::bus::runtime::Host for ComponentState {
    fn info(&mut self) -> v2::elastos::bus::runtime::RuntimeInfo {
        let legacy = ELASTOS_BUS_V2_CONTRACT;
        let core = "elastos:core@0.1.0";
        let abi = if self.modular.is_some() { core } else { legacy };
        v2::elastos::bus::runtime::RuntimeInfo {
            abi: abi.into(),
            runtime_version: env!("CARGO_PKG_VERSION").into(),
            capsule_cid: self.launch.cid.clone(),
        }
    }
}

impl v2::elastos::bus::identity::Host for ComponentState {
    fn context(&mut self) -> v2::elastos::bus::identity::IdentityContext {
        let allowed = self.launch.is_the_agent
            || self
                .grants
                .lock()
                .expect("grant book")
                .holds_read_of(elastos_common::localhost::PERSON_IDENTITY_URI);
        v2::elastos::bus::identity::IdentityContext {
            principal: self.principal_id.clone(),
            principal_did: self.launch.principal_did.clone().filter(|_| allowed),
            capsule: self.capsule_id.clone(),
            session: self.launch.session.clone(),
            device: self.launch.device.clone(),
        }
    }
}

impl v2::elastos::bus::clock::Host for ComponentState {
    fn now_ms(&mut self) -> u64 {
        #[cfg(test)]
        if let Some(ms) = test_wall_ms(self) {
            return ms;
        }
        self.fuel_bucket
            .as_ref()
            .map(|bucket| bucket.lock().expect("fuel").now_ms())
            .unwrap_or(0)
    }
}

#[cfg(test)]
fn test_wall_ms(state: &ComponentState) -> Option<u64> {
    let start = state
        .fuel_bucket
        .as_ref()?
        .lock()
        .expect("fuel")
        .wall_origin?;
    Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
fn arm_test_wall(
    mut fuel: crate::providers::fuel_bucket::FuelBucket,
    on: bool,
) -> crate::providers::fuel_bucket::FuelBucket {
    if on {
        fuel.wall_origin = Some(Instant::now());
    }
    fuel
}

impl v2::elastos::bus::clock::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn sleep_until_ms(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        deadline_ms: u64,
    ) {
        let (wait, cancel, stop, bucket, wake) = accessor.with(|mut access| {
            let bucket = access.get().fuel_bucket.clone();
            let wait = bucket
                .as_ref()
                .map(|bucket| bucket.lock().expect("fuel").sleep_for(deadline_ms))
                .unwrap_or(Duration::ZERO);
            // Nothing to wait for. The call still costs fuel. It does not
            // park, and it does not reset the tick window or the deadline.
            if wait.is_zero() {
                if let Some(bucket) = &bucket {
                    settle_guest_burn(bucket, &mut access);
                }
            } else {
                let _opened = charge_access(&mut access);
            }
            let state = access.get();
            (
                wait,
                state.cancel_requested.clone(),
                state.stop_requested.clone(),
                bucket,
                state.wake.clone(),
            )
        });
        if wait.is_zero() {
            return;
        }
        #[cfg(not(test))]
        let now = Instant::now;
        // A test can have a clock of its own.
        #[cfg(test)]
        let now = || accessor.with(|mut access| access.get().event_time());
        if let Some(bucket) = &bucket {
            bucket.lock().expect("fuel").begin_sleep_wait(now());
        }
        let _guard = resume_guard(&bucket);
        // Cancel, drop, or a wait inside one tick does not park.
        // A positive wait is at least [`V2_SLEEP_FLOOR`], so a 1 ms loop yields.
        let host_wait = wait.max(V2_SLEEP_FLOOR);
        #[cfg(test)]
        let _sleeping = accessor.with(|mut access| {
            let flag = access.get().in_clock_sleep.clone();
            flag.store(true, Ordering::Release);
            SleepFlagGuard(flag)
        });
        let halt = wait_for_flag(&stop, &cancel, &wake);
        tokio::pin!(halt);
        let finished = tokio::select! {
            biased;
            _ = &mut halt => false,
            _ = tokio::time::sleep(host_wait) => true,
        };
        #[cfg(test)]
        drop(_sleeping);
        #[cfg(test)]
        if finished {
            accessor.with(|mut access| {
                access
                    .get()
                    .clock_sleep_completed
                    .store(true, Ordering::Release);
            });
        }
        if let Some(bucket) = &bucket {
            let mut slot = bucket.lock().expect("fuel");
            if finished {
                slot.end_sleep_wait(now(), DEADLINE_TICK);
            } else {
                slot.clear_sleep_wait();
            }
        }
        accessor.with(|mut access| release_access(&mut access));
    }
}

// WIT returns a list without an error variant: trap above 64 KiB.
const V2_RANDOM_MAX_BYTES: u32 = 64 * 1024;

impl v2::elastos::bus::random::Host for ComponentState {}
impl v2::elastos::bus::random::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    fn fill(
        mut host: wasmtime::component::Access<'_, ComponentState, Self>,
        len: u32,
    ) -> wasmtime::Result<Vec<u8>> {
        random_fill(&mut host, len)
    }
}

/// Output is outside Wasmtime's input-byte budget. Charge one instruction
/// per byte plus one per call, including empty calls, to the guest's loan.
/// Without that much left the call traps before the host makes any output.
fn charge_output(
    store: &mut impl wasmtime::AsContextMut<Data = ComponentState>,
    bytes: u64,
) -> wasmtime::Result<()> {
    let remaining = store.as_context().get_fuel()?;
    let Some(left) = remaining.checked_sub(bytes.saturating_add(1)) else {
        store.as_context_mut().set_fuel(0)?;
        return Err(Trap::OutOfFuel.into());
    };
    store.as_context_mut().set_fuel(left)?;
    if let Some(bucket) = store.as_context().data().fuel_bucket.clone() {
        settle_guest_burn(&bucket, store);
    }
    Ok(())
}

fn random_fill(
    store: &mut impl wasmtime::AsContextMut<Data = ComponentState>,
    len: u32,
) -> wasmtime::Result<Vec<u8>> {
    if len > V2_RANDOM_MAX_BYTES {
        return Err(wasmtime::format_err!(
            "random.fill request of {len} bytes exceeds the {V2_RANDOM_MAX_BYTES} byte limit"
        ));
    }
    charge_output(store, u64::from(len))?;
    let mut bytes = Vec::with_capacity(len as usize);
    while bytes.len() < len as usize {
        // uuid's existing v4 dependency uses getrandom (the OS CSPRNG).
        // Discard both bytes with UUID version/variant bits; every retained
        // byte is unmodified OS randomness. RNG failure propagates as a panic.
        let random = uuid::Uuid::new_v4().into_bytes();
        bytes.extend(
            random
                .into_iter()
                .enumerate()
                .filter_map(|(i, byte)| (i != 6 && i != 8).then_some(byte))
                .take(len as usize - bytes.len()),
        );
    }
    Ok(bytes)
}

impl v2::elastos::bus::capabilities::Host for ComponentState {}
impl v2::elastos::bus::capabilities::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    /// The same call the v1 request makes: one action, the same bridge line,
    /// the same pending store, and the owner's decision. This function grants
    /// nothing by itself.
    async fn request(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        resource: String,
        actions: Vec<String>,
        reason: String,
    ) -> std::result::Result<v2::elastos::bus::types::Grant, v2::elastos::bus::types::BusError>
    {
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.request(accessor, resource, actions, reason).await;
        }
        let (opened, bucket, pending) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            let bucket = access.get().fuel_bucket.clone();
            let pending = access
                .get()
                .begin_grant(elastos::bus::types::CapabilityRequest {
                    resource,
                    actions,
                    reason,
                });
            (opened, bucket, pending)
        });
        let _guard = arm_host_wait(opened, &bucket);
        let pending = pending.map_err(v2_error)?;
        let raw = await_v2_bridge(&pending.bridge, V2_APPROVAL_DEADLINE).await;
        let (decided, end) = accessor.with(|mut access| {
            let state = access.get();
            let decided = state.finish_grant(pending, raw);
            let let_go = state.grants.lock().expect("grant book").take_let_go();
            (decided, state.end_let_go.clone().filter(|_| let_go))
        });
        // The new grant can push out a shared file, as a newer file does.
        if let Some(end) = end {
            end().await;
        }
        accessor.with(|mut access| release_access(&mut access));
        match decided {
            Ok(grant) => Ok(v2::elastos::bus::types::Grant {
                id: grant.id,
                resource: grant.resource,
                actions: grant.actions,
                expires_at_ms: grant.expires_at_ms,
            }),
            Err(err) => Err(v2_error(err)),
        }
    }
}

/// An app's names enter here. One that only looks like a name is refused. The
/// others go on as the app wrote them, because the answers carry that text.
/// Everything the host decides by a name, it decides by [`one_name`].
fn refuse_odd_name(resource: &str) -> std::result::Result<(), &'static str> {
    elastos_common::localhost::canonical_resource_name(resource).map(|_| ())
}

/// The one spelling to compare a name in.
fn one_name(resource: &str) -> std::borrow::Cow<'_, str> {
    elastos_common::localhost::canonicalize_resource_uri(resource)
}

fn uses_provider_invoke(request: &v2::elastos::bus::types::InvokeRequest) -> bool {
    request.operation != "read"
        || matches!(
            elastos_common::localhost::service_name(&request.resource),
            Some("object" | "model" | "inspect")
        )
}

fn provider_host_deadline(resource: &str, operation: &str) -> Duration {
    let resource = one_name(resource);
    if operation == "submit_agent_plan" && resource == "localhost://inspect/submit_agent_plan" {
        return V2_PLAN_HOST_DEADLINE;
    }
    if operation == "runs_get" {
        if let Some(rest) = resource.strip_prefix("localhost://model/runs/sha256/") {
            if !rest.is_empty() && !rest.contains(['/', '?', '#']) {
                return V2_APPROVAL_DEADLINE;
            }
        }
    }
    // Home waits for news about people, and a contact request or a question about
    // sharing goes to another Home. For Archive it reads the whole file each
    // time. It answers in 28 s. Only Home's own apps have these names.
    if resource.starts_with("localhost://people/app/")
        || resource == "localhost://services/offers" && matches!(operation, "list" | "change")
        || operation.starts_with("archive_")
            && resource.strip_prefix("localhost://object/") == Some(operation)
    {
        return V2_APPROVAL_DEADLINE;
    }
    V2_HOST_DEADLINE
}

fn invoke_body_object(bytes: &[u8], limit: usize) -> V2Result<serde_json::Value> {
    if bytes.len() > limit {
        return Err(V2BusError::Invalid("invoke body is over the cap".into()));
    }
    if bytes.is_empty() {
        return Ok(serde_json::json!({}));
    }
    super::bus2_stream::reject_guest_json_with(
        bytes,
        super::bus2_stream::PROVIDER_JSON_DEPTH,
        true,
    )
    .map_err(|reason| {
        V2BusError::Invalid(format!("provider invoke body must be JSON: {reason}"))
    })?;
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|err| V2BusError::Invalid(format!("provider invoke body must be JSON: {err}")))?;
    if !value.is_object() {
        return Err(V2BusError::Invalid(
            "invoke body must be a JSON object".into(),
        ));
    }
    Ok(value)
}

struct InvokeBodySlot {
    buf: Vec<u8>,
    limit: usize,
    done: bool,
    too_large: bool,
}

impl Default for InvokeBodySlot {
    fn default() -> Self {
        Self {
            buf: Vec::new(),
            limit: V2_INVOKE_BODY_MAX,
            done: false,
            too_large: false,
        }
    }
}

/// Copies `incoming` when the whole chunk fits. A chunk past the room is
/// refused before it is copied: the buffer is cleared, `too_large` is set,
/// and the capacity stays where it was. `false` means the stream is dropped.
fn store_invoke_body(slot: &mut InvokeBodySlot, incoming: &[u8]) -> bool {
    if slot.done || slot.too_large {
        return false;
    }
    if incoming.is_empty() {
        return true;
    }
    let room = slot.limit.saturating_sub(slot.buf.len());
    if incoming.len() > room {
        slot.too_large = true;
        slot.buf.clear();
        return false;
    }
    reserve_invoke_body(&mut slot.buf, incoming.len(), slot.limit);
    slot.buf.extend_from_slice(incoming);
    true
}

/// Grows `buf` so `extra` more bytes fit. Each step doubles. The allocator
/// is asked only for a size at or under the reserved body limit.
fn reserve_invoke_body(buf: &mut Vec<u8>, extra: usize, limit: usize) {
    let Some(need) = buf.len().checked_add(extra) else {
        return;
    };
    if need <= buf.capacity() {
        return;
    }
    let mut next = buf.capacity().max(1);
    while next < need {
        if next > limit / 2 {
            next = limit;
            break;
        }
        next *= 2;
    }
    if next < need || next <= buf.len() {
        return;
    }
    buf.reserve_exact(next - buf.len());
}

struct InvokeBodySink {
    shared: Arc<Mutex<InvokeBodySlot>>,
    notify: Arc<tokio::sync::Notify>,
}

/// The body buffer is released when the drain ends, including a timeout.
struct InvokeBodyClose {
    shared: Arc<Mutex<InvokeBodySlot>>,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for InvokeBodyClose {
    fn drop(&mut self) {
        let mut slot = self.shared.lock().expect("invoke body");
        slot.done = true;
        slot.buf.clear();
        slot.buf.shrink_to_fit();
        drop(slot);
        self.notify.notify_one();
    }
}

impl InvokeBodySink {
    fn complete(&self) {
        let mut slot = self.shared.lock().expect("invoke body");
        slot.done = true;
        drop(slot);
        self.notify.notify_one();
    }
}

impl Drop for InvokeBodySink {
    fn drop(&mut self) {
        self.complete();
    }
}

impl StreamConsumer<ComponentState> for InvokeBodySink {
    type Item = u8;

    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: wasmtime::StoreContextMut<ComponentState>,
        source: Source<u8>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let sink = self.get_mut();
        let mut direct = source.as_direct(store);
        let (outcome, take, wake) = {
            let mut slot = sink.shared.lock().expect("invoke body");
            let incoming = direct.remaining();
            if slot.done {
                (StreamResult::Dropped, 0, false)
            } else if incoming.is_empty() {
                // A zero-length write is complete. Pending here would not arm the waker.
                (StreamResult::Completed, 0, false)
            } else {
                let kept = store_invoke_body(&mut slot, incoming);
                let outcome = if kept {
                    StreamResult::Completed
                } else {
                    StreamResult::Dropped
                };
                // A refused chunk stays in the guest buffer. The write count is
                // the bytes this call kept.
                let take = if kept { incoming.len() } else { 0 };
                (outcome, take, !kept)
            }
        };
        if take > 0 {
            direct.mark_read(take);
        }
        if wake {
            sink.complete();
        }
        Poll::Ready(Ok(outcome))
    }
}

async fn drain_invoke_body(
    accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
    mut body: StreamReader<u8>,
    limit: usize,
) -> V2Result<(serde_json::Value, super::bus2_stream::ReadHold)> {
    let hold = accessor
        .with(|mut access| super::bus2_stream::ReadHold::try_reserve(&access.get().reads, limit));
    let Some(mut hold) = hold else {
        let _ = accessor.with(|mut access| body.close(&mut access));
        return Err(V2BusError::Unavailable(
            "the host read cap is already in use".into(),
        ));
    };
    let shared = Arc::new(Mutex::new(InvokeBodySlot {
        limit,
        ..Default::default()
    }));
    let notify = Arc::new(tokio::sync::Notify::new());
    let _close = InvokeBodyClose {
        shared: shared.clone(),
        notify: notify.clone(),
    };
    let opened = accessor.with(|mut access| {
        body.pipe(
            &mut access,
            InvokeBodySink {
                shared: shared.clone(),
                notify: notify.clone(),
            },
        )
    });
    if opened.is_err() {
        return Err(V2BusError::Internal("invoke body was not opened".into()));
    }
    if !shared.lock().expect("invoke body").done {
        tokio::time::timeout(V2_HOST_DEADLINE, notify.notified())
            .await
            .map_err(|_| V2BusError::Invalid("invoke body was not finished".into()))?;
    }
    let (bytes, too_large) = {
        let mut slot = shared.lock().expect("invoke body");
        (std::mem::take(&mut slot.buf), slot.too_large)
    };
    if too_large {
        return Err(V2BusError::Invalid("invoke body is over the cap".into()));
    }
    hold.shrink(bytes.len());
    let value = invoke_body_object(&bytes, limit)?;
    Ok((value, hold))
}

type ProviderInvokeOut = (
    v2::elastos::bus::types::InvokeStatus,
    StreamReader<u8>,
    wasmtime::component::FutureReader<std::result::Result<(), V2BusError>>,
);

/// The request is already on the host while a body stream can stay open for
/// the drain deadline. A name or a params buffer past the frame cap is refused
/// first, and the error drops those bytes before that wait.
fn refuse_unbounded_invoke_request(
    request: &v2::elastos::bus::types::InvokeRequest,
) -> V2Result<()> {
    let names = request
        .resource
        .len()
        .saturating_add(request.operation.len());
    if names > V2_BRIDGE_FRAME_MAX {
        return Err(V2BusError::Invalid(
            "provider invoke is over the bridge frame".into(),
        ));
    }
    if request.params.len() > invoke_body_limit(request) {
        return Err(V2BusError::Invalid("invoke body is over the cap".into()));
    }
    Ok(())
}

async fn invoke_provider(
    accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
    mut request: v2::elastos::bus::types::InvokeRequest,
    body: Option<StreamReader<u8>>,
) -> V2Result<ProviderInvokeOut> {
    let (opened, bucket, grant) = accessor.with(|mut access| {
        let opened = charge_access(&mut access);
        let bucket = access.get().fuel_bucket.clone();
        let grant = access.get().provider_invoke_grant(&request);
        (opened, bucket, grant)
    });
    let _guard = arm_host_wait(opened, &bucket);
    let admitted = grant.and_then(|_| refuse_unbounded_invoke_request(&request));
    if let Err(err) = admitted {
        if let Some(mut body) = body {
            let _ = accessor.with(|mut access| body.close(&mut access));
        }
        return Err(err);
    }
    let limit = invoke_body_limit(&request);
    let (value, input) = match body {
        Some(body) => {
            // Stream data takes precedence. Release unused workspace params
            // before the guest can park with an open stream.
            if workspace_put(&request) {
                request.params = Vec::new();
            }
            drain_invoke_body(accessor, body, limit).await?
        }
        None => accessor.with(|mut access| {
            let state = access.get();
            let hold =
                super::bus2_stream::ReadHold::try_reserve(&state.reads, request.params.len())
                    .ok_or_else(|| {
                        V2BusError::Unavailable("the host read cap is already in use".into())
                    })?;
            let value = invoke_body_object(&request.params, limit)?;
            if workspace_put(&request) {
                request.params = Vec::new();
            }
            Ok((value, hold))
        })?,
    };
    let pending =
        accessor.with(|mut access| access.get().begin_provider_invoke(&request, value, input))?;
    let grant_id = pending.grant.clone();
    let deadline = provider_host_deadline(&request.resource, &request.operation);
    let raw = await_v2_bridge(&pending.bridge, deadline).await;
    let prepared = accessor.with(|mut access| {
        release_access(&mut access);
        access.get().finish_provider_invoke(pending, raw)
    })?;
    let status = v2::elastos::bus::types::InvokeStatus {
        status: prepared.status,
        audit: prepared.audit,
    };
    app_bus::open_result(accessor, status, prepared.bytes, prepared.hold, grant_id)
}

/// A ranged read names its revision, so a later read can ask for the same one.
fn read_status(revision: Option<String>) -> String {
    revision.map_or_else(|| "ok".into(), |rev| format!("ok;revision={rev}"))
}

impl v2::elastos::bus::providers::Host for ComponentState {}
impl v2::elastos::bus::providers::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn invoke(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        request: v2::elastos::bus::types::InvokeRequest,
        body: Option<StreamReader<u8>>,
    ) -> std::result::Result<ProviderInvokeOut, V2BusError> {
        if let Err(why) = refuse_odd_name(&request.resource) {
            if let Some(mut body) = body {
                let _ = accessor.with(|mut access| body.close(&mut access));
            }
            return Err(V2BusError::Invalid(why.into()));
        }
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.invoke(accessor, request, body).await;
        }
        if uses_provider_invoke(&request) {
            return invoke_provider(accessor, request, body).await;
        }
        let had_body = body.is_some();
        if let Some(mut body) = body {
            let _ = accessor.with(|mut access| body.close(&mut access));
        }
        let (opened, bucket, pending, grants, stop_requested, cancel_requested) =
            accessor.with(|mut access| {
                let opened = charge_access(&mut access);
                let bucket = access.get().fuel_bucket.clone();
                let grants = access.get().grants.clone();
                let stop_requested = access.get().stop_requested.clone();
                let cancel_requested = access.get().cancel_requested.clone();
                let pending = access.get().begin_read(&request, had_body);
                (
                    opened,
                    bucket,
                    pending,
                    grants,
                    stop_requested,
                    cancel_requested,
                )
            });
        let _guard = arm_host_wait(opened, &bucket);
        let pending = pending?;
        let grant_id = pending.grant.clone();
        let raw = await_v2_bridge(&pending.bridge, V2_HOST_DEADLINE).await;
        let read = accessor.with(|mut access| {
            release_access(&mut access);
            access.get().finish_read(pending, raw)
        })?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        accessor
            .with(|mut access| {
                let stop = Arc::new(move || {
                    v2_read_stopped(&stop_requested, &cancel_requested, &grants, &grant_id)
                });
                let stream = StreamReader::new(
                    &mut access,
                    super::bus2_stream::WindowRead::new(read.bytes, tx, read.hold).stop_when(stop),
                )?;
                let trailer = wasmtime::component::FutureReader::new(&mut access, async move {
                    Ok::<_, wasmtime::Error>(
                        await_read_trailer(rx).await.map_err(V2BusError::Invalid),
                    )
                })?;
                Ok::<_, wasmtime::Error>((
                    v2::elastos::bus::types::InvokeStatus {
                        status: read_status(read.revision),
                        audit: read.audit,
                    },
                    stream,
                    trailer,
                ))
            })
            .map_err(|err| V2BusError::Internal(format!("could not open the read: {err}")))
    }
}

fn messaging_error_from_code(code: &str, message: String) -> V2MessagingError {
    match code {
        "no_capability"
        | "missing_token"
        | "invalid_token"
        | "capability_denied"
        | "manifest_capability_denied"
        | "denied" => V2MessagingError::NoCapability(message),
        "payload_too_large" => V2MessagingError::PayloadTooLarge(message),
        "busy" => V2MessagingError::Busy(message),
        "offline" | "stopped" => V2MessagingError::Offline(message),
        "timeout" => V2MessagingError::Timeout(message),
        "unreachable" | "unavailable" | "provider_error" => V2MessagingError::Unreachable(message),
        _ => V2MessagingError::Rejected(message),
    }
}

/// Whether the bridge had taken the call and then gave no answer. A message
/// may then have arrived.
fn broke_off_on_its_way(raw: &HostAnswer) -> bool {
    matches!(raw, Err(why) if why == "timeout" || why == "panicked")
}

struct PendingMessaging {
    bridge: OpenBridge,
    grant: String,
    _hold: super::bus2_stream::ReadHold,
}

impl ComponentState {
    fn begin_messaging(
        &self,
        resource: &str,
        operation: &str,
        body: serde_json::Value,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        if self.sealed {
            return Err(V2MessagingError::NoCapability(SEALED_BRIDGE.into()));
        }
        if self.book_closed() {
            return Err(V2MessagingError::Offline("this app is stopping".into()));
        }
        let grant = self
            .grants
            .lock()
            .expect("grant book")
            .live_grant_for(resource, "message")
            .ok_or_else(|| {
                V2MessagingError::NoCapability(format!(
                    "missing message capability for {operation}"
                ))
            })?;
        let line = guest_bus::bridge_envelope_json(
            1,
            guest_bus::invoke_request(guest_bus::InvokeRequest {
                resource: resource.to_string(),
                operation: operation.to_string(),
                body,
                grant: Some(grant.clone()),
            }),
        )
        .map_err(|_| V2MessagingError::Rejected("could not encode message request".into()))?;
        if line.len() > V2_BRIDGE_FRAME_MAX {
            return Err(V2MessagingError::PayloadTooLarge(
                "message exceeds the frame size limit".into(),
            ));
        }
        let hold = super::bus2_stream::ReadHold::try_reserve(&self.reads, line.len()).ok_or_else(
            || V2MessagingError::Busy("the host transfer cap is already in use".into()),
        )?;
        Ok(PendingMessaging {
            bridge: self.open_bridge(line),
            grant,
            _hold: hold,
        })
    }

    fn finish_messaging(
        &self,
        pending: PendingMessaging,
        raw: HostAnswer,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let spent = matches!(raw.as_ref(), Ok(text) if runtime_spent_use(text));
        let PendingMessaging { grant, .. } = pending;
        let outcome = (|| {
            if self.book_closed() {
                return Err(V2MessagingError::Offline("this app is stopping".into()));
            }
            let raw = match raw {
                Ok(text) => text,
                Err(err) if err == "stopped" => {
                    return Err(V2MessagingError::Offline("this app is stopping".into()));
                }
                Err(err) if err == "timeout" => {
                    return Err(V2MessagingError::Timeout(
                        "messaging operation timed out".into(),
                    ));
                }
                Err(_) => {
                    return Err(V2MessagingError::Unreachable(
                        "messaging service is unavailable".into(),
                    ));
                }
            };
            let envelope: ResponseEnvelope = serde_json::from_str(&raw).map_err(|_| {
                V2MessagingError::Rejected("messaging service returned an invalid reply".into())
            })?;
            match envelope.response {
                RuntimeResponse::ResourceResult { result, .. } => {
                    if result.get("status").and_then(|v| v.as_str()) == Some("ok") {
                        Ok(result
                            .get("data")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null))
                    } else {
                        let code = result
                            .get("code")
                            .and_then(|v| v.as_str())
                            .unwrap_or("rejected");
                        let message = result
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("message request was refused")
                            .to_string();
                        Err(messaging_error_from_code(code, message))
                    }
                }
                RuntimeResponse::Error { code, message } => {
                    Err(messaging_error_from_code(&code, message))
                }
                _ => Err(V2MessagingError::Rejected(
                    "unexpected reply from messaging service".into(),
                )),
            }
        })();
        if spent {
            self.grants.lock().expect("grant book").spend(&grant);
        }
        outcome
    }
}

impl ComponentState {
    /// An app attaches only what it may read itself. A reference that names
    /// no WebSpace object is left to the service, which refuses it by name.
    fn may_read_attachments(&self, attachments: &[String]) -> bool {
        let grants = self.grants.lock().expect("grant book");
        attachments
            .iter()
            .filter(|uri| elastos_common::localhost::is_webspace_object(uri))
            .all(|uri| grants.live_grant_for(uri, "read").is_some())
    }
}

impl v2_messaging::elastos::messaging::types::Host for ComponentState {}
impl v2_messaging::elastos::messaging::inbox::Host for ComponentState {}
impl v2_messaging::elastos::messaging::inbox::HostWithStore<ComponentState>
    for HasSelf<ComponentState>
{
    async fn send(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        to: String,
        body: String,
        attachments: Vec<String>,
    ) -> std::result::Result<String, V2MessagingError> {
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.send_message(accessor, to, body, attachments).await;
        }
        let (opened, bucket, pending) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            let bucket = access.get().fuel_bucket.clone();
            let pending = access.get().begin_send(&to, &body, &attachments);
            (opened, bucket, pending)
        });
        let _guard = arm_host_wait(opened, &bucket);
        let raw = match &pending {
            Ok((pending, _)) => await_v2_bridge(&pending.bridge, V2_MESSAGING_SEND_DEADLINE).await,
            Err(_) => Err(String::new()),
        };
        accessor.with(|mut access| {
            release_access(&mut access);
            access.get().finish_send(pending?, raw)
        })
    }

    async fn next_event(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
    ) -> std::result::Result<V2InboxEvent, V2MessagingError> {
        let (one_wait, finished, port) = accessor.with(|mut access| {
            let state = access.get();
            let one_wait = EventWait::begin(&state.event_wait);
            (one_wait, state.received_loan, state.port.clone())
        });
        let data = match (&one_wait, port) {
            (Some(_), Some(port)) => port.next_message(accessor, finished).await?,
            (one_wait, _) => {
                let (opened, bucket, pending) = accessor.with(|mut access| {
                    let opened = charge_access(&mut access);
                    let state = access.get();
                    let pending = match one_wait {
                        Some(_) => state.begin_next_event(finished),
                        None => Err(V2MessagingError::Busy(ONE_WAIT.into())),
                    };
                    (opened, state.fuel_bucket.clone(), pending)
                });
                let _guard = arm_host_wait(opened, &bucket);
                let raw = match &pending {
                    Ok(pending) => {
                        await_v2_bridge(&pending.bridge, V2_MESSAGING_NEXT_EVENT_DEADLINE).await
                    }
                    Err(_) => Err(String::new()),
                };
                accessor.with(|mut access| {
                    release_access(&mut access);
                    access.get().finish_next_event(pending?, raw)
                })?
            }
        };
        let event = inbox_event(&data)?;
        // The app has it from here on. Its next wait says so to Home.
        let loan = data.get("loan").and_then(|v| v.as_u64());
        accessor.with(|mut access| access.get().received_loan = loan);
        Ok(event)
    }
}

const ONE_WAIT: &str = "this app already waits for a message";

/// What the interface allows in one message. A worker looks before it sends
/// the text to Home, and Home looks again.
fn check_message(body: &str, attachments: &[String]) -> std::result::Result<(), V2MessagingError> {
    let too_large = if body.len() > V2_MESSAGING_BODY_MAX {
        "message body exceeds 32 KiB"
    } else if attachments.len() > V2_MESSAGING_ATTACHMENTS_MAX {
        "too many attachments (maximum 16)"
    } else if attachments
        .iter()
        .any(|item| item.len() > V2_MESSAGING_ATTACHMENT_BYTES_MAX)
    {
        "attachment reference exceeds 512 bytes"
    } else {
        return Ok(());
    };
    Err(V2MessagingError::PayloadTooLarge(too_large.into()))
}

impl ComponentState {
    /// The message has its name before it leaves, so whoever stops waiting for
    /// it can say which one it was.
    fn begin_send(
        &self,
        to: &str,
        body: &str,
        attachments: &[String],
    ) -> std::result::Result<(PendingMessaging, String), V2MessagingError> {
        // Home refuses every name that is no verified contact in the same
        // words, an empty one too.
        check_message(body, attachments)?;
        if !self.may_read_attachments(attachments) {
            return Err(V2MessagingError::NoCapability(
                "this app may not read an attachment".into(),
            ));
        }
        let message_id = uuid::Uuid::new_v4().simple().to_string();
        let message = serde_json::json!({
            "message_id": message_id,
            "to": to,
            "body": body,
            "attachments": attachments,
        });
        let pending = self.begin_messaging(MESSAGING_SEND_URI, "send", message)?;
        Ok((pending, message_id))
    }

    fn finish_send(
        &self,
        (pending, message_id): (PendingMessaging, String),
        raw: HostAnswer,
    ) -> std::result::Result<String, V2MessagingError> {
        let on_its_way = broke_off_on_its_way(&raw);
        let answer = self.finish_messaging(pending, raw);
        if on_its_way {
            return Err(V2MessagingError::Timeout(message_id));
        }
        answer?
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| V2MessagingError::Rejected("messaging reply omitted message id".into()))
    }

    fn begin_next_event(
        &self,
        finished: Option<u64>,
    ) -> std::result::Result<PendingMessaging, V2MessagingError> {
        let request = match finished {
            Some(loan) => serde_json::json!({ "finished": loan }),
            None => serde_json::json!({}),
        };
        self.begin_messaging(MESSAGING_NEXT_EVENT_URI, "next_event", request)
    }

    /// The wait may outlive the right it began with. A message that comes
    /// after a revoke or the grant's expiry stays in Home.
    fn finish_next_event(
        &self,
        pending: PendingMessaging,
        raw: HostAnswer,
    ) -> std::result::Result<serde_json::Value, V2MessagingError> {
        let grant = pending.grant.clone();
        let event = self.finish_messaging(pending, raw)?;
        if !self
            .grants
            .lock()
            .expect("grant book")
            .holds_unexpired(&grant)
        {
            return Err(V2MessagingError::NoCapability("the grant is closed".into()));
        }
        Ok(event)
    }
}

/// The app's one place to wait. Dropping it frees the place, also when the
/// app gives up the wait.
struct EventWait(Arc<AtomicBool>);

impl EventWait {
    fn begin(place: &Arc<AtomicBool>) -> Option<Self> {
        (!place.swap(true, Ordering::AcqRel)).then(|| Self(place.clone()))
    }
}

impl Drop for EventWait {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn inbox_event(data: &serde_json::Value) -> std::result::Result<V2InboxEvent, V2MessagingError> {
    match data.get("kind").and_then(|v| v.as_str()) {
        Some("received") => {
            let message_id = data
                .get("message_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let from = data
                .get("from")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let body = data
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let attachments = data
                .get("attachments")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if message_id.is_empty() || from.is_empty() {
                return Err(V2MessagingError::Rejected(
                    "received message is missing required identity fields".into(),
                ));
            }
            Ok(V2InboxEvent::Received((
                message_id,
                from,
                body,
                attachments,
            )))
        }
        Some("delivered") => data
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| V2InboxEvent::Delivered(id.to_string()))
            .ok_or_else(|| V2MessagingError::Rejected("delivered event omitted message id".into())),
        Some("read") => data
            .get("message_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(|id| V2InboxEvent::Read(id.to_string()))
            .ok_or_else(|| V2MessagingError::Rejected("read event omitted message id".into())),
        _ => Err(V2MessagingError::Rejected(
            "messaging reply carried an unknown inbox event".into(),
        )),
    }
}

impl ComponentState {
    async fn present_blocks<T>(
        accessor: &wasmtime::component::Accessor<ComponentState, HasSelf<ComponentState>>,
        document: Vec<T>,
        convert: fn(T) -> Block,
    ) -> V2Result<()> {
        let blocks: Vec<_> = document.into_iter().map(convert).collect();
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.present(accessor, blocks).await;
        }
        let (opened, bucket, prepared) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            let bucket = access.get().fuel_bucket.clone();
            let prepared = access.get().present_parts(blocks);
            (opened, bucket, prepared)
        });
        let _guard = arm_host_wait(opened, &bucket);
        let outcome = present_checks(prepared).await;
        accessor.with(|mut access| {
            release_access(&mut access);
            outcome
                .and_then(|(frame, raws, checks)| access.get().store_present(frame, &raws, checks))
        })
    }
}

/// Ask the Runtime about every grant the frame shows, then spend one use of
/// each. The number is how many answers were checks.
async fn present_checks(
    prepared: V2Result<(Frame, Vec<OpenBridge>)>,
) -> V2Result<(Frame, Vec<HostAnswer>, usize)> {
    let deadline = std::time::Instant::now() + V2_HOST_DEADLINE;
    let (frame, bridges) = prepared?;
    let half = bridges.len() / 2;
    let mut raws = await_bridges(&bridges[..half], deadline, false).await;
    let checks = raws.len();
    if !raws.iter().any(|raw| grant_counted(raw, false).is_err()) {
        raws.extend(await_bridges(&bridges[half..], deadline, true).await);
    }
    Ok((frame, raws, checks))
}

impl v2::elastos::bus::modules::Host for ComponentState {}

/// The app's own admitted bytes, for its loader to check once more.
fn module_inputs(
    store: &mut impl wasmtime::AsContextMut<Data = ComponentState>,
) -> wasmtime::Result<V2Result<v2::elastos::bus::modules::BundleInputs>> {
    use v2::elastos::bus::modules::{BundleInputs, ModuleInput};
    let state = store.as_context();
    let state = state.data();
    let Some((bundle, _)) = state.modules.clone() else {
        let why = V2BusError::NotFound("module bundle is missing".into());
        return Ok(Err(why));
    };
    if state.book_closed() {
        return Ok(Err(V2BusError::Denied(BOOK_CLOSED.into())));
    }
    charge_output(store, bundle.input_bytes())?;
    let dependencies = bundle.parts().map(|(name, bytes)| ModuleInput {
        name: name.to_string(),
        bytes: bytes.to_vec(),
    });
    Ok(Ok(BundleInputs {
        root: bundle.root.clone(),
        dependencies: dependencies.collect(),
        trusted_creators: bundle.trusted_creators.clone(),
    }))
}

/// Charge the app for its burn and for `copied` bytes, one fuel each, and
/// lend at most `most` of the rest to a part.
fn charge_and_lend(
    store: &mut impl wasmtime::AsContextMut<Data = ComponentState>,
    copied: usize,
    most: u64,
) -> u64 {
    let Some(bucket) = store.as_context().data().fuel_bucket.clone() else {
        return most;
    };
    settle_guest_burn(&bucket, store);
    let mut slot = bucket.lock().expect("fuel");
    slot.charge_host(copied as u64);
    let part = slot.lend_part(most);
    if let Err(name) = write_fuel(store, slot.lent) {
        slot.fault = Some(name);
    }
    part
}

/// Take one part call's share of this app's fuel and memory. The host holds
/// the `copied` bytes already, so a refused call pays for them too.
fn begin_part(
    store: &mut impl wasmtime::AsContextMut<Data = ComponentState>,
    copied: usize,
) -> V2Result<(Arc<ModuleBundle>, Arc<Semaphore>, PartRun)> {
    charge_and_lend(store, copied, 0);
    let mut context = store.as_context_mut();
    let state = context.data_mut();
    let Some((bundle, slot)) = state.modules.clone() else {
        return Err(V2BusError::Denied(
            "a verified module bundle is required".into(),
        ));
    };
    if state.book_closed() {
        return Err(V2BusError::Denied(BOOK_CLOSED.into()));
    }
    let Some(memory) = state.guest_memory.reserve_part(PART_MEMORY) else {
        return Err(V2BusError::Denied(
            "the app has no memory left to run another part".into(),
        ));
    };
    let (stop, cancel) = (state.stop_requested.clone(), state.cancel_requested.clone());
    let bucket = state.fuel_bucket.clone();
    let fuel = charge_and_lend(&mut context, 0, PART_FUEL);
    let run = PartRun {
        bucket,
        fuel,
        _memory: memory,
        stop,
        cancel,
    };
    Ok((bundle, slot, run))
}

impl v2::elastos::bus::modules::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    fn inputs(
        mut host: wasmtime::component::Access<'_, ComponentState, Self>,
    ) -> wasmtime::Result<V2Result<v2::elastos::bus::modules::BundleInputs>> {
        module_inputs(&mut host)
    }

    async fn instantiate(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        name: String,
        module: Vec<u8>,
        input: Vec<u8>,
    ) -> std::result::Result<Vec<u8>, v2::elastos::bus::types::BusError> {
        let (begun, opened, bucket, wake) = accessor.with(|mut access| {
            let copied = [name.len(), module.len(), input.len()];
            let begun = begin_part(&mut access, copied.into_iter().sum());
            let opened = charge_access(&mut access);
            let state = access.get();
            (begun, opened, state.fuel_bucket.clone(), state.wake.clone())
        });
        let _guard = arm_host_wait(opened, &bucket);
        let (bundle, slot, run) = begun?;
        let (stop, cancel) = (run.stop.clone(), run.cancel.clone());
        let mut call = std::pin::pin!(async {
            tokio::select! {
                biased;
                () = wait_for_flag(&stop, &cancel, &wake) => {
                    Err(V2BusError::Denied(BOOK_CLOSED.into()))
                }
                result = super::module_instantiate::verify_and_run(
                    bundle, slot, run, name, module, input,
                ) => result,
            }
        });
        let mut waited = false;
        let result = std::future::poll_fn(|context| {
            let polled = std::future::Future::poll(call.as_mut(), context);
            waited |= polled.is_pending();
            polled
        })
        .await;
        if let (Some(bucket), Ok(answer)) = (&bucket, &result) {
            let copied = answer.len() as u64;
            bucket.lock().expect("fuel").charge_host(copied);
        }
        // Both ways give the app what the part left. Only a call that waited
        // gives it a new time slice; a refusal that comes back at once does not.
        accessor.with(|mut access| {
            if waited {
                release_access(&mut access);
            } else if let Some(bucket) = &bucket {
                settle_guest_burn(bucket, &mut access);
            }
        });
        result
    }
}

fn present_error(err: crate::providers::bus2_ui::PresentError) -> V2BusError {
    match err {
        crate::providers::bus2_ui::PresentError::Invalid(message) => V2BusError::Invalid(message),
        crate::providers::bus2_ui::PresentError::Denied(message) => V2BusError::Denied(message),
    }
}

/// The product stop for a v2 read stream. A spent use still delivers its
/// bytes. Revoke, eviction, expiry, a closed book, a guest stop, or a
/// cancelled call ends the stream.
pub(crate) fn v2_read_stopped(
    stop_requested: &AtomicBool,
    cancel_requested: &AtomicBool,
    grants: &Mutex<crate::providers::bus2_ui::GrantBook>,
    grant: &str,
) -> bool {
    stop_requested.load(Ordering::Acquire)
        || cancel_requested.load(Ordering::Acquire)
        || grants
            .lock()
            .expect("grant book")
            .blocks_presented_image(grant)
}

/// Host-only prefix. The guest stream carries the bytes after it.
/// A launch document and every other bus message omit it, so reading
/// them does not free a selector slot.
const SELECTOR_TAG: &[u8] = b"\x1eela-selector\x1e";

fn selector_event(body: Vec<u8>) -> v2::elastos::bus::types::Event {
    let mut tagged = Vec::with_capacity(SELECTOR_TAG.len() + body.len());
    tagged.extend_from_slice(SELECTOR_TAG);
    tagged.extend(body);
    v2::elastos::bus::types::Event::Message(tagged)
}

fn guest_selector(event: v2::elastos::bus::types::Event) -> (v2::elastos::bus::types::Event, bool) {
    match event {
        v2::elastos::bus::types::Event::Message(bytes) => match bytes.strip_prefix(SELECTOR_TAG) {
            Some(body) => (v2::elastos::bus::types::Event::Message(body.to_vec()), true),
            None => (v2::elastos::bus::types::Event::Message(bytes), false),
        },
        other => (other, false),
    }
}

/// A delivered `grant-revoked` marks that grant. The picture in the stored
/// frame becomes a named empty place. The other blocks stay.
fn note_delivered_event(
    book: &Mutex<crate::providers::bus2_ui::GrantBook>,
    frames: &Mutex<HashMap<String, StoredFrame>>,
    capsule_id: &str,
    event: &v2::elastos::bus::types::Event,
) {
    let v2::elastos::bus::types::Event::GrantRevoked(id) = event else {
        return;
    };
    book.lock().expect("grant book").revoke(id);
    blank_named(frames, capsule_id, id);
}

fn blank_named(frames: &Mutex<HashMap<String, StoredFrame>>, capsule_id: &str, grant: &str) {
    let mut frames = frames.lock().expect("frames");
    if let Some(stored) = frames.get_mut(capsule_id) {
        let had_media = stored.frame.has_live_media();
        crate::providers::bus2_ui::blank_grant(&mut stored.frame, grant);
        if had_media && !stored.frame.has_live_media() {
            MEDIA_FRAME_CHANGED.notify_waiters();
        }
    }
}

// The UI packages have the same blocks and share frame and grant checks.
macro_rules! ui_blocks {
    ($ui:ident) => {
        impl $ui::Host for ComponentState {}
        impl $ui::HostWithStore<ComponentState> for HasSelf<ComponentState> {
            async fn present(
                accessor: &wasmtime::component::Accessor<ComponentState, Self>,
                document: Vec<$ui::Block>,
            ) -> V2Result<()> {
                ComponentState::present_blocks(accessor, document, host_block).await
            }
        }

        fn host_block(block: $ui::Block) -> crate::providers::bus2_ui::Block {
            use crate::providers::bus2_ui::{Block, FrameControl, Tab};
            use $ui::Block as Guest;
            match block {
                Guest::Heading((level, spans)) => Block::Heading {
                    level,
                    spans: spans.into_iter().map(host_span).collect(),
                },
                Guest::Paragraph(spans) => Block::Paragraph {
                    spans: spans.into_iter().map(host_span).collect(),
                },
                Guest::CodeBlock(text) => Block::Code { text },
                Guest::Quote(paragraphs) => Block::Quote {
                    paragraphs: paragraphs
                        .into_iter()
                        .map(|spans| spans.into_iter().map(host_span).collect())
                        .collect(),
                },
                Guest::List((ordered, items)) => Block::List {
                    ordered,
                    items: items.into_iter().map(host_item).collect(),
                },
                Guest::Choice(choice) => host_choice(choice),
                Guest::Table(table) => Block::Table(table.headers, table.rows),
                Guest::Card(card) => Block::Card(card.title, card.body),
                Guest::StatusBadge(badge) => Block::StatusBadge(badge.label, badge.state),
                Guest::Tabs(tabs) => Block::Tabs {
                    tabs: tabs
                        .into_iter()
                        .map(|tab| Tab {
                            spans: tab.label.into_iter().map(host_span).collect(),
                            content: tab.content.into_iter().map(host_span).collect(),
                            selection: tab.selection.map(|control| FrameControl {
                                action: control.action,
                                grant: control.grant,
                                disabled: false,
                            }),
                        })
                        .collect(),
                },
                Guest::FilePickerIntent(button) => Block::FilePickerIntent {
                    action: button.action,
                    spans: button.label.into_iter().map(host_span).collect(),
                    grant: button.grant,
                    disabled: false,
                },
                Guest::ModalConfirm(confirm) => Block::ModalConfirm {
                    spans: confirm.opener.label.into_iter().map(host_span).collect(),
                    prompt: confirm.prompt.into_iter().map(host_span).collect(),
                    control: FrameControl {
                        action: confirm.opener.action,
                        grant: confirm.opener.grant,
                        disabled: false,
                    },
                },
                Guest::Composer(composer) => Block::Composer {
                    action: composer.action,
                    spans: composer.label.into_iter().map(host_span).collect(),
                    grant: composer.grant,
                    disabled: false,
                },
                Guest::Button(button) => Block::Button {
                    action: button.action,
                    spans: button.label.into_iter().map(host_span).collect(),
                    grant: button.grant,
                    disabled: false,
                },
                Guest::Rule => Block::Rule,
                Guest::MediaSurface(surface) => Block::MediaSurface {
                    grant: surface.grant,
                    alt: surface.alt,
                    resource: String::new(),
                    media: None,
                },
                Guest::Image(image) => Block::Image {
                    grant: image.grant,
                    alt: image.alt,
                    resource: String::new(),
                    empty: false,
                },
            }
        }

        fn host_choice(choice: $ui::Choice) -> Block {
            use $ui::ChoiceState;
            Block::Choice {
                action: choice.control.action,
                spans: choice.control.label.into_iter().map(host_span).collect(),
                grant: choice.control.grant,
                disabled: false,
                state: match choice.state {
                    ChoiceState::Toggle(checked) => Choice::Toggle(checked),
                    ChoiceState::Select(select) => Choice::Select {
                        options: select.options,
                        selected: select.selected,
                    },
                },
            }
        }

        fn host_span(span: $ui::Span) -> crate::providers::bus2_ui::Span {
            use crate::providers::bus2_ui::Span as Host;
            use $ui::Span as Guest;
            match span {
                Guest::Plain(text) => Host::Plain(text),
                Guest::Strong(text) => Host::Strong(text),
                Guest::Emphasis(text) => Host::Emphasis(text),
                Guest::Code(text) => Host::Code(text),
            }
        }

        fn host_item(item: $ui::Item) -> crate::providers::bus2_ui::Item {
            use crate::providers::bus2_ui::Item as Host;
            use $ui::Item as Guest;
            match item {
                Guest::Spans(spans) => Host::Spans(spans.into_iter().map(host_span).collect()),
                Guest::Blocks(blocks) => {
                    Host::Blocks(blocks.into_iter().map(host_nested).collect())
                }
            }
        }

        fn host_nested(block: $ui::Nested) -> crate::providers::bus2_ui::Block {
            use crate::providers::bus2_ui::{Block, Item};
            use $ui::Nested as Guest;
            match block {
                Guest::Heading((level, spans)) => Block::Heading {
                    level,
                    spans: spans.into_iter().map(host_span).collect(),
                },
                Guest::Paragraph(spans) => Block::Paragraph {
                    spans: spans.into_iter().map(host_span).collect(),
                },
                Guest::CodeBlock(text) => Block::Code { text },
                Guest::Quote(paragraphs) => Block::Quote {
                    paragraphs: paragraphs
                        .into_iter()
                        .map(|spans| spans.into_iter().map(host_span).collect())
                        .collect(),
                },
                Guest::List((ordered, items)) => Block::List {
                    ordered,
                    items: items
                        .into_iter()
                        .map(|spans| Item::Spans(spans.into_iter().map(host_span).collect()))
                        .collect(),
                },
                Guest::Choice(choice) => host_choice(choice),
                Guest::Composer(composer) => Block::Composer {
                    action: composer.action,
                    spans: composer.label.into_iter().map(host_span).collect(),
                    grant: composer.grant,
                    disabled: false,
                },
                Guest::Button(button) => Block::Button {
                    action: button.action,
                    spans: button.label.into_iter().map(host_span).collect(),
                    grant: button.grant,
                    disabled: false,
                },
                Guest::Rule => Block::Rule,
                Guest::Image(image) => Block::Image {
                    grant: image.grant,
                    alt: image.alt,
                    resource: String::new(),
                    empty: false,
                },
            }
        }
    };
}

use v2::elastos::bus::ui as legacy_ui;
ui_blocks!(legacy_ui);

mod pinned_ui {
    use super::modular::elastos::ui::ui;
    use super::{Block, Choice, ComponentState, HasSelf, V2Result};
    ui_blocks!(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::bus2_stream::ReadHold;

    /// The two-kind view that rows from before typed blocks are written in.
    /// A one-span plain paragraph is text. A shown picture is an image. A
    /// named empty place is neither: it shows no picture.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum FrameNode {
        Text(String),
        Image { grant: String, resource: String },
    }

    fn view(nodes: &[Block]) -> Vec<FrameNode> {
        nodes
            .iter()
            .filter_map(|node| match node {
                Block::Paragraph { spans } => match spans.as_slice() {
                    [crate::providers::bus2_ui::Span::Plain(text)] => {
                        Some(FrameNode::Text(text.clone()))
                    }
                    _ => None,
                },
                Block::Image {
                    grant,
                    resource,
                    empty: false,
                    ..
                } => Some(FrameNode::Image {
                    grant: grant.clone(),
                    resource: resource.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    fn blocks(nodes: Vec<FrameNode>) -> Vec<Block> {
        nodes
            .into_iter()
            .map(|node| match node {
                FrameNode::Text(text) => Block::text(text),
                FrameNode::Image { grant, resource } => Block::image(grant, resource),
            })
            .collect()
    }

    /// `{"frame":[{"text":..},{"image":{"grant":..}}]}` as typed blocks.
    fn typed_doc(json: &str) -> Vec<Block> {
        let value: serde_json::Value = serde_json::from_str(json).expect("test document");
        value["frame"]
            .as_array()
            .expect("frame")
            .iter()
            .map(|node| match node["text"].as_str() {
                Some(text) => Block::text(text),
                None => Block::image(node["image"]["grant"].as_str().expect("grant"), ""),
            })
            .collect()
    }
    use std::sync::Mutex;

    fn random_store(fuel: u64) -> Store<ComponentState> {
        let mut store = Store::new(
            &quiet_v2_engine(),
            ComponentState::new(None, "random-test".into(), None),
        );
        store.set_fuel(fuel).unwrap();
        store
    }

    fn call_random_fill(store: &mut Store<ComponentState>, len: u32) -> wasmtime::Result<Vec<u8>> {
        use v2::elastos::bus::random::HostWithStore;
        use wasmtime::AsContextMut;
        HasSelf::<ComponentState>::fill(
            wasmtime::component::Access::new(store.as_context_mut(), |state| state),
            len,
        )
    }

    fn assert_random_fill(bytes: &[u8], len: usize) {
        assert_eq!(bytes.len(), len, "permitted fill is exact");
        if len >= 32 {
            assert!(
                bytes.iter().any(|&byte| byte != 0),
                "zero-filled placeholder"
            );
        }
    }

    /// A picked file is asked for by its own name, whatever is in it: a Mac
    /// writes a special space into the name of a screenshot.
    #[test]
    fn a_grant_line_names_the_picked_file_as_it_is() {
        let name = "localhost://Users/me/Shot at 9.41\u{202f}AM \"a\" \u{3000}.png";
        for spend in [false, true] {
            let line: serde_json::Value =
                serde_json::from_str(&grant_line("grant", name, spend)).unwrap();
            assert_eq!(line["request"]["uri"], name);
            assert_eq!(line["request"]["body"]["path"], name);
        }
    }

    #[test]
    fn v2_random_fill_is_exact_and_distinct() {
        let mut store = random_store(1_000_000);
        for len in [0, 1, 13, 14, 15, 32, 257, V2_RANDOM_MAX_BYTES] {
            let before = store.get_fuel().unwrap();
            let bytes = call_random_fill(&mut store, len).unwrap();
            assert_random_fill(&bytes, len as usize);
            assert_eq!(store.get_fuel().unwrap(), before - u64::from(len) - 1);
        }
        let first = call_random_fill(&mut store, 64).unwrap();
        let second = call_random_fill(&mut store, 64).unwrap();
        assert_ne!(first, second, "each call draws fresh OS randomness");
    }

    #[test]
    fn v2_random_fill_refuses_large_requests_and_traps_without_fuel() {
        let mut store = random_store(1_000_000);
        for len in [V2_RANDOM_MAX_BYTES + 1, u32::MAX] {
            let before = store.get_fuel().unwrap();
            let err = call_random_fill(&mut store, len).unwrap_err();
            assert!(err.to_string().contains("exceeds the 65536 byte limit"));
            assert_eq!(store.get_fuel().unwrap(), before);
        }
        store.set_fuel(64).unwrap();
        let err = call_random_fill(&mut store, 64).unwrap_err();
        assert_eq!(err.downcast_ref::<Trap>(), Some(&Trap::OutOfFuel));
        assert_eq!(store.get_fuel().unwrap(), 0);
        assert!(
            call_random_fill(&mut store, 0).is_err(),
            "empty calls also cost fuel"
        );
    }

    fn assert_no_uuid_metadata(bytes: &[u8]) {
        for (offset, mask, fixed) in [(6, 0xf0, 0x40), (8, 0xc0, 0x80)] {
            assert!(
                bytes
                    .chunks_exact(16)
                    .any(|chunk| chunk[offset] & mask != fixed),
                "random bytes retain UUID metadata at offset {offset}"
            );
        }
    }

    #[test]
    fn v2_random_fill_discards_uuid_metadata() {
        let mut store = random_store(100_000);
        let bytes = call_random_fill(&mut store, V2_RANDOM_MAX_BYTES).unwrap();
        assert_no_uuid_metadata(&bytes);
        let raw: Vec<_> = (0..4096)
            .flat_map(|_| uuid::Uuid::new_v4().into_bytes())
            .collect();
        assert!(std::panic::catch_unwind(|| assert_no_uuid_metadata(&raw)).is_err());
    }

    #[tokio::test]
    async fn v2_random_fill_guest_checks_bytes_refusal_and_execution_bound() {
        let engine = quiet_v2_engine();
        let source = include_str!("../../../../tests/fixtures/components/v2-random.wat");
        for (len, fuel, expected) in [
            (64, 10_000_000, "returned"),
            (65_536, 10_000_000, "returned"),
            (65_537, 100_000, "exceeds the 65536 byte limit"),
            (131_072, 100_000, "exceeds the 65536 byte limit"),
            (65_536, 10_000, ENDING_EXECUTION_BOUND),
        ] {
            let bytes = wat::parse_str(source.replace("$requested", &len.to_string())).unwrap();
            let component = Component::new(&engine, bytes).unwrap();
            let ending = drive_v2_guest(&engine, component, fuel, fuel, 100, false).await;
            assert!(
                ending.contains(expected),
                "len={len}, fuel={fuel}: {ending}"
            );
        }
    }

    #[test]
    fn v2_random_fill_settles_the_guest_bucket_without_parking() {
        let mut store = random_store(100_000);
        // Keep refill at zero for this settlement, independent of test scheduling.
        let mut bucket = super::super::fuel_bucket::FuelBucket::full(
            100_000,
            Instant::now() + Duration::from_secs(60),
        );
        bucket.window_ticks = 17;
        let bucket = Arc::new(Mutex::new(bucket));
        store.data_mut().fuel_bucket = Some(bucket.clone());
        assert_random_fill(&call_random_fill(&mut store, 64).unwrap(), 64);
        assert_eq!(store.get_fuel().unwrap(), 100_000 - 65);
        let bucket = bucket.lock().unwrap();
        assert_eq!(bucket.lent, 100_000 - 65);
        assert_eq!(bucket.window_ticks, 17, "a sync call keeps the tick budget");
        assert!(!bucket.open);
        assert!(!bucket.parked);
    }

    #[test]
    fn v2_random_fill_falsifier_rejects_zero_and_short_results() {
        for bad in [vec![], vec![0; 64], vec![1; 63]] {
            assert!(std::panic::catch_unwind(|| assert_random_fill(&bad, 64)).is_err());
        }
    }

    fn module_guest(child: &[u8]) -> Vec<u8> {
        let source = include_str!("../../../../tests/fixtures/components/v2-part-call.wat");
        let bytes: String = child.iter().map(|b| format!("\\{b:02x}")).collect();
        let source = source
            .replace("PART-LENGTH", &child.len().to_string())
            .replace("PART-BYTES", &bytes);
        wat::parse_str(source).unwrap()
    }

    #[tokio::test]
    async fn modules_guest_runs_only_pinned_helper() {
        let wat = r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 16)
            (func (export "run") (param i32 i32) (result i64)
              local.get 0 local.get 0 i32.load8_u i32.const 1 i32.add i32.store8
              i64.const 0x1000000001) (@custom "marker" "x"))"#;
        let helper = wat::parse_str(wat).unwrap();
        use super::super::module_instantiate::signed;
        let certified = signed(helper.clone(), None).root;
        for (pin, tamper) in [(&certified, false), (&helper, false), (&helper, true)] {
            let mut child = pin.clone();
            if tamper {
                *child.last_mut().unwrap() ^= 1;
            }
            // In this process, and with the two workers of an installed Home.
            let worker = super::app_bus::tests::joined_and(false);
            for (provider, in_worker) in [(ComponentProvider::new(), false), (worker, true)] {
                let bundle = signed(module_guest(&child), Some(pin));
                let handle = load_v2_fixture(&provider, bundle.root.clone()).await;
                let id = &handle.id;
                provider.set_module_bundle(id, bundle).await.unwrap();
                provider.set_activation_order(id, Arc::default()).await;
                let mut resident = provider.start_resident(&handle).await.unwrap();
                let ending = if in_worker {
                    match resident.ended().await {
                        ActivationOutcome::Returned => "returned".into(),
                        ending => format!("{ending}"),
                    }
                } else {
                    v2_ending(&provider, &handle).await
                };
                if tamper {
                    let expected = "the app ended: denied: dependency hash mismatch: helper";
                    assert!(ending.ends_with(expected), "{ending}");
                } else {
                    assert_eq!(ending, "returned", "worker: {in_worker}");
                }
            }
        }
    }

    const ECHO_PART: &str = r#"(module (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) local.get 1 i64.extend_i32_u))"#;

    /// One activation: how many parts it may run at once, that calls one
    /// after another are not counted, and that fuel, not a count, ends them.
    #[tokio::test]
    async fn one_app_start_bounds_its_part_calls_by_its_own_memory_and_fuel() {
        use super::super::module_instantiate::signed;
        use v2::elastos::bus::modules::HostWithStore;
        let echo = wat::parse_str(ECHO_PART).unwrap();
        let endless = wat::parse_str(
            ECHO_PART.replace("local.get 1 i64.extend_i32_u", "(loop (br 0)) unreachable"),
        )
        .unwrap();
        let capacity = super::super::fuel_bucket::V2_BUCKET_CAPACITY;
        for part in [&echo, &endless] {
            let provider = ComponentProvider::new();
            let bucket = Arc::new(Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
                capacity,
                Instant::now(),
            )));
            let mut state = ComponentState::new(None, "parts-bound".into(), None);
            let bundle = Arc::new(signed(v2_variant(&[]), Some(part)));
            state.modules = Some((bundle, provider.compile_slot.clone()));
            state.fuel_bucket = Some(bucket.clone());
            let mut store = Store::new(&quiet_v2_engine(), state);
            store.set_fuel(capacity).unwrap();
            store
                .run_concurrent(async |accessor| {
                    let call = || {
                        <HasSelf<ComponentState> as HostWithStore<ComponentState>>::instantiate(
                            accessor,
                            "helper".into(),
                            part.clone(),
                            b"hi".to_vec(),
                        )
                    };
                    if std::ptr::eq(part, &endless) {
                        let before = bucket.lock().unwrap().lent;
                        let ended = call().await.unwrap_err();
                        let said = "the part used up the computing time its app could lend: helper";
                        assert!(matches!(ended, V2BusError::Denied(s) if s == said));
                        let after = bucket.lock().unwrap().lent;
                        assert!(after < before && after >= before / 2, "{before} {after}");
                        return;
                    }
                    let (a, b, c, d, e, f, g, h) = tokio::join!(
                        call(),
                        call(),
                        call(),
                        call(),
                        call(),
                        call(),
                        call(),
                        call()
                    );
                    for answer in [a, b, c, d, e, f, g] {
                        assert_eq!(answer.unwrap(), b"hi");
                    }
                    let said = "the app has no memory left to run another part";
                    assert!(matches!(h, Err(V2BusError::Denied(s)) if s == said));
                    for _ in 0..40 {
                        assert_eq!(call().await.unwrap(), b"hi");
                    }
                })
                .await
                .unwrap();
        }
    }

    /// Stopping the app ends the part it is waiting for. Asking for no more
    /// memory is slow and costs little fuel, so this part runs long by itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_an_app_ends_the_part_it_runs() {
        use super::super::module_instantiate::{signed, time_alone};
        let part = wat::parse_str(ECHO_PART.replace(
            "local.get 1 i64.extend_i32_u",
            "(loop (drop (memory.grow (i32.const 0))) (br 0)) unreachable",
        ))
        .unwrap();
        let alone = time_alone(&part);
        assert!(alone > Duration::from_millis(400), "{alone:?}");
        let provider = ComponentProvider::new();
        let bundle = signed(module_guest(&part), Some(&part));
        let handle = load_v2_fixture(&provider, bundle.root.clone()).await;
        provider
            .set_module_bundle(&handle.id, bundle)
            .await
            .unwrap();
        let held = provider.instances.read().await[&handle.id]
            .bundle
            .clone()
            .unwrap();
        let _resident = provider.start_resident(&handle).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !held.has_compiled() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the part starts");
        tokio::time::sleep(alone / 8).await;
        // Other apps can compile while this part runs.
        assert_eq!(provider.compile_slot.available_permits(), 1);
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 1);
        assert!(provider.endings.read().await.get(&handle.id).is_none());
        // The part's own thread holds this too, until its call has ended.
        let held = {
            let weak = Arc::downgrade(&held);
            drop(held);
            weak
        };
        let told = Instant::now();
        // The part ends by the stop alone. The grace is 20 ms in this build.
        cooperative_stop(&provider, &handle, provider.stop(&handle)).await;
        let took = told.elapsed();
        assert!(took < alone / 2, "stopping took {took:?}; alone {alone:?}");
        assert_eq!(v2_ending(&provider, &handle).await, "stopped");
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
        assert!(held.upgrade().is_none(), "the part's thread is still there");
    }

    #[tokio::test]
    async fn modules_attach_before_start() {
        use super::super::module_instantiate::signed;
        let bundle = || signed(v2_variant(&[]), Some(b"abc"));
        let b = Arc::new(bundle());
        let p = ComponentProvider::new();
        let id = load_v2_fixture(&p, b.root.clone()).await.id;
        let mut state = ComponentState::new(None, id.0.clone(), None);
        state.modules = Some((b.clone(), p.compile_slot.clone()));
        // The call costs what it copies. One fuel short, it copies nothing.
        let cost = b.input_bytes() + 1;
        let mut store = Store::new(&quiet_v2_engine(), state);
        store.set_fuel(cost - 1).unwrap();
        let ended = module_inputs(&mut store).err().unwrap();
        assert!(matches!(
            ended.downcast_ref::<Trap>(),
            Some(Trap::OutOfFuel)
        ));
        assert_eq!(store.get_fuel().unwrap(), 0);
        store.set_fuel(cost + 5).unwrap();
        let inputs = module_inputs(&mut store).unwrap().unwrap();
        assert_eq!(store.get_fuel().unwrap(), 5);
        assert_eq!(inputs.root, b.root);
        assert_eq!(inputs.trusted_creators, b.trusted_creators);
        assert_eq!(inputs.dependencies[0].name, "helper");
        assert_eq!(inputs.dependencies[0].bytes, b"abc");
        let other = signed(v2_variant(&[]), None);
        let err = p.set_module_bundle(&id, other).await.unwrap_err();
        assert!(err.to_string().ends_with("module bundle root mismatch"));
        let loading = (true, CapsuleStatus::Loading);
        for (starting, status) in [loading, (false, CapsuleStatus::Running)] {
            let mut entries = p.instances.write().await;
            let e = entries.get_mut(&id).unwrap();
            assert!(e.bundle.is_none());
            e.starting = starting;
            e.status = status;
            drop(entries);
            let err = p.set_module_bundle(&id, bundle()).await.unwrap_err();
            assert!(err.to_string().ends_with("module bundle is in use"));
        }
    }

    #[tokio::test]
    async fn modules_require_a_bundle() {
        use v2::elastos::bus::modules::HostWithStore;

        let mut store = Store::new(
            &quiet_v2_engine(),
            ComponentState::new(None, "modules-stub".into(), None),
        );
        store.set_fuel(1_000_000).expect("fuel");
        let inputs = module_inputs(&mut store).unwrap();
        assert!(matches!(inputs, Err(V2BusError::NotFound(s)) if s == "module bundle is missing"));
        let instantiate = store
            .run_concurrent(async |accessor| {
                <HasSelf<ComponentState> as HostWithStore<ComponentState>>::instantiate(
                    accessor,
                    "helper".into(),
                    b"module-bytes".to_vec(),
                    b"kit2-probe".to_vec(),
                )
                .await
            })
            .await
            .expect("the hostcall returns a bus result")
            .expect_err("missing bundle");
        assert!(
            matches!(instantiate, V2BusError::Denied(s) if s == "a verified module bundle is required")
        );
    }

    /// An app cannot use refused calls to make the host copy for nothing: it
    /// pays for the bytes, and a refusal gives it no new time slice.
    #[tokio::test]
    async fn a_refused_part_call_costs_what_it_copied() {
        use super::super::module_instantiate::signed;
        use crate::providers::fuel_bucket::{FuelBucket, V2_BUCKET_REFILL_PER_SEC};
        use v2::elastos::bus::modules::HostWithStore;
        const BYTES: u64 = 1_000_000;
        let bundle = Arc::new(signed(v2_variant(&[]), Some(b"abc")));
        let parts = Some((bundle, Arc::new(Semaphore::new(1))));
        let long = "x".repeat(BYTES as usize);
        let unknown = "dependency not declared in signed module record";
        for (modules, memory, name, why) in [
            (
                None,
                true,
                "",
                "a verified module bundle is required".into(),
            ),
            (
                parts.clone(),
                false,
                "",
                "the app has no memory left to run another part".into(),
            ),
            (parts.clone(), true, "other", format!("{unknown}: other")),
            (
                parts.clone(),
                true,
                &long,
                format!("{unknown}: {long:.128}"),
            ),
            (
                parts,
                true,
                "helper",
                "dependency hash mismatch: helper".to_string(),
            ),
        ] {
            let mut state = ComponentState::new(None, "refused".into(), None);
            state.modules = modules;
            let shares = std::iter::from_fn(|| state.guest_memory.reserve_part(PART_MEMORY));
            let _held: Vec<_> = shares.take(if memory { 0 } else { 8 }).collect();
            let began = Instant::now();
            let bucket = FuelBucket::full(5 * BYTES / 2, began);
            let bucket = Arc::new(Mutex::new(bucket));
            state.fuel_bucket = Some(bucket.clone());
            let mut store = Store::new(&quiet_v2_engine(), state);
            store.set_fuel(5 * BYTES / 2).unwrap();
            for left in [3 * BYTES / 2, BYTES / 2, 0] {
                let refused = store
                    .run_concurrent(async |accessor| {
                        <HasSelf<ComponentState> as HostWithStore<ComponentState>>::instantiate(
                            accessor,
                            name.into(),
                            vec![0; BYTES as usize - name.len()],
                            vec![],
                        )
                        .await
                    })
                    .await
                    .unwrap();
                assert!(matches!(refused, Err(V2BusError::Denied(s)) if s == why));
                // The app itself can use all that is left, and nothing more.
                let rest = store.get_fuel().unwrap();
                let slot = bucket.lock().unwrap();
                assert_eq!(rest, slot.lent, "{why}");
                assert!(slot.host_arm.is_none(), "{why}: a new time slice");
                assert!(!slot.open);
                let refill = rest.checked_sub(left).expect(&why) as f64;
                let most = V2_BUCKET_REFILL_PER_SEC as f64 * began.elapsed().as_secs_f64();
                assert!(refill <= most, "{why}: {refill} over {most}");
            }
        }
    }

    /// An app that repeats a refused call for ever is ended by its own fuel:
    /// one without parts, and one whose own memory leaves no room for a part.
    #[tokio::test]
    async fn an_app_that_repeats_refused_part_calls_runs_out_of_fuel() {
        use super::super::module_instantiate::signed;
        const CALL: &str = "i32.const 0 i32.const 64 call $request local.tee $code";
        // A refusal is there at once, and its words are put in the same place.
        const REPEAT: &str = "(loop $again i32.const 4096 global.set $heap
            i32.const 0 i32.const 64 call $request
            i32.const 15 i32.and i32.const 2 i32.eq br_if $again)
            i32.const 0 local.tee $code";
        let source = include_str!("../../../../tests/fixtures/components/v2-part-call.wat");
        assert_eq!(source.matches(CALL).count(), 1);
        let pages = r#"(memory (export "memory") 1)"#;
        assert_eq!(source.matches(pages).count(), 1);
        for (size, with_parts) in [(300, false), (1_800, true)] {
            let source = source
                .replace(CALL, REPEAT)
                .replace(pages, &pages.replace('1', &size.to_string()))
                .replace("PART-LENGTH", "16777216")
                .replace("PART-BYTES", "");
            let provider = ComponentProvider::new();
            let bundle = signed(wat::parse_str(source).unwrap(), Some(b"abc"));
            let handle = load_v2_fixture(&provider, bundle.root.clone()).await;
            if with_parts {
                let id = &handle.id;
                provider.set_module_bundle(id, bundle).await.unwrap();
            }
            // The time an installed Home gives, so that fuel is what ends it.
            // Each call costs what it costs there, and the app has a tenth of
            // the fuel. An installed Home ends such an app in a tenth of a
            // second. A test build copies a call's bytes one by one, so there
            // the full fuel is half a minute of work on a slower machine.
            let mut entries = provider.instances.write().await;
            let app = entries.get_mut(&handle.id).unwrap();
            app.test_max_ticks = V2_EPOCH_TICKS;
            app.v2_fuel = super::super::fuel_bucket::V2_BUCKET_CAPACITY / 10;
            drop(entries);
            let mut resident = provider.start_resident(&handle).await.unwrap();
            let ended = tokio::time::timeout(Duration::from_secs(60), resident.ended()).await;
            let ended = format!("{:?}", ended.expect("the app is ended"));
            assert!(ended.contains(ENDING_EXECUTION_BOUND), "{ended}");
        }
    }

    /// Linux counts the tasks in this directory. A missing directory is the
    /// macOS path, which uses `ps -M` instead.
    fn task_threads(dir: &std::path::Path) -> Option<usize> {
        let count = std::fs::read_dir(dir)
            .ok()?
            .filter(|entry| entry.is_ok())
            .count();
        (count > 0).then_some(count)
    }

    #[test]
    fn linux_task_dir_counts_threads() {
        assert!(task_threads(std::path::Path::new("/no/such/task/dir")).is_none());
        let here = std::env::current_dir().expect("cwd");
        assert!(task_threads(&here).unwrap() > 0);
    }

    /// A poll that blocks the worker runs past the deadline and still returns.
    /// A poll that yields is cut, and the answer is `timeout`.
    #[tokio::test]
    async fn a_blocking_host_call_is_not_cut_by_the_deadline() {
        let blocking: super::BridgeHostcallAsync = std::sync::Arc::new(|_, _, _| {
            Box::pin(async {
                std::thread::sleep(Duration::from_millis(80));
                Ok("kept".to_string())
            })
        });
        let started = Instant::now();
        let kept = super::test_bridge(Some(blocking), None, Duration::from_millis(20)).await;
        assert!(started.elapsed() >= Duration::from_millis(80));
        assert_eq!(kept.unwrap(), "kept");
        // The paused clock goes from timer to timer, so the shorter one is
        // first however late this thread comes back to them.
        tokio::time::pause();
        let yielding: super::BridgeHostcallAsync = std::sync::Arc::new(|_, _, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok("cut".to_string())
            })
        });
        let cut = super::test_bridge(Some(yielding), None, Duration::from_millis(20)).await;
        assert_eq!(cut.unwrap_err(), "timeout");
    }

    fn json_line(line: &str) -> serde_json::Value {
        serde_json::from_str(line).expect("captured bridge line must be JSON")
    }

    /// A component holding one core module with one memory of one page.
    /// `shared` marks the memory shared, which only the threads proposal allows.
    fn component_with_memory(shared: bool) -> Vec<u8> {
        let limits = if shared { 0x03 } else { 0x01 }; // has a maximum, and shared
        let memory_section = [0x05, 0x04, 0x01, limits, 0x01, 0x01];
        let module = [b"\0asm\x01\0\0\0".as_slice(), &memory_section].concat();
        let mut component = b"\0asm\x0d\0\x01\0".to_vec();
        component.extend([0x01, module.len() as u8]); // a core module section
        component.extend(module);
        component
    }

    #[test]
    fn every_load_shares_one_engine() {
        let first = ComponentProvider::engine().expect("component engine");
        let second = ComponentProvider::engine().expect("component engine");
        assert!(
            Engine::same(&first, &second),
            "each load must compile on the one process engine"
        );
    }

    #[test]
    fn engine_refuses_a_threads_module() {
        let engine = ComponentProvider::engine().expect("component engine");
        Component::new(&engine, component_with_memory(false))
            .expect("the same component with an unshared memory compiles");
        let err = Component::new(&engine, component_with_memory(true))
            .expect_err("a shared memory needs the threads proposal, which is off");
        assert!(format!("{err:?}").contains("threads"), "{err:?}");
    }

    #[test]
    fn v1_engine_stays_synchronous_and_v2_engine_accepts_async() {
        let bytes = wat::parse_str(
            r#"(component
                (type $body (stream u8))
                (type $accept (func async (param "body" $body)))
                (import "accept" (func (type $accept))))"#,
        )
        .expect("async component fixture");
        let v1 = ComponentProvider::engine().expect("v1 engine");
        let v2 = ComponentProvider::v2_engine().expect("v2 engine");
        assert!(
            !Engine::same(&v1, &v2),
            "Bus versions need separate engines"
        );
        assert!(
            Component::new(&v1, &bytes).is_err(),
            "v1 must refuse component-model async"
        );
        Component::new(&v2, &bytes).expect("v2 accepts component-model async");
        assert!(!v1.get_concurrency_support(), "v1 stays synchronous");
        assert!(v2.get_concurrency_support(), "v2 supports concurrency");
    }

    #[test]
    fn v2_engine_keeps_v1_limits() {
        let v1 = ComponentProvider::engine().expect("v1 engine");
        let v2 = ComponentProvider::v2_engine().expect("v2 engine");
        assert!(v1.get_consume_fuel(), "v1 fuel stays on");
        assert!(v2.get_consume_fuel(), "v2 fuel stays on");
        assert!(v1.get_epoch_interruption(), "v1 epoch stays on");
        assert!(v2.get_epoch_interruption(), "v2 epoch stays on");
        assert_eq!(
            v1.get_wasm_features() ^ v2.get_wasm_features(),
            WasmFeatures::CM_ASYNC,
            "v2 enables only its component-model async features beyond v1"
        );
        assert_eq!(
            v2.get_max_wasm_stack(),
            512 * 1024,
            "a v2 guest's own recursion traps inside the named wasm stack"
        );
    }

    /// WIT `ui.present` takes a flat `list<u8>`. This is the other recursion a
    /// guest can drive: its own calls. The wasm stack traps them.
    #[test]
    fn v2_guest_recursion_traps_inside_the_wasm_stack() {
        let engine = ComponentProvider::v2_engine().expect("v2 engine");
        let bytes = wat::parse_str(
            r#"(module (func $again call $again) (func (export "go") call $again))"#,
        )
        .expect("recursive wat");
        let module = wasmtime::Module::new(&engine, &bytes).expect("recursive module");
        let mut store = wasmtime::Store::new(&engine, ());
        store.set_fuel(1_000_000_000).expect("fuel");
        store.set_epoch_deadline(1_000_000);
        let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instance");
        let go = instance
            .get_typed_func::<(), ()>(&mut store, "go")
            .expect("go");
        let err = go.call(&mut store, ()).expect_err("recursion traps");
        let text = format!("{err:?}");
        assert!(
            text.contains("stack"),
            "recursive guest traps inside the wasm stack, got {text}"
        );
    }

    /// A v1 component whose core module loops for ever: in `run`, or with
    /// `at_start` in its start function. `spin: false` gives the same
    /// component with no loop.
    fn lifecycle_component(spin: bool, at_start: bool) -> Component {
        let engine = ComponentProvider::engine().expect("component engine");
        Component::new(&engine, lifecycle_component_bytes(spin, at_start)).expect("compiles")
    }

    fn lifecycle_component_bytes(spin: bool, at_start: bool) -> Vec<u8> {
        let start = if spin && at_start {
            "(start $spin)"
        } else {
            ""
        };
        let run = if spin && !at_start {
            "(call $spin)"
        } else {
            ""
        };
        let text = format!(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func $spin (loop $again (br $again)))
                (func (export "run") (result i32) {run} (i32.const 0))
                {start})
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#
        );
        wat::parse_str(text).expect("component text")
    }

    /// An activation with the given time limit and fuel that never runs out,
    /// so that only the deadline can end a loop.
    /// The committed Bus v1 conformance capsule: its folder and its manifest.
    fn component_fixture() -> (std::path::PathBuf, CapsuleManifest) {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/components/bus-v1");
        let manifest =
            serde_json::from_slice(&std::fs::read(path.join("capsule.json")).unwrap()).unwrap();
        (path, manifest)
    }

    #[tokio::test]
    async fn provider_accepts_a_v2_contract_with_the_v2_engine() {
        let provider = ComponentProvider::new();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        manifest.validate().unwrap();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = provider.load_admitted(bytes, manifest).await.unwrap();
        let instances = provider.instances.read().await;
        assert!(Engine::same(
            &instances[&handle.id].execution.local().0,
            &ComponentProvider::v2_engine().unwrap()
        ));
        drop(instances);
        provider.stop(&handle).await.unwrap();
        assert!(provider.instances.read().await.is_empty());
    }

    /// Direct provider loads skip the server import check. A modular
    /// manifest with a Bus v1 binary must fail closed here, not run as v1.
    pub(super) fn modular_manifest(pins: &[&str]) -> CapsuleManifest {
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = None;
        manifest.wit_world_sha256 = None;
        for id in pins {
            let digest = elastos_common::wit_interface_sha256(id).unwrap();
            manifest.wit_interfaces.insert(id.to_string(), digest);
        }
        manifest.validate().unwrap();
        manifest
    }

    /// The same guest under the names of the pinned packages.
    fn pinned_names(wat: &str) -> Vec<u8> {
        let wat = wat
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0");
        wat::parse_str(wat).unwrap()
    }

    /// The guest reports what it reads. Linking the runtime interface as an
    /// empty instance, or answering with the legacy name, fails this test.
    #[tokio::test]
    async fn a_pinned_guest_reads_its_own_contract_name() {
        let guest = include_str!("../../../../tests/fixtures/components/v2-context.wat");
        let optional_cid = "i32.const 272 call $optional";
        assert!(guest.contains(optional_cid));
        let with_abi = format!("i32.const 256 call $string call $pipe {optional_cid}");
        let guest = pinned_names(&guest.replacen(optional_cid, &with_abi, 1));
        let worker = super::app_bus::tests::joined_and(true);
        for provider in [ComponentProvider::new(), worker] {
            let manifest = modular_manifest(&["elastos:core@0.1"]);
            let load = provider.load_checked(guest.clone(), manifest, false);
            let handle = load.await.unwrap();
            provider.start(&handle).await.unwrap();
            provider
                .deliver_grant_revoked(&handle.id, "context-probe")
                .await
                .unwrap();
            let ending = v2_ending(&provider, &handle).await;
            let id = &handle.id.0;
            let expected = format!("elastos:core@0.1.0|-|{id}|{id}|");
            assert!(ending.contains(&expected), "{ending}");
        }
    }

    /// Dropping the grant lookup, or accepting a write grant, fails this.
    #[test]
    fn an_app_attaches_only_what_it_may_read() {
        let state = ComponentState::new(None, "app".into(), None);
        let photo = "localhost://WebSpaces/Photos/a.png".to_string();
        let note = "localhost://WebSpaces/Notes/a.md".to_string();
        {
            let mut grants = state.grants.lock().unwrap();
            grants.hold("photos", "localhost://WebSpaces/Photos/*", "read");
            grants.hold("notes", "localhost://WebSpaces/Notes/*", "write");
        }
        assert!(state.may_read_attachments(&[]));
        let photo = std::slice::from_ref(&photo);
        assert!(state.may_read_attachments(photo));
        assert!(!state.may_read_attachments(&[note]));
        state.grants.lock().unwrap().revoke("photos");
        assert!(!state.may_read_attachments(photo));
    }

    /// The generic call reaches no backend that has its own interface, in
    /// either Bus generation and whatever grant the app holds.
    #[test]
    fn the_generic_call_refuses_a_backend_with_its_own_interface() {
        let calls = Arc::new(Mutex::new(0));
        let seen = calls.clone();
        let hostcall: BridgeHostcall = Arc::new(move |_, _, _| {
            *seen.lock().unwrap() += 1;
            Err("the bridge was called".into())
        });
        let mut state = ComponentState::new(Some(hostcall), "app".into(), None);
        for resource in [
            MESSAGING_SEND_URI,
            MESSAGING_NEXT_EVENT_URI,
            "elastos://messaging",
            "elastos://Messaging/inbox/send",
            "elastos://ui/present",
        ] {
            let grants = state.grants.clone();
            grants.lock().unwrap().hold("held", resource, "message");
            let mut request = v2::elastos::bus::types::InvokeRequest {
                resource: resource.into(),
                operation: "send".into(),
                grant: Some("held".into()),
                params: b"{}".to_vec(),
            };
            let v2 = state.provider_invoke_grant(&request);
            assert!(matches!(v2, Err(V2BusError::Denied(why)) if why == OWN_INTERFACE));
            request.operation = "read".into();
            let read = state.begin_read(&request, false).map(|_| ());
            assert!(matches!(read, Err(V2BusError::Denied(why)) if why == OWN_INTERFACE));
            let v1 = elastos::bus::providers::Host::invoke(
                &mut state,
                elastos::bus::types::InvokeRequest {
                    resource: resource.into(),
                    operation: "send".into(),
                    grant: Some("held".into()),
                    body: b"{}".to_vec(),
                },
            );
            assert!(
                matches!(v1, Err(elastos::bus::types::BusError::Denied(why)) if why == OWN_INTERFACE)
            );
        }
        assert_eq!(*calls.lock().unwrap(), 0);
        for resource in ["elastos://object/stat", "elastos://did/get_did"] {
            assert!(!elastos_common::localhost::has_own_interface(resource));
        }
    }

    /// A bridge that took the call and gave no answer leaves the message on
    /// its way. One that never ran it, or an app that stops, does not.
    #[test]
    fn a_call_without_an_answer_may_have_arrived() {
        for (raw, on_its_way) in [
            (Err("timeout"), true),
            (Err("panicked"), true),
            (Err("stopped"), false),
            (Err("component bridge is not configured"), false),
            (Ok("{}"), false),
        ] {
            let raw = raw.map(str::to_string).map_err(str::to_string);
            assert_eq!(broke_off_on_its_way(&raw), on_its_way, "{raw:?}");
        }
    }

    /// Messaging links only under its own pin, and so do the app's parts.
    #[tokio::test]
    async fn messaging_and_parts_need_their_pin() {
        let guest = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
        for (pin, interface) in [
            ("elastos:messaging@0.1", "elastos:messaging/inbox@0.1.0"),
            ("elastos:modules@0.1", "elastos:modules/modules@0.1.0"),
        ] {
            let import = format!(r#"(component (import "{interface}" (instance))"#);
            let bytes = pinned_names(&guest.replacen("(component", &import, 1));
            let provider = ComponentProvider::new();
            let core = modular_manifest(&["elastos:core@0.1"]);
            let refused = provider.load_checked(bytes.clone(), core, false).await;
            let expected = format!("component import {interface} is not pinned");
            assert!(matches!(refused, Err(ElastosError::InvalidManifest(why)) if why == expected));
            let both = modular_manifest(&["elastos:core@0.1", pin]);
            provider.load_checked(bytes, both, false).await.unwrap();
        }
    }

    #[tokio::test]
    async fn provider_refuses_modular_manifest_before_v1_load() {
        let provider = ComponentProvider::new();
        let (path, mut manifest) = component_fixture();
        let core = elastos_common::wit_interface_sha256("elastos:core@0.1").expect("core pin");
        manifest.bus_contract = None;
        manifest.wit_world_sha256 = None;
        manifest
            .wit_interfaces
            .insert("elastos:core@0.1".into(), core);
        manifest.validate().unwrap();
        assert!(manifest.is_modular_bus());
        let bytes = std::fs::read(path.join(&manifest.entrypoint)).unwrap();
        let guest = include_str!("../../../../tests/fixtures/components/v2-resident.wat")
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0");
        let runtime = r#"(component (import "elastos:core/runtime@0.1.0" (instance))"#;
        let guest = guest.replace("(component", runtime);
        let ui = r#"(component (import "elastos:ui/ui@0.2.0" (instance))"#;
        let extra = wat::parse_str(guest.replace("(component", ui)).unwrap();
        let core = wat::parse_str(guest).unwrap();
        let mut m = manifest.clone();
        for wasm in [core, extra.clone()] {
            let loaded = provider.load_checked(wasm, m.clone(), false).await;
            assert!(loaded.is_ok(), "{loaded:?}");
            let handle = loaded.unwrap();
            let mut resident = provider.start_resident(&handle).await.unwrap();
            provider.stop(&handle).await.unwrap();
            assert_eq!(resident.ended().await, ActivationOutcome::Stopped);
            let id = "elastos:ui@0.2";
            if !m.wit_interfaces.contains_key(id) {
                let attempt = provider.load_checked(extra.clone(), m.clone(), false).await;
                let expected = "component import elastos:ui/ui@0.2.0 is not pinned";
                assert!(matches!(attempt, Err(ElastosError::InvalidManifest(s)) if s == expected));
                m.wit_interfaces
                    .insert(id.into(), elastos_common::wit_interface_sha256(id).unwrap());
            }
        }
        let expected = "component must export elastos:core/lifecycle@0.1.0";

        let err = provider
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ElastosError::InvalidManifest(ref message) if message == expected),
            "{err}"
        );

        let err = provider
            .load_admitted_sealed(bytes, manifest.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ElastosError::InvalidManifest(ref message) if message == expected),
            "{err}"
        );

        let err = provider.load(&path, manifest).await.unwrap_err();
        assert!(
            matches!(err, ElastosError::InvalidManifest(ref message) if message == expected),
            "{err}"
        );
        assert!(provider.instances.read().await.is_empty());
    }

    /// The person allowed these apps to know who they are.
    async fn allow_identity(provider: &ComponentProvider, apps: [&CapsuleHandle; 2]) {
        let instances = provider.instances.read().await;
        for app in apps {
            let mut book = instances[&app.id].grants.lock().expect("grant book");
            let name = elastos_common::localhost::PERSON_IDENTITY_URI;
            assert!(book.hold("identity", name, "read"));
        }
    }

    /// An agent's program knows its own identity. A person's app has asked for
    /// nothing here, so it does not know the person's.
    #[tokio::test]
    async fn an_agents_program_knows_its_own_identity_and_a_persons_app_asks() {
        for (is_the_agent, knows) in [(true, Some("did:key:own")), (false, None)] {
            let provider = ComponentProvider::new();
            let app = load_v2_fixture(&provider, v2_variant(&[])).await;
            provider
                .set_launch_context(
                    &app.id,
                    None,
                    None,
                    Some("did:key:own".into()),
                    is_the_agent,
                )
                .await
                .unwrap();
            provider.start(&app).await.unwrap();
            let entries = provider.instances.read().await;
            let seen = entries[&app.id].observed_context.clone().unwrap().3;
            assert_eq!(seen.as_deref(), knows);
        }
    }

    #[tokio::test]
    async fn v2_launch_context_is_isolated_and_detects_a_copied_identity() {
        for copy_identity in [false, true] {
            let provider = ComponentProvider::new();
            let bytes = v2_variant(&[]);
            let first = load_v2_fixture(&provider, bytes.clone()).await;
            let second = load_v2_fixture(&provider, bytes).await;
            let device = Some("did:key:existing-device".to_string());
            let did = |cid: &str| Some(format!("did:key:{cid}"));
            let same = "a person or an agent cannot have this computer's identity";
            for (bad, message) in [
                ("did:key:existing-device", same),
                (" ", "the DID does not start with did:"),
                ("did:key:", "the DID has no id after its method"),
            ] {
                let result = provider
                    .set_launch_context(&first.id, None, device.clone(), Some(bad.into()), false)
                    .await;
                assert!(matches!(result, Err(ElastosError::Compute(reason)) if reason == message));
            }
            let mut expected = Vec::new();
            for (handle, cid) in [(&first, "cid-first"), (&second, "cid-second")] {
                provider
                    .set_bridge_principal(&handle.id, Some("same-owner".into()))
                    .await;
                provider
                    .set_launch_context(
                        &handle.id,
                        Some(cid.into()),
                        device.clone(),
                        did(cid),
                        false,
                    )
                    .await
                    .unwrap();
                let id = handle.id.0.clone();
                expected.push((Some(cid.to_owned()), id, device.clone(), did(cid)));
            }
            allow_identity(&provider, [&first, &second]).await;
            assert_ne!(first.id, second.id);
            if copy_identity {
                let mut entries = provider.instances.write().await;
                let copied = entries[&first.id].launch.clone();
                entries.get_mut(&second.id).unwrap().launch = copied;
            }
            provider.start(&first).await.unwrap();
            provider.start(&second).await.unwrap();
            let observed = {
                let entries = provider.instances.read().await;
                [&first, &second]
                    .map(|handle| entries[&handle.id].observed_context.clone().unwrap())
            };
            // The same equality check rejects CID/session state copied from A to B.
            let isolation = std::panic::catch_unwind(|| assert_eq!(observed.as_slice(), expected));
            assert_eq!(isolation.is_err(), copy_identity);
            assert_eq!(observed[0], expected[0]);
            assert!(provider
                .set_launch_context(&first.id, None, None, None, false)
                .await
                .is_err());
            provider.stop(&first).await.unwrap();
            provider.stop(&second).await.unwrap();

            // Repeat the isolation check with actual guest-observed bytes. This
            // path imports both interfaces and returns across Wasmtime's ABI.
            let bytes = wat::parse_str(include_str!(
                "../../../../tests/fixtures/components/v2-context.wat"
            ))
            .unwrap();
            let first = load_v2_fixture(&provider, bytes.clone()).await;
            let second = load_v2_fixture(&provider, bytes).await;
            for (handle, cid) in [(&first, "cid-first"), (&second, "cid-second")] {
                provider
                    .set_launch_context(
                        &handle.id,
                        Some(cid.into()),
                        device.clone(),
                        did(cid),
                        false,
                    )
                    .await
                    .unwrap();
            }
            allow_identity(&provider, [&first, &second]).await;
            let expected = [&first, &second].map(|handle| handle.id.0.clone());
            if copy_identity {
                let mut entries = provider.instances.write().await;
                let copied = entries[&first.id].launch.clone();
                entries.get_mut(&second.id).unwrap().launch = copied;
            }
            let mut observed = Vec::new();
            for handle in [&first, &second] {
                provider.start(handle).await.unwrap();
            }
            for handle in [&first, &second] {
                provider
                    .deliver_grant_revoked(&handle.id, "context-probe")
                    .await
                    .unwrap();
            }
            for handle in [&first, &second] {
                observed.push(v2_ending(&provider, handle).await);
            }
            for (index, handle) in [&first, &second].into_iter().enumerate() {
                let report = format!(
                    "cid-{0}|did:key:cid-{0}|{1}|{2}|{3}",
                    if index == 0 { "first" } else { "second" },
                    handle.id.0,
                    expected[index],
                    device.as_deref().unwrap()
                );
                assert_eq!(
                    observed[index].contains(&report),
                    !(copy_identity && index == 1),
                    "guest report: {}",
                    observed[index]
                );
            }
            if copy_identity {
                let copied = format!(
                    "cid-first|did:key:cid-first|{}|{}|{}",
                    second.id.0,
                    first.id.0,
                    device.as_deref().unwrap()
                );
                assert!(
                    observed[1].contains(&copied),
                    "guest report: {}",
                    observed[1]
                );
            }
            provider.stop(&first).await.unwrap();
            provider.stop(&second).await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_launch_selectors_are_bounded_for_a_stalled_guest() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .publish_gate = Some(gate.clone());
        let provider = Arc::new(provider);
        let starting = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.start(&handle).await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("the guest is held before it can read");
        for i in 0..9u8 {
            let result = provider
                .deliver_launch_selector(&handle.id, "person:stalled", vec![i])
                .await;
            assert_eq!(result.is_ok(), i < 8, "selector {i}");
        }
        gate.open();
        starting.await.expect("start task").expect("start");
        provider.stop(&handle).await.expect("stop");
    }

    /// A launch document is also a Message. Reading it must not free a selector slot.
    #[tokio::test]
    async fn v2_selector_bound_counts_only_selector_messages() {
        let provider = ComponentProvider::new();
        let source = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
        let rewrite = |wat: &str, from: &str, to: &str| -> String {
            assert!(
                wat.contains(from),
                "fixture edit removed the selector instrumentation anchor: {from}"
            );
            let next = wat.replacen(from, to, 1);
            assert_ne!(next, wat, "selector instrumentation missed: {from}");
            next
        };
        let source = rewrite(
            source,
            "    ;; A blocked async read",
            r#"
    (global $out (mut i32) (i32.const 4096))
    (func $observe (result i32)
      i32.const 128 i32.load8_u i32.const 2 i32.eq
      if
        global.get $out i32.const 77 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
        global.get $out i32.const 132 i32.load i32.const 136 i32.load memory.copy
        global.get $out i32.const 136 i32.load i32.add global.set $out
        global.get $out i32.const 124 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
        i32.const 1 i32.const 0 i32.const 4096
        global.get $out i32.const 4096 i32.sub call $done
        i32.const 1 return
      end
      i32.const 0)
    ;; A blocked async read"#,
        );
        let source = rewrite(
            &source,
            "local.get $code i32.const 15 i32.and i32.eqz br_if $again)",
            "local.get $code i32.const 15 i32.and i32.eqz\n        if\n          call $observe if i32.const 0 return end\n          br $again\n        end)",
        );
        let source = rewrite(
            &source,
            "call $next return",
            "call $observe if i32.const 0 return end call $next return",
        );
        assert_eq!(source.matches("call $observe").count(), 2);
        let uri = "localhost://home/Documents/note.md";
        let handle = load_v2_fixture(&provider, wat::parse_str(&source).unwrap()).await;
        provider
            .set_launch_document(&handle.id, uri.into())
            .await
            .unwrap();
        for byte in 0..8u8 {
            provider
                .deliver_launch_selector(&handle.id, "person:bound", vec![byte])
                .await
                .expect("eight selectors fit");
        }
        let queued = provider.instances.read().await[&handle.id]
            .queued_selectors
            .clone();
        assert_eq!(queued.load(Ordering::Relaxed), 8);
        let ninth = provider
            .deliver_launch_selector(&handle.id, "person:bound", vec![9])
            .await;
        assert!(ninth.is_err(), "nine unread selectors were accepted");
        provider.start_resident(&handle).await.unwrap();
        let ending = v2_ending(&provider, &handle).await;
        let expected = format!("M{uri}|");
        assert!(
            ending.ends_with(&format!("denied: {expected}")),
            "the guest did not report the launch document: {ending}"
        );
        assert_eq!(
            queued.load(Ordering::Relaxed),
            8,
            "a launch document must not free a selector slot"
        );
    }

    #[tokio::test]
    async fn deliver_launch_selector_refuses_a_different_principal() {
        let (provider, state, _rx) = press_fixture().await;
        let id = CapsuleId::new(&state.capsule_id);
        provider
            .set_bridge_principal(&id, Some("person:a".into()))
            .await;
        let wrong = provider
            .deliver_launch_selector(&id, "person:b", b"{}".to_vec())
            .await;
        assert!(
            matches!(wrong, Err(ElastosError::Compute(ref reason)) if reason == "launch selector refused"),
            "a selector for another person was not a refusal: {wrong:?}"
        );
        provider
            .deliver_launch_selector(&id, "person:a", b"{}".to_vec())
            .await
            .expect("the bound person");
        let (provider, state, _rx) = press_fixture().await;
        let id = CapsuleId::new(&state.capsule_id);
        provider
            .deliver_launch_selector(&id, "person:a", b"{}".to_vec())
            .await
            .expect("the first caller names the person");
        let second = provider
            .deliver_launch_selector(&id, "person:b", b"{}".to_vec())
            .await;
        assert!(
            matches!(second, Err(ElastosError::Compute(ref reason)) if reason == "launch selector refused"),
            "a second person reused the activation: {second:?}"
        );
        provider.testing_close_selector_grants(&id).await;
        let closed = provider
            .deliver_launch_selector(&id, "person:a", b"{}".to_vec())
            .await;
        assert!(
            matches!(closed, Err(ElastosError::Compute(ref reason)) if reason == "launch selector unavailable"),
            "a closed grant book was not an unavailable resident: {closed:?}"
        );
    }

    #[tokio::test]
    async fn deliver_launch_selector_refuses_an_activation_bound_to_no_principal() {
        let (provider, state, _rx) = press_fixture().await;
        let id = CapsuleId::new(&state.capsule_id);
        provider.set_bridge_principal(&id, None).await;
        let bound = provider
            .deliver_launch_selector(&id, "person:a", b"{}".to_vec())
            .await;
        assert!(
            matches!(bound, Err(ElastosError::Compute(ref reason)) if reason == "launch selector refused"),
            "an activation bound to no principal accepted a selector: {bound:?}"
        );
    }

    #[tokio::test]
    async fn deliver_launch_selector_refuses_an_empty_principal_and_a_non_v2_manifest() {
        let (provider, state, _rx) = press_fixture().await;
        let id = CapsuleId::new(&state.capsule_id);
        let empty = provider
            .deliver_launch_selector(&id, "", b"{}".to_vec())
            .await;
        assert!(
            matches!(empty, Err(ElastosError::Compute(ref reason)) if reason == "launch selector refused"),
            "an empty principal was not a refusal: {empty:?}"
        );
        let provider = ComponentProvider::new();
        let (path, manifest) = component_fixture();
        let bytes = std::fs::read(path.join(&manifest.entrypoint)).expect("v1 entrypoint");
        let handle = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("v1 load");
        let manifest_refusal = provider
            .deliver_launch_selector(&handle.id, "person:a", b"{}".to_vec())
            .await;
        assert!(
            matches!(
                manifest_refusal,
                Err(ElastosError::Compute(ref reason)) if reason == "launch selector refused"
            ),
            "a non-v2 manifest was not a refusal: {manifest_refusal:?}"
        );
    }

    /// The Wasm guest reports every Message in stream order, then ends on a
    /// grant-revoked marker. This exercises the same stream the Documents guest reads.
    #[tokio::test]
    async fn v2_launch_document_is_the_first_message_exactly_once() {
        for document in [Some("localhost://home/Documents/note.md"), None] {
            let provider = ComponentProvider::new();
            let source = include_str!("../../../../tests/fixtures/components/v2-resident.wat")
                .replace(
                    "    ;; A blocked async read",
                    r#"    (global $out (mut i32) (i32.const 4096))
    (func $observe (result i32)
      i32.const 128 i32.load8_u i32.const 2 i32.eq
      if
        global.get $out i32.const 77 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
        global.get $out i32.const 132 i32.load i32.const 136 i32.load memory.copy
        global.get $out i32.const 136 i32.load i32.add global.set $out
        global.get $out i32.const 124 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
      end
      i32.const 128 i32.load8_u i32.const 3 i32.eq
      if
        i32.const 1 i32.const 0 i32.const 4096
        global.get $out i32.const 4096 i32.sub call $done
        i32.const 1 return
      end
      i32.const 0)
    ;; A blocked async read"#,
                )
                .replace(
                    "        local.get $code i32.const 15 i32.and i32.eqz br_if $again)",
                    r#"        local.get $code i32.const 15 i32.and i32.eqz
        if
          call $observe if i32.const 0 return end
          br $again
        end)"#,
                )
                .replace(
                    "          call $next return",
                    "          call $observe if i32.const 0 return end call $next return",
                );
            let mut handle = load_v2_fixture(&provider, wat::parse_str(source).unwrap()).await;
            // Raw caller arguments are not the authorized launch selection.
            handle.args = vec!["localhost://home/Documents/unapproved.md".into()];
            if let Some(uri) = document {
                provider
                    .set_launch_document(&handle.id, uri.into())
                    .await
                    .unwrap();
            }
            provider.start_resident(&handle).await.unwrap();
            assert!(provider
                .set_launch_document(&handle.id, "late".into())
                .await
                .is_err());
            let sender = provider.instances.read().await[&handle.id]
                .events
                .clone()
                .unwrap();
            sender
                .send(v2::elastos::bus::types::Event::Message(b"later".to_vec()))
                .unwrap();
            sender
                .send(v2::elastos::bus::types::Event::GrantRevoked("end".into()))
                .unwrap();
            let ending = v2_ending(&provider, &handle).await;
            let expected =
                document.map_or_else(|| "Mlater|".to_string(), |uri| format!("M{uri}|Mlater|"));
            assert!(
                ending.ends_with(&format!("denied: {expected}")),
                "guest report: {ending}"
            );
            if let Some(uri) = document {
                assert_eq!(
                    ending.matches(&format!("M{uri}|")).count(),
                    1,
                    "guest report: {ending}"
                );
            }
            assert!(!ending.contains("unapproved"), "guest report: {ending}");
            provider.stop(&handle).await.unwrap();
        }
    }

    // Keep the 2 s join bound. Only cooperative tests skip the 20 ms abort
    // race. Abort on unwind so a broken close cannot strand a worker.
    async fn cooperative_stop(
        provider: &ComponentProvider,
        handle: &CapsuleHandle,
        stop: impl std::future::Future<Output = Result<()>>,
    ) {
        struct AbortOnFailure(tokio::task::AbortHandle);
        impl Drop for AbortOnFailure {
            fn drop(&mut self) {
                if !self.0.is_finished() {
                    self.0.abort();
                }
            }
        }
        let (join, task) = {
            let entries = provider.instances.read().await;
            let guest = &entries[&handle.id];
            (guest.join.clone().unwrap(), guest.task.clone().unwrap())
        };
        let _cleanup = AbortOnFailure(task);
        join.join_on_exit.set(AtomicBool::new(true)).unwrap();
        stop.await.expect("cooperative Stop");
        assert!(join.finished(), "Stop returned before the worker joined");
        let armed = join.join_on_exit.get().expect("cooperative join");
        assert!(!armed.load(Ordering::Acquire), "join skipped");
        assert!(!join.is_aborted(), "cooperative Stop aborted the guest");
        assert!(!provider.instances.read().await.contains_key(&handle.id));
    }

    #[tokio::test]
    async fn v2_guest_returns_stopped_when_the_events_stream_closes() {
        let provider = ComponentProvider::new();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = provider.load_admitted(bytes, manifest).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), provider.start(&handle))
            .await
            .unwrap()
            .unwrap();
        v2_pending_read(&provider, &handle).await;
        assert_eq!(
            provider.status(&handle).await.unwrap(),
            CapsuleStatus::Running
        );
        assert!(!provider.endings.read().await.contains_key(&handle.id));
        cooperative_stop(&provider, &handle, provider.stop(&handle)).await;
        assert_eq!(v2_ending(&provider, &handle).await, "stopped");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn p213_resident_interface_preserves_end() {
        async fn end(
            provider: &ComponentProvider,
            handle: &CapsuleHandle,
            stop: bool,
        ) -> ActivationOutcome {
            let facade: &dyn ResidentLifecycle = provider;
            // The 5 s lifecycle watchdog encloses the provider's 2 s join.
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut activation = facade.start_resident(handle).await.unwrap();
                if stop {
                    cooperative_stop(provider, handle, facade.stop_resident(handle)).await;
                }
                activation.ended().await
            })
            .await
            .expect("resident lifecycle must settle")
        }

        let provider = ComponentProvider::new();
        let run = "local.get $stream global.set $events\n      call $new global.set $set\n      call $next";
        let returned = load_v2_fixture(
            &provider,
            v2_variant(&[(
                run,
                "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0",
            )]),
        )
        .await;
        assert_eq!(
            end(&provider, &returned, false).await,
            ActivationOutcome::Returned
        );

        drop(provider);
        let provider = ComponentProvider::new();
        let trapped = load_v2_fixture(&provider, v2_variant(&[(run, "unreachable")])).await;
        assert!(matches!(
            end(&provider, &trapped, false).await,
            ActivationOutcome::Trapped(message) if !message.is_empty()
        ));

        drop(provider);
        let provider = ComponentProvider::new();
        let stopped = load_v2_fixture(&provider, v2_variant(&[])).await;
        assert_eq!(
            end(&provider, &stopped, true).await,
            ActivationOutcome::Stopped
        );
    }

    fn v2_variant(changes: &[(&str, &str)]) -> Vec<u8> {
        let mut source =
            include_str!("../../../../tests/fixtures/components/v2-resident.wat").to_string();
        for (from, to) in changes {
            assert!(source.contains(from), "WAT variant must replace guest code");
            source = source.replacen(from, to, 1);
        }
        wat::parse_str(source).unwrap()
    }

    async fn load_v2_fixture(provider: &ComponentProvider, bytes: Vec<u8>) -> CapsuleHandle {
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        provider.load_admitted(bytes, manifest).await.unwrap()
    }

    #[tokio::test]
    async fn v2_ui_fixtures_load_with_the_admitted_shape() {
        for source in [
            include_str!("../../../../tests/fixtures/components/v2-present.wat"),
            include_str!("../../../../tests/fixtures/components/v2-present-loop.wat"),
            include_str!("../../../../tests/fixtures/components/v2-journey.wat"),
        ] {
            let provider = ComponentProvider::new();
            let bytes = wat::parse_str(source).unwrap();
            Component::from_binary(&ComponentProvider::v2_engine().unwrap(), &bytes)
                .unwrap_or_else(|err| panic!("UI fixture compiles: {err:#}"));
            let handle = load_v2_fixture(&provider, bytes).await;
            provider.start(&handle).await.unwrap();
            provider.stop(&handle).await.unwrap();
        }
    }

    async fn v2_ending(provider: &ComponentProvider, handle: &CapsuleHandle) -> String {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("v2 task must end within the test bound")
    }

    async fn v2_pending_read(provider: &ComponentProvider, handle: &CapsuleHandle) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if provider.instances.read().await[&handle.id]
                    .pending_read
                    .load(Ordering::Acquire)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("guest must enter its events read before stop");
    }

    #[tokio::test]
    async fn v2_stream_wait_outlives_v1_deadline() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        tokio::time::timeout(Duration::from_secs(2), provider.start(&handle))
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(COMPONENT_RUN_DEADLINE + Duration::from_millis(150)).await;
        assert_eq!(
            provider.status(&handle).await.unwrap(),
            CapsuleStatus::Running
        );
        cooperative_stop(&provider, &handle, provider.stop(&handle)).await;
        assert_eq!(v2_ending(&provider, &handle).await, "stopped");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_ignore_close_is_interrupted_at_the_stop_deadline() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "local.get $event i32.const 2 i32.eq\n      if",
            "(loop $ignore br $ignore)\n      local.get $event i32.const 2 i32.eq\n      if",
        )]);
        // Stop cancellation must beat the 30-tick execution budget.
        in_time(Duration::from_millis(180), async || {
            let handle = load_v2_fixture(&provider, bytes.clone()).await;
            only_stop_ends(&provider, &handle).await;
            provider.start(&handle).await.unwrap();
            v2_pending_read(&provider, &handle).await;
            let stopped_at = Instant::now();
            provider.stop(&handle).await.unwrap();
            assert_eq!(v2_ending(&provider, &handle).await, ENDING_STOP_DEADLINE);
            let took = stopped_at.elapsed();
            assert!(took >= V2_STOP_GRACE);
            assert!(provider.instances.read().await.is_empty());
            took
        })
        .await;
    }

    /// A Stop that is late is late in every run. One during which this test
    /// lost its processor is not, so the best of ten has to keep the limit.
    async fn in_time(limit: Duration, mut run: impl AsyncFnMut() -> Duration) {
        let mut late = Vec::new();
        for _ in 0..10 {
            let took = run().await;
            if took < limit {
                return;
            }
            late.push(took);
        }
        panic!("later than {limit:?} every time: {late:?}");
    }

    /// The tick limit of an installed Home. With the short one of the tests a
    /// spinning guest can be over before a test on a loaded machine stops it.
    async fn only_stop_ends(provider: &ComponentProvider, handle: &CapsuleHandle) {
        let mut entries = provider.instances.write().await;
        entries.get_mut(&handle.id).expect("loaded").test_max_ticks = V2_EPOCH_TICKS;
    }

    /// Stop's grace used to be a task on the caller's runtime. Dropping that
    /// runtime left a guest that ignores the closed stream running.
    #[test]
    fn v2_ignore_close_is_gone_when_the_caller_runtime_drops() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = v2_variant(&[(
            "local.get $event i32.const 2 i32.eq\n      if",
            "(loop $ignore br $ignore)\n      local.get $event i32.const 2 i32.eq\n      if",
        )]);
        // Shorter than the 30-tick execution budget, so a guest that merely
        // runs out of ticks does not pass this row. A guest that is still
        // running is so in every run.
        let bound = V2_STOP_GRACE + Duration::from_millis(80);
        let gone_in_time = || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let handle = rt.block_on(async {
                let handle = load_v2_fixture(&provider, bytes.clone()).await;
                only_stop_ends(&provider, &handle).await;
                provider.start(&handle).await.unwrap();
                v2_pending_read(&provider, &handle).await;
                tokio::time::timeout(Duration::from_secs(2), async {
                    while provider.threads_live.load(Ordering::Acquire) == 0 {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("the guest thread starts");
                handle
            });
            let started = Instant::now();
            rt.block_on(provider.stop(&handle)).unwrap();
            drop(rt);
            while provider.threads_live.load(Ordering::Acquire) != 0 {
                if started.elapsed() >= bound {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            started.elapsed() < bound
        };
        assert!(
            (0..10).any(|_| gone_in_time()),
            "a guest that ignores the closed stream is still running"
        );
    }

    /// A new provider uses the production ceiling. Changing that ceiling, or
    /// selecting another value in `new`, fails this test.
    #[test]
    fn v2_resident_production_cap_is_the_provider_default() {
        let provider = ComponentProvider::new();
        assert_eq!(provider.v2_resident_cap, 16);
        assert_eq!(provider.v2_resident_cap, V2_RESIDENT_CAP_PRODUCTION);
    }

    /// Sixteen residents is the production ceiling: more than the old cap of
    /// eight, with headroom, and a start at that ceiling is refused.
    #[test]
    fn v2_resident_production_cap_covers_headroom_and_refuses_overflow() {
        let cap = V2_RESIDENT_CAP_PRODUCTION;
        assert_eq!(cap, 16);
        assert!(cap > 8);
        assert!(!v2_resident_start_refused(8, cap));
        assert!(!v2_resident_start_refused(cap - 1, cap));
        assert!(v2_resident_start_refused(cap, cap));
        assert!(v2_resident_start_refused(cap + 1, cap));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_default_provider_runs_nine_residents() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let mut guests = Vec::new();
        for _ in 0..9 {
            let guest = load_v2_fixture(&provider, bytes.clone()).await;
            provider.start(&guest).await.unwrap();
            guests.push(guest);
        }
        for guest in &guests {
            assert_eq!(
                provider.status(guest).await.unwrap(),
                CapsuleStatus::Running
            );
        }
        for guest in guests {
            provider.stop(&guest).await.unwrap();
        }
    }

    /// Two residents may run. The next start is refused, and the refusal names the cap.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_resident_cap_is_refused_by_name() {
        let provider = ComponentProvider::new().with_resident_cap(2);
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let first = load_v2_fixture(&provider, bytes.clone()).await;
        let second = load_v2_fixture(&provider, bytes.clone()).await;
        let third = load_v2_fixture(&provider, bytes).await;
        provider.start(&first).await.unwrap();
        provider.start(&second).await.unwrap();
        let err = provider.start(&third).await.unwrap_err().to_string();
        assert!(
            err.contains("v2 resident cap"),
            "the refusal names the cap, got {err}"
        );
        provider.stop(&first).await.unwrap();
        provider.start(&third).await.unwrap();
        provider.stop(&second).await.unwrap();
        provider.stop(&third).await.unwrap();
    }

    /// A stop keeps the slot until the worker joins, so a third start is refused
    /// while the first guest is still inside its host wait.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_a_stopping_guest_still_occupies_the_cap() {
        let provider = Arc::new(ComponentProvider::new().with_resident_cap(2));
        let gate = TestGate::new();
        let held = gate.clone();
        provider.set_bus_hostcall(Arc::new(move |_line, _, _| {
            held.wait();
            Err("the guest is stopped".into())
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let waits = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-read-stream.wat"
        ))
        .unwrap();
        let first = load_v2_fixture(&provider, waits).await;
        hold_note_grant(&provider.instances.read().await[&first.id].grants);
        let second = load_v2_fixture(&provider, bytes.clone()).await;
        let third = load_v2_fixture(&provider, bytes).await;
        provider.start(&first).await.unwrap();
        provider.start(&second).await.unwrap();
        let entered = gate.clone();
        tokio::task::spawn_blocking(move || entered.entered())
            .await
            .expect("the guest enters the host call");
        let stopping = {
            let provider = provider.clone();
            let first = first.clone();
            tokio::spawn(async move { provider.stop(&first).await.unwrap() })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if provider.status(&first).await.unwrap() == CapsuleStatus::Stopping {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stop says stopping while the worker has not joined");
        let refused = provider.start(&third).await;
        gate.open();
        let err = refused.unwrap_err().to_string();
        assert!(err.contains("v2 resident cap"), "{err}");
        stopping.await.unwrap();
        provider.start(&third).await.unwrap();
        provider.stop(&second).await.unwrap();
        provider.stop(&third).await.unwrap();
    }

    /// Two stops at once, and a retry after "still running", leave the slot
    /// and the worker in place while the guest is inside a host call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_two_stops_keep_the_slot_until_the_worker_joins() {
        let provider = Arc::new(ComponentProvider::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = release.clone();
        provider.set_bus_hostcall(Arc::new(move |_line, _, _| {
            let _ = entered_tx.send(());
            let (lock, cv) = &*gate;
            let mut open = lock.lock().expect("release");
            while !*open {
                open = cv.wait(open).expect("release");
            }
            Ok(serde_json::json!({
                "id": 1,
                "response": {
                    "type": "resource_result",
                    "result": { "status": "ok", "data": { "content": "ok", "size": 2 } },
                    "audit": "read-1"
                }
            })
            .to_string())
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-read-stream.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        {
            let mut entries = provider.instances.write().await;
            let instance = entries.get_mut(&handle.id).unwrap();
            instance.join_bound = Duration::from_millis(40);
            hold_note_grant(&instance.grants);
        }
        provider.start(&handle).await.unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the guest enters the host call");
        let first = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.stop(&handle).await })
        };
        let second = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.stop(&handle).await })
        };
        let (one, two) = tokio::join!(first, second);
        for result in [one.unwrap(), two.unwrap()] {
            let err = result.expect_err("a stop during the host call does not free the worker");
            assert!(
                err.to_string().contains("still running"),
                "later stop waits on the same join, got {err}"
            );
        }
        {
            let instances = provider.instances.read().await;
            let slot = instances
                .get(&handle.id)
                .expect("the slot stays until joined");
            assert_eq!(slot.status, CapsuleStatus::Stopping);
            assert!(slot.join.is_some(), "one join owns the worker");
            assert!(slot.worker.is_none(), "the handle lives in that join");
        }
        assert!(
            provider.threads_live.load(Ordering::Acquire) >= 1,
            "the worker, and the memory it holds, is still alive"
        );
        let again = provider.stop(&handle).await.unwrap_err().to_string();
        assert!(
            again.contains("still running"),
            "a retry after still running does not free the slot, got {again}"
        );
        assert!(provider.instances.read().await.contains_key(&handle.id));
        {
            let (lock, cv) = &*release;
            *lock.lock().expect("release") = true;
            cv.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match provider.stop(&handle).await {
                Ok(()) => break,
                Err(err) if err.to_string().contains("still running") => {
                    assert!(
                        Instant::now() < deadline,
                        "the worker did not join after the host call returned"
                    );
                }
                Err(err) => panic!("stop after the host call: {err}"),
            }
        }
        assert!(provider.instances.read().await.is_empty());
        let quiet = Instant::now() + Duration::from_secs(2);
        while provider.threads_live.load(Ordering::Acquire) != 0 {
            assert!(Instant::now() < quiet, "the worker did not leave");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A worker that joins after both stop windows still holds its slot.
    /// The frame and the book are already gone. The next launch removes the
    /// slot, so a new guest fits the cap.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_a_late_join_then_launch_fits_the_cap() {
        let provider = Arc::new(ComponentProvider::new());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = release.clone();
        provider.set_bus_hostcall(Arc::new(move |_line, _, _| {
            let _ = entered_tx.send(());
            let (lock, cv) = &*gate;
            let mut open = lock.lock().expect("release");
            while !*open {
                open = cv.wait(open).expect("release");
            }
            Ok(serde_json::json!({
                "id": 1,
                "response": {
                    "type": "resource_result",
                    "result": { "status": "ok", "data": { "content": "ok", "size": 2 } },
                    "audit": "read-1"
                }
            })
            .to_string())
        }));
        let blocked = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-read-stream.wat"
        ))
        .unwrap();
        let resident = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let first = load_v2_fixture(&provider, blocked).await;
        {
            let mut entries = provider.instances.write().await;
            let instance = entries.get_mut(&first.id).unwrap();
            instance.join_bound = Duration::from_millis(40);
            hold_note_grant(&instance.grants);
        }
        provider.start(&first).await.unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the guest enters the host call");
        let second = load_v2_fixture(&provider, resident.clone()).await;
        provider.start(&second).await.unwrap();
        provider.testing_store_v2_frame(
            &first.id.0,
            None,
            blocks(vec![FrameNode::Text("late".into())]),
        );
        let err = provider.stop(&first).await.unwrap_err().to_string();
        assert!(
            err.contains("still running"),
            "the first stop window leaves the entry, got {err}"
        );
        provider.forget_instance(&first.id).await;
        {
            let instances = provider.instances.read().await;
            let slot = instances
                .get(&first.id)
                .expect("both stop windows left the entry");
            assert_eq!(slot.status, CapsuleStatus::Stopping);
            assert!(
                slot.join.as_ref().is_some_and(|join| !join.finished()),
                "the worker has not joined yet"
            );
        }
        assert!(
            provider
                .host_state
                .frames
                .lock()
                .expect("frames")
                .get(&first.id.0)
                .is_none(),
            "the frame is cleared before the join wait"
        );
        {
            let (lock, cv) = &*release;
            *lock.lock().expect("release") = true;
            cv.notify_all();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let done = provider
                .instances
                .read()
                .await
                .get(&first.id)
                .and_then(|instance| instance.join.as_ref().map(|join| join.finished()))
                .unwrap_or(false);
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the worker did not join after the host call returned"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            provider.instances.read().await.contains_key(&first.id),
            "a joined worker stays until the next status, stop, list, or launch"
        );
        assert!(
            provider
                .host_state
                .frames
                .lock()
                .expect("frames")
                .get(&first.id.0)
                .is_none(),
            "the frame stays gone while the slot waits for the next launch"
        );
        let third = load_v2_fixture(&provider, resident).await;
        provider
            .start(&third)
            .await
            .expect("a late join leaves a slot for the next launch");
        assert!(
            !provider.instances.read().await.contains_key(&first.id),
            "launch removes the joined entry"
        );
        assert!(
            provider
                .host_state
                .frames
                .lock()
                .expect("frames")
                .get(&first.id.0)
                .is_none(),
            "launch removes that entry's frame"
        );
        assert!(provider.instances.read().await.contains_key(&second.id));
        assert!(provider.instances.read().await.contains_key(&third.id));
        provider.stop(&second).await.unwrap();
        provider.stop(&third).await.unwrap();
    }

    /// The owner thread is not spawned. Stop joins the worker on its caller
    /// and the slot is free.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_join_owner_that_cannot_spawn_joins_inline() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider.start(&handle).await.unwrap();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .refuse_join_owner = true;
        provider
            .stop(&handle)
            .await
            .expect("a join-owner that cannot be spawned joins on the caller");
        assert!(
            provider.instances.read().await.is_empty(),
            "the inline join frees the slot"
        );
        assert_eq!(
            provider.threads_live.load(Ordering::Acquire),
            0,
            "the worker was joined"
        );
    }

    /// Revoke, revoke-all, and activation end change the book before any poll.
    #[tokio::test]
    async fn v2_revoke_denies_present_and_read_before_the_guest_polls() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let book = provider
            .instances
            .read()
            .await
            .get(&handle.id)
            .unwrap()
            .grants
            .clone();
        book.lock().unwrap().hold("g1", "file", "read");
        book.lock().unwrap().hold("g2", "file", "read");
        provider.host_state.frames.lock().unwrap().insert(
            handle.id.0.clone(),
            StoredFrame {
                revision: 0,
                pressed: HashSet::new(),
                principal: None,
                frame: crate::providers::bus2_ui::Frame {
                    revision: 0,
                    nodes: blocks(vec![FrameNode::Image {
                        grant: "g1".into(),
                        resource: "file".into(),
                    }]),
                },
            },
        );
        provider
            .deliver_grant_revoked(&handle.id, "g1")
            .await
            .unwrap();
        provider
            .deliver_grant_revoked(&handle.id, "g2")
            .await
            .unwrap();
        assert!(book.lock().unwrap().blocks_read("g1"));
        assert!(book.lock().unwrap().blocks_read("g2"));
        let stored = provider
            .host_state
            .frames
            .lock()
            .unwrap()
            .get(&handle.id.0)
            .cloned()
            .expect("the document stays");
        match &stored.frame.nodes[0] {
            Block::Image {
                empty: true,
                resource,
                ..
            } => assert_eq!(resource, "file"),
            other => panic!("the picture becomes a named empty place, got {other:?}"),
        }
        let called = Arc::new(AtomicBool::new(false));
        let seen = called.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |_, _, _| {
                seen.store(true, Ordering::Release);
                Ok(String::new())
            })),
            handle.id.0.clone(),
            None,
        );
        state.grants = book.clone();
        let present = crate::providers::bus2_ui::present_blocks(
            vec![Block::image("g1", "file")],
            &book.lock().unwrap(),
            0,
        );
        assert!(present.is_err(), "{present:?}");
        let mut request = read_request(8);
        request.grant = Some("g1".into());
        let read = state.windowed_read(&request, false);
        assert!(read.is_err(), "{read:?}");
        assert!(
            !called.load(Ordering::Acquire),
            "a closed grant must not reach the bridge"
        );
        book.lock().unwrap().clear();
        assert!(book.lock().unwrap().blocks_read("later"));
        let present = crate::providers::bus2_ui::present_blocks(
            vec![Block::text("still")],
            &book.lock().unwrap(),
            0,
        );
        assert!(
            present.is_err(),
            "activation end closes present, got {present:?}"
        );
    }

    /// Prints the measured burn. The bucket bound is the constant property test.
    #[ignore = "prints the measured burn; the bucket bound is the constant property test"]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_bucket_matches_two_seconds_of_the_shipped_busy_loop() {
        const SAMPLE: u64 = 50_000_000;
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        {
            let mut entries = provider.instances.write().await;
            let instance = entries.get_mut(&handle.id).unwrap();
            instance.v2_fuel = SAMPLE;
            instance.test_max_ticks = 1_000_000;
        }
        let started = Instant::now();
        provider.start(&handle).await.unwrap();
        let ending = tokio::time::timeout(Duration::from_secs(60), v2_ending(&provider, &handle))
            .await
            .expect("the busy loop ends")
            .to_string();
        let elapsed = started.elapsed().as_secs_f64();
        assert!(
            ending.contains(ENDING_EXECUTION_BOUND),
            "{ending} after {elapsed:.3}s"
        );
        let rate = SAMPLE as f64 / elapsed;
        let seconds = crate::providers::fuel_bucket::V2_BUCKET_CAPACITY as f64 / rate;
        let refill = crate::providers::fuel_bucket::V2_BUCKET_REFILL_PER_SEC;
        eprintln!(
            "calibration fuel_per_second={rate:.0} bucket_seconds={seconds:.3} refill_per_second={refill}"
        );
    }

    #[test]
    fn v2_four_memories_share_one_total() {
        let engine = quiet_v2_engine();
        let wasm = wat::parse_str(
            r#"(module
                (memory 1) (memory 1) (memory 1) (memory 1)
                (func (export "grow") (param i32) (result i32)
                    (memory.grow (local.get 0))))"#,
        )
        .expect("four memories");
        let module = wasmtime::Module::new(&engine, &wasm).expect("four memories");
        let mut store = Store::new(
            &engine,
            crate::providers::fuel_bucket::GuestMemory::default(),
        );
        store.limiter(|memory| memory);
        store.set_epoch_deadline(1_000_000);
        store.set_fuel(1_000_000).unwrap();
        let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
        let grow = instance
            .get_typed_func::<i32, i32>(&mut store, "grow")
            .unwrap();
        let grew = grow.call(&mut store, 2048).unwrap();
        assert_eq!(
            grew, -1,
            "four memories cannot grow past the one guest total"
        );
    }

    #[test]
    fn a_bridge_call_ends_at_its_deadline() {
        let slow: BridgeHostcallAsync = Arc::new(|_, _, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Ok(String::new())
            })
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("runtime");
        let err = rt
            .block_on(test_bridge(Some(slow), None, Duration::from_millis(40)))
            .expect_err("the guest must unblock");
        assert!(err.contains("timeout"), "{err}");
    }

    #[test]
    fn a_panicking_bridge_is_named_panicked() {
        let boom: BridgeHostcall = Arc::new(|_, _, _| panic!("bridge"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let err = rt
            .block_on(test_bridge(None, Some(boom), Duration::from_secs(2)))
            .expect_err("a panic must not look like success");
        assert!(err.contains("panicked"), "{err}");
        assert!(!err.contains("timeout"), "{err}");
    }

    /// The compute invoke calls this closure on the caller thread and has no
    /// 2 s cap. The thread `block_on_component_bridge` adds is the server row
    /// `v1_bridge_on_a_blocking_thread_adds_no_thread`.
    #[test]
    fn v1_read_slower_than_two_seconds_stays_on_the_caller_thread() {
        let caller = std::thread::current().id();
        let mut state = ComponentState::new(
            Some(Arc::new(move |_, _, _| {
                assert_eq!(
                    std::thread::current().id(),
                    caller,
                    "a v1 bridge adds no thread"
                );
                std::thread::sleep(Duration::from_millis(2100));
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": { "status": "ok", "data": { "content": {"b64": "Bw=="}, "size": 1 } },
                        "audit": "read-1"
                    }
                })
                .to_string())
            })),
            "capsule".into(),
            None,
        );
        let started = Instant::now();
        let response = elastos::bus::providers::Host::invoke(
            &mut state,
            elastos::bus::types::InvokeRequest {
                resource: "file".into(),
                operation: "read".into(),
                body: Vec::new(),
                grant: Some("g".into()),
            },
        )
        .expect("a v1 read slower than the v2 cap still succeeds");
        assert!(started.elapsed() >= Duration::from_secs(2));
        assert_eq!(response.status, "ok");
    }

    #[test]
    fn v2_an_idle_resident_stays_up_for_many_epochs() {
        check_resident_wakes(24, 15, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_wait_after_close_is_interrupted_at_the_stop_deadline() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "local.get $event i32.const 2 i32.eq\n      if",
            "call $new-stream global.set $other\n      global.get $other i32.wrap_i64 global.set $events\n      global.get $events i32.const 128 i32.const 1 call $read\n      i32.const -1 i32.ne if unreachable end\n      global.get $events global.get $set call $join\n      global.get $set i32.const 4 i32.shl i32.const 2 i32.or return\n      local.get $event i32.const 2 i32.eq\n      if",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        provider.start(&handle).await.unwrap();
        v2_pending_read(&provider, &handle).await;
        provider.stop(&handle).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(500), v2_ending(&provider, &handle))
                .await
                .expect("waiting guest must be aborted after grace"),
            ENDING_STOP_DEADLINE
        );
        assert!(provider.instances.read().await.is_empty());
    }

    #[test]
    fn v2_event_wakes_do_not_spend_the_execution_budget() {
        check_resident_wakes(10, 15, 8);
    }

    /// Drive real epoch callbacks between fuel yields on an isolated engine.
    /// Each read follows guest work, and completed deliveries must span ticks.
    #[tokio::test(flavor = "current_thread")]
    async fn v2_a_delivered_event_does_not_clear_the_tick_bound() {
        let engine = quiet_v2_engine();
        let bytes = v2_variant(&[(
            "(local $code i32)\n      (loop $again",
            "(local $code i32) (local $left i32)\n      (loop $again\n\
             i32.const 1000 local.set $left\n\
             (loop $work\n\
               local.get $left i32.const 1 i32.sub local.tee $left br_if $work)",
        )]);
        let component = Component::new(&engine, bytes).expect("tick-bound guest");
        let (sender, receiver) = mpsc::unbounded_channel();
        for _ in 0..8 {
            sender
                .send(v2::elastos::bus::types::Event::Message(Vec::new()))
                .unwrap();
        }
        // A finite stream also lets a broken tick window finish cheaply.
        drop(sender);
        let delivered_ticks = Arc::new(Mutex::new(Vec::new()));
        let control = V2RunControl {
            exit_order: None,
            runtime_limit: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
            max_ticks: 32,
            fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
            fuel_slice: 1_000,
            pending_read: Arc::new(AtomicBool::new(false)),
            wall_clock: false,
            delivered_ticks: Some(delivered_ticks.clone()),
            #[cfg(feature = "test-fixtures")]
            observed_inputs: None,
        };
        let (ready_tx, _ready_rx) = tokio::sync::oneshot::channel();
        let run = ComponentProvider::run_v2(
            engine.clone(),
            component,
            ComponentState::new(None, "tick-bound".into(), None),
            receiver,
            control,
            ready_tx,
        );
        let mut run = std::pin::pin!(run);
        let mut ending = None;
        // Poll once per sleep, advancing only this engine. Fuel yields keep
        // each poll small; neither scheduling gaps nor CPU speed create ticks.
        for _ in 0..128 {
            let poll =
                std::future::poll_fn(|cx| Poll::Ready(std::future::Future::poll(run.as_mut(), cx)))
                    .await;
            if let Poll::Ready(result) = poll {
                ending = Some(result);
                break;
            }
            engine.increment_epoch();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let ticks = delivered_ticks.lock().expect("delivered ticks").clone();
        assert!(
            ticks.len() >= 2 && ticks.iter().all(|tick| *tick > 0),
            "at least two events must be delivered after ticks start, got {ticks:?}"
        );
        assert!(
            ticks.windows(2).all(|pair| pair[0] < pair[1]),
            "deliveries must span distinct increasing ticks, got {ticks:?}"
        );
        let ending = ending
            .expect("guest must end within 128 sleeping polls")
            .expect_err("a stream of events must reach the tick bound")
            .to_string();
        eprintln!("completed deliveries at ticks {ticks:?}; ending: {ending}");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "a stream of events must still end on the tick bound, got {ending}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_spin_ends_epoch_deadline() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .test_max_ticks = 6;
        provider.start(&handle).await.unwrap();
        let ending = tokio::time::timeout(Duration::from_secs(1), v2_ending(&provider, &handle))
            .await
            .expect("spin must reach its execution budget");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "spin ending was {ending}"
        );
        assert!(provider.instances.read().await.is_empty());
    }

    /// A clock sleep is parked time. The tick cap is shorter than the sleep
    /// and does not end the guest, and the guest answers when it wakes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_sleep_past_the_run_deadline_returns() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-sleep.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let completed = {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            guest.test_max_ticks = 4;
            guest.clock_sleep_completed.clone()
        };
        // Before the guest's own clock, which runs when `start` returns.
        let started = Instant::now();
        provider.start(&handle).await.expect("the sleeper starts");
        let ending = v2_ending(&provider, &handle).await;
        let elapsed = started.elapsed();
        let tick_cap = DEADLINE_TICK.saturating_mul(u32::try_from(V2_TEST_EPOCH_TICKS).unwrap());
        assert!(
            elapsed >= tick_cap,
            "the sleep must outlast the {V2_TEST_EPOCH_TICKS}-tick cap, elapsed {} ms",
            elapsed.as_millis()
        );
        assert_eq!(ending, "returned", "{ending}");
        assert!(completed.load(Ordering::Acquire), "the sleep was cut short");
    }

    /// Cancel wakes a parked guest; the long clock timer never completes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_cancel_ends_a_very_long_sleep_before_its_deadline() {
        // This is a hang guard for loaded runners, not a latency benchmark.
        let event_timeout = Duration::from_secs(30);
        let provider = ComponentProvider::new();
        let fixture = include_str!("../../../../tests/fixtures/components/v2-sleep.wat");
        assert!(fixture.contains("i64.const 400 call $sleep"));
        let source = fixture.replace("i64.const 400 call $sleep", "i64.const -1 call $sleep");
        let bytes = wat::parse_str(&source).expect("u64::MAX sleep");
        let handle = load_v2_fixture(&provider, bytes).await;
        let (sleeping, completed, wake, cancel) = {
            let instances = provider.instances.read().await;
            let instance = instances.get(&handle.id).expect("the guest is loaded");
            (
                instance.in_clock_sleep.clone(),
                instance.clock_sleep_completed.clone(),
                instance.wake.clone(),
                instance.cancel_requested.clone(),
            )
        };
        provider.start(&handle).await.expect("the sleeper starts");
        tokio::time::timeout(event_timeout, async {
            while !sleeping.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the guest enters the clock sleep");
        assert!(
            provider.endings.read().await.get(&handle.id).is_none(),
            "the long sleep is still in progress"
        );
        cancel.store(true, Ordering::Release);
        wake.notify_one();
        let ending = tokio::time::timeout(event_timeout, async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("cancel must end the parked guest within the 30-second safety bound");
        assert!(
            !sleeping.load(Ordering::Acquire),
            "cancel leaves the clock sleep"
        );
        assert!(
            !completed.load(Ordering::Acquire),
            "cancel must wake the guest before its sleep timer runs to completion"
        );
        // The resumed guest may return before the next epoch observes cancel.
        assert!(
            matches!(ending.as_str(), "returned" | "cancelled"),
            "{ending}"
        );
        assert!(provider.instances.read().await.is_empty());
    }

    #[test]
    fn v2_engine_copies_static_memory_instead_of_a_linux_memfd() {
        for (bus, engine) in [
            (
                "v1",
                ComponentProvider::engine_for(EngineProfile::LinuxWorker),
            ),
            (
                "v2",
                ComponentProvider::v2_engine_for(EngineProfile::LinuxWorker),
            ),
        ] {
            assert!(
                !engine.expect("Linux worker engine").get_memory_init_cow(),
                "{bus} data segments must not need memfd_create under the worker filter"
            );
        }
    }

    #[test]
    fn a_small_bucket_survives_many_wakes_and_a_rising_burn_ends() {
        let mut config = ComponentProvider::v2_config();
        config.macos_use_mach_ports(false);
        let engine = Engine::new(&config).expect("v2 engine");
        let mut store = Store::new(&engine, ());
        let bucket = Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
            100_000,
            Instant::now(),
        ));
        store.set_fuel(100_000).unwrap();
        for _ in 0..40 {
            bucket.lock().unwrap().resume();
            let lent = bucket.lock().unwrap().lent;
            store.set_fuel(lent.saturating_sub(1)).unwrap();
            std::thread::sleep(Duration::from_micros(900));
            charge_bucket(&bucket, &mut store).expect("a 0.9 ms wake charges");
            assert!(
                store.get_fuel().unwrap() > 1,
                "many short wakes must not empty a small bucket"
            );
        }
        let mut burn = 1_000u64;
        for _ in 0..20 {
            bucket.lock().unwrap().resume();
            bucket.lock().unwrap().close_the_gap();
            let lent = bucket.lock().unwrap().lent;
            let step = burn.min(lent);
            store.set_fuel(lent - step).unwrap();
            charge_bucket(&bucket, &mut store).expect("a rising burn charges");
            if store.get_fuel().unwrap() == 0 {
                break;
            }
            burn = burn.saturating_mul(2);
        }
        assert_eq!(store.get_fuel().unwrap(), 0, "a rising burn ends the loan");
    }

    #[test]
    fn fuel_errors_are_named_get_fuel_and_set_fuel() {
        let mut config = ComponentProvider::v2_config();
        config.consume_fuel(false);
        config.macos_use_mach_ports(false);
        let engine = Engine::new(&config).expect("engine");
        let mut store = Store::new(&engine, ());
        let bucket = Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
            8,
            Instant::now(),
        ));
        assert_eq!(
            charge_bucket(&bucket, &mut store).expect_err("fuel is off"),
            "get_fuel"
        );
        assert_eq!(bucket.lock().unwrap().fault, Some("get_fuel"));
        assert_eq!(
            write_fuel(&mut store, 1).expect_err("fuel is off"),
            "set_fuel"
        );
    }

    #[test]
    fn a_dropped_guard_clears_an_open_bucket() {
        let bucket = Arc::new(Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
            8,
            Instant::now(),
        )));
        {
            bucket.lock().unwrap().open = true;
            bucket.lock().unwrap().window_ticks = 9;
            bucket.lock().unwrap().begin_sleep_wait(Instant::now());
            let _guard = resume_guard(&Some(Arc::clone(&bucket)));
            assert!(bucket.lock().unwrap().open);
            assert!(!bucket.lock().unwrap().parked);
        }
        let slot = bucket.lock().unwrap();
        assert!(!slot.open);
        assert!(!slot.parked);
        assert_eq!(
            slot.window_ticks, 9,
            "a dropped sleep does not refill the window"
        );
    }

    #[test]
    fn spend_b_minus_one_sleep_past_a_refill_then_spend_lives() {
        let engine = quiet_v2_engine();
        let bucket = Arc::new(Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
            10_000,
            Instant::now(),
        )));
        let mut store = Store::new(&engine, ());
        store.set_fuel(10_000).unwrap();
        bucket.lock().unwrap().close_the_gap();
        store.set_fuel(1).unwrap();
        assert!(charge_bucket(&bucket, &mut store).unwrap());
        let loan = store.get_fuel().unwrap();
        assert_eq!(loan, 1, "the loan is the remainder");
        bucket.lock().unwrap().park();
        std::thread::sleep(Duration::from_millis(300));
        close_wait_loan(&bucket, &mut store);
        let fuel = store.get_fuel().unwrap();
        assert!(fuel > 1_000, "the wait wrote the refill, got {fuel}");
        store.set_fuel(fuel - 1_000).unwrap();
        assert!(charge_bucket(&bucket, &mut store).unwrap());
        assert!(store.get_fuel().unwrap() > 0);
    }

    #[test]
    fn v1_peer_calls_keep_the_legacy_bridge() {
        let calls = Arc::new(AtomicUsize::new(0));
        let host_calls = calls.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                let envelope: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(envelope["request"]["uri"], "elastos://peer/topic");
                assert_eq!(envelope["request"]["operation"], "gossip_send");
                host_calls.fetch_add(1, Ordering::SeqCst);
                Ok(
                    r#"{"id":1,"response":{"type":"resource_result","result":{"status":"ok"}}}"#
                        .into(),
                )
            })),
            "capsule".into(),
            None,
        );
        elastos::bus::providers::Host::invoke(
            &mut state,
            elastos::bus::types::InvokeRequest {
                resource: "elastos://peer/topic".into(),
                operation: "gossip_send".into(),
                grant: Some("g".into()),
                body: br#"{}"#.to_vec(),
            },
        )
        .expect("legacy peer dispatch");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn v2_peer_calls_are_refused_before_the_bridge() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sync_calls = calls.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |_, _, _| {
                sync_calls.fetch_add(1, Ordering::SeqCst);
                Err("unexpected provider or network work".into())
            })),
            "capsule".into(),
            None,
        );
        let async_calls = calls.clone();
        state.async_hostcall = Some(Arc::new(move |_, _, _| {
            async_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("unexpected provider or network work".into()) })
        }));
        for operation in [
            "init",
            "get_node_id",
            "list_peers",
            "list_topics",
            "list_topic_peers",
            "gossip_join",
            "gossip_join_peers",
            "gossip_leave",
            "gossip_send",
            "gossip_recv",
            "read",
            "future_operation",
        ] {
            for resource in [
                "elastos://peer",
                "elastos://peer/topic",
                "elastos://peer?topic=a",
                "elastos://peer#topic",
            ] {
                for had_body in [false, true] {
                    let request = v2::elastos::bus::types::InvokeRequest {
                        resource: resource.into(),
                        operation: operation.into(),
                        grant: Some("g".into()),
                        params: br#"{"max_bytes":8}"#.to_vec(),
                    };
                    let err = state
                        .windowed_read(&request, had_body)
                        .expect_err("refused");
                    assert!(
                        matches!(err, V2BusError::Unavailable(ref message)
                        if message == "Carrier-by-DID is not yet available"),
                        "{err:?}"
                    );
                }
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_error_from_begin_read_leaves_the_slot_usable() {
        let engine = quiet_v2_engine();
        let bucket = Arc::new(Mutex::new(crate::providers::fuel_bucket::FuelBucket::full(
            1_000,
            Instant::now(),
        )));
        let mut state = ComponentState::new(None, "capsule".into(), None);
        state.fuel_bucket = Some(bucket.clone());
        let mut store = Store::new(&engine, state);
        store.set_fuel(1_000).unwrap();
        let request = v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Local/a".into(),
            operation: "stat".into(),
            grant: Some("g".into()),
            params: Vec::new(),
        };
        let opened = charge_access(&mut store);
        assert!(opened);
        let pending = store.data().begin_read(&request, false);
        let guard = arm_host_wait(opened, &Some(bucket.clone()));
        assert!(pending.is_err(), "stat is not a read");
        drop(guard);
        assert!(!bucket.lock().unwrap().open, "the error left the loan open");
        let left = store.get_fuel().unwrap();
        store.set_fuel(left.saturating_sub(10)).unwrap();
        assert!(charge_bucket(&bucket, &mut store).is_ok());
        assert!(store.get_fuel().unwrap() > 0);
    }

    fn token_line(token: &str, extra: &str) -> String {
        format!(r#"{{"id":1,"response":{{"type":"capability_token","token":"{token}"{extra}}}}}"#)
    }

    fn one_read_grant(state: &mut ComponentState) -> PendingGrant {
        state
            .begin_grant(elastos::bus::types::CapabilityRequest {
                resource: "localhost://Local/a".into(),
                actions: vec!["read".into()],
                reason: String::new(),
            })
            .expect("begin grant")
    }

    #[test]
    fn thirty_three_revokes_refuse_an_in_flight_grant() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let pending = one_read_grant(&mut state);
        let epoch = pending.epoch;
        for n in 0..33 {
            state
                .grants
                .lock()
                .expect("grant book")
                .revoke(&format!("other-{n}"));
        }
        let err = state
            .finish_grant(pending, Ok(token_line("g0", "")))
            .expect_err("the in-flight grant is refused");
        let message = format!("{err:?}");
        assert!(message.contains("revoked"), "{message}");
        assert!(state.grants.lock().expect("grant book").blocks_read("g0"));
        assert_ne!(state.grants.lock().expect("grant book").epoch(), epoch);
    }

    #[test]
    fn a_once_grant_read_then_present_is_refused() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let pending = one_read_grant(&mut state);
        let grant = state
            .finish_grant(pending, Ok(token_line("once", r#","max_uses":1"#)))
            .expect("once grant");
        let request = v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Local/a".into(),
            operation: "read".into(),
            grant: Some(grant.id.clone()),
            params: br#"{"max_bytes":8}"#.to_vec(),
        };
        let read = state.begin_read(&request, false).expect("begin read");
        let body = r#"{"id":1,"response":{"type":"resource_result","result":{"status":"ok","data":{"content":{"b64":"aGk="},"size":2}}}}"#;
        state
            .finish_read(read, Ok(body.to_string()))
            .expect("the one read");
        assert!(state.grants.lock().expect("grant book").blocks_read("once"));
        let doc = r#"{"frame":[{"image":{"grant":"once"}}]}"#;
        let err = state
            .present_document(typed_doc(doc))
            .expect_err("a spent grant is not presented");
        assert!(format!("{err:?}").contains("spent"), "{err:?}");

        let pending = one_read_grant(&mut state);
        let grant = state
            .finish_grant(pending, Ok(token_line("old", r#","expires_at_ms":1"#)))
            .expect("expired grant");
        assert_eq!(grant.id, "old");
        assert!(state.grants.lock().expect("grant book").blocks_read("old"));
        let doc = r#"{"frame":[{"image":{"grant":"old"}}]}"#;
        let err = state
            .present_document(typed_doc(doc))
            .expect_err("an expired grant is not presented");
        assert!(format!("{err:?}").contains("expired"), "{err:?}");
    }

    /// A once grant is one count. A read validate spent is spent here too when
    /// the read then fails. A present spends that same count through the runtime.
    #[test]
    fn a_once_grant_is_one_count_for_a_failed_read_and_a_present() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                seen.lock().expect("lines").push(line.to_string());
                Ok(use_spent_host()("x", "y", None).expect("host"))
            })),
            "capsule".into(),
            None,
        );
        let once = |state: &mut ComponentState, id: &str| {
            let pending = one_read_grant(state);
            let grant = state
                .finish_grant(pending, Ok(token_line(id, r#","max_uses":1"#)))
                .expect("once grant");
            state
                .grants
                .lock()
                .expect("grant book")
                .note_bytes(&grant.id, b"\x89PNG\r\n\x1a\n");
            grant
        };
        let read_of = |id: &str| v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Local/a".into(),
            operation: "read".into(),
            grant: Some(id.into()),
            params: br#"{"max_bytes":8}"#.to_vec(),
        };
        let image = |id: &str| format!(r#"{{"frame":[{{"image":{{"grant":"{id}"}}}}]}}"#);
        let failed = once(&mut state, "fail");
        let pending = state
            .begin_read(&read_of(&failed.id), false)
            .expect("begin");
        state
            .finish_read(
                pending,
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "error",
                        "code": "not_found",
                        "message": "missing",
                        "use_spent": true
                    }
                })
                .to_string()),
            )
            .expect_err("the read fails");
        assert!(state.grants.lock().expect("grant book").blocks_read("fail"));
        let err = state
            .present_document(typed_doc(&image("fail")))
            .expect_err("a failed read spends the present");
        assert!(format!("{err:?}").contains("fail is spent"), "{err:?}");
        assert!(lines.lock().expect("lines").is_empty());

        let big = once(&mut state, "big");
        let pending = state.begin_read(&read_of(&big.id), false).expect("begin");
        state
            .finish_read(pending, Ok(ok_text_read("0123456789")))
            .expect_err("over the cap");
        assert!(state.grants.lock().expect("grant book").blocks_read("big"));
        let err = state
            .present_document(typed_doc(&image("big")))
            .expect_err("an oversize read spends the present");
        assert!(format!("{err:?}").contains("big is spent"), "{err:?}");

        let show = once(&mut state, "show");
        state
            .present_document(typed_doc(&image(&show.id)))
            .expect("present spends through the runtime");
        let called = lines.lock().expect("lines").clone();
        assert_eq!(called.len(), 2, "{called:?}");
        let check: serde_json::Value = serde_json::from_str(&called[0]).expect("check");
        let spend: serde_json::Value = serde_json::from_str(&called[1]).expect("spend");
        assert_eq!(check["request"]["body"]["count_use"], false);
        assert!(check["request"]["body"]["use_grant"].is_null());
        assert_eq!(spend["request"]["type"], "resource_invoke");
        assert_eq!(spend["request"]["operation"], "read");
        assert_eq!(spend["request"]["body"]["use_grant"], true);
        assert_eq!(spend["request"]["token"], show.id);
        let refused = state.begin_read(&read_of(&show.id), false);
        let Err(err) = refused else {
            panic!("the present spent the read");
        };
        assert!(format!("{err:?}").contains("the grant is spent"), "{err:?}");

        state.hostcall = Some(Arc::new(|_, _, _| {
            Ok(serde_json::json!({
                "id": 1,
                "response": {"type": "resource_result", "result": {"status": "ok"}}
            })
            .to_string())
        }));
        let bare = once(&mut state, "bare");
        state
            .present_document(typed_doc(&image(&bare.id)))
            .expect_err("a present with no runtime spend is refused");
        state
            .begin_read(&read_of(&bare.id), false)
            .expect("the book was not spent alone");
    }

    /// A file whose bytes are the stamp text spends one use of a two-use grant.
    /// The same text elsewhere in the envelope is not the stamp.
    #[test]
    fn a_file_that_says_use_spent_on_a_two_use_grant_leaves_one_use() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let read_of = |id: &str| v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Local/a".into(),
            operation: "read".into(),
            grant: Some(id.into()),
            params: br#"{"max_bytes":64}"#.to_vec(),
        };
        let two = |state: &mut ComponentState, id: &str| {
            let pending = one_read_grant(state);
            state
                .finish_grant(pending, Ok(token_line(id, r#","max_uses":2"#)))
                .expect("two-use grant")
        };
        let file = r#""use_spent":true"#;
        let grant = two(&mut state, "file");
        let pending = state.begin_read(&read_of(&grant.id), false).expect("begin");
        let prepared = state
            .finish_read(
                pending,
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": {
                            "status": "ok",
                            "data": { "content": file, "size": file.len() },
                            "audit": "read-1"
                        },
                        "use_spent": true
                    }
                })
                .to_string()),
            )
            .expect("the file is read");
        assert_eq!(prepared.bytes, file.as_bytes());
        let pending = state
            .begin_read(&read_of(&grant.id), false)
            .expect("one use remains");
        state
            .finish_read(pending, Ok(ok_text_read("hi")))
            .expect("the last use");
        let refused = state.begin_read(&read_of(&grant.id), false);
        let Err(err) = refused else {
            panic!("two uses are gone");
        };
        assert!(format!("{err:?}").contains("the grant is spent"), "{err:?}");

        let body = two(&mut state, "body");
        let pending = state.begin_read(&read_of(&body.id), false).expect("begin");
        let raw = serde_json::json!({
            "id": 1,
            "response": {
                "type": "error",
                "code": "not_found",
                "message": "missing",
                "detail": {"use_spent": true}
            }
        })
        .to_string();
        assert!(raw.contains("\"use_spent\":true"), "{raw}");
        state
            .finish_read(pending, Ok(raw))
            .expect_err("the read fails");
        let pending = state
            .begin_read(&read_of(&body.id), false)
            .expect("the body text did not spend a use");
        state
            .finish_read(pending, Ok(ok_text_read("a")))
            .expect("the first use");
        let pending = state
            .begin_read(&read_of(&body.id), false)
            .expect("one use remains");
        state
            .finish_read(pending, Ok(ok_text_read("b")))
            .expect("the second use");
        let refused = state.begin_read(&read_of(&body.id), false);
        let Err(err) = refused else {
            panic!("both uses are gone");
        };
        assert!(format!("{err:?}").contains("the grant is spent"), "{err:?}");
    }

    /// The last use is spent when the read finishes. The product stop still
    /// sends every byte and an ok trailer. The next read is spent. A revoke
    /// in the middle of a stream ends it with an error trailer.
    #[test]
    fn a_once_grant_delivers_its_bytes_and_a_revoke_ends_the_stream() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let pending = one_read_grant(&mut state);
        let grant = state
            .finish_grant(pending, Ok(token_line("once", r#","max_uses":1"#)))
            .expect("once grant");
        let mut request = v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Local/a".into(),
            operation: "read".into(),
            grant: Some(grant.id.clone()),
            params: br#"{"max_bytes":8}"#.to_vec(),
        };
        let read = state.begin_read(&request, false).expect("begin read");
        let prepared = state
            .finish_read(read, Ok(ok_text_read("hi")))
            .expect("the one read");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let stop_requested = state.stop_requested.clone();
        let cancel_requested = state.cancel_requested.clone();
        let grants = state.grants.clone();
        let grant_id = grant.id.clone();
        let mut stream =
            crate::providers::bus2_stream::WindowRead::new(prepared.bytes, tx, prepared.hold)
                .stop_when(Arc::new(move || {
                    v2_read_stopped(&stop_requested, &cancel_requested, &grants, &grant_id)
                }));
        let mut got = Vec::new();
        while let Some(chunk) = stream.pull(usize::MAX) {
            got.extend(chunk);
        }
        assert_eq!(got, b"hi");
        assert!(rx.blocking_recv().expect("trailer").is_ok());
        let err = match state.begin_read(&request, false) {
            Err(err) => err,
            Ok(_) => panic!("a second read was accepted"),
        };
        let message = format!("{err:?}");
        assert!(message.contains("the grant is spent"), "{message}");

        let pending = one_read_grant(&mut state);
        let grant = state
            .finish_grant(pending, Ok(token_line("mid", r#","max_uses":1"#)))
            .expect("a second once grant");
        request.grant = Some(grant.id.clone());
        request.params = br#"{"max_bytes":64}"#.to_vec();
        let read = state
            .begin_read(&request, false)
            .expect("begin the mid read");
        let prepared = state
            .finish_read(read, Ok(ok_text_read("abcdefghij")))
            .expect("finish the mid read");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let stop_requested = state.stop_requested.clone();
        let cancel_requested = state.cancel_requested.clone();
        let grants = state.grants.clone();
        let grant_id = grant.id.clone();
        let mut stream =
            crate::providers::bus2_stream::WindowRead::new(prepared.bytes, tx, prepared.hold)
                .stop_when(Arc::new(move || {
                    v2_read_stopped(&stop_requested, &cancel_requested, &grants, &grant_id)
                }));
        assert_eq!(stream.pull(1).as_deref(), Some(&b"a"[..]));
        state.grants.lock().expect("grant book").revoke("mid");
        assert!(stream.pull(8).is_none(), "a revoke ends the stream");
        let trailer = rx.blocking_recv().expect("error trailer");
        assert!(trailer.is_err(), "{trailer:?}");
    }

    fn ok_text_read(content: &str) -> String {
        serde_json::json!({
            "id": 1,
            "response": {
                "type": "resource_result",
                "result": {
                    "status": "ok",
                    "data": { "content": content, "size": content.len() },
                    "audit": "read-1"
                },
                "use_spent": true
            }
        })
        .to_string()
    }

    fn use_spent_host() -> BridgeHostcall {
        Arc::new(|_, _, _| {
            Ok(serde_json::json!({
                "id": 1,
                "response": {
                    "type": "resource_result",
                    "result": {"status": "ok"},
                    "use_spent": true
                }
            })
            .to_string())
        })
    }

    async fn presented_image(
        provider: &ComponentProvider,
        id: &str,
        grant: &str,
        uses_left: Option<u32>,
        expires_at_ms: Option<u64>,
    ) {
        let grants = provider.instances.read().await[&elastos_common::CapsuleId::new(id)]
            .grants
            .clone();
        grants.lock().expect("grant book").hold_limited(
            grant,
            "localhost://Users/self/Pictures/a.png",
            "read",
            uses_left,
            expires_at_ms,
        );
        grants
            .lock()
            .expect("grant book")
            .note_bytes(grant, b"\x89PNG\r\n\x1a\n");
        let mut state = ComponentState::new(Some(use_spent_host()), id.into(), None);
        state.grants = grants;
        state.frames = provider.host_state.frames.clone();
        let doc = format!(r#"{{"frame":[{{"image":{{"grant":"{grant}"}}}},{{"text":"kept"}}]}}"#);
        state
            .present_document(typed_doc(&doc))
            .expect("the live grant is presented");
    }

    #[tokio::test(start_paused = true)]
    async fn media_requires_a_bounded_live_read_and_wakes_home_on_revoke_or_stop() {
        use crate::providers::bus2_ui::{accept_frame, encode_frame, MAX_ANSWER_BYTES};
        use std::future::Future;
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let app = handle.id.as_str();
        let host = &provider.host_state;
        let mut state =
            ComponentState::new(Some(use_spent_host()), app.into(), Some("owner".into()));
        state.grants = host.book(&handle.id).expect("live book");
        state.frames = host.frames.clone();
        let media = |id: &str| Block::MediaSurface {
            grant: id.into(),
            alt: "Photo".into(),
            resource: String::new(),
            media: None,
        };
        macro_rules! picture {
            ($name:literal) => {
                &include_bytes!(concat!(
                    "../../../elastos-frame-rules/tests/pictures/",
                    $name
                ))[..]
            };
        }
        let png = picture!("small.png");
        let mut huge = png.to_vec();
        huge[16..24].fill(0xFF);
        {
            let mut book = state.grants.lock().unwrap();
            for (id, bytes) in [
                ("oversize", &[0u8; 12 * 1024 + 1][..]),
                ("svg", b"<svg/>"),
                ("huge", &huge),
                ("cut", &png[..30]),
                ("jpeg", picture!("small.jpg")),
                ("webp", picture!("small.webp")),
                ("revoke", png),
                ("stop", png),
            ] {
                book.hold_picked(id, id, "localhost://Users/self/Documents/photo");
                book.note_bytes(id, bytes);
            }
            book.hold("unread", "localhost://Users/self/Documents/photo", "read");
        }
        for (id, reason) in [
            ("absent", "is not a grant this guest holds"),
            ("unread", "has no completed media read"),
            ("oversize", "media exceeds 12288 bytes"),
            ("svg", "media type is not allowed"),
            ("huge", "media measures too many pixels"),
            (
                "cut",
                "media measures too many pixels, or does not say how many",
            ),
        ] {
            let error = state.present_document(vec![media(id)]).unwrap_err();
            assert!(
                format!("{error:?}").contains(&format!("{id} {reason}")),
                "{error:?}"
            );
            assert!(host.read_v2_frame(Some("owner"), app).is_none());
        }
        for (id, mime) in [("jpeg", "image/jpeg"), ("webp", "image/webp")] {
            state.present_document(vec![media(id)]).unwrap();
            let frame = host.read_v2_frame(Some("owner"), app).unwrap();
            let answer = accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).unwrap();
            assert_eq!(answer.nodes[0]["mime"], mime);
            assert_eq!(answer.nodes[0]["size"], serde_json::json!([24, 30]));
        }
        // A file with a very long name fills nothing of the screen's text.
        let deep = format!("localhost://Users/self/{}photo", "folder/".repeat(2000));
        {
            let mut book = state.grants.lock().unwrap();
            book.hold_picked("deep", "deep", &deep);
            book.note_bytes("deep", png);
        }
        let words = elastos_frame_rules::MAX_DOCUMENT_BYTES - "Photo".len();
        let mut full: Vec<Block> = Vec::new();
        for start in (0..words).step_by(1000) {
            full.push(Block::text("w".repeat(1000.min(words - start))));
        }
        full.push(media("deep"));
        state.present_document(full.clone()).unwrap();
        let frame = host.read_v2_frame(Some("owner"), app).unwrap();
        assert!(accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).is_some());
        full.push(Block::text("w"));
        let error = state.present_document(full).unwrap_err();
        assert!(format!("{error:?}").contains("size cap 16384"), "{error:?}");
        for id in ["revoke", "stop"] {
            state.present_document(vec![media(id)]).unwrap();
            let frame = host.read_v2_frame(Some("owner"), app).unwrap();
            let answer = accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).unwrap();
            assert_eq!(answer.nodes[0]["mime"], "image/png");
            assert_eq!(answer.nodes[0]["bytes"], encode_b64(png));
            assert!(answer.nodes[0].get("grant").is_none());
            assert!(host.read_v2_frame(Some("other"), app).is_none());
            let watch = host.watch_v2_media("owner", app, frame.revision);
            tokio::pin!(watch);
            // Register the wait before changing the frame. A timeout instead
            // of the wake would advance paused time and fail the assertion.
            assert!(
                std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(watch.as_mut().poll(cx).is_pending())
                })
                .await
            );
            let before = tokio::time::Instant::now();
            if id == "revoke" {
                host.revoke_grant(&handle.id, id);
            } else {
                host.close_guest(&handle.id);
            }
            watch.await;
            assert_eq!(tokio::time::Instant::now(), before);
            let remaining = host.read_v2_frame(Some("owner"), app);
            if id == "revoke" {
                let remaining = encode_frame(&remaining.expect("empty place"));
                let answer = accept_frame(&remaining, MAX_ANSWER_BYTES).unwrap();
                assert!(answer.nodes[0]["bytes"].is_null());
            } else {
                assert!(remaining.is_none());
            }
        }
    }

    fn image_count(frame: &crate::providers::bus2_ui::Frame) -> usize {
        view(&frame.nodes)
            .iter()
            .filter(|node| matches!(node, FrameNode::Image { .. }))
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_once_grant_stays_for_two_reads_until_revoke() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        presented_image(&provider, handle.id.as_str(), "pic", Some(1), None).await;
        assert!(
            provider.instances.read().await[&handle.id]
                .grants
                .lock()
                .expect("grant book")
                .blocks_read("pic"),
            "present spent the one use"
        );
        for _ in 0..2 {
            let frame = provider
                .read_v2_frame(None, handle.id.as_str())
                .await
                .expect("frame");
            assert_eq!(image_count(&frame), 1, "a spent present stays");
            assert!(matches!(
                view(&frame.nodes).first(),
                Some(FrameNode::Image { resource, .. })
                    if resource == "localhost://Users/self/Pictures/a.png"
            ));
        }
        provider
            .deliver_grant_revoked(&handle.id, "pic")
            .await
            .expect("revoke");
        let revoked = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("the document stays");
        assert!(
            matches!(
                revoked.nodes.first(),
                Some(Block::Image { empty: true, .. })
            ),
            "revoke leaves a named empty place, got {revoked:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_present_then_expire_drops_the_image() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let now = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis() as u64
        };
        // A test that stood still past the end of its own grant saw nothing
        // of a live one, so it asks again.
        let mut live = None;
        for _ in 0..20 {
            let expires = now() + 200;
            let handle = handle.id.as_str();
            presented_image(&provider, handle, "pic", None, Some(expires)).await;
            let shown = provider.read_v2_frame(None, handle).await.expect("frame");
            if now() < expires {
                assert_eq!(image_count(&shown), 1);
                live = Some(expires);
                break;
            }
        }
        let expires = live.expect("a picture read while its grant was live");
        while now() <= expires {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let later = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("frame");
        assert_eq!(image_count(&later), 0);
        assert!(matches!(
            view(&later.nodes).first(),
            Some(FrameNode::Text(text)) if text == "kept"
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn thirty_two_newer_grants_drop_a_presented_image() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        presented_image(&provider, handle.id.as_str(), "pic", None, None).await;
        let book = provider.instances.read().await[&handle.id].grants.clone();
        for n in 0..32 {
            book.lock().expect("grant book").hold_limited(
                &format!("newer-{n}"),
                "localhost://Users/self/Pictures/a.png",
                "read",
                None,
                None,
            );
        }
        let frame = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("frame");
        assert_eq!(image_count(&frame), 0);
        assert!(matches!(
            view(&frame.nodes).first(),
            Some(FrameNode::Text(text)) if text == "kept"
        ));
    }

    /// A read that cannot take the instances lock answers empty. It does not
    /// return the stored frame. After the lock, expiry and eviction leave the
    /// text and drop the image. A closed book answers nothing, text included.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_frame_read_answers_empty_until_it_can_check_the_book() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "pic", "localhost://photo", "read")
            .await;
        let nodes = vec![
            FrameNode::Text("kept".into()),
            FrameNode::Image {
                grant: "pic".into(),
                resource: "localhost://photo".into(),
            },
        ];
        provider.testing_store_v2_frame(handle.id.as_str(), None, blocks(nodes));
        *provider.frame_read_bound.lock().expect("bound") = Some(Duration::from_millis(40));
        let hold = provider.instances.write().await;
        let reading = {
            let provider = provider.clone();
            let id = handle.id.0.clone();
            tokio::spawn(async move { provider.read_v2_frame(None, &id).await })
        };
        let answer = tokio::time::timeout(Duration::from_secs(1), reading)
            .await
            .expect("the read ends on the route deadline")
            .expect("read task");
        assert!(
            answer.is_none(),
            "a blocked book check answers empty, not the stored frame: {answer:?}"
        );
        assert!(provider
            .host_state
            .frames
            .lock()
            .expect("frames")
            .get(&handle.id.0)
            .is_some_and(|stored| {
                view(&stored.frame.nodes)
                    .iter()
                    .any(|node| matches!(node, FrameNode::Text(text) if text == "kept"))
            }));
        drop(hold);
        let live = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("the book is open");
        assert_eq!(image_count(&live), 1);

        let hold = provider.instances.write().await;
        hold[&handle.id]
            .grants
            .lock()
            .expect("grant book")
            .testing_expire("pic");
        let reading = {
            let provider = provider.clone();
            let id = handle.id.0.clone();
            tokio::spawn(async move { provider.read_v2_frame(None, &id).await })
        };
        let answer = tokio::time::timeout(Duration::from_secs(1), reading)
            .await
            .expect("expiry does not return the stored frame")
            .expect("read task");
        assert!(answer.is_none(), "{answer:?}");
        drop(hold);
        let expired = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("text stays after expiry");
        assert_eq!(image_count(&expired), 0);
        assert!(matches!(
            view(&expired.nodes).first(),
            Some(FrameNode::Text(text)) if text == "kept"
        ));

        provider.instances.read().await[&handle.id]
            .grants
            .lock()
            .expect("grant book")
            .hold("evict", "localhost://photo", "read");
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![
                FrameNode::Text("kept".into()),
                FrameNode::Image {
                    grant: "evict".into(),
                    resource: "localhost://photo".into(),
                },
            ]),
        );
        let hold = provider.instances.write().await;
        let book = hold[&handle.id].grants.clone();
        for n in 0..32 {
            book.lock().expect("grant book").hold_limited(
                &format!("newer-{n}"),
                "localhost://Users/self/Pictures/a.png",
                "read",
                None,
                None,
            );
        }
        let reading = {
            let provider = provider.clone();
            let id = handle.id.0.clone();
            tokio::spawn(async move { provider.read_v2_frame(None, &id).await })
        };
        let answer = tokio::time::timeout(Duration::from_secs(1), reading)
            .await
            .expect("eviction does not return the stored frame")
            .expect("read task");
        assert!(answer.is_none(), "{answer:?}");
        drop(hold);
        let evicted = provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .expect("text stays after eviction");
        assert_eq!(image_count(&evicted), 0);
        assert!(matches!(
            view(&evicted.nodes).first(),
            Some(FrameNode::Text(text)) if text == "kept"
        ));

        provider.instances.read().await[&handle.id]
            .grants
            .lock()
            .expect("grant book")
            .clear();
        assert!(provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .is_none());
        assert!(provider
            .host_state
            .frames
            .lock()
            .expect("frames")
            .get(&handle.id.0)
            .is_some_and(|stored| {
                view(&stored.frame.nodes)
                    .iter()
                    .any(|node| matches!(node, FrameNode::Text(text) if text == "kept"))
            }));
    }

    fn quiet_v2_engine() -> Engine {
        let mut config = ComponentProvider::v2_config();
        config.macos_use_mach_ports(false);
        Engine::new(&config).expect("v2 engine without a ticker")
    }

    async fn drive_v2_guest(
        engine: &Engine,
        component: Component,
        fuel: u64,
        fuel_slice: u64,
        max_ticks: u64,
        close: bool,
    ) -> String {
        let (sender, receiver) = mpsc::unbounded_channel();
        let _open = (!close).then_some(sender);
        let (ready_tx, _ready_rx) = tokio::sync::oneshot::channel();
        let control = V2RunControl {
            exit_order: None,
            runtime_limit: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(close)),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
            max_ticks,
            fuel,
            fuel_slice,
            pending_read: Arc::new(AtomicBool::new(false)),
            wall_clock: false,
            delivered_ticks: None,
            #[cfg(feature = "test-fixtures")]
            observed_inputs: None,
        };
        match ComponentProvider::run_v2(
            engine.clone(),
            component,
            ComponentState::new(None, "v2".into(), None),
            receiver,
            control,
            ready_tx,
        )
        .await
        {
            Ok(ending) => ending.to_string(),
            Err(error) => error.to_string(),
        }
    }

    /// One tick is four yields. The clock moves only when a guest gives the
    /// thread back, so the row does not use a wall-clock budget. Both guests
    /// use the production fuel and slice. A slice as large as that fuel lets
    /// the busy guest run without yielding.
    #[tokio::test(flavor = "current_thread")]
    async fn v2_busy_guest_does_not_finish_before_a_second_guest() {
        const TURNS_PER_TICK: u64 = 4;
        const SHORT_STARTS_AT: u64 = 2;
        const BUSY_TICKS: u64 = 12;
        let engine = quiet_v2_engine();
        let busy = Component::new(
            &engine,
            v2_variant(&[(
                "call $new global.set $set\n      call $next)",
                "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
            )]),
        )
        .expect("busy guest");
        let short = Component::new(&engine, v2_variant(&[])).expect("short guest");
        let turns = Arc::new(AtomicU64::new(0));
        let (clock_turns, busy_turns, short_turns) = (turns.clone(), turns.clone(), turns);
        let (engine_busy, engine_short, clock_engine) = (engine.clone(), engine.clone(), engine);
        let mut work = std::pin::pin!(async move {
            let busy_run = async move {
                let ending = drive_v2_guest(
                    &engine_busy,
                    busy,
                    crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
                    V2_FUEL_SLICE,
                    BUSY_TICKS,
                    false,
                )
                .await;
                (ending, busy_turns.load(Ordering::Relaxed) / TURNS_PER_TICK)
            };
            let short_run = async move {
                while short_turns.load(Ordering::Relaxed) / TURNS_PER_TICK < SHORT_STARTS_AT {
                    tokio::task::yield_now().await;
                }
                let ending = drive_v2_guest(
                    &engine_short,
                    short,
                    crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
                    V2_FUEL_SLICE,
                    BUSY_TICKS * 4,
                    true,
                )
                .await;
                (ending, short_turns.load(Ordering::Relaxed) / TURNS_PER_TICK)
            };
            tokio::join!(busy_run, short_run)
        });
        let ((busy_ending, busy_at), (short_ending, short_at)) = std::future::poll_fn(|context| {
            let poll = std::future::Future::poll(work.as_mut(), context);
            if poll.is_pending() {
                let turn = clock_turns.fetch_add(1, Ordering::Relaxed) + 1;
                if turn % TURNS_PER_TICK == 0 {
                    clock_engine.increment_epoch();
                }
                assert!(
                    turn <= BUSY_TICKS * TURNS_PER_TICK * 8,
                    "turns ran past the budget"
                );
            }
            poll
        })
        .await;
        assert!(
            short_at >= SHORT_STARTS_AT
                && short_at < busy_at
                && short_ending == "stopped"
                && busy_ending.contains(ENDING_EPOCH_DEADLINE),
            "short guest {short_ending} at tick {short_at}, busy guest {busy_ending} at tick {busy_at}"
        );
    }

    #[tokio::test]
    async fn v2_panic_and_abort_clean_up_activation() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        provider.panic_next_v2.store(true, Ordering::Release);
        let panicked = load_v2_fixture(&provider, bytes.clone()).await;
        assert!(provider.start(&panicked).await.is_err());
        assert!(v2_ending(&provider, &panicked)
            .await
            .starts_with("panicked:"));
        assert!(provider.instances.read().await.is_empty());

        let aborted = load_v2_fixture(&provider, bytes).await;
        provider.start(&aborted).await.unwrap();
        provider.instances.read().await[&aborted.id]
            .task
            .as_ref()
            .unwrap()
            .abort();
        assert_eq!(v2_ending(&provider, &aborted).await, "cancelled");
        assert!(provider.instances.read().await.is_empty());
    }

    async fn press_fixture() -> (
        ComponentProvider,
        ComponentState,
        mpsc::UnboundedReceiver<v2::elastos::bus::types::Event>,
    ) {
        let provider = ComponentProvider::new();
        // These dispatch tests use a test receiver, never a guest export.
        let bytes = wat::parse_str("(component)").unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let (tx, rx) = mpsc::unbounded_channel();
        let mut state = ComponentState::new(None, handle.id.0.clone(), Some("person:a".into()));
        state.frames = provider.host_state.frames.clone();
        let mut instances = provider.instances.write().await;
        let instance = instances.get_mut(&handle.id).unwrap();
        instance.events = Some(tx);
        state.grants = instance.grants.clone();
        drop(instances);
        state
            .present_document(vec![Block::Button {
                action: "save".into(),
                spans: vec![crate::providers::bus2_ui::Span::Plain("Save".into())],
                grant: None,
                disabled: false,
            }])
            .unwrap();
        (provider, state, rx)
    }

    #[tokio::test]
    async fn v2_file_picker_checks_the_frame_before_issuing_a_single_read_grant() {
        use crate::providers::bus2_ui::{accept_frame, encode_frame, Span, MAX_ANSWER_BYTES};
        use v2::elastos::bus::types::Event;

        let (provider, mut state, mut rx) = press_fixture().await;
        let app = state.capsule_id.clone();
        let nodes = vec![Block::FilePickerIntent {
            action: "attach".into(),
            spans: vec![Span::Plain("Choose a file".into())],
            grant: None,
            disabled: false,
        }];
        let read = || provider.read_v2_frame(Some("person:a"), &app);
        let base = read().await.unwrap().revision;
        state.present_document(nodes.clone()).unwrap();
        let frame = read().await.unwrap();
        let wire = accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).unwrap();
        assert_eq!(wire.nodes[0]["kind"], "file-picker-intent");

        let chosen = "localhost://Users/a/Documents/chosen.txt";
        let calls = AtomicUsize::new(0);
        let issue = |resource: &str| {
            assert_eq!(resource, "Documents/chosen.txt");
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(("picked-grant".into(), chosen.into()))
        };
        let select = || PickerInput::Select {
            resource: "Documents/chosen.txt",
            issue: &issue,
        };
        assert_eq!(
            provider
                .pick_v2_frame("person:a", &app, base, "attach", select())
                .await,
            Err("the frame revision is stale")
        );
        assert_eq!(
            provider
                .pick_v2_frame("person:b", &app, frame.revision, "attach", select())
                .await,
            Err("the frame belongs to another principal")
        );
        assert_eq!(
            provider
                .press_v2_frame(Some("person:a"), &app, frame.revision, "attach")
                .await,
            Err("the action type does not match the file picker")
        );
        provider
            .pick_v2_frame(
                "person:a",
                &app,
                frame.revision,
                "attach",
                PickerInput::Browse,
            )
            .await
            .unwrap();
        provider
            .pick_v2_frame(
                "person:a",
                &app,
                frame.revision,
                "attach",
                PickerInput::Cancel,
            )
            .await
            .unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Cancelled(action)) if action == "attach"));
        assert!(rx.try_recv().is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(state.grants.lock().unwrap().blocks_read("picked-grant"));

        state.present_document(nodes).unwrap();
        let rev = read().await.unwrap().revision;
        provider
            .pick_v2_frame("person:a", &app, rev, "attach", select())
            .await
            .unwrap();
        assert_eq!(
            provider
                .pick_v2_frame("person:a", &app, rev, "attach", select())
                .await,
            Err("the file picker request was already answered")
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let Ok(Event::FilePicked((action, name))) = rx.try_recv() else {
            panic!("the app hears of the choice");
        };
        assert_eq!(action, "attach");
        // The app gets a name for the grant, never the grant.
        assert!(name.starts_with("shared-file:"), "{name}");
        assert!(rx.try_recv().is_err());
        let mut request = v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Users/a/Documents/other.txt".into(),
            operation: "read".into(),
            grant: Some(name.clone()),
            params: br#"{"max_bytes":8}"#.to_vec(),
        };
        assert!(
            matches!(state.begin_read(&request, false), Err(V2BusError::Denied(why))
            if why == "the grant does not read that resource")
        );
        // A refusal of the Runtime does not spell out which file it was.
        state.hostcall = Some(Arc::new(move |line, _, _| {
            assert!(!line.contains("shared-file:"));
            Ok(format!(
                r#"{{"id":1,"response":{{"type":"resource_result","result":{{"status":"error","code":"not_found","message":"no {chosen}"}}}}}}"#
            ))
        }));
        let mut gone = request.clone();
        gone.resource = "elastos://picker/selection".into();
        assert!(
            matches!(state.windowed_read(&gone, false), Err(V2BusError::NotFound(why))
            if why == "Home could not read the shared file")
        );
        request.resource = "elastos://picker/selection".into();
        state.hostcall = Some(Arc::new(move |line, _, principal| {
            let envelope: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(principal, Some("person:a"));
            assert_eq!(envelope["request"]["uri"], chosen);
            assert_eq!(envelope["request"]["body"]["path"], chosen);
            assert_eq!(envelope["request"]["token"], "picked-grant");
            Ok(r#"{"id":1,"response":{"type":"resource_result","result":{"status":"ok","data":{"content":{"b64":"aGk="},"size":2}}}}"#.into())
        }));
        assert_eq!(state.windowed_read(&request, false).unwrap().bytes, b"hi");
        provider
            .deliver_grant_revoked(&CapsuleId::new(&app), "picked-grant")
            .await
            .unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::GrantRevoked(ended)) if ended == name));
        assert!(
            matches!(state.begin_read(&request, false), Err(V2BusError::Denied(why))
            if why == "the grant is closed")
        );
    }

    #[tokio::test]
    async fn v2_second_press_of_the_same_button_is_refused() {
        let (provider, state, mut rx) = press_fixture().await;
        let revision = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        assert!(provider
            .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
            .await
            .is_ok());
        assert_eq!(
            provider
                .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
                .await,
            Err("the button was already pressed")
        );
        assert!(
            matches!(rx.try_recv(), Ok(v2::elastos::bus::types::Event::Pressed(action)) if action == "save")
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn v2_display_blocks_reach_home_and_invalid_updates_keep_the_frame() {
        use crate::providers::bus2_ui::{accept_frame, encode_frame, MAX_ANSWER_BYTES};
        use serde_json::json;
        use v2::elastos::bus::ui::{Block as Guest, Card, StatusBadge, Table};

        let (provider, mut host, _events) = press_fixture().await;
        let (headers, rows) = (vec!["File".into()], vec![vec!["My file: 📄".into()]]);
        let (title, body) = ("Notes".into(), "Line 1\nLine 2".into());
        let (label, state) = ("Save".into(), "Ready".into());
        let document = [
            Guest::Table(Table { headers, rows }),
            Guest::Card(Card { title, body }),
            Guest::StatusBadge(StatusBadge { label, state }),
        ];
        host.present_document(document.map(host_block).into())
            .unwrap();
        let app = host.capsule_id.clone();
        let read = || provider.read_v2_frame(Some("person:a"), &app);
        let frame = read().await.unwrap();
        let wire = accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).unwrap();
        assert_eq!(wire.revision, frame.revision);
        let expected = [
            json!({"kind":"table","headers":["File"],"rows":[["My file: 📄"]]}),
            json!({"kind":"card","title":"Notes","body":"Line 1\nLine 2"}),
            json!({"kind":"status_badge","label":"Save","state":"Ready"}),
        ];
        assert_eq!(wire.nodes, expected);
        let invalid = vec![Block::Rule, Block::Table(vec![], vec![])];
        let err = host.present_document(invalid).unwrap_err();
        assert!(matches!(err, V2BusError::Invalid(why) if why == "a table has 1 to 8 columns"));
        assert_eq!(read().await.unwrap(), frame);
    }

    #[tokio::test]
    async fn v2_widget_presses_use_declared_types_and_refuse_stale_or_repeated_input() {
        use crate::providers::bus2_ui::{
            accept_frame, encode_frame, FrameControl, Span, Tab, MAX_ANSWER_BYTES,
        };
        use v2::elastos::bus::types::Event;
        let (provider, mut state, mut rx) = press_fixture().await;
        let control = |action: &str| FrameControl {
            action: action.into(),
            grant: None,
            disabled: false,
        };
        let label = |text: &str| vec![Span::Plain(text.into())];
        let nodes = vec![
            Block::Tabs {
                tabs: vec![
                    Tab {
                        spans: label("Local"),
                        content: label("First"),
                        selection: None,
                    },
                    Tab {
                        spans: label("Remote"),
                        content: label("Second"),
                        selection: Some(control("remote")),
                    },
                ],
            },
            Block::ModalConfirm {
                spans: label("Remove"),
                prompt: label("Remove note?"),
                control: control("remove"),
            },
        ];
        state.present_document(nodes.clone()).unwrap();
        let app = state.capsule_id.clone();
        let read = || provider.read_v2_frame(Some("person:a"), &app);
        let previous = read().await.unwrap();
        state.present_document(nodes).unwrap();
        let frame = read().await.unwrap();
        let wire = accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).unwrap();
        assert_eq!(wire.nodes[0]["tabs"][1]["action"], "remote");
        assert_eq!(wire.nodes[1]["kind"], "modal-confirm");
        let press = |revision, action: &'static str| {
            provider.press_v2_frame(Some("person:a"), &state.capsule_id, revision, action)
        };
        assert_eq!(
            press(previous.revision, "remove").await,
            Err("the frame revision is stale")
        );
        assert!(press(frame.revision, "local").await.is_err());
        assert!(provider
            .submit_v2_frame(
                Some("person:a"),
                &state.capsule_id,
                frame.revision,
                "remove",
                "yes"
            )
            .await
            .is_err());
        assert!(rx.try_recv().is_err());
        press(frame.revision, "remote").await.unwrap();
        press(frame.revision, "remove").await.unwrap();
        assert!(press(frame.revision, "remove").await.is_err());
        assert!(matches!(rx.try_recv(), Ok(Event::TabSelected(action)) if action == "remote"));
        assert!(matches!(rx.try_recv(), Ok(Event::Confirmed(action)) if action == "remove"));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn v2_press_with_a_stale_frame_revision_is_refused() {
        let (provider, mut state, mut rx) = press_fixture().await;
        let old = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap();
        state.present_document(old.nodes).unwrap();
        let current = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        assert!(current > old.revision);
        assert_eq!(
            provider
                .press_v2_frame(Some("person:a"), &state.capsule_id, old.revision, "save")
                .await,
            Err("the frame revision is stale")
        );
        assert!(rx.try_recv().is_err());
        assert!(provider
            .press_v2_frame(Some("person:a"), &state.capsule_id, current, "save")
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn v2_press_checks_principal_declaration_revoke_and_expiry() {
        let (provider, mut state, mut rx) = press_fixture().await;
        let frame = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap();
        assert!(provider
            .press_v2_frame(Some("person:b"), &state.capsule_id, frame.revision, "save")
            .await
            .is_err());
        assert!(provider
            .press_v2_frame(
                Some("person:a"),
                &state.capsule_id,
                frame.revision,
                "undeclared"
            )
            .await
            .is_err());
        assert!(rx.try_recv().is_err());
        let mut nodes = frame.nodes;
        let Block::Button { grant, .. } = &mut nodes[0] else {
            panic!("button");
        };
        *grant = Some("write".into());
        state
            .grants
            .lock()
            .unwrap()
            .hold("write", "localhost://note", "write");
        state.present_document(nodes.clone()).unwrap();
        let revision = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        note_delivered_event(
            &state.grants,
            &state.frames,
            &state.capsule_id,
            &v2::elastos::bus::types::Event::GrantRevoked("write".into()),
        );
        assert!(provider
            .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
            .await
            .is_err());
        state
            .grants
            .lock()
            .unwrap()
            .hold("expiring", "localhost://note", "write");
        let Block::Button { grant, .. } = &mut nodes[0] else {
            panic!("button");
        };
        *grant = Some("expiring".into());
        state.present_document(nodes).unwrap();
        let revision = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        state.grants.lock().unwrap().testing_expire("expiring");
        assert!(provider
            .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
            .await
            .is_err());
        assert!(matches!(
            &provider
                .read_v2_frame(Some("person:a"), &state.capsule_id)
                .await
                .unwrap()
                .nodes[0],
            Block::Button { disabled: true, .. }
        ));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn v2_press_refuses_each_stopped_state_on_an_enabled_button() {
        for stopped_state in ["closed book", "stop requested", "cancel requested"] {
            let (provider, state, mut rx) = press_fixture().await;
            let revision = provider
                .read_v2_frame(Some("person:a"), &state.capsule_id)
                .await
                .unwrap()
                .revision;
            {
                let instances = provider.instances.read().await;
                let instance = &instances[&CapsuleId::new(&state.capsule_id)];
                match stopped_state {
                    "closed book" => instance.grants.lock().unwrap().clear(),
                    "stop requested" => instance.stop_requested.store(true, Ordering::Release),
                    "cancel requested" => instance.cancel_requested.store(true, Ordering::Release),
                    _ => unreachable!(),
                }
            }
            assert_eq!(
                provider
                    .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
                    .await,
                Err("the app has stopped"),
                "{stopped_state}"
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn v2_press_refuses_a_closed_pipe_before_consuming_the_button() {
        let (provider, state, rx) = press_fixture().await;
        let revision = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        drop(rx);
        assert_eq!(
            provider
                .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
                .await,
            Err("the guest event pipe is closed")
        );
        assert!(
            !provider.host_state.frames.lock().unwrap()[&state.capsule_id]
                .pressed
                .contains("save")
        );
    }

    #[tokio::test]
    async fn v2_concurrent_presses_deliver_once_and_present_resets_consumption() {
        let (provider, mut state, mut rx) = press_fixture().await;
        let frame = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            provider.press_v2_frame(Some("person:a"), &state.capsule_id, frame.revision, "save"),
            provider.press_v2_frame(Some("person:a"), &state.capsule_id, frame.revision, "save")
        );
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        assert!(matches!(
            rx.try_recv(),
            Ok(v2::elastos::bus::types::Event::Pressed(_))
        ));
        assert!(rx.try_recv().is_err());
        state.present_document(frame.nodes).unwrap();
        let revision = provider
            .read_v2_frame(Some("person:a"), &state.capsule_id)
            .await
            .unwrap()
            .revision;
        assert!(provider
            .press_v2_frame(Some("person:a"), &state.capsule_id, revision, "save")
            .await
            .is_ok());
    }

    /// A stop empties the grant book the guest holds and drops its frame.
    #[tokio::test]
    async fn v2_stop_clears_the_grant_book_and_the_frame() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let book = provider.instances.read().await[&handle.id].grants.clone();
        book.lock()
            .unwrap()
            .hold("g1", "localhost://Users/self/Documents/note.bin", "read");
        provider.host_state.frames.lock().expect("frames").insert(
            handle.id.0.clone(),
            StoredFrame {
                revision: 0,
                pressed: HashSet::new(),
                principal: None,
                frame: crate::providers::bus2_ui::Frame {
                    revision: 0,
                    nodes: blocks(vec![FrameNode::Text("up".into())]),
                },
            },
        );
        provider.start(&handle).await.unwrap();
        assert!(provider.read_v2_frame(None, &handle.id.0).await.is_some());
        provider.stop(&handle).await.unwrap();
        assert!(book.lock().unwrap().is_empty());
        assert!(provider.read_v2_frame(None, &handle.id.0).await.is_none());
    }

    /// Forgetting a guest drops the book and the frame. A delivered
    /// grant-revoked drops the host's copy while the guest is still running,
    /// and only when the frame names that grant.
    #[tokio::test]
    async fn v2_forget_and_revoke_drop_the_host_frame() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let forgotten = load_v2_fixture(&provider, bytes.clone()).await;
        let book = provider.instances.read().await[&forgotten.id]
            .grants
            .clone();
        book.lock()
            .unwrap()
            .hold("g1", "localhost://Users/self/Documents/note.bin", "read");
        provider.host_state.frames.lock().expect("frames").insert(
            forgotten.id.0.clone(),
            StoredFrame {
                revision: 0,
                pressed: HashSet::new(),
                principal: Some("person:local:a".into()),
                frame: crate::providers::bus2_ui::Frame {
                    revision: 0,
                    nodes: blocks(vec![FrameNode::Text("up".into())]),
                },
            },
        );
        provider.forget_instance(&forgotten.id).await;
        assert!(book.lock().unwrap().is_empty());
        assert!(provider
            .read_v2_frame(Some("person:local:a"), &forgotten.id.0)
            .await
            .is_none());

        let handle = load_v2_fixture(&provider, bytes).await;
        provider.start(&handle).await.unwrap();
        provider.host_state.frames.lock().expect("frames").insert(
            handle.id.0.clone(),
            StoredFrame {
                revision: 0,
                pressed: HashSet::new(),
                principal: None,
                frame: crate::providers::bus2_ui::Frame {
                    revision: 0,
                    nodes: blocks(vec![FrameNode::Text("stay".into())]),
                },
            },
        );
        provider
            .deliver_grant_revoked(&handle.id, "g1")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            provider
                .read_v2_frame(None, &handle.id.0)
                .await
                .expect("a text frame stays")
                .nodes,
            vec![Block::text("stay")]
        );
        provider.host_state.frames.lock().expect("frames").insert(
            handle.id.0.clone(),
            StoredFrame {
                revision: 0,
                pressed: HashSet::new(),
                principal: None,
                frame: crate::providers::bus2_ui::Frame {
                    revision: 0,
                    nodes: blocks(vec![FrameNode::Image {
                        grant: "g1".into(),
                        resource: "localhost://Local/x".into(),
                    }]),
                },
            },
        );
        provider
            .deliver_grant_revoked(&handle.id, "g1")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let empty = provider
                    .read_v2_frame(None, &handle.id.0)
                    .await
                    .is_some_and(|frame| {
                        matches!(
                            frame.nodes.first(),
                            Some(Block::Image { empty: true, resource, .. })
                                if resource == "localhost://Local/x"
                        )
                    });
                if empty {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the image becomes a named empty place");
        assert!(provider.instances.read().await.contains_key(&handle.id));
        provider.stop(&handle).await.unwrap();
    }

    #[tokio::test]
    async fn v2_invoke_refusal_closes_guest_body_and_completes_its_writer() {
        let provider = ComponentProvider::new();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-invoke-body.wat"
        ))
        .unwrap();
        let handle = provider.load_admitted(bytes, manifest).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), provider.start(&handle))
            .await
            .expect("guest start completes")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    assert_eq!(
                        ending, "returned",
                        "empty read params are invalid and the writer ends"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the refused body writer must finish after the host closes its reader");
        assert!(provider.instances.read().await.is_empty());
    }

    fn provider_invoke_ok() -> String {
        concat!(
            r#"{"id":1,"response":{"type":"resource_result","result":{"status":"ok"},"#,
            r#""audit":"w1","use_spent":true}}"#
        )
        .to_string()
    }

    fn provider_invoke_source(resource: &str, operation: &str) -> String {
        let len = format!("i32.const {} ;; resource length", resource.len());
        let mut source =
            include_str!("../../../../tests/fixtures/components/v2-provider-invoke.wat")
                .replacen("elastos://object/stat", resource, 1)
                .replacen("i32.const 21 ;; resource length", &len, 1);
        if operation != "write" {
            let anchor = "(data (i32.const 224) \"{\\\"n\\\":1}\")";
            assert!(source.contains(anchor), "operation anchor missing");
            let planted = format!("{anchor}\n    (data (i32.const 320) \"{operation}\")");
            source = source.replacen(anchor, &planted, 1).replacen(
                "i32.const 72 i32.const 200 i32.store",
                "i32.const 72 i32.const 320 i32.store",
                1,
            );
            source = source.replacen(
                "i32.const 76 i32.const 5 i32.store",
                &format!("i32.const 76 i32.const {} i32.store", operation.len()),
                1,
            );
        }
        source
    }

    fn provider_invoke_guest(resource: &str, operation: &str) -> Vec<u8> {
        wat::parse_str(provider_invoke_source(resource, operation)).expect("provider invoke guest")
    }

    const WORKSPACE: &str = "elastos://assistant/workspace-v2";
    const WORKSPACE_BYTES: usize = 8 * 1024 * 1024;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workspace_guest_receives_typed_refusals() {
        for (op, code, status, variant) in [
            (
                "put",
                "assistant_workspace_revision_conflict",
                409,
                "conflict",
            ),
            (
                "put",
                "assistant_workspace_migration_conflict",
                409,
                "conflict",
            ),
            ("put", "protected_record_kept_elsewhere", 403, "denied"),
            ("get", "principal_context_required", 403, "denied"),
            ("put", "invalid_workspace", 400, "invalid"),
            ("get", "workspace_unavailable", 503, "unavailable"),
        ] {
            let provider = ComponentProvider::new();
            provider.set_bus_hostcall(Arc::new(move |_, _, _| {
                Ok(serde_json::json!({"id":1,"response":{"type":"error",
                    "code":code,"status":status,"message":"detail","use_spent":true}})
                .to_string())
            }));
            let guest = load_v2_fixture(&provider, provider_invoke_guest(WORKSPACE, op)).await;
            provider
                .testing_hold_grant(&guest.id, "grant-token", WORKSPACE, op)
                .await;
            provider.start(&guest).await.unwrap();
            let ending = invoke_ending(&provider, &guest).await;
            let expected = format!("the app ended: {variant}: {code}: detail");
            assert!(ending.ends_with(&expected), "{code}: {ending}");
        }
    }

    #[test]
    fn only_exact_workspace_put_gets_the_larger_body() {
        let mut request = invoke_request(WORKSPACE, "put");
        request.params = object_of_len(V2_INVOKE_BODY_MAX + 1);
        refuse_unbounded_invoke_request(&request).expect("exact workspace put");
        request.resource = "localhost://assistant/workspace-v2".into();
        refuse_unbounded_invoke_request(&request).expect("the same by its new name");
        for (uri, op) in [
            (WORKSPACE, "get"),
            (WORKSPACE, "PUT"),
            (WORKSPACE, "Put"),
            (WORKSPACE, "puts"),
            (WORKSPACE, "putWorkspace"),
            (WORKSPACE, ""),
            ("", "put"),
            ("ELASTOS://ASSISTANT/WORKSPACE-V2", "put"),
            ("elastos://Assistant/workspace-v2", "put"),
            ("elastos://assistants/workspace-v2", "put"),
            ("elastos://assistant/workspaceV2", "put"),
            ("elastos://assistant/workspace-v2?", "put"),
            ("elastos://assistant/workspace-v2#x", "put"),
            ("elastos://assistant//workspace-v2", "put"),
            ("elastos://assistant/./workspace-v2", "put"),
            ("elastos://assistant/../workspace-v2", "put"),
            ("elastos://[::1]/workspace-v2", "put"),
            ("file:///tmp/workspace-v2", "put"),
        ] {
            request.resource = uri.into();
            request.operation = op.into();
            assert!(
                matches!(refuse_unbounded_invoke_request(&request),
                Err(V2BusError::Invalid(m)) if m == "invoke body is over the cap"),
                "{uri} {op}"
            );
        }
    }

    #[test]
    fn workspace_frame_uses_one_hold_and_spends_a_refused_use() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let mut request = invoke_request(WORKSPACE, "put");
        request.params.clear();
        state
            .grants
            .lock()
            .unwrap()
            .hold_limited("g", WORKSPACE, "put", Some(1), None);
        let body = serde_json::json!({"draft":"a".repeat(2 * 1024 * 1024)});
        let input = ReadHold::try_reserve(&state.reads, 2 * 1024 * 1024).unwrap();
        let pending = state
            .begin_provider_invoke(&request, body.clone(), input)
            .expect("large workspace frame");
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let room = host - pending.bridge.line.len();
        assert!(read_room(&state.reads, room));
        assert!(!read_room(&state.reads, room + 1));
        let held = crate::providers::bus2_stream::ReadHold::try_reserve(
            &state.reads,
            room - pending.bridge.line.len() + 1,
        )
        .unwrap();
        assert!(
            matches!(state.begin_provider_invoke(&request, body, ReadHold::empty()),
            Err(V2BusError::Unavailable(m)) if m == "the host read cap is already in use")
        );
        drop(held);
        let raw = serde_json::json!({"id":1,"response":{"type":"error","code":"invalid_workspace","message":"fields","use_spent":true}});
        assert!(
            matches!(state.finish_provider_invoke(pending, Ok(raw.to_string())),
            Err(V2BusError::Invalid(m)) if m == "invalid_workspace: fields")
        );
        assert!(state.grants.lock().unwrap().blocks_read("g"));
        assert!(read_room(&state.reads, host));
    }

    #[test]
    fn workspace_put_bounds_params_stream_and_envelope_separately() {
        let (state, mut request) = granted_invoke(WORKSPACE);
        request.operation = "put".into();
        request.params = object_of_len(WORKSPACE_BYTES);
        refuse_unbounded_invoke_request(&request).expect("8 MiB params");
        request.params.push(b' ');
        let err = refuse_unbounded_invoke_request(&request).unwrap_err();
        assert!(matches!(err, V2BusError::Invalid(m) if m == "invoke body is over the cap"));
        request.params.clear();
        let check = |body| match state.begin_provider_invoke(&request, body, ReadHold::empty()) {
            Err(V2BusError::Invalid(m)) => {
                assert_eq!(m, "provider invoke is over the bridge frame")
            }
            _ => panic!("oversize encoded body reached the bridge"),
        };
        check(serde_json::json!({"j":"a".repeat(WORKSPACE_BYTES - 7)}));
        let small = serde_json::json!({});
        let overhead = state
            .begin_provider_invoke(&request, small.clone(), ReadHold::empty())
            .unwrap()
            .bridge
            .line
            .len()
            - 2;
        request
            .grant
            .as_mut()
            .unwrap()
            .push_str(&"x".repeat(V2_BRIDGE_FRAME_MAX - overhead));
        state
            .grants
            .lock()
            .unwrap()
            .hold(request.grant.as_ref().unwrap(), WORKSPACE, "put");
        state
            .begin_provider_invoke(&request, small.clone(), ReadHold::empty())
            .expect("1 MiB envelope");
        request.grant.as_mut().unwrap().push('x');
        state
            .grants
            .lock()
            .unwrap()
            .hold(request.grant.as_ref().unwrap(), WORKSPACE, "put");
        assert!(
            matches!(state.begin_provider_invoke(&request, small, ReadHold::empty()),
            Err(V2BusError::Invalid(m)) if m == "provider invoke is over the bridge frame")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn workspace_guest_can_use_the_full_body_budget() {
        for stream in [true, false] {
            for len in [WORKSPACE_BYTES, WORKSPACE_BYTES + 1] {
                let provider = ComponentProvider::new();
                let calls = Arc::new(AtomicUsize::new(0));
                let seen = calls.clone();
                provider.set_bus_hostcall_async(Arc::new(move |line, _, _| {
                    let value: serde_json::Value = serde_json::from_str(line).unwrap();
                    assert_eq!(
                        value["request"]["body"]["j"].as_str().unwrap().len(),
                        len - 8
                    );
                    seen.fetch_add(1, Ordering::Relaxed);
                    Box::pin(async { Ok(provider_invoke_ok()) })
                }));
                let template = if stream {
                    include_str!("../../../../tests/fixtures/components/v2-provider-invoke.wat")
                } else {
                    include_str!("../../../../tests/fixtures/components/v2-provider-params.wat")
                };
                let source = template.replace(SHORT_RESOURCE, WORKSPACE)
                    .replace("i32.const 21 ;; resource length", &format!("i32.const {}", WORKSPACE.len()))
                    .replace(r#"(data (i32.const 200) "write")"#, r#"(data (i32.const 200) "put")"#)
                    .replace("i32.const 76 i32.const 5", "i32.const 76 i32.const 3")
                    .replace("(memory (export \"memory\") 1)", "(memory (export \"memory\") 130)")
                    .replace("(global $heap", &format!(r#"(data (i32.const 65536) "{{\"j\":\"")
                        (data (i32.const {}) "\"}}")
                        (global $heap"#, INVOKE_BUFFER + len - 2))
                    .replace("call $new-set global.set $set", &format!(
                        "i32.const 65542 i32.const 97 i32.const {} memory.fill call $new-set global.set $set", len - 8))
                    .replace("i32.const 224 i32.const 7", &format!("i32.const 65536 i32.const {len}"))
                    .replace("i32.const 92 i32.const 224", "i32.const 92 i32.const 65536")
                    .replace("i32.const 96 i32.const 17", &format!("i32.const 96 i32.const {len}"));
                let guest = load_v2_fixture(&provider, wat::parse_str(source).unwrap()).await;
                provider
                    .testing_hold_grant(&guest.id, "grant-token", WORKSPACE, "put")
                    .await;
                provider.start(&guest).await.unwrap();
                let ending = invoke_ending(&provider, &guest).await;
                if len == WORKSPACE_BYTES {
                    assert_eq!(ending, "returned", "stream={stream}");
                    assert_eq!(calls.load(Ordering::Relaxed), 1);
                } else {
                    assert!(
                        ending.ends_with("the app ended: invalid: invoke body is over the cap"),
                        "{ending}"
                    );
                    assert_eq!(calls.load(Ordering::Relaxed), 0);
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_provider_invoke_delivers_json_body_and_honors_stop_during_parked_wait() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            Ok(provider_invoke_ok())
        }));
        let handle = load_v2_fixture(
            &provider,
            provider_invoke_guest("elastos://object/stat", "write"),
        )
        .await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", "elastos://object/stat", "write")
            .await;
        provider.start(&handle).await.unwrap();
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "returned", "{ending}");
        let line = calls.lock().expect("calls").pop().expect("bridge line");
        assert!(line.contains("\"operation\":\"write\""), "{line}");
        assert!(line.contains("\"n\":1"), "{line}");

        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let parked = Arc::new(tokio::sync::Notify::new());
        let entered = parked.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |line, _capsule, _principal| {
            let seen = seen.clone();
            let entered = entered.clone();
            let line = line.to_string();
            Box::pin(async move {
                seen.lock().expect("calls").push(line);
                entered.notify_one();
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(provider_invoke_ok())
            })
        }));
        let resource = "elastos://inspect/submit_agent_plan";
        let handle = load_v2_fixture(
            &provider,
            provider_invoke_guest(resource, "submit_agent_plan"),
        )
        .await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", resource, "submit_agent_plan")
            .await;
        provider.start(&handle).await.unwrap();
        let started = Instant::now();
        let reached = tokio::time::timeout(Duration::from_secs(2), parked.notified()).await;
        assert!(reached.is_ok(), "the parked call must reach the bridge");
        // The original 2 s watchdog covers the whole Stop, including the join.
        let stop = cooperative_stop(&provider, &handle, provider.stop(&handle));
        tokio::time::timeout(Duration::from_secs(2), stop)
            .await
            .expect("stop during a parked wait");
        assert!(started.elapsed() < Duration::from_secs(2));
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "stopped", "{ending}");
        let line = calls.lock().expect("calls").pop().expect("bridge line");
        assert!(
            line.contains("\"operation\":\"submit_agent_plan\""),
            "{line}"
        );
        assert!(line.contains("\"n\":1"), "{line}");
    }

    #[test]
    fn provider_host_deadline_keeps_a_plan_park_inside_the_wait() {
        let plan = "elastos://inspect/submit_agent_plan";
        assert_eq!(
            provider_host_deadline(plan, "submit_agent_plan"),
            V2_PLAN_HOST_DEADLINE
        );
        assert!(V2_PLAN_HOST_DEADLINE > Duration::from_secs(V2_PLAN_PARK_SECS));
        assert_eq!(provider_host_deadline(plan, "write"), V2_HOST_DEADLINE);
        for (name, operation, deadline) in [
            ("localhost://services/offers", "list", V2_APPROVAL_DEADLINE),
            ("elastos://services/offers", "change", V2_APPROVAL_DEADLINE),
            ("localhost://services/offers", "other", V2_HOST_DEADLINE),
            ("localhost://services/offers/x", "list", V2_HOST_DEADLINE),
        ] {
            assert_eq!(provider_host_deadline(name, operation), deadline, "{name}");
        }
        assert_eq!(
            provider_host_deadline("elastos://object/stat", "submit_agent_plan"),
            V2_HOST_DEADLINE
        );
        let runs = provider_host_deadline("elastos://model/runs/sha256/ab", "runs_get");
        assert_eq!(runs, V2_APPROVAL_DEADLINE);
        for (name, operation, deadline) in [
            (
                "localhost://inspect/submit_agent_plan",
                "submit_agent_plan",
                V2_PLAN_HOST_DEADLINE,
            ),
            (
                "localhost://model/runs/sha256/ab",
                "runs_get",
                V2_APPROVAL_DEADLINE,
            ),
            (
                "localhost://people/app/summary",
                "summary",
                V2_APPROVAL_DEADLINE,
            ),
            ("elastos://people/app/add", "add", V2_APPROVAL_DEADLINE),
            ("localhost://people/apps", "add", V2_HOST_DEADLINE),
            ("localhost://people/self/identity", "read", V2_HOST_DEADLINE),
        ] {
            assert_eq!(provider_host_deadline(name, operation), deadline);
        }
        assert_eq!(
            provider_host_deadline("elastos://model/other", "runs_get"),
            V2_HOST_DEADLINE
        );
    }

    /// Home reads a whole archive for each question about it.
    #[test]
    fn a_question_about_an_archive_may_take_as_long_as_home_works_on_it() {
        for operation in [
            "archive_entries",
            "archive_preview_entry",
            "archive_extract_entries",
        ] {
            for scheme in ["elastos", "localhost"] {
                let name = format!("{scheme}://object/{operation}");
                assert_eq!(
                    provider_host_deadline(&name, operation),
                    V2_APPROVAL_DEADLINE
                );
                assert_eq!(provider_host_deadline(&name, "stat"), V2_HOST_DEADLINE);
            }
        }
        for (name, operation) in [
            ("elastos://object/*", "archive_entries"),
            ("elastos://object/archive_entries/more", "archive_entries"),
            ("elastos://model/archive_entries", "archive_entries"),
        ] {
            assert_eq!(provider_host_deadline(name, operation), V2_HOST_DEADLINE);
        }
    }

    fn req(resource: &str, grant: Option<&str>) -> v2::elastos::bus::types::InvokeRequest {
        v2::elastos::bus::types::InvokeRequest {
            resource: resource.into(),
            operation: "write".into(),
            grant: grant.map(str::to_string),
            params: b"{}".to_vec(),
        }
    }

    fn saw(state: &ComponentState, resource: &str, grant: Option<&str>) -> String {
        let err = state
            .provider_invoke_grant(&req(resource, grant))
            .unwrap_err();
        format!("{err:?}")
    }

    #[test]
    fn provider_invoke_grant_refuses_before_the_bridge() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        state.sealed = true;
        let sealed = saw(&state, "elastos://object/stat", Some("g"));
        state.sealed = false;
        state.stop_requested.store(true, Ordering::Release);
        let closed = saw(&state, "elastos://object/stat", Some("g"));
        state.stop_requested.store(false, Ordering::Release);
        let system = saw(&state, "elastos://exit:01", Some("g"));
        let peer = saw(&state, "elastos://peer/x", Some("g"));
        let missing = saw(&state, "elastos://object/stat", None);
        state.grants.lock().expect("grant book").hold_limited(
            "g",
            "elastos://object/stat",
            "write",
            Some(0),
            None,
        );
        let spent = saw(&state, "elastos://object/stat", Some("g"));
        assert!(sealed.contains(SEALED_BRIDGE) && closed.contains(BOOK_CLOSED));
        assert!(system.contains("owns this backend") && peer.contains("peer calls"));
        assert!(missing.contains("capability grant") && spent.contains("spent"));
    }

    fn object_of_len(len: usize) -> Vec<u8> {
        assert!(len >= 8, "a JSON object needs a key and quotes");
        let mut bytes = Vec::with_capacity(len);
        bytes.extend_from_slice(br#"{"j":""#);
        bytes.extend(std::iter::repeat_n(b'a', len - 8));
        bytes.extend_from_slice(br#""}"#);
        assert_eq!(bytes.len(), len);
        bytes
    }

    fn journal_numbers(count: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(count.saturating_mul(4).saturating_add(16));
        bytes.extend_from_slice(br#"{"journal":["#);
        for index in 0..count {
            if index > 0 {
                bytes.push(b',');
            }
            bytes.extend_from_slice(b"255");
        }
        bytes.extend_from_slice(br#"]}"#);
        bytes
    }

    fn granted_invoke(resource: &str) -> (ComponentState, v2::elastos::bus::types::InvokeRequest) {
        let state = ComponentState::new(None, "capsule".into(), None);
        state
            .grants
            .lock()
            .expect("grant book")
            .hold("grant-token", resource, "write");
        (state, req(resource, Some("grant-token")))
    }

    #[test]
    fn invoke_body_rejects_a_bad_object_and_accepts_a_journal_under_the_frame() {
        assert_eq!(V2_INVOKE_BODY_MAX, V2_BRIDGE_FRAME_MAX);
        assert_eq!(V2_INVOKE_BODY_MAX, 1_048_576);
        let dup = invoke_body_object(br#"{"a":1,"a":2}"#, V2_INVOKE_BODY_MAX).unwrap_err();
        let dup_text = format!("{dup:?}");
        assert!(dup_text.contains("JSON"), "{dup_text}");
        assert!(dup_text.contains("duplicate key"), "{dup_text}");
        let list = invoke_body_object(b"[]", V2_INVOKE_BODY_MAX).unwrap_err();
        assert!(format!("{list:?}").contains("object"));

        let journal = journal_numbers(192 * 1024);
        assert!(journal.len() > 192 * 1024, "{}", journal.len());
        assert!(journal.len() < V2_INVOKE_BODY_MAX, "{}", journal.len());
        let value = invoke_body_object(&journal, V2_INVOKE_BODY_MAX)
            .expect("a 192 KiB journal is one object");
        assert_eq!(
            value["journal"].as_array().expect("numbers").len(),
            192 * 1024
        );
        let (state, request) = granted_invoke("elastos://object/stat");
        let pending = state
            .begin_provider_invoke(&request, value, ReadHold::empty())
            .expect("the journal fits in one bridge frame");
        assert!(pending.bridge.line.len() <= V2_BRIDGE_FRAME_MAX);
        assert!(pending.bridge.line.contains("\"journal\""));
    }

    #[test]
    fn a_body_near_the_cap_is_an_invalid_frame_not_an_internal_error() {
        let (state, request) = granted_invoke("elastos://object/stat");
        let near = object_of_len(1_048_500);
        let value = invoke_body_object(&near, V2_INVOKE_BODY_MAX)
            .expect("1,048,500 bytes is under the body cap");
        match state.begin_provider_invoke(&request, value, ReadHold::empty()) {
            Err(V2BusError::Invalid(message)) => {
                assert!(message.contains("frame"), "{message}");
            }
            Ok(pending) => {
                assert!(
                    pending.bridge.line.len() <= V2_BRIDGE_FRAME_MAX,
                    "a near-cap body left an oversized frame"
                );
            }
            Err(other) => panic!("near-cap body must be ok or invalid, got {other:?}"),
        }
        let full = object_of_len(V2_INVOKE_BODY_MAX);
        let value =
            invoke_body_object(&full, V2_INVOKE_BODY_MAX).expect("the body cap allows one MiB");
        match state.begin_provider_invoke(&request, value, ReadHold::empty()) {
            Err(V2BusError::Invalid(message)) => {
                assert!(message.contains("frame"), "{message}");
            }
            Ok(_) => panic!("a full body plus its envelope must be invalid"),
            Err(other) => {
                panic!("a full body plus its envelope must be invalid, got {other:?}")
            }
        }
    }

    #[test]
    fn an_oversize_streamed_invoke_body_stays_inside_the_read_cap() {
        let mut exact = InvokeBodySlot::default();
        let full = vec![b'a'; V2_INVOKE_BODY_MAX];
        assert!(store_invoke_body(&mut exact, &full));
        assert!(!exact.too_large);
        assert_eq!(exact.buf.len(), V2_INVOKE_BODY_MAX);
        assert!(exact.buf.capacity() <= V2_INVOKE_BODY_MAX);
        assert!(!store_invoke_body(&mut exact, b"b"));
        assert!(exact.too_large);
        assert!(exact.buf.is_empty());
        assert!(
            exact.buf.capacity() <= V2_INVOKE_BODY_MAX,
            "one extra byte grew the body to {}",
            exact.buf.capacity()
        );

        let mut streamed = InvokeBodySlot::default();
        let mut over = vec![b'x'; V2_INVOKE_BODY_MAX + 1];
        over[0] = b'{';
        assert!(!store_invoke_body(&mut streamed, &over));
        assert!(streamed.too_large);
        assert!(streamed.buf.is_empty());
        assert!(streamed.buf.capacity() <= V2_INVOKE_BODY_MAX);

        let err = invoke_body_object(&over, V2_INVOKE_BODY_MAX).unwrap_err();
        assert!(format!("{err:?}").contains("over the cap"), "{err:?}");
    }

    /// One chunk past the room must not be copied in and then thrown away.
    /// The bytes that fit stay at the capacity they already had.
    #[test]
    fn an_oversize_invoke_chunk_is_refused_before_the_body_grows() {
        let mut slot = InvokeBodySlot::default();
        let first = vec![b'a'; V2_INVOKE_BODY_MAX - 32];
        assert!(store_invoke_body(&mut slot, &first));
        let before = slot.buf.capacity();
        assert!(before <= V2_INVOKE_BODY_MAX);
        let extra = vec![b'b'; 64];
        assert!(!store_invoke_body(&mut slot, &extra));
        assert!(slot.too_large);
        assert!(slot.buf.is_empty());
        assert_eq!(
            slot.buf.capacity(),
            before,
            "an oversize chunk grew the body from {before} to {}",
            slot.buf.capacity()
        );
    }

    /// One-byte writes double the buffer instead of copying the whole body
    /// on every chunk. The cap still stops the growth.
    #[test]
    fn tiny_invoke_chunks_grow_the_body_by_doubling() {
        let mut slot = InvokeBodySlot::default();
        assert!(store_invoke_body(&mut slot, b"a"));
        assert!(store_invoke_body(&mut slot, b"b"));
        assert!(store_invoke_body(&mut slot, b"c"));
        assert_eq!(slot.buf, b"abc");
        assert!(
            slot.buf.capacity() >= 4,
            "three one-byte chunks left capacity {}",
            slot.buf.capacity()
        );
        assert!(slot.buf.capacity() <= V2_INVOKE_BODY_MAX);
    }

    const INVOKE_BUFFER: usize = 65_536;
    const SHORT_RESOURCE: &str = "elastos://object/stat";
    const SHORT_OPERATION: &str = "write";

    fn invoke_grow_pages(fill: usize) -> usize {
        if fill == 0 {
            return 0;
        }
        (INVOKE_BUFFER + fill).div_ceil(65_536).saturating_sub(1)
    }

    fn provider_invoke_component(guest: &str) -> String {
        let source = include_str!("../../../../tests/fixtures/components/v2-provider-invoke.wat");
        let start = source.find("(core module $guest\n").expect("guest module");
        let end = source
            .find("(core instance $guest-i ")
            .expect("guest instance");
        let mut component = String::with_capacity(source.len() + guest.len());
        component.push_str(&source[..start]);
        component.push_str("(core module $guest\n");
        component.push_str(guest);
        component.push_str("\n  )\n  ");
        component.push_str(&source[end..]);
        component
    }

    fn invoke_guest_prefix() -> &'static str {
        r#"
    (import "host" "invoke" (func $invoke (param i32 i32) (result i32)))
    (import "host" "new-stream" (func $new-stream (result i64)))
    (import "host" "write" (func $write (param i32 i32 i32) (result i32)))
    (import "host" "dropw" (func $dropw (param i32)))
    (import "host" "done" (func $done (param i32 i32 i32 i32)))
    (import "host" "new-set" (func $new-set (result i32)))
    (import "host" "join" (func $join (param i32 i32)))
    (memory (export "memory") 1)
    (data (i32.const 128) "elastos://object/stat")
    (data (i32.const 200) "write")
    (data (i32.const 208) "grant-token")
    (data (i32.const 400) "kept bytes")
    (global $heap (mut i32) (i32.const 1024))
    (global $set (mut i32) (i32.const 0))
    (global $writer (mut i32) (i32.const 0))
    (global $wait (mut i32) (i32.const 0))
    (global $phase (mut i32) (i32.const 0))
    (global $bad (mut i32) (i32.const 0))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $ptr i32) (local $mask i32) (local $end i32) (local $have i32)
      local.get 2 i32.const 1 i32.sub local.set $mask
      global.get $heap local.get $mask i32.add
      local.get $mask i32.const -1 i32.xor i32.and local.set $ptr
      local.get $ptr local.get 3 i32.add local.set $end
      memory.size i32.const 16 i32.shl local.set $have
      local.get $end local.get $have i32.gt_u
      if
        local.get $end local.get $have i32.sub
        i32.const 65535 i32.add
        i32.const 16 i32.shr_u
        memory.grow drop
      end
      local.get $end global.set $heap
      local.get $ptr)
    (func $park (param $handle i32) (result i32)
      local.get $handle global.get $set call $join
      global.get $set i32.const 4 i32.shl i32.const 2 i32.or)
    (func $ret-err (result i32)
      i32.const 256 i32.load i32.const 260 i32.load
      i32.const 264 i32.load i32.const 268 i32.load call $done
      i32.const 0)
"#
    }

    struct OpenInvoke {
        resource_ptr: usize,
        resource_len: usize,
        operation_ptr: usize,
        operation_len: usize,
        params_ptr: usize,
        params_len: usize,
    }

    fn open_invoke_guest(fields: OpenInvoke) -> Vec<u8> {
        let OpenInvoke {
            resource_ptr,
            resource_len,
            operation_ptr,
            operation_len,
            params_ptr,
            params_len,
        } = fields;
        if resource_ptr == 128 {
            assert_eq!(resource_len, SHORT_RESOURCE.len());
        }
        if operation_ptr == 200 {
            assert_eq!(operation_len, SHORT_OPERATION.len());
        }
        let fill = [resource_ptr, operation_ptr, params_ptr]
            .into_iter()
            .zip([resource_len, operation_len, params_len])
            .find_map(|(ptr, len)| (ptr == INVOKE_BUFFER).then_some(len))
            .expect("one field occupies the body buffer");
        let grow = invoke_grow_pages(fill);
        let body = format!(
            r#"
    (func $finish (result i32)
      global.get $writer call $dropw
      call $ret-err)
    (func (export "run") (param $events i32) (result i32)
      (local $pair i64) (local $code i32)
      i32.const {grow} memory.grow drop
      i32.const {INVOKE_BUFFER} i32.const 97 i32.const {fill} memory.fill
      call $new-set global.set $set
      call $new-stream local.tee $pair
      i64.const 32 i64.shr_u i32.wrap_i64 global.set $writer
      i32.const 64 i32.const {resource_ptr} i32.store
      i32.const 68 i32.const {resource_len} i32.store
      i32.const 72 i32.const {operation_ptr} i32.store
      i32.const 76 i32.const {operation_len} i32.store
      i32.const 80 i32.const 1 i32.store
      i32.const 84 i32.const 208 i32.store
      i32.const 88 i32.const 11 i32.store
      i32.const 92 i32.const {params_ptr} i32.store
      i32.const 96 i32.const {params_len} i32.store
      i32.const 100 i32.const 1 i32.store
      i32.const 104 local.get $pair i32.wrap_i64 i32.store
      i32.const 64 i32.const 256 call $invoke local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if call $finish return end
      local.get $code i32.const 4 i32.shr_u call $park)
    (func (export "callback") (param $event i32) (param $handle i32) (param $result i32) (result i32)
      local.get $event i32.const 1 i32.ne if unreachable end
      local.get $result i32.const 2 i32.ne if unreachable end
      call $finish)
"#
        );
        let source = provider_invoke_component(&format!("{}{body}", invoke_guest_prefix()));
        wat::parse_str(&source).unwrap_or_else(|err| panic!("open invoke guest: {err}"))
    }

    fn oversize_body_guest(len: usize) -> Vec<u8> {
        let grow = invoke_grow_pages(len);
        let body = format!(
            r#"
    (func $note (param $code i32)
      local.get $code i32.const 15 i32.and i32.const 1 i32.ne
      if i32.const 1 global.set $bad end
      local.get $code i32.const 4 i32.shr_u
      if i32.const 1 global.set $bad end)
    (func $finish (result i32)
      global.get $writer call $dropw
      global.get $bad
      if
        i32.const 1 i32.const 0 i32.const 400 i32.const 10 call $done
        i32.const 0 return
      end
      call $ret-err)
    (func $after-write (result i32)
      i32.const 1 global.set $phase
      global.get $wait call $park)
    (func $on-write (param $code i32) (result i32)
      local.get $code call $note
      call $after-write)
    (func $start-write (result i32)
      (local $code i32)
      global.get $writer i32.const {INVOKE_BUFFER} i32.const {len} call $write local.tee $code
      i32.const -1 i32.eq
      if
        global.get $writer call $park
        return
      end
      local.get $code call $on-write)
    (func (export "run") (param $events i32) (result i32)
      (local $pair i64) (local $code i32)
      i32.const {grow} memory.grow drop
      i32.const {INVOKE_BUFFER} i32.const 120 i32.const {len} memory.fill
      call $new-set global.set $set
      call $new-stream local.tee $pair
      i64.const 32 i64.shr_u i32.wrap_i64 global.set $writer
      i32.const 64 i32.const 128 i32.store
      i32.const 68 i32.const 21 i32.store
      i32.const 72 i32.const 200 i32.store
      i32.const 76 i32.const 5 i32.store
      i32.const 80 i32.const 1 i32.store
      i32.const 84 i32.const 208 i32.store
      i32.const 88 i32.const 11 i32.store
      i32.const 92 i32.const 0 i32.store
      i32.const 96 i32.const 0 i32.store
      i32.const 100 i32.const 1 i32.store
      i32.const 104 local.get $pair i32.wrap_i64 i32.store
      i32.const 64 i32.const 256 call $invoke local.set $code
      local.get $code i32.const 15 i32.and i32.const 2 i32.eq
      if
        i32.const 1 global.set $bad
        call $finish
        return
      end
      local.get $code i32.const 4 i32.shr_u global.set $wait
      call $start-write)
    (func (export "callback") (param $event i32) (param $handle i32) (param $result i32) (result i32)
      global.get $phase i32.const 1 i32.eq
      if
        local.get $event i32.const 1 i32.ne if unreachable end
        local.get $result i32.const 2 i32.ne if unreachable end
        call $finish
        return
      end
      local.get $event i32.const 3 i32.ne if unreachable end
      local.get $result call $on-write)
"#
        );
        let source = provider_invoke_component(&format!("{}{body}", invoke_guest_prefix()));
        wat::parse_str(&source).unwrap_or_else(|err| panic!("oversize body guest: {err}"))
    }

    async fn invoke_ending(provider: &ComponentProvider, handle: &CapsuleHandle) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("v2 task must end within the test bound")
    }

    /// The same refusal in this process and across the worker's two ends.
    async fn assert_invoke_refused_before_the_body_drains(bytes: Vec<u8>, needle: &str) {
        let worker = super::app_bus::tests::joined_and(true);
        for provider in [ComponentProvider::new(), worker] {
            assert_invoke_refused_by(provider, bytes.clone(), needle).await;
        }
    }

    async fn assert_invoke_refused_by(provider: ComponentProvider, bytes: Vec<u8>, needle: &str) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            Ok(provider_invoke_ok())
        }));
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", SHORT_RESOURCE, SHORT_OPERATION)
            .await;
        let started = Instant::now();
        provider.start(&handle).await.unwrap();
        let ending = invoke_ending(&provider, &handle).await;
        assert!(
            ending.contains(needle),
            "after {:?}: {ending}",
            started.elapsed()
        );
        let bridge = calls.lock().expect("calls").clone();
        assert!(
            bridge.is_empty(),
            "an oversize invoke reached the bridge: {bridge:?}"
        );
    }

    /// Params one byte over the body cap fail while the body stream is still open.
    /// The bridge stays idle.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversize_invoke_params_buffer_is_refused_before_its_body_drains() {
        let bytes = open_invoke_guest(OpenInvoke {
            resource_ptr: 128,
            resource_len: SHORT_RESOURCE.len(),
            operation_ptr: 200,
            operation_len: SHORT_OPERATION.len(),
            params_ptr: INVOKE_BUFFER,
            params_len: V2_INVOKE_BODY_MAX + 1,
        });
        assert_invoke_refused_before_the_body_drains(
            bytes,
            "the app ended: invalid: invoke body is over the cap",
        )
        .await;
    }

    /// A call without a grant is refused while its body is still open. Waiting
    /// for the body first would take the host's two seconds and hide the reason.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_invoke_without_a_grant_is_refused_before_its_body_drains() {
        let bytes = open_invoke_guest(OpenInvoke {
            resource_ptr: 128,
            resource_len: SHORT_RESOURCE.len(),
            operation_ptr: 200,
            operation_len: SHORT_OPERATION.len(),
            params_ptr: INVOKE_BUFFER,
            params_len: 8,
        });
        let worker = super::app_bus::tests::joined_and(true);
        for provider in [ComponentProvider::new(), worker] {
            let handle = load_v2_fixture(&provider, bytes.clone()).await;
            let started = Instant::now();
            provider.start(&handle).await.unwrap();
            let ending = invoke_ending(&provider, &handle).await;
            assert!(ending.contains("denied: the grant is closed"), "{ending}");
            assert!(started.elapsed() < V2_HOST_DEADLINE, "{ending}");
        }
    }

    /// The operation alone fits in the frame. Added to the resource, it is one
    /// byte over. The host refuses before it reads the body.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversize_invoke_operation_is_refused_before_its_body_drains() {
        let operation_len = V2_BRIDGE_FRAME_MAX - SHORT_RESOURCE.len() + 1;
        assert!(operation_len <= V2_BRIDGE_FRAME_MAX);
        let bytes = open_invoke_guest(OpenInvoke {
            resource_ptr: 128,
            resource_len: SHORT_RESOURCE.len(),
            operation_ptr: INVOKE_BUFFER,
            operation_len,
            params_ptr: 0,
            params_len: 0,
        });
        assert_invoke_refused_before_the_body_drains(
            bytes,
            "the app ended: invalid: provider invoke is over the bridge frame",
        )
        .await;
    }

    /// The resource alone fits in the frame. Added to the operation, it is one
    /// byte over. The host refuses before it reads the body.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversize_invoke_resource_is_refused_before_its_body_drains() {
        let resource_len = V2_BRIDGE_FRAME_MAX - SHORT_OPERATION.len() + 1;
        assert!(resource_len <= V2_BRIDGE_FRAME_MAX);
        let bytes = open_invoke_guest(OpenInvoke {
            resource_ptr: INVOKE_BUFFER,
            resource_len,
            operation_ptr: 200,
            operation_len: SHORT_OPERATION.len(),
            params_ptr: 0,
            params_len: 0,
        });
        assert_invoke_refused_before_the_body_drains(
            bytes,
            "the app ended: invalid: provider invoke is over the bridge frame",
        )
        .await;
    }

    /// One write of the body cap plus one byte is a dropped write of zero bytes.
    /// The run ends with the cap error. A counted write ends with "kept bytes".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversize_streamed_invoke_body_keeps_no_bytes_and_names_the_cap() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            Ok(provider_invoke_ok())
        }));
        let bytes = oversize_body_guest(V2_INVOKE_BODY_MAX + 1);
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", SHORT_RESOURCE, SHORT_OPERATION)
            .await;
        provider.start(&handle).await.unwrap();
        let ending = invoke_ending(&provider, &handle).await;
        assert!(
            ending.contains("the app ended: invalid: invoke body is over the cap"),
            "{ending}"
        );
        let bridge = calls.lock().expect("calls").clone();
        assert!(
            bridge.is_empty(),
            "an oversize body reached the bridge: {bridge:?}"
        );
    }

    fn nested_object(levels: usize) -> Vec<u8> {
        let mut value = serde_json::Value::String("leaf".into());
        for _ in 0..levels {
            value = serde_json::json!({ "n": value });
        }
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn a_provider_body_keeps_a_surrogate_pair_and_names_a_deep_refusal() {
        let emoji =
            invoke_body_object(br#"{"emoji":"\uD83D\uDE00"}"#, V2_INVOKE_BODY_MAX).expect("pair");
        assert_eq!(emoji["emoji"].as_str(), Some("\u{1F600}"));
        let lone = invoke_body_object(br#"{"emoji":"\uD83D"}"#, V2_INVOKE_BODY_MAX).unwrap_err();
        let lone_text = format!("{lone:?}");
        assert!(lone_text.contains("JSON"), "{lone_text}");
        assert!(lone_text.contains("surrogate"), "{lone_text}");
        let deep = invoke_body_object(&nested_object(9), V2_INVOKE_BODY_MAX).expect("depth 9");
        assert_eq!(deep["n"]["n"]["n"]["n"]["n"]["n"]["n"]["n"]["n"], "leaf");
        let too_deep = invoke_body_object(&nested_object(32), V2_INVOKE_BODY_MAX).unwrap_err();
        let deep_text = format!("{too_deep:?}");
        assert!(deep_text.contains("depth cap 32"), "{deep_text}");
        assert!(deep_text.contains("JSON"), "{deep_text}");
    }

    fn invoke_request(resource: &str, operation: &str) -> v2::elastos::bus::types::InvokeRequest {
        v2::elastos::bus::types::InvokeRequest {
            resource: resource.into(),
            operation: operation.into(),
            grant: Some("g".into()),
            params: b"{}".to_vec(),
        }
    }

    #[test]
    fn a_read_of_object_model_or_inspect_uses_provider_invoke() {
        for scheme in ["elastos", "localhost"] {
            for path in [
                "object/read",
                "model/runs/sha256/ab",
                "inspect/submit_agent_plan",
            ] {
                let name = format!("{scheme}://{path}");
                assert!(
                    uses_provider_invoke(&invoke_request(&name, "read")),
                    "{name}"
                );
            }
        }
        assert!(!uses_provider_invoke(&invoke_request(
            "localhost://Users/self/Documents/note.bin",
            "read"
        )));
        assert!(!uses_provider_invoke(&invoke_request(
            "elastos://peer/x",
            "read"
        )));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_of_an_elastos_object_reaches_provider_invoke() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            Ok(provider_invoke_ok())
        }));
        let resource = "elastos://object/read";
        let handle = load_v2_fixture(&provider, provider_invoke_guest(resource, "read")).await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", resource, "read")
            .await;
        provider.start(&handle).await.unwrap();
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "returned", "{ending}");
        let line = calls.lock().expect("calls").pop().expect("bridge line");
        assert!(line.contains("\"operation\":\"read\""), "{line}");
        assert!(line.contains("elastos://object/read"), "{line}");
        assert!(line.contains("\"n\":1"), "{line}");
        assert!(!line.contains("\"path\""), "{line}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_invoke_uses_params_when_the_body_is_absent() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            Ok(provider_invoke_ok())
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-provider-params.wat"
        ))
        .expect("params guest");
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", "elastos://object/stat", "write")
            .await;
        provider.start(&handle).await.unwrap();
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "returned", "{ending}");
        let line = calls.lock().expect("calls").pop().expect("bridge line");
        assert!(line.contains("\"from\":\"params\""), "{line}");
        assert!(line.contains("\"operation\":\"write\""), "{line}");
    }

    #[test]
    fn the_params_guest_has_no_stream_writer() {
        let source = include_str!("../../../../tests/fixtures/components/v2-provider-params.wat");
        assert!(
            !source.contains("stream.write"),
            "the params guest still lowers a stream writer"
        );
        assert!(!source.contains("stream.new"));
        assert!(!source.contains("drop-writable"));
        assert!(!source.contains("$write-body"));
    }

    async fn assert_parked_invoke_holds_its_frame(
        bytes: Vec<u8>,
        params_len: usize,
        body_mark: &str,
    ) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let parked = Arc::new(tokio::sync::Notify::new());
        let entered = parked.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |line, _capsule, _principal| {
            let seen = seen.clone();
            let entered = entered.clone();
            let gate = gate.clone();
            let line = line.to_string();
            Box::pin(async move {
                seen.lock().expect("lines").push(line);
                entered.notify_one();
                let _ = tokio::time::timeout(Duration::from_secs(5), gate.notified()).await;
                Ok(provider_invoke_ok())
            })
        }));
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "grant-token", "elastos://object/stat", "write")
            .await;
        provider.start(&handle).await.unwrap();
        let reached = tokio::time::timeout(Duration::from_secs(2), parked.notified()).await;
        assert!(reached.is_ok(), "the invoke must reach the bridge");
        let stored = lines.lock().expect("lines").clone();
        let line = stored.last().expect("one bridge line");
        assert!(line.contains(body_mark), "{line}");
        let charged = line.len().saturating_mul(2).saturating_add(params_len);
        let budget = &provider.read_budget;
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let over = crate::providers::bus2_stream::ReadHold::try_reserve(budget, host - charged + 1);
        let over_refused = over.is_none();
        drop(over);
        let exact = crate::providers::bus2_stream::ReadHold::try_reserve(budget, host - charged);
        let exact_held = exact.is_some();
        drop(exact);
        release.notify_one();
        assert!(
            over_refused,
            "a parked invoke of {charged} bytes left the read budget open"
        );
        assert!(
            exact_held,
            "a parked invoke held more than its frame of {charged} bytes"
        );
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "returned", "{ending}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parked_params_invoke_keeps_its_read_hold_until_the_bridge_returns() {
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-provider-params.wat"
        ))
        .expect("params guest");
        // `{"from":"params"}` is 17 bytes and stays live for the whole call.
        assert_parked_invoke_holds_its_frame(bytes, 17, "\"from\":\"params\"").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parked_body_invoke_keeps_its_read_hold_until_the_bridge_returns() {
        let bytes = provider_invoke_guest("elastos://object/stat", "write");
        assert_parked_invoke_holds_its_frame(bytes, 0, "\"n\":1").await;
    }

    fn resource_result(result: serde_json::Value) -> String {
        serde_json::json!({
            "id": 1,
            "response": {
                "type": "resource_result",
                "result": result,
                "audit": "w1"
            }
        })
        .to_string()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_provider_invoke_guest_drains_the_result_and_stops_when_revoked() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let parked = Arc::new(tokio::sync::Notify::new());
        let entered = parked.clone();
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate = release.clone();
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-provider-drain.wat"
        ))
        .expect("drain guest");
        let handle = load_v2_fixture(&provider, bytes).await;
        let book = provider.instances.read().await[&handle.id].grants.clone();
        provider
            .testing_hold_grant(&handle.id, "grant-token", "elastos://object/stat", "write")
            .await;
        let short = resource_result(serde_json::json!({"status": "ok"}));
        // The bridge map sorts keys. `tail` sorts after `status`, so the
        // stream still begins with {"status".
        let long = resource_result(serde_json::json!({
            "status": "ok",
            "tail": "x".repeat(48)
        }));
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            seen.lock().expect("calls").push(line.to_string());
            if line.contains("\"phase\":\"hold\"") {
                entered.notify_one();
                let (lock, cv) = &*gate;
                let mut open = lock.lock().expect("release");
                while !*open {
                    open = cv.wait(open).expect("release");
                }
                book.lock().expect("grant book").revoke("grant-token");
                return Ok(short.clone());
            }
            if line.contains("\"phase\":\"long\"") {
                return Ok(long.clone());
            }
            Ok(short.clone())
        }));
        provider.start(&handle).await.unwrap();
        let reached = tokio::time::timeout(Duration::from_secs(2), parked.notified()).await;
        if reached.is_err() {
            let lines = calls.lock().expect("calls").clone();
            let ending = provider.endings.read().await.get(&handle.id).cloned();
            panic!("the guest parks after the first chunk: lines={lines:?} ending={ending:?}");
        }
        {
            let (lock, cv) = &*release;
            *lock.lock().expect("release") = true;
            cv.notify_all();
        }
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(ending, "returned", "{ending}");
        let lines = calls.lock().expect("calls").clone();
        assert!(
            lines.iter().any(|line| line.contains("\"n\":1")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("\"phase\":\"long\"")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("\"phase\":\"hold\"")),
            "{lines:?}"
        );
    }

    fn pending_invoke(grant: &str) -> PendingInvoke {
        PendingInvoke {
            workspace: false,
            bridge: OpenBridge {
                line: String::new(),
                async_host: None,
                sync_host: None,
                capsule_id: "capsule".into(),
                principal: None,
                stop_requested: None,
                cancel_requested: None,
                wake: None,
            },
            grant: grant.into(),
            hold: crate::providers::bus2_stream::ReadHold::empty(),
        }
    }

    #[test]
    fn finish_provider_invoke_rechecks_the_grant_and_spends_an_error() {
        let spent = concat!(
            r#"{"id":1,"response":{"type":"error","code":"failed","message":"no","#,
            r#""use_spent":true}}"#,
        );
        let mut state = ComponentState::new(None, "capsule".into(), None);
        state.grants.lock().expect("grant book").hold_limited(
            "g",
            "elastos://object/stat",
            "write",
            Some(1),
            None,
        );
        let err = state.finish_provider_invoke(pending_invoke("g"), Ok(spent.into()));
        assert!(err.is_err());
        assert!(state.grants.lock().expect("grant book").blocks_read("g"));
        let mut state = ComponentState::new(None, "capsule".into(), None);
        state
            .grants
            .lock()
            .expect("grant book")
            .hold("g", "elastos://object/stat", "write");
        state.grants.lock().expect("grant book").revoke("g");
        match state.finish_provider_invoke(pending_invoke("g"), Ok(provider_invoke_ok())) {
            Err(err) => assert!(format!("{err:?}").contains("closed")),
            Ok(_) => panic!("grant stayed open"),
        }
    }

    fn invoke_frame_charge(line_len: usize, params_len: usize) -> usize {
        line_len.saturating_mul(2).saturating_add(params_len)
    }

    fn read_room(budget: &Arc<crate::providers::bus2_stream::ReadBudget>, bytes: usize) -> bool {
        crate::providers::bus2_stream::ReadHold::try_reserve(budget, bytes).is_some()
    }

    #[test]
    fn a_provider_invoke_frame_stays_on_the_read_budget_until_the_result_replaces_it() {
        let (mut state, mut request) = granted_invoke("elastos://object/stat");
        request.params = object_of_len(4096);
        let value = invoke_body_object(&request.params, V2_INVOKE_BODY_MAX).expect("params object");
        let pending = state
            .begin_provider_invoke(&request, value, ReadHold::empty())
            .expect("the frame fits");
        let charged = invoke_frame_charge(pending.bridge.line.len(), request.params.len());
        assert!(charged >= pending.bridge.line.len());
        assert!(charged >= request.params.len());
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let budget = state.reads.clone();
        assert!(
            !read_room(&budget, host - charged + 1),
            "the parked frame of {charged} bytes was not on the read budget"
        );
        assert!(
            read_room(&budget, host - charged),
            "the parked frame held more than {charged} bytes"
        );
        let prepared = state
            .finish_provider_invoke(pending, Ok(provider_invoke_ok()))
            .expect("the result replaces the frame");
        let result_len = prepared.bytes.len();
        assert!(
            charged > result_len,
            "the frame must be larger than the result"
        );
        assert!(
            read_room(&budget, host - result_len),
            "the frame hold was not replaced by the {result_len}-byte result"
        );
        assert!(!read_room(&budget, host - result_len + 1));
        drop(prepared);
        assert!(read_room(&budget, host));
    }

    #[test]
    fn finish_provider_invoke_replaces_the_frame_hold_when_the_result_is_larger() {
        let (mut state, mut request) = granted_invoke("elastos://object/stat");
        // The frame reservation is about 4 MiB. A 13 MiB result does not fit
        // beside it, and it does fit once the frame hold moves onto the result.
        request.params = vec![b'p'; 4 * 1024 * 1024];
        let pending = state
            .begin_provider_invoke(&request, serde_json::json!({}), ReadHold::empty())
            .expect("a small body still reserves the params");
        let blob = "x".repeat(13 * 1024 * 1024);
        let raw = resource_result(serde_json::json!({"status": "ok", "blob": blob}));
        let prepared = state
            .finish_provider_invoke(pending, Ok(raw))
            .expect("the result replaces the frame hold");
        let result_len = prepared.bytes.len();
        assert!(result_len > 13 * 1024 * 1024, "{result_len}");
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        assert!(result_len <= host);
        assert!(
            read_room(&state.reads, host - result_len),
            "the result hold is not {result_len} bytes"
        );
        assert!(!read_room(&state.reads, host - result_len + 1));
    }

    #[derive(Default)]
    struct TaskWake(AtomicBool);

    impl std::task::Wake for TaskWake {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    impl TaskWake {
        fn poll_once<F: std::future::Future>(
            self: &Arc<Self>,
            task: Pin<&mut F>,
        ) -> Poll<F::Output> {
            let waker = std::task::Waker::from(Arc::clone(self));
            let result = std::future::Future::poll(task, &mut Context::from_waker(&waker));
            // Only count notifications from the next input, after this poll.
            self.0.store(false, Ordering::Release);
            result
        }

        fn was_woken(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
    }

    #[test]
    fn a_stop_wakes_every_parked_provider_wait() {
        let wake = tokio::sync::Notify::new();
        let stop = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        let mut first = std::pin::pin!(wait_for_flag(&stop, &cancel, &wake));
        let mut second = std::pin::pin!(wait_for_flag(&stop, &cancel, &wake));
        let first_wake = Arc::new(TaskWake::default());
        let second_wake = Arc::new(TaskWake::default());
        assert!(first_wake.poll_once(first.as_mut()).is_pending());
        assert!(second_wake.poll_once(second.as_mut()).is_pending());
        raise_flag(&stop, &wake);
        assert!(
            first_wake.was_woken() && second_wake.was_woken(),
            "stop wakes both parked waits"
        );
        assert!(first_wake.poll_once(first.as_mut()).is_ready());
        assert!(second_wake.poll_once(second.as_mut()).is_ready());
    }

    fn read_request(max_bytes: u64) -> v2::elastos::bus::types::InvokeRequest {
        v2::elastos::bus::types::InvokeRequest {
            resource: "localhost://Users/self/Documents/note.bin".into(),
            operation: "read".into(),
            grant: Some("grant-token".into()),
            params: format!(r#"{{"max_bytes":{max_bytes}}}"#).into_bytes(),
        }
    }

    /// The read rows name `grant-token`. A read is refused unless that id is
    /// still a held grant, so a row that reaches the bridge holds it first.
    fn hold_note_grant(book: &Mutex<crate::providers::bus2_ui::GrantBook>) {
        book.lock().expect("grant book").hold(
            "grant-token",
            "localhost://Users/self/Documents/note.bin",
            "read",
        );
    }

    /// A held grant past its own expiry does not reach the bridge. A grant
    /// that expires while the call is out returns no bytes.
    #[test]
    fn a_held_grant_past_its_expiry_is_not_read() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut state = state_for(b"hello".to_vec(), calls.clone());
        hold_note_grant(&state.grants);
        assert_eq!(
            state.windowed_read(&read_request(64), false).unwrap().bytes,
            b"hello"
        );
        state
            .grants
            .lock()
            .expect("grant book")
            .testing_expire("grant-token");
        let err = state.windowed_read(&read_request(64), false).unwrap_err();
        assert!(format!("{err:?}").contains("closed"), "{err:?}");
        assert_eq!(
            calls.lock().expect("calls").len(),
            1,
            "a grant past its expiry does not reach the bridge"
        );

        let book = Arc::new(Mutex::new(crate::providers::bus2_ui::GrantBook::default()));
        hold_note_grant(&book);
        let during = book.clone();
        let mut late = ComponentState::new(
            Some(Arc::new(move |_line, _capsule, _principal| {
                during
                    .lock()
                    .expect("grant book")
                    .testing_expire("grant-token");
                Ok(ok_text_read("hello"))
            })),
            "capsule-1".into(),
            None,
        );
        late.grants = book;
        let err = late.windowed_read(&read_request(64), false).unwrap_err();
        assert!(format!("{err:?}").contains("closed"), "{err:?}");
    }

    /// The picture read is the grant written on the picture, checked in the
    /// presenting app's own live book. Another live grant for the same
    /// resource, another app's grant, a wrong caller, an empty place, a past
    /// expiry, bytes that were not an image, and a forgotten app give none.
    #[tokio::test]
    async fn a_picture_read_uses_the_presenting_apps_live_book() {
        use crate::providers::bus2_ui::Item;
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let docs = load_v2_fixture(&provider, bytes.clone()).await;
        let other = load_v2_fixture(&provider, bytes).await;
        let photo = "localhost://Users/self/Pictures/a.png";
        let png = b"\x89PNG\r\n\x1a\n";
        let docs_book = provider.instances.read().await[&docs.id].grants.clone();
        let other_book = provider.instances.read().await[&other.id].grants.clone();
        for id in ["g1", "g2", "g3"] {
            docs_book.lock().unwrap().hold(id, photo, "read");
        }
        docs_book.lock().unwrap().note_bytes("g1", png);
        docs_book.lock().unwrap().note_bytes("g2", png);
        docs_book.lock().unwrap().note_bytes("g3", b"plain text");
        other_book.lock().unwrap().hold("g9", photo, "read");
        other_book.lock().unwrap().note_bytes("g9", png);
        let image = |grant: &str| Block::Image {
            grant: grant.into(),
            alt: "a cat".into(),
            resource: photo.into(),
            empty: false,
        };
        let (d, o) = (docs.id.0.clone(), other.id.0.clone());
        provider.testing_store_v2_frame(&d, Some("person"), vec![image("g1")]);
        provider.testing_store_v2_frame(&o, Some("person"), vec![image("g9")]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            Some("g1".into())
        );
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &o, photo)
                .await,
            Some("g9".into())
        );
        assert_eq!(
            provider
                .presented_picture_grant(Some("nope"), &d, photo)
                .await,
            None,
            "a wrong caller"
        );
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, "localhost://other")
                .await,
            None
        );
        provider.testing_store_v2_frame(
            &d,
            Some("person"),
            vec![Block::List {
                ordered: false,
                items: vec![Item::Blocks(vec![image("g1")])],
            }],
        );
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            Some("g1".into()),
            "a picture nested in a list"
        );
        provider.testing_store_v2_frame(&d, Some("person"), vec![image("g9")]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            None,
            "another app's grant"
        );
        provider.testing_store_v2_frame(&d, Some("person"), vec![image("g3")]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            None,
            "the read was not an image"
        );
        provider.testing_store_v2_frame(&d, Some("person"), vec![image("g1")]);
        docs_book.lock().unwrap().revoke("g1");
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            None,
            "g2 is live for the same picture, but the picture names g1"
        );
        provider.testing_store_v2_frame(&d, Some("person"), vec![image("g2")]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            Some("g2".into())
        );
        docs_book.lock().unwrap().testing_expire("g2");
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &d, photo)
                .await,
            None,
            "a past expiry"
        );
        let mut blank = image("g9");
        if let Block::Image { empty, .. } = &mut blank {
            *empty = true;
        }
        provider.testing_store_v2_frame(&o, Some("person"), vec![blank]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &o, photo)
                .await,
            None,
            "an empty place"
        );
        provider.testing_store_v2_frame(&o, Some("person"), vec![image("g9")]);
        provider.forget_instance(&other.id).await;
        provider.testing_store_v2_frame(&o, Some("person"), vec![image("g9")]);
        assert_eq!(
            provider
                .presented_picture_grant(Some("person"), &o, photo)
                .await,
            None,
            "a forgotten app"
        );
    }

    /// A picture whose grant has passed its expiry is a named empty place on
    /// the next frame read. The text stays.
    #[tokio::test]
    async fn v2_expiry_leaves_a_named_empty_place() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let photo = "localhost://Users/self/Pictures/a.png";
        let book = provider.instances.read().await[&handle.id].grants.clone();
        book.lock().unwrap().hold("pic", photo, "read");
        let image = |empty: bool| Block::Image {
            grant: "pic".into(),
            alt: "a cat".into(),
            resource: photo.into(),
            empty,
        };
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            vec![Block::text("kept"), image(false)],
        );
        let shown = provider.read_v2_frame(None, handle.id.as_str()).await;
        assert_eq!(
            shown.unwrap().nodes,
            vec![Block::text("kept"), image(false)]
        );
        book.lock().unwrap().testing_expire("pic");
        let gone = provider.read_v2_frame(None, handle.id.as_str()).await;
        assert_eq!(gone.unwrap().nodes, vec![Block::text("kept"), image(true)]);
    }

    /// The first stored frame tells the guest `opened`. A replaced frame does
    /// not open again. Stop says `grant-revoked` for each shown picture, then
    /// `closed`.
    #[tokio::test]
    async fn the_surface_says_opened_then_revoked_and_closed() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut state = ComponentState::new(None, "capsule-1".into(), None);
        state.ui_events = Some(tx.downgrade());
        state.present_document(vec![Block::text("one")]).unwrap();
        state.present_document(vec![Block::text("two")]).unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(v2::elastos::bus::types::Event::Opened)
        ));
        assert!(
            rx.try_recv().is_err(),
            "a replaced frame does not open again"
        );

        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .events = Some(tx);
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            vec![
                Block::image("pic", "localhost://photo"),
                Block::text("kept"),
            ],
        );
        provider.stop(&handle).await.unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(v2::elastos::bus::types::Event::GrantRevoked(ref id)) if id == "pic"
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(v2::elastos::bus::types::Event::Closed)
        ));
        assert!(provider.host_state.frames.lock().unwrap().is_empty());
    }

    /// The bridge answers one window. `calls` records each `length`.
    /// Each call has its own budget. Guests of one provider use [`state_on`].
    fn state_for(object: Vec<u8>, calls: Arc<Mutex<Vec<u64>>>) -> ComponentState {
        state_on(
            &crate::providers::bus2_stream::ReadBudget::new(),
            object,
            calls,
        )
    }

    /// Printable bytes travel as one JSON string. Anything else is standard
    /// base64. A number per byte of a 16 MiB window is not a read result.
    fn content_value(bytes: &[u8]) -> serde_json::Value {
        let printable = bytes
            .iter()
            .all(|byte| (0x20..0x7f).contains(byte) && *byte != b'"' && *byte != b'\\');
        if printable {
            serde_json::Value::String(String::from_utf8(bytes.to_vec()).expect("printable"))
        } else {
            serde_json::json!({"b64": encode_b64(bytes)})
        }
    }

    fn state_on(
        reads: &Arc<crate::providers::bus2_stream::ReadBudget>,
        object: Vec<u8>,
        calls: Arc<Mutex<Vec<u64>>>,
    ) -> ComponentState {
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _capsule, _principal| {
                let value: serde_json::Value = serde_json::from_str(line).expect("bridge line");
                let body = &value["request"]["body"];
                assert!(body.get("ranged").is_none_or(|v| v.as_bool() == Some(true)));
                if body.get("ranged").is_none() {
                    assert!(
                        body.get("if_revision").is_none(),
                        "legacy body stays unchanged"
                    );
                }
                if body["if_revision"].as_str() == Some("conflict") {
                    return Ok(
                        serde_json::json!({"id":1,"response":{"type":"resource_result","result":{
                            "status":"error","code":"revision_conflict","message":"changed between reads"
                        }}})
                        .to_string(),
                    );
                }
                if body["if_revision"]
                    .as_str()
                    .is_some_and(|rev| rev != "object-rev")
                {
                    return Ok(
                        serde_json::json!({"id":1,"response":{"type":"resource_result","result":{
                            "status":"error","code":"stale_revision","message":"stale_revision"
                        }}})
                        .to_string(),
                    );
                }
                let offset = body["offset"].as_u64().expect("offset") as usize;
                let length = body["length"].as_u64().expect("length");
                calls.lock().unwrap().push(length);
                let start = offset.min(object.len());
                let end = start.saturating_add(length as usize).min(object.len());
                let window = object[start..end].to_vec();
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": {
                            "status": "ok",
                            "data": { "content": content_value(&window), "size": window.len(), "revision": "object-rev" }
                        },
                        "audit": "read-1"
                    }
                })
                .to_string())
            })),
            "capsule-1".into(),
            Some("person:local:test".into()),
        );
        state.reads = reads.clone();
        state.grants.lock().expect("grant book").hold(
            "grant-token",
            "localhost://Users/self/Documents/note.bin",
            "read",
        );
        state
    }

    fn opened_chunks(prepared: crate::providers::bus2_stream::PreparedRead) -> usize {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let mut stream =
            crate::providers::bus2_stream::WindowRead::new(prepared.bytes, tx, prepared.hold);
        let mut chunks = 0;
        while stream.pull(usize::MAX).is_some() {
            chunks += 1;
        }
        chunks
    }

    #[test]
    fn ranged_window_revision_acceptance() {
        let mut state = state_for(
            b"0123456789abcdef".to_vec(),
            Arc::new(Mutex::new(Vec::new())),
        );
        let mut request = read_request(3);
        request.params = br#"{"offset":4,"length":3}"#.to_vec();
        let prepared = state
            .windowed_read(&request, false)
            .expect("bounded window");
        assert_eq!(prepared.bytes, b"456");
        assert_eq!(prepared.revision.as_deref(), Some("object-rev"));
        request.params = br#"{"offset":14,"length":3,"if_revision":"object-rev"}"#.to_vec();
        assert_eq!(state.windowed_read(&request, false).unwrap().bytes, b"ef");
        request.params = br#"{"offset":4,"length":3,"if_revision":"old"}"#.to_vec();
        assert!(
            matches!(state.windowed_read(&request, false), Err(V2BusError::Conflict(message)) if message.contains("stale_revision"))
        );
        // A ranged read's revision_conflict is a Conflict, matching the bus2-proof host.
        request.params = br#"{"offset":4,"length":3,"if_revision":"conflict"}"#.to_vec();
        assert!(
            matches!(state.windowed_read(&request, false), Err(V2BusError::Conflict(message)) if message.contains("revision_conflict"))
        );
        let legacy = state.windowed_read(&read_request(64), false).unwrap();
        assert!(legacy.revision.is_none());
    }

    #[test]
    fn ranged_image_magic_keeps_present_closed() {
        let mut state = state_for(
            b"junk\x89PNG\r\n\x1a\n".to_vec(),
            Arc::new(Mutex::new(Vec::new())),
        );
        let mut request = read_request(8);
        request.params = br#"{"offset":4,"length":8}"#.to_vec();
        assert_eq!(
            state.windowed_read(&request, false).unwrap().bytes,
            b"\x89PNG\r\n\x1a\n"
        );
        assert!(state
            .present_document(vec![Block::image("grant-token", "")])
            .is_err());
    }

    #[test]
    fn v2_over_cap_read_is_refused_before_a_chunk() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut sealed = state_for(vec![9; 5], calls.clone());
        sealed.sealed = true;
        let err = sealed.windowed_read(&read_request(4), false).unwrap_err();
        assert!(matches!(err, V2BusError::Denied(message) if message == SEALED_BRIDGE));
        assert!(
            calls.lock().unwrap().is_empty(),
            "the seal runs before the bridge"
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut state = state_for(vec![9; 5], calls.clone());
        let err = state
            .windowed_read(&read_request(4), false)
            .expect_err("an over-cap read is invalid");
        assert!(
            matches!(err, V2BusError::Invalid(ref message)
                if message == "object is 5 bytes, over the cap of 4"),
            "{err:?}"
        );
        let lengths = calls.lock().unwrap().clone();
        assert!(!lengths.is_empty(), "the size is learned from a window");
        assert!(lengths
            .iter()
            .all(|length| *length <= crate::providers::bus2_stream::READ_CHUNK as u64));
    }

    #[test]
    fn empty_read_params_are_invalid_and_other_operations_stay_unavailable() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut state = state_for(vec![1], calls);
        let mut request = read_request(4);
        request.params.clear();
        let err = state.windowed_read(&request, false).unwrap_err();
        assert!(
            matches!(err, V2BusError::Invalid(ref message) if message.contains("not JSON")),
            "{err:?}"
        );
        request.operation = "write".into();
        let err = state.windowed_read(&request, false).unwrap_err();
        assert!(matches!(err, V2BusError::Unavailable(_)), "{err:?}");
    }

    #[tokio::test]
    async fn v2_short_ok_is_refused() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream = crate::providers::bus2_stream::WindowRead::new(
            vec![1, 2, 3, 4, 5],
            tx,
            crate::providers::bus2_stream::ReadHold::empty(),
        );
        assert_eq!(stream.pull(2).unwrap().len(), 2);
        drop(stream);
        let trailer = rx.await.expect("trailer");
        assert!(
            trailer.is_err(),
            "a short stream must not complete the trailer with ok: {trailer:?}"
        );
    }

    /// The trailer may be polled before the stream is drained, and for longer
    /// than the host-call deadline. Draining still makes it ok.
    #[tokio::test]
    async fn a_trailer_polled_before_the_drain_stays_ok_past_the_host_deadline() {
        let bytes = vec![7u8; 8];
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream = crate::providers::bus2_stream::WindowRead::new(
            bytes.clone(),
            tx,
            crate::providers::bus2_stream::ReadHold::empty(),
        );
        let trailer = tokio::spawn(super::await_read_trailer(rx));
        tokio::time::sleep(super::V2_HOST_DEADLINE + Duration::from_millis(50)).await;
        let mut got = Vec::new();
        while let Some(chunk) = stream.pull(4) {
            got.extend(chunk);
        }
        drop(stream);
        let ended = trailer.await.expect("trailer task");
        assert!(ended.is_ok(), "{ended:?}");
        assert_eq!(got, bytes);
    }

    #[tokio::test]
    async fn v2_exact_cap_object_arrives_in_more_than_one_chunk() {
        let chunk = crate::providers::bus2_stream::READ_CHUNK;
        let cap = chunk * 2;
        let object = vec![b'g'; cap];
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut state = state_for(object.clone(), calls.clone());
        let prepared = state
            .windowed_read(&read_request(cap as u64), false)
            .expect("an object at the cap is readable");
        assert_eq!(prepared.bytes, object);
        let lengths = calls.lock().unwrap().clone();
        assert_eq!(
            lengths,
            vec![cap as u64 + 1],
            "the sync bridge was asked once for the capped object"
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream =
            crate::providers::bus2_stream::WindowRead::new(prepared.bytes, tx, prepared.hold);
        let mut got = Vec::new();
        let mut chunks = 0usize;
        while let Some(part) = stream.pull(usize::MAX) {
            assert!(!part.is_empty() && part.len() <= chunk);
            got.extend(part);
            chunks += 1;
        }
        assert!(chunks > 1, "exact-cap object arrived in {chunks} chunks");
        assert_eq!(got, object);
        assert!(rx.await.expect("trailer").is_ok());
    }

    #[test]
    fn v2_guest_max_bytes_above_the_host_cap_is_the_host_cap() {
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let object = vec![b'a'; host + 1];
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut state = state_for(object, calls.clone());
        let err = match state.windowed_read(&read_request((host as u64) + 1), false) {
            Ok(prepared) => {
                let chunks = opened_chunks(prepared);
                panic!("a guest ask above the host cap must not open a chunk, opened {chunks}");
            }
            Err(err) => err,
        };
        assert!(
            matches!(err, V2BusError::Invalid(ref message)
                if *message == format!("object is {} bytes, over the cap of {host}", host + 1)),
            "{err:?}"
        );
        assert_eq!(
            calls.lock().unwrap().clone(),
            vec![host as u64 + 1],
            "one bounded read learns the size"
        );
    }

    /// One bridge call carries the whole capped read. A second guest that
    /// asks for the same cap is refused before its call.
    #[test]
    fn v2_one_bounded_read_and_a_second_guest_at_the_cap_is_refused() {
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let object = vec![b'c'; host];
        let calls = Arc::new(Mutex::new(Vec::new()));
        let reads = crate::providers::bus2_stream::ReadBudget::new();
        let mut first = state_on(&reads, object.clone(), calls.clone());
        let prepared = first
            .windowed_read(&read_request(host as u64), false)
            .expect("the first guest reads an object at the cap");
        assert_eq!(prepared.bytes, object);
        assert_eq!(
            calls.lock().unwrap().clone(),
            vec![host as u64 + 1],
            "one bounded read of the object"
        );
        let mut second = state_on(&reads, object, calls.clone());
        let before = calls.lock().unwrap().len();
        let err = match second.windowed_read(&read_request(host as u64), false) {
            Err(err) => err,
            Ok(prepared) => panic!(
                "a second guest at the cap is refused, got {} bytes",
                prepared.bytes.len()
            ),
        };
        assert!(
            matches!(err, V2BusError::Unavailable(ref message) if message.contains("cap")),
            "{err:?}"
        );
        assert_eq!(
            calls.lock().unwrap().len(),
            before,
            "the refusal happens before the bridge"
        );
        drop(prepared);
        let mut third = state_on(&reads, vec![4u8; 4], calls.clone());
        let again = third
            .windowed_read(&read_request(8), false)
            .expect("the cap is free once the first read ends");
        assert_eq!(again.bytes, vec![4, 4, 4, 4]);
    }

    /// Two providers each have a budget. One guest at the cap does not refuse
    /// a guest of the other provider.
    #[test]
    fn two_providers_do_not_share_the_read_cap() {
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut first = state_on(
            &crate::providers::bus2_stream::ReadBudget::new(),
            vec![b'c'; host],
            calls.clone(),
        );
        let held = first
            .windowed_read(&read_request(host as u64), false)
            .expect("the first provider takes its own cap");
        let mut second = state_on(
            &crate::providers::bus2_stream::ReadBudget::new(),
            vec![4u8; 4],
            calls,
        );
        let again = second
            .windowed_read(&read_request(4), false)
            .expect("another provider reads while the first holds its cap");
        assert_eq!(again.bytes, vec![4, 4, 4, 4]);
        drop(held);
    }

    /// Eight slow fetches stay counted. Time does not free a live fetch.
    /// A ninth is refused. Dropping one lets the next reserve.
    #[test]
    fn eight_slow_fetches_stay_inside_the_read_cap() {
        let host = crate::providers::bus2_stream::HOST_MAX_READ_BYTES;
        let each = host / 8;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let reads = crate::providers::bus2_stream::ReadBudget::new();
        let mut held = Vec::new();
        for _ in 0..8 {
            let mut guest = state_on(&reads, vec![b'g'; each], calls.clone());
            held.push(
                guest
                    .windowed_read(&read_request(each as u64), false)
                    .expect("one eighth of the cap"),
            );
        }
        std::thread::sleep(Duration::from_millis(80));
        let mut ninth = state_on(&reads, vec![b'g'; each], calls.clone());
        let err = ninth
            .windowed_read(&read_request(each as u64), false)
            .expect_err("the ninth fetch is past the cap");
        assert!(matches!(err, V2BusError::Unavailable(_)), "{err:?}");
        drop(held.pop());
        let mut again = state_on(&reads, vec![b'g'; each], calls);
        again
            .windowed_read(&read_request(each as u64), false)
            .expect("dropping one live fetch frees its bytes");
    }

    /// The bridge reports that the object changed. The read must end as an
    /// error, from the one call that asked for that check.
    #[test]
    fn v2_a_revision_conflict_does_not_end_ok() {
        let calls = Arc::new(AtomicU64::new(0));
        let seen = calls.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                seen.fetch_add(1, Ordering::Relaxed);
                let value: serde_json::Value = serde_json::from_str(line).expect("bridge line");
                let body = &value["request"]["body"];
                if body.get("check_revision").and_then(|value| value.as_bool()) == Some(true) {
                    return Ok(serde_json::json!({
                        "id": 1,
                        "response": {
                            "type": "resource_result",
                            "result": {
                                "status": "error",
                                "code": "revision_conflict",
                                "message": "the object changed during the read"
                            }
                        }
                    })
                    .to_string());
                }
                let length = body["length"].as_u64().expect("length") as usize;
                let window = vec![1u8; length.min(4)];
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": {
                            "status": "ok",
                            "data": { "content": content_value(&window), "size": window.len(), "revision": "object-rev" }
                        },
                        "audit": "read-1"
                    }
                })
                .to_string())
            })),
            "capsule-1".into(),
            Some("person:local:test".into()),
        );
        hold_note_grant(&state.grants);
        let err = state
            .windowed_read(&read_request(8), false)
            .expect_err("a change during the read must not end ok");
        assert!(
            matches!(err, V2BusError::Invalid(ref message)
                if message == "the object changed during the read"),
            "{err:?}"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1, "one bridge read");
    }

    #[test]
    fn v2_present_stores_the_grant_id_and_a_second_present_replaces_it() {
        let calls = Arc::new(AtomicU64::new(0));
        let seen = calls.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                seen.fetch_add(1, Ordering::Relaxed);
                let value: serde_json::Value = serde_json::from_str(line).expect("bridge line");
                let request = &value["request"];
                if request["type"].as_str() == Some("resource_invoke") {
                    return Ok(serde_json::json!({
                        "id": 1,
                        "response": {
                            "type": "resource_result",
                            "result": {"status": "ok"},
                            "use_spent": true
                        }
                    })
                    .to_string());
                }
                let token = match request["action"].as_str() {
                    Some("read")
                        if request["resource"]
                            .as_str()
                            .unwrap_or("")
                            .ends_with("gone.png") =>
                    {
                        "g-revoked"
                    }
                    Some("read") => "g-read",
                    _ => "g-write",
                };
                Ok(serde_json::json!({
                    "id": 1,
                    "response": { "type": "capability_token", "token": token }
                })
                .to_string())
            })),
            "capsule-1".into(),
            None,
        );
        let photo = "localhost://Users/self/Pictures/a.png";
        let ask = |state: &mut ComponentState, resource: &str, action: &str| {
            elastos::bus::capabilities::Host::request(
                state,
                elastos::bus::types::CapabilityRequest {
                    resource: resource.into(),
                    actions: vec![action.into()],
                    reason: "already held".into(),
                },
            )
            .expect("the existing seam returns the grant")
        };
        let read = ask(&mut state, photo, "read");
        let write = ask(&mut state, photo, "write");
        let revoked = ask(
            &mut state,
            "localhost://Users/self/Pictures/gone.png",
            "read",
        );
        assert_eq!(
            (read.id.as_str(), write.id.as_str(), revoked.id.as_str()),
            ("g-read", "g-write", "g-revoked")
        );
        note_delivered_event(
            &state.grants,
            &state.frames,
            "capsule-1",
            &v2::elastos::bus::types::Event::GrantRevoked(revoked.id.clone()),
        );
        let present = |state: &mut ComponentState, document: &str| {
            state.present_document(typed_doc(document))
        };
        state
            .grants
            .lock()
            .expect("grant book")
            .note_bytes(&read.id, b"\x89PNG\r\n\x1a\n");
        present(&mut state, r#"{"frame":[{"text":"one"}]}"#).unwrap();
        let second = format!(
            r#"{{"frame":[{{"image":{{"grant":"{}"}}}},{{"text":"two"}}]}}"#,
            read.id
        );
        present(&mut state, &second).unwrap();
        let stored = state
            .frames
            .lock()
            .expect("frames")
            .get("capsule-1")
            .unwrap()
            .clone();
        assert_eq!(state.frames.lock().expect("frames").len(), 1, "one frame");
        assert_eq!(
            stored.frame.nodes,
            vec![Block::image(read.id.clone(), photo), Block::text("two")]
        );
        let denied = |state: &mut ComponentState, id: &str| {
            present(
                state,
                &format!(r#"{{"frame":[{{"image":{{"grant":"{id}"}}}}]}}"#),
            )
            .unwrap_err()
        };
        assert!(
            matches!(denied(&mut state, "g-missing"), V2BusError::Denied(message)
            if message.contains("is not a grant this guest holds"))
        );
        assert!(
            matches!(denied(&mut state, &revoked.id), V2BusError::Denied(message)
            if message.contains("was revoked"))
        );
        assert!(
            matches!(denied(&mut state, &write.id), V2BusError::Denied(message)
            if message.contains("does not allow read"))
        );
        state
            .present_document(vec![Block::text("<script>alert(1)</script>")])
            .unwrap();
        assert_eq!(
            state
                .frames
                .lock()
                .expect("frames")
                .get("capsule-1")
                .unwrap()
                .frame
                .nodes,
            vec![Block::text("<script>alert(1)</script>")],
            "a script-shaped string is text"
        );
        state.sealed = true;
        let sealed = present(&mut state, r#"{"frame":[{"text":"no"}]}"#).unwrap_err();
        assert!(matches!(sealed, V2BusError::Denied(message) if message == SEALED_BRIDGE));
        assert_eq!(
            calls.load(Ordering::Relaxed),
            5,
            "an image present checks the grant, then asks the runtime to count it"
        );
    }

    /// One frame checks every image before it counts any grant. A repeated id
    /// is one count. A check that fails counts nothing and stores nothing.
    /// A count that fails after an earlier count leaves that earlier grant
    /// counted and still stores nothing.
    #[test]
    fn a_frame_checks_every_image_then_counts_each_grant_once() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                seen.lock().expect("lines").push(line.to_string());
                let value: serde_json::Value = serde_json::from_str(line).expect("line");
                let token = value["request"]["token"].as_str().unwrap_or("");
                let spend = value["request"]["body"]["use_grant"].as_bool() == Some(true);
                if token == "bad" || (spend && token == "late") {
                    return Ok(serde_json::json!({
                        "id": 1,
                        "response": {"type": "error", "code": "denied", "message": "revoked"}
                    })
                    .to_string());
                }
                Ok(use_spent_host()("x", "y", None).expect("host"))
            })),
            "capsule".into(),
            None,
        );
        let once = |state: &mut ComponentState, id: &str| {
            let pending = one_read_grant(state);
            let grant = state
                .finish_grant(pending, Ok(token_line(id, r#","max_uses":1"#)))
                .expect("once");
            state
                .grants
                .lock()
                .expect("grant book")
                .note_bytes(&grant.id, b"\x89PNG\r\n\x1a\n");
            grant
        };
        let held = |state: &ComponentState, id: &str| {
            !state.grants.lock().expect("grant book").blocks_read(id)
        };
        let frame_of = |ids: &[&str]| {
            let nodes: Vec<_> = ids
                .iter()
                .map(|id| format!(r#"{{"image":{{"grant":"{id}"}}}}"#))
                .collect();
            format!(r#"{{"frame":[{}]}}"#, nodes.join(","))
        };
        let dup = once(&mut state, "dup");
        state
            .present_document(typed_doc(&frame_of(&[&dup.id, &dup.id])))
            .expect("a repeated id is one frame");
        let called = lines.lock().expect("lines").clone();
        assert_eq!(called.len(), 2, "{called:?}");
        assert!(called[0].contains("\"count_use\":false"), "{called:?}");
        assert!(called[1].contains("\"use_grant\":true"), "{called:?}");
        assert_eq!(
            called
                .iter()
                .filter(|line| line.contains("\"dup\""))
                .count(),
            2
        );
        assert!(!held(&state, "dup"), "the one count is spent");
        let stored = state
            .frames
            .lock()
            .expect("frames")
            .get("capsule")
            .unwrap()
            .clone();
        assert_eq!(stored.frame.nodes.len(), 2, "both nodes stay on the frame");

        lines.lock().expect("lines").clear();
        let good = once(&mut state, "good");
        let bad = once(&mut state, "bad");
        let err = state
            .present_document(typed_doc(&frame_of(&[&good.id, &bad.id])))
            .expect_err("a failed check stores nothing");
        assert!(
            matches!(err, V2BusError::Denied(ref message) if message == "revoked"),
            "{err:?}"
        );
        let called = lines.lock().expect("lines").clone();
        assert!(
            called
                .iter()
                .all(|line| line.contains("\"count_use\":false")),
            "{called:?}"
        );
        assert!(
            called
                .iter()
                .all(|line| !line.contains("\"use_grant\":true")),
            "{called:?}"
        );
        assert!(held(&state, "good") && held(&state, "bad"));
        assert!(view(
            &state
                .frames
                .lock()
                .expect("frames")
                .get("capsule")
                .unwrap()
                .frame
                .nodes
        )
        .iter()
        .all(|node| {
            !matches!(node, FrameNode::Image { grant, .. } if grant == "good" || grant == "bad")
        }));

        lines.lock().expect("lines").clear();
        let early = once(&mut state, "early");
        let late = once(&mut state, "late");
        let err = state
            .present_document(typed_doc(&frame_of(&[&early.id, &late.id])))
            .expect_err("a failed count stores nothing");
        assert!(
            matches!(err, V2BusError::Denied(ref message) if message == "revoked"),
            "{err:?}"
        );
        let called = lines.lock().expect("lines").clone();
        assert_eq!(
            called
                .iter()
                .filter(|line| line.contains("\"use_grant\":true"))
                .count(),
            2,
            "{called:?}"
        );
        assert!(!held(&state, "early"), "the count that returned is spent");
        assert!(held(&state, "late"), "the failed count is not spent");
        assert!(state.frames.lock().expect("frames").get("capsule").is_some_and(|stored| {
            view(&stored.frame.nodes).iter().all(|node| {
                !matches!(node, FrameNode::Image { grant, .. } if grant == "early" || grant == "late")
            })
        }));
    }

    /// Two grants `[g1, g2]`, `g2` one-use, `g1` revoked after the checks. The
    /// guest's book follows the Runtime's count on every path: the Phase 2 list
    /// stops at the refusal, so the Runtime never counts `g2`; an answer that
    /// does say `use_spent` is spent in the book, whatever came before it.
    #[test]
    fn a_refused_present_keeps_the_book_equal_to_the_runtime() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |line, _, _| {
                seen.lock().expect("lines").push(line.to_string());
                let value: serde_json::Value = serde_json::from_str(line).expect("line");
                let spend = value["request"]["body"]["use_grant"].as_bool() == Some(true);
                if spend && value["request"]["token"] == "g1" {
                    return Ok(serde_json::json!({
                        "id": 1,
                        "response": {"type": "error", "code": "denied", "message": "revoked"}
                    })
                    .to_string());
                }
                Ok(use_spent_host()("x", "y", None).expect("host"))
            })),
            "capsule".into(),
            None,
        );
        let once = |state: &mut ComponentState, id: &str| {
            let pending = one_read_grant(state);
            let grant = state
                .finish_grant(pending, Ok(token_line(id, r#","max_uses":1"#)))
                .expect("once")
                .id;
            state
                .grants
                .lock()
                .expect("grant book")
                .note_bytes(&grant, b"\x89PNG\r\n\x1a\n");
            grant
        };
        let frame_of = |ids: &[&str]| {
            let nodes: Vec<_> = ids
                .iter()
                .map(|id| format!(r#"{{"image":{{"grant":"{id}"}}}}"#))
                .collect();
            format!(r#"{{"frame":[{}]}}"#, nodes.join(","))
        };
        let held = |state: &ComponentState, id: &str| {
            !state.grants.lock().expect("grant book").blocks_read(id)
        };
        let spends = |lines: &Mutex<Vec<String>>, token: &str| {
            let quoted = format!("\"{token}\"");
            lines
                .lock()
                .expect("lines")
                .iter()
                .filter(|line| line.contains("\"use_grant\":true") && line.contains(&quoted))
                .count()
        };

        let (g1, g2) = (once(&mut state, "g1"), once(&mut state, "g2"));
        let err = state
            .present_document(typed_doc(&frame_of(&[&g1, &g2])))
            .expect_err("the revoked grant fails the present by name");
        assert!(
            matches!(err, V2BusError::Denied(ref m) if m == "revoked"),
            "{err:?}"
        );
        assert_eq!(spends(&lines, "g2"), 0, "the Runtime never counted g2");
        assert!(held(&state, "g2"), "the book keeps g2, as the Runtime does");

        let g3 = once(&mut state, "g3");
        let err = state
            .present_document(typed_doc(&frame_of(&[&g3, &g1])))
            .expect_err("the later refusal fails the present");
        assert!(matches!(err, V2BusError::Denied(_)), "{err:?}");
        assert_eq!(spends(&lines, "g3"), 1, "the Runtime counted g3");
        assert!(!held(&state, "g3"), "the book spent what the Runtime spent");
        let mut request = read_request(4);
        request.grant = Some("g3".into());
        let err = state.begin_read(&request, false).err().expect("refused");
        assert!(
            matches!(err, V2BusError::Denied(ref m) if m == "the grant is spent"),
            "{err:?}"
        );

        // A Runtime that answered for every grant after the refusal.
        let g4 = once(&mut state, "g4");
        let (frame, bridges) = state
            .present_parts(typed_doc(&frame_of(&[&g1, &g4])))
            .expect("parts");
        let raws: Vec<_> = bridges.iter().map(sync_bridge).collect();
        state
            .store_present(frame, &raws, 2)
            .expect_err("g1 is refused");
        assert!(
            !held(&state, "g4"),
            "an answer after a refusal still spends"
        );

        // The Phase 2 list asks no further grant after the refusal.
        let g5 = once(&mut state, "g5");
        let (_, bridges) = state
            .present_parts(typed_doc(&frame_of(&[&g1, &g5])))
            .expect("parts");
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let answered = rt.block_on(await_bridges(
            &bridges[2..],
            std::time::Instant::now() + V2_HOST_DEADLINE,
            true,
        ));
        assert_eq!(answered.len(), 1, "the list stops at the first refusal");
        assert_eq!(spends(&lines, "g5"), 0);
        assert!(held(&state, "g5"));
    }

    fn counted_grant_ok() -> String {
        serde_json::json!({
            "id": 1,
            "response": {
                "type": "resource_result",
                "result": {"status": "ok"},
                "use_spent": true
            }
        })
        .to_string()
    }

    fn one_image_grant(state: &mut ComponentState, id: &str) -> String {
        let pending = one_read_grant(state);
        let grant = state
            .finish_grant(pending, Ok(token_line(id, r#","max_uses":1"#)))
            .expect("image grant")
            .id;
        state
            .grants
            .lock()
            .expect("grant book")
            .note_bytes(&grant, b"\x89PNG\r\n\x1a\n");
        grant
    }

    fn image_doc(ids: &[&str]) -> String {
        let nodes: Vec<_> = ids
            .iter()
            .map(|id| format!(r#"{{"image":{{"grant":"{id}"}}}}"#))
            .collect();
        format!(r#"{{"frame":[{}]}}"#, nodes.join(","))
    }

    /// A stop while `ui::present` is checking an image grant is the closed
    /// book. The same stop after a counted use still records that use.
    /// A bridge error while the book is open stays that error.
    #[test]
    fn a_stop_during_an_image_grant_check_returns_the_closed_book() {
        let mut state = ComponentState::new(None, "capsule".into(), None);
        let flag = state.stop_requested.clone();
        let grant = one_image_grant(&mut state, "pic");
        state.hostcall = Some(Arc::new(move |_line, _, _| {
            flag.store(true, Ordering::Release);
            Err("stopped".into())
        }));
        let err = state
            .present_document(typed_doc(&image_doc(&[&grant])))
            .expect_err("a stop during the image check denies present");
        assert!(
            matches!(err, V2BusError::Denied(ref message) if message == BOOK_CLOSED),
            "{err:?}"
        );
        assert!(state.frames.lock().expect("frames").is_empty());
        assert!(
            !state.grants.lock().expect("grant book").blocks_read(&grant),
            "the check never counted the grant"
        );

        let mut state = ComponentState::new(None, "capsule".into(), None);
        let flag = state.stop_requested.clone();
        let first = one_image_grant(&mut state, "pic1");
        let second = one_image_grant(&mut state, "pic2");
        let stop_at = second.clone();
        state.hostcall = Some(Arc::new(move |line, _, _| {
            let value: serde_json::Value =
                serde_json::from_str(line).map_err(|err| err.to_string())?;
            let spend = value["request"]["body"]["use_grant"].as_bool() == Some(true);
            let token = value["request"]["token"].as_str().unwrap_or("");
            if spend && token == stop_at {
                flag.store(true, Ordering::Release);
                return Err("stopped".into());
            }
            Ok(counted_grant_ok())
        }));
        let err = state
            .present_document(typed_doc(&image_doc(&[&first, &second])))
            .expect_err("a stop during the count denies present");
        assert!(
            matches!(err, V2BusError::Denied(ref message) if message == BOOK_CLOSED),
            "{err:?}"
        );
        assert!(state.frames.lock().expect("frames").is_empty());
        let book = state.grants.lock().expect("grant book");
        assert!(
            book.blocks_read(&first),
            "the use the runtime counted is spent"
        );
        assert!(!book.blocks_read(&second), "the stopped count is not spent");
        drop(book);

        let mut state = ComponentState::new(None, "capsule".into(), None);
        let grant = one_image_grant(&mut state, "pic");
        state.hostcall = Some(Arc::new(|_line, _, _| Err("bridge down".into())));
        let err = state
            .present_document(typed_doc(&image_doc(&[&grant])))
            .expect_err("an open book keeps the bridge error");
        assert!(
            matches!(err, V2BusError::Internal(ref message) if message == "bridge down"),
            "{err:?}"
        );
        assert!(state.frames.lock().expect("frames").is_empty());
    }

    #[test]
    fn a_stop_during_present_stores_nothing() {
        let mut state = ComponentState::new(None, "capsule-1".into(), None);
        state.stop_requested.store(true, Ordering::Release);
        let err = state
            .present_document(typed_doc(r#"{"frame":[{"text":"late"}]}"#))
            .expect_err("a stop denies present");
        assert!(matches!(err, V2BusError::Denied(_)), "{err:?}");
        assert!(state.frames.lock().expect("frames").is_empty());
        state.stop_requested.store(false, Ordering::Release);
        state.cancel_requested.store(true, Ordering::Release);
        let err = state
            .present_document(typed_doc(r#"{"frame":[{"text":"late"}]}"#))
            .expect_err("a cancel denies present");
        assert!(matches!(err, V2BusError::Denied(_)), "{err:?}");
        assert!(state.frames.lock().expect("frames").is_empty());
    }

    /// A v2 guest calls `providers.invoke`, reads the stream four bytes at a
    /// time, and records those bytes only after the trailer is ok. The same
    /// run then asks over the cap and sees an error with no chunk, and drops
    /// a one-chunk read whose trailer is an error and whose bytes are not
    /// recorded.
    #[tokio::test]
    async fn v2_guest_reads_the_stream_and_records_the_trailer() {
        let object = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            let value: serde_json::Value =
                serde_json::from_str(line).map_err(|err| err.to_string())?;
            let body = &value["request"]["body"];
            let offset = body["offset"].as_u64().ok_or("offset")? as usize;
            let length = body["length"].as_u64().ok_or("length")?;
            seen.lock().unwrap().push(length);
            let start = offset.min(object.len());
            let end = start.saturating_add(length as usize).min(object.len());
            let window = object[start..end].to_vec();
            Ok(serde_json::json!({
                "id": 1,
                "response": {
                    "type": "resource_result",
                    "result": {
                        "status": "ok",
                        "data": { "content": content_value(&window), "size": window.len(), "revision": "object-rev" }
                    },
                    "audit": "read-1"
                }
            })
            .to_string())
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-read-stream.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        hold_note_grant(
            &provider
                .instances
                .read()
                .await
                .get(&handle.id)
                .unwrap()
                .grants,
        );
        tokio::time::timeout(Duration::from_secs(2), provider.start(&handle))
            .await
            .expect("guest start completes")
            .unwrap();
        let ending = v2_ending(&provider, &handle).await;
        assert_eq!(
            ending, "returned",
            "the guest records two chunks, an ok trailer, an over-cap error with no chunk, and a short trailer that keeps no byte"
        );
        assert_eq!(
            calls.lock().unwrap().clone(),
            vec![9, 5, 9],
            "full read, over-cap read, short read, each one window"
        );
    }

    #[tokio::test]
    async fn ranged_guest_gets_revision_status_and_exact_window() {
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall(Arc::new(move |line, _, _| {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            let body = &value["request"]["body"];
            assert_eq!(body["ranged"], true);
            assert_eq!(body["length"], 8);
            let object = b"junk\x01\x02\x03\x04\x05\x06\x07\x08tail";
            let start = body["offset"].as_u64().unwrap() as usize;
            Ok(serde_json::json!({"id":1,"response":{"type":"resource_result","audit":"read-1","result":{
                "status":"ok","data":{"content":content_value(&object[start..start+8]),"revision":"object-rev"}
            }}}).to_string())
        }));
        let params = r#"{"offset":4,"length":8}"#;
        let status = "ok;revision=object-rev";
        let data = |at, bytes: &[u8]| {
            format!(
                "(data (i32.const {at}) \"{}\")",
                bytes
                    .iter()
                    .map(|b| format!("\\{b:02x}"))
                    .collect::<String>()
            )
        };
        let wat = include_str!("../../../../tests/fixtures/components/v2-read-stream.wat")
            .replace(
                "(global $heap",
                &format!(
                    "{} {} (global $heap",
                    data(900, params.as_bytes()),
                    data(940, status.as_bytes())
                ),
            )
            .replace(
                "i32.const 200 i32.const 15 call $prepare",
                &format!("i32.const 900 i32.const {} call $prepare", params.len()),
            )
            .replace(
                "i32.const 856 i32.const 2 call $eq",
                &format!("i32.const 940 i32.const {} call $eq", status.len()),
            )
            .replace(
                "call $begin-over)",
                "i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done i32.const 0)",
            );
        let handle = load_v2_fixture(&provider, wat::parse_str(wat).unwrap()).await;
        hold_note_grant(
            &provider
                .instances
                .read()
                .await
                .get(&handle.id)
                .unwrap()
                .grants,
        );
        provider.start(&handle).await.unwrap();
        assert_eq!(v2_ending(&provider, &handle).await, "returned");
    }

    /// A file of `len` zero bytes named as the fixture manifest's entrypoint.
    fn capsule_dir_with_entrypoint_of(len: u64) -> (tempfile::TempDir, CapsuleManifest) {
        let (_, manifest) = component_fixture();
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(dir.path().join(&manifest.entrypoint)).unwrap();
        file.set_len(len).unwrap();
        (dir, manifest)
    }

    #[tokio::test]
    async fn a_component_file_is_read_up_to_the_cap_and_refused_one_byte_over() {
        assert_eq!(COMPONENT_MAX_BYTES, 8 * 1024 * 1024);
        let (dir, manifest) = capsule_dir_with_entrypoint_of(8 * 1024 * 1024);
        let path = dir.path().join(&manifest.entrypoint);
        let bytes = ComponentProvider::read_component(&path).await.unwrap();
        assert_eq!(bytes.len(), 8 * 1024 * 1024);

        let (dir, manifest) = capsule_dir_with_entrypoint_of(8 * 1024 * 1024 + 1);
        let path = dir.path().join(&manifest.entrypoint);
        let err = ComponentProvider::read_component(&path).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "component file is larger than the 8388608 byte limit"
        );
    }

    #[tokio::test]
    async fn load_refuses_a_file_over_the_cap_and_names_a_missing_one() {
        let provider = ComponentProvider::new();
        let (dir, manifest) = capsule_dir_with_entrypoint_of(8 * 1024 * 1024 + 1);
        let err = provider
            .load(dir.path(), manifest.clone())
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Compute error: Failed to read component capsule: \
             component file is larger than the 8388608 byte limit"
        );
        let empty = tempfile::tempdir().unwrap();
        let err = provider.load(empty.path(), manifest).await.unwrap_err();
        assert!(matches!(err, ElastosError::CapsuleNotFound(_)), "{err}");
        assert!(provider.instances.read().await.is_empty());
    }

    /// The fixture component with a custom section appended: still a valid
    /// component, of `total` bytes.
    fn fixture_component_padded_to(total: usize) -> Vec<u8> {
        let (path, manifest) = component_fixture();
        let mut bytes = std::fs::read(path.join(&manifest.entrypoint)).unwrap();
        let payload = total - bytes.len() - 6 - 4; // section id, 5-byte size, 1-byte name length, "pad"
        let size = (payload + 4) as u32;
        bytes.push(0);
        bytes.extend(
            (0..5).map(|i| ((size >> (7 * i)) & 0x7f) as u8 | if i < 4 { 0x80 } else { 0 }),
        );
        bytes.extend([3, b'p', b'a', b'd']);
        bytes.resize(total, 0);
        bytes
    }

    #[tokio::test]
    async fn admitted_bytes_over_the_cap_are_refused_before_the_compiler() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        // At the cap the padded component compiles, so the refusal one byte over is the size.
        let at_cap = fixture_component_padded_to(8 * 1024 * 1024);
        let handle = provider
            .load_admitted(at_cap, manifest.clone())
            .await
            .expect("a valid component of exactly the cap loads");
        provider.stop(&handle).await.unwrap();
        let over = fixture_component_padded_to(8 * 1024 * 1024 + 1);
        let err = provider.load_admitted(over, manifest).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "Compute error: component is larger than the 8388608 byte limit"
        );
        assert!(provider.instances.read().await.is_empty());
    }

    /// Lets a test hold one compile job at the point where its worker has
    /// started and taken the compile slot. `hold` reports that point, then
    /// waits to be released.
    pub(super) struct WorkerGate {
        started: tokio::sync::mpsc::UnboundedSender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl WorkerGate {
        pub(super) fn hold(self) {
            let _ = self.started.send(());
            let _ = self.release.recv();
        }
    }

    /// A compile job whose caller was cancelled while its worker was already
    /// compiling keeps the slot until that worker ends: a later load waits,
    /// and gets its own queue timeout, instead of compiling beside it. (The
    /// test above gates the job before its worker starts; this one gates it
    /// after, which is the case upstream issue #440 asks for.)
    #[tokio::test(start_paused = true)]
    async fn component_load_keeps_its_slot_while_its_cancelled_worker_is_still_compiling() {
        use std::future::Future;
        use std::task::Poll;
        let provider = Arc::new(ComponentProvider::new());
        let (bytes, manifest) = admitted_fixture();
        let (started, mut worker_started) = tokio::sync::mpsc::unbounded_channel();
        let (release, held) = std::sync::mpsc::channel();
        *provider.worker_gate.lock().unwrap() = Some(WorkerGate {
            started,
            release: held,
        });

        let loading_provider = provider.clone();
        let (first_bytes, first_manifest) = (bytes.clone(), manifest.clone());
        let loading = tokio::spawn(async move {
            loading_provider
                .load_admitted(first_bytes, first_manifest)
                .await
        });
        worker_started.recv().await.expect("the worker starts");
        assert_eq!(
            provider.compile_slot.available_permits(),
            0,
            "the started worker holds the slot"
        );
        loading.abort();
        let cancelled = loading.await.unwrap_err().is_cancelled();

        let result = {
            let next_load = tokio::time::timeout(
                Duration::from_secs(31),
                provider.load_admitted(bytes.clone(), manifest.clone()),
            );
            tokio::pin!(next_load);
            match std::future::poll_fn(|cx| Poll::Ready(next_load.as_mut().poll(cx))).await {
                Poll::Ready(result) => result,
                Poll::Pending => {
                    tokio::time::advance(Duration::from_secs(31)).await;
                    next_load.await
                }
            }
        };

        // Let the held worker finish, then show the slot comes back.
        release.send(()).unwrap();
        tokio::time::resume();
        let handle = provider.load_admitted(bytes, manifest).await.unwrap();
        provider.stop(&handle).await.unwrap();

        assert!(cancelled);
        assert!(
            matches!(result, Ok(Err(ElastosError::Compute(message)))
                if message == "Timed out waiting for the component compiler"),
            "a load must wait for a cancelled caller's compile that is still running"
        );
        assert_eq!(provider.compile_slot.available_permits(), 1);
    }

    /// The fixture's component bytes and manifest, for loads that skip the file read.
    fn admitted_fixture() -> (Vec<u8>, CapsuleManifest) {
        let (path, manifest) = component_fixture();
        (
            std::fs::read(path.join(&manifest.entrypoint)).unwrap(),
            manifest,
        )
    }

    // The next four tests follow the tests of the open upstream change
    // elastos/elastos-runtime #416, on `load_admitted` where they need the
    // first poll to reach the compile slot.

    #[test]
    fn component_load_keeps_async_work_responsive() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (release, waiting) = std::sync::mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            let _ = waiting.recv();
        });
        let provider = Arc::new(ComponentProvider::new());
        let (bytes, manifest) = admitted_fixture();

        runtime.block_on(async {
            let (started, observing) = tokio::sync::oneshot::channel();
            let loading_provider = provider.clone();
            let loading = tokio::spawn(async move {
                started.send(()).unwrap();
                loading_provider.load_admitted(bytes, manifest).await
            });
            observing.await.unwrap();
            tokio::task::yield_now().await;
            let yielded_before_loading_finished = !loading.is_finished();

            // Always release the worker before checking the result, including
            // when a regression makes the compile run on the async executor.
            release.send(()).unwrap();
            let handle = loading.await.unwrap().unwrap();
            blocker.await.unwrap();
            assert_eq!(
                provider.status(&handle).await.unwrap(),
                CapsuleStatus::Loading
            );
            provider.stop(&handle).await.unwrap();
            assert!(
                yielded_before_loading_finished,
                "component compilation prevented unrelated async work from running"
            );
        });
    }

    #[tokio::test(start_paused = true)]
    async fn component_load_times_out_waiting_for_compile_slot() {
        assert_eq!(COMPONENT_COMPILE_WAIT_TIMEOUT, Duration::from_secs(30));
        let provider = Arc::new(ComponentProvider::new());
        let held_permit = provider.compile_slot.clone().acquire_owned().await.unwrap();
        let (bytes, manifest) = admitted_fixture();
        let loading_provider = provider.clone();
        let mut loading =
            tokio::spawn(async move { loading_provider.load_admitted(bytes, manifest).await });

        // The outer deadline makes a missing queue limit fail instead of hang.
        // Paused Tokio time avoids relying on compilation or host speed.
        let result = tokio::time::timeout(Duration::from_secs(31), &mut loading).await;
        if result.is_err() {
            loading.abort();
            let _ = loading.await;
        }
        drop(held_permit);

        assert!(
            matches!(result, Ok(Ok(Err(ElastosError::Compute(message))))
                if message == "Timed out waiting for the component compiler"),
            "a queued component load must return its own timeout before the outer deadline"
        );
        assert!(provider.instances.read().await.is_empty());
        assert_eq!(provider.compile_slot.available_permits(), 1);
    }

    #[test]
    fn component_load_retains_compile_slot_after_cancellation() {
        use std::future::Future;
        use std::task::Poll;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let (release, waiting) = std::sync::mpsc::channel();
        let (blocked, observing_blocker) = tokio::sync::oneshot::channel();
        let blocker = runtime.spawn_blocking(move || {
            blocked.send(()).unwrap();
            let _ = waiting.recv();
        });
        let provider = Arc::new(ComponentProvider::new());
        let (bytes, manifest) = admitted_fixture();

        runtime.block_on(async {
            observing_blocker.await.unwrap();
            let (started, observing) = tokio::sync::oneshot::channel();
            let loading_provider = provider.clone();
            let (first_bytes, first_manifest) = (bytes.clone(), manifest.clone());
            let loading = tokio::spawn(async move {
                let mut load =
                    Box::pin(loading_provider.load_admitted(first_bytes, first_manifest));
                // Poll once, so the load takes the slot and queues its compile
                // behind the gated worker, before acknowledging the caller.
                let initial = std::future::poll_fn(|cx| Poll::Ready(load.as_mut().poll(cx))).await;
                started.send(()).unwrap();
                match initial {
                    Poll::Ready(result) => result,
                    Poll::Pending => load.await,
                }
            });
            observing.await.unwrap();
            loading.abort();
            let cancelled = loading.await.unwrap_err().is_cancelled();

            let result = {
                let next_load = tokio::time::timeout(
                    Duration::from_secs(31),
                    provider.load_admitted(bytes.clone(), manifest.clone()),
                );
                tokio::pin!(next_load);
                // Register the queue wait, then advance virtual time while the
                // cancelled caller's compile still owns its slot.
                match std::future::poll_fn(|cx| Poll::Ready(next_load.as_mut().poll(cx))).await {
                    Poll::Ready(result) => result,
                    Poll::Pending => {
                        tokio::time::advance(Duration::from_secs(31)).await;
                        next_load.await
                    }
                }
            };

            // Release and drain the blocking work before asserting, including
            // when an early slot release admitted the second load to the worker.
            release.send(()).unwrap();
            blocker.await.unwrap();
            tokio::time::resume();
            let handle = provider.load_admitted(bytes, manifest).await.unwrap();
            provider.stop(&handle).await.unwrap();

            assert!(cancelled);
            assert!(
                matches!(result, Ok(Err(ElastosError::Compute(message)))
                    if message == "Timed out waiting for the component compiler"),
                "cancelling a load must keep later loads queued until its blocking compile finishes"
            );
            assert!(provider.instances.read().await.is_empty());
        });
    }

    #[tokio::test]
    async fn component_load_preserves_artifact_errors() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let directory = tempfile::tempdir().unwrap();
        assert!(matches!(
            provider.load(directory.path(), manifest.clone()).await,
            Err(ElastosError::CapsuleNotFound(message))
                if message.starts_with("component file not found: ")
        ));
        std::fs::write(directory.path().join(&manifest.entrypoint), b"invalid wasm").unwrap();
        assert!(matches!(
            provider.load(directory.path(), manifest).await,
            Err(ElastosError::Compute(message))
                if message.starts_with("Failed to compile component capsule: ")
        ));
        assert!(provider.instances.read().await.is_empty());
        assert_eq!(provider.compile_slot.available_permits(), 1);
    }

    /// A v1 loading entry is taken away. A running v1 entry is ended by its
    /// stop flag, not by removing it here: its worker removes it when the run
    /// ends (the resident row does that with a real guest). A marked v2
    /// resident entry stays until stop takes it.
    #[tokio::test]
    async fn stop_takes_away_a_loading_entry_and_leaves_a_running_one_to_its_worker() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1");
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(fixture.join("capsule.json")).unwrap()).unwrap();
        let bytes = std::fs::read(fixture.join("bus-v1-conformance.component.wasm")).unwrap();
        let provider = ComponentProvider::new();
        let handle = provider
            .load_admitted_sealed(bytes, manifest)
            .await
            .unwrap();
        let mark = async |status: CapsuleStatus| {
            let mut instances = provider.instances.write().await;
            instances.get_mut(&handle.id).unwrap().status = status;
        };
        // A running v1 entry takes the stop flag and stays for its worker.
        mark(CapsuleStatus::Running).await;
        provider.stop(&handle).await.unwrap();
        let left = provider.instances.read().await;
        let entry = left.get(&handle.id).expect("the running entry stays");
        assert!(entry.sealed);
        assert!(
            entry.stop_requested.load(Ordering::Acquire),
            "stop must set the flag the epoch callback reads"
        );
        drop(left);
        // A loading entry is taken away.
        mark(CapsuleStatus::Loading).await;
        provider.stop(&handle).await.unwrap();
        assert!(!provider.instances.read().await.contains_key(&handle.id));

        // The v2 start now runs guests; this marked entry is already running.
        let (bytes, manifest) = admitted_fixture();
        let mut v2_handle = provider
            .load_admitted_sealed(bytes, manifest)
            .await
            .unwrap();
        v2_handle.manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        v2_handle.manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        v2_handle.manifest.validate().unwrap();
        {
            let mut instances = provider.instances.write().await;
            let entry = instances.get_mut(&v2_handle.id).unwrap();
            entry.manifest = v2_handle.manifest.clone();
            entry.status = CapsuleStatus::Running;
        }
        let refused = provider.start(&v2_handle).await.unwrap_err().to_string();
        assert_eq!(refused, "Compute error: v2 component is already running");
        assert_eq!(
            provider.status(&v2_handle).await.unwrap(),
            CapsuleStatus::Running
        );
        provider.stop(&v2_handle).await.unwrap();
        assert!(!provider.instances.read().await.contains_key(&v2_handle.id));
    }

    /// A sealed activation has no bridge. Its call is refused by the provider
    /// with the seal's words, and no handler sees it: not one installed
    /// before the load, and not one that replaces it before the start. The
    /// control is the same component loaded the ordinary way: its call
    /// reaches the handler.
    #[tokio::test]
    async fn a_sealed_activation_reaches_no_bridge_handler() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1");
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(fixture.join("capsule.json")).unwrap()).unwrap();
        let bytes = std::fs::read(fixture.join("bus-v1-conformance.component.wasm")).unwrap();
        let provider = ComponentProvider::new();
        let reached = Arc::new(Mutex::new(Vec::new()));
        let install = |name: &'static str| {
            let reached = reached.clone();
            provider.set_bus_hostcall(Arc::new(move |_line, _capsule, _principal| {
                reached.lock().unwrap().push(name);
                Err("the test's handler was reached".to_string())
            }));
        };
        for sealed in [true, false] {
            install("installed before the load");
            let loaded = if sealed {
                provider
                    .load_admitted_sealed(bytes.clone(), manifest.clone())
                    .await
            } else {
                provider
                    .load_admitted(bytes.clone(), manifest.clone())
                    .await
            };
            let handle = loaded.unwrap();
            install("installed after the load");
            // The fixture goes on to its bridge call only for this person.
            let person = Some("person:local:bus-conformance".to_string());
            provider.set_bridge_principal(&handle.id, person).await;
            let error = provider.start(&handle).await.unwrap_err().to_string();
            let reached: Vec<&str> = std::mem::take(&mut *reached.lock().unwrap());
            if sealed {
                assert!(error.contains(SEALED_BRIDGE), "{error}");
                assert!(error.contains("BusError::Denied"), "{error}");
                assert_eq!(reached, Vec::<&str>::new());
            } else {
                assert!(error.contains("the test's handler was reached"), "{error}");
                assert_eq!(reached, ["installed after the load"]);
            }
        }
    }

    /// A resident start returns while the guest still runs: the conformance
    /// guest is held in its first bridge call, the start has already returned,
    /// and no outcome is published until the call is released.
    #[tokio::test]
    async fn resident_start_returns_while_the_guest_runs() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v1");
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(fixture.join("capsule.json")).unwrap()).unwrap();
        let bytes = std::fs::read(fixture.join("bus-v1-conformance.component.wasm")).unwrap();
        let provider = ComponentProvider::new();
        let (entered, mut entered_rx) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let first = Arc::new(AtomicBool::new(true));
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            if first.swap(false, Ordering::SeqCst) {
                let _ = entered.send(());
                let _ = released.lock().unwrap().recv();
            }
            let request: serde_json::Value = json_line(line);
            match request["request"]["type"].as_str() {
                Some("request_capability") => Ok(serde_json::json!({
                    "id": 1,
                    "response": { "type": "capability_token", "token": "grant-token" }
                })
                .to_string()),
                Some("resource_invoke") => Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": { "status": "ok", "data": { "probe": true } },
                        "audit": "runtime-audit-1"
                    }
                })
                .to_string()),
                other => Err(format!("unexpected bridge request: {other:?}")),
            }
        }));
        let handle = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("the conformance guest loads");
        provider
            .set_bridge_principal(&handle.id, Some("person:local:bus-conformance".into()))
            .await;

        let started =
            tokio::time::timeout(Duration::from_secs(2), provider.start_resident(&handle)).await;
        let mut resident = match started {
            Ok(start) => start.expect("the resident activation starts"),
            Err(_) => {
                // The plant made start wait for the guest: let it end so the
                // runtime can shut down, then fail here.
                let _ = release.send(());
                panic!("start returned before the guest ended");
            }
        };
        tokio::time::timeout(Duration::from_secs(2), entered_rx.recv())
            .await
            .expect("the guest is inside its first bridge call")
            .expect("the guest signal");
        assert!(
            resident.outcome().is_none(),
            "start returned before the guest ended, so no outcome is published yet"
        );

        let _ = release.send(());
        let outcome = tokio::time::timeout(Duration::from_secs(5), resident.ended())
            .await
            .expect("the released guest returns");
        assert_eq!(outcome, ActivationOutcome::Returned);
        assert!(
            provider.instances.read().await.get(&handle.id).is_none(),
            "the worker takes the activation entry away when the run ends"
        );
    }

    /// A stop request is read in the epoch callback and traps the guest as
    /// `stopped`, well before its own-code deadline would.
    #[tokio::test]
    async fn resident_stop_flag_ends_the_guest_as_stopped() {
        let provider = ComponentProvider::new();
        let (_, mut manifest) = component_fixture();
        manifest.entrypoint = "spin.component.wasm".into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(&manifest.entrypoint),
            lifecycle_component_bytes(true, false),
        )
        .unwrap();
        let handle = provider.load(dir.path(), manifest).await.unwrap();
        // Only the stop may end this spin: the deadline is far off and the
        // fuel is not exhausted.
        {
            let mut instances = provider.instances.write().await;
            let entry = instances.get_mut(&handle.id).unwrap();
            entry.fuel = u64::MAX;
            entry.run_deadline = Duration::from_secs(3);
        }

        let mut resident = provider
            .start_resident(&handle)
            .await
            .expect("the spinning guest starts");
        provider.stop(&handle).await.expect("stop sets the flag");
        let stopped_at = Instant::now();
        let outcome = tokio::time::timeout(Duration::from_secs(5), resident.ended())
            .await
            .expect("the stop ends the guest, not its deadline");
        assert_eq!(
            outcome,
            ActivationOutcome::Stopped,
            "a stop request traps the guest as stopped"
        );
        assert!(
            stopped_at.elapsed() < Duration::from_millis(500),
            "the stop must be seen within a few epoch ticks, not at the deadline"
        );
        assert!(
            provider.instances.read().await.get(&handle.id).is_none(),
            "the worker takes the activation entry away when the run ends"
        );
    }

    #[tokio::test]
    async fn resident_stop_during_instantiation_reports_stopped_before_run() {
        let provider = Arc::new(ComponentProvider::new());
        let (_, mut manifest) = component_fixture();
        manifest.entrypoint = "spin-start.component.wasm".into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(&manifest.entrypoint),
            lifecycle_component_bytes(true, true),
        )
        .unwrap();
        let handle = provider.load(dir.path(), manifest).await.unwrap();
        {
            let mut instances = provider.instances.write().await;
            let entry = instances.get_mut(&handle.id).unwrap();
            entry.fuel = u64::MAX;
            entry.run_deadline = Duration::from_secs(3);
        }
        let start = tokio::spawn({
            let provider = provider.clone();
            let handle = handle.clone();
            async move { provider.start_resident(&handle).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if provider.status(&handle).await.unwrap() == CapsuleStatus::Running {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("start marks the activation running");
        provider.stop(&handle).await.expect("stop sets the flag");
        let result = tokio::time::timeout(Duration::from_secs(2), start)
            .await
            .expect("the stopped start completes")
            .unwrap();
        let error = match result {
            Ok(_) => panic!("a stopped start returned a resident handle"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("component was stopped before its run began"),
            "{error}"
        );
        assert!(provider.instances.read().await.get(&handle.id).is_none());
    }

    // The synchronous v1 guest stays on this test's disposable thread.
    std::thread_local! {
        pub(super) static V1_START_GATE: std::cell::OnceCell<Arc<TestGate>> =
            const { std::cell::OnceCell::new() };
    }

    #[test]
    fn worker_stop_inside_v1_start_skips_ready_and_run() {
        let gate = TestGate::new();
        let hold = gate.clone();
        let stop = Arc::new(worker::WorkerStop::default());
        let guest = stop.clone();
        let bytes = lifecycle_component_bytes(true, true);
        let thread = std::thread::spawn(move || {
            V1_START_GATE.with(|slot| assert!(slot.set(hold).is_ok()));
            worker::run_v1(bytes, &guest, || panic!("unexpected Ready"))
        });
        // The first epoch check is inside the looping start function.
        let (entered, _) = gate
            .enter
            .wait_timeout_while(
                gate.entered.lock().unwrap(),
                Duration::from_secs(5),
                |entered| !*entered,
            )
            .unwrap();
        assert!(*entered);
        stop.request_stop().unwrap();
        gate.open();
        assert_eq!(
            thread.join().unwrap().unwrap(),
            elastos_common::worker_load::Outcome::Stopped
        );
    }

    #[test]
    fn stop_during_start_function_publishes_stopped_outcome() {
        let engine = ComponentProvider::engine().unwrap();
        let component = Component::new(&engine, lifecycle_component_bytes(true, true)).unwrap();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let state = ComponentState {
            fuel: u64::MAX,
            run_deadline: Duration::from_secs(3),
            stop_requested: stop_requested.clone(),
            ..ComponentState::new(None, "spin-start".into(), None)
        };
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(ComponentProvider::instantiate_component(
                &engine, &component, state, None,
            ));
        });
        std::thread::sleep(Duration::from_millis(30));
        stop_requested.store(true, Ordering::Release);
        let outcome = ended
            .recv_timeout(Duration::from_secs(2))
            .expect("stop ends the start function");
        assert_eq!(outcome, Err(ActivationOutcome::Stopped));
    }

    #[test]
    fn worker_exit_reserves_the_first_sequence_until_ended_freezes_the_limit() {
        let order = ActivationOrder::default();
        let before = order.stop_intent();
        order.observe_process_exit();
        let late = order.stop_intent();
        assert!(!order.precedes_exit(late));
        assert!(order.0.lock().unwrap().exit.is_none());
        order.observe_process_exit();
        order.observe_worker_end(Outcome::Limited);
        assert_eq!(order.0.lock().unwrap().exit, Some((before + 1, true)));
        order.observe_exit();
        assert!(order.ended_by_runtime_limit());
        assert!(order.precedes_exit(before) && !order.precedes_exit(late));
    }

    async fn bind_worker_order(provider: &ComponentProvider, handle: &CapsuleHandle) {
        provider
            .set_activation_order(&handle.id, Arc::default())
            .await;
    }

    #[tokio::test]
    async fn worker_start_requires_an_activation_order_before_claim() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let order = Arc::new(ActivationOrder::default());
        let expected = order.clone();
        let handle = provider
            .register_worker(
                manifest,
                false,
                [0; 32],
                move |ready, _, bound, _| async move {
                    ready.send(()).unwrap();
                    assert!(Arc::ptr_eq(&bound, &expected));
                    Ok(Outcome::Returned)
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            provider.start_resident(&handle).await,
            Err(ElastosError::Compute(message)) if message == "worker activation order is missing"
        ));
        provider.set_activation_order(&handle.id, order).await;
        let mut activation = provider.start_resident(&handle).await.unwrap();
        assert_eq!(activation.ended().await, ActivationOutcome::Returned);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_worker_keeps_both_slots_and_exit_order_through_reap() {
        let provider = ComponentProvider::new().with_resident_cap(2);
        let local = load_v2_fixture(&provider, v2_variant(&[])).await;
        let (entered, running) = oneshot::channel();
        let (frozen, observed) = oneshot::channel();
        let (reap, held) = oneshot::channel();
        let handle = provider
            .register_worker(
                local.manifest.clone(),
                false,
                [0; 32],
                move |ready, stop, order, _| async move {
                    entered.send(()).unwrap();
                    stop.await.unwrap();
                    ready.send(()).unwrap(); // late, while Stop owns the entry
                    order.observe_worker_end(Outcome::Limited);
                    frozen.send(()).unwrap();
                    held.await.unwrap();
                    Ok(Outcome::Limited)
                },
            )
            .await
            .unwrap();
        let order = Arc::new(ActivationOrder::default());
        let id = &handle.id;
        provider.set_activation_order(id, order.clone()).await;
        let before = order.stop_intent();
        let mut start = provider.start_resident(&handle);
        tokio::select! { _ = &mut start => panic!("early Ready"), _ = running => () }
        drop(start);
        let mut a = provider.stop(&handle);
        let mut b = provider.stop_resident(&handle);
        tokio::select! { biased;
            _ = &mut a => panic!("early stop"),
            _ = &mut b => panic!("early stop"),
            result = observed => result.unwrap(),
        }
        let late = order.stop_intent();
        assert!(!order.precedes_exit(late));
        assert!(order.ended_by_runtime_limit());
        order.observe_exit();
        assert!(order.ended_by_runtime_limit());
        assert_eq!(provider.compile_slot.available_permits(), 0);
        let status = provider.status(&handle).await.unwrap();
        assert_eq!(status, CapsuleStatus::Stopping);
        assert!(v2_slot(&provider.instances.read().await[id]));
        let queued = provider
            .register_worker(local.manifest.clone(), false, [0; 32], |_, _, _, _| async {
                panic!("a second compile started before reap")
            })
            .await
            .unwrap();
        bind_worker_order(&provider, &queued).await;
        let mut waiting = provider.start_resident(&queued);
        tokio::select! { biased;
            _ = &mut waiting => panic!("second start completed early"),
            _ = tokio::time::sleep(Duration::from_millis(1)) => (),
        }
        let (finish, hold) = oneshot::channel();
        let third = provider
            .register_worker(
                local.manifest,
                false,
                [0; 32],
                |ready, stop, _, _| async move {
                    ready.send(()).unwrap();
                    stop.await.unwrap();
                    hold.await.unwrap();
                    Ok(Outcome::Stopped)
                },
            )
            .await
            .unwrap();
        bind_worker_order(&provider, &third).await;
        let refused = provider.start_resident(&third).await.err().unwrap();
        assert!(refused.to_string().contains("v2 resident cap"));
        let error = tokio::time::timeout(Duration::from_secs(31), waiting)
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "Compute error: Timed out waiting for the component compiler"
        );
        reap.send(()).unwrap();
        a.await.unwrap();
        b.await.unwrap();
        assert_eq!(provider.compile_slot.available_permits(), 1);
        assert!(provider.status(&handle).await.is_err());
        assert!(order.ended_by_runtime_limit());
        assert!(order.precedes_exit(before) && !order.precedes_exit(late));
        let mut active = provider.start_resident(&third).await.unwrap();
        provider.forget_instance(&third.id).await;
        assert_eq!(
            provider.status(&third).await.unwrap(),
            CapsuleStatus::Stopping
        );
        finish.send(()).unwrap();
        assert_eq!(active.ended().await, ActivationOutcome::Stopped);
    }

    #[tokio::test]
    async fn stop_succeeds_on_a_clean_guest_trap() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let handle = provider
            .register_worker(manifest, false, [0; 32], |ready, stop, _, _| async move {
                ready.send(()).unwrap();
                let _ = stop.await;
                Ok(Outcome::Trapped)
            })
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut activation = provider.start_resident(&handle).await.unwrap();
        provider.stop(&handle).await.unwrap();
        assert_eq!(
            activation.ended().await,
            ActivationOutcome::Trapped("worker guest trapped".into())
        );
        assert_eq!(
            activation.outcome(),
            Some(ActivationOutcome::Trapped("worker guest trapped".into()))
        );
    }

    #[tokio::test]
    async fn stop_reports_a_lost_child() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let handle = provider
            .register_worker(manifest, false, [0; 32], |ready, stop, _, _| async move {
                ready.send(()).unwrap();
                let _ = stop.await;
                Err(DriverCause::LostChild)
            })
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut activation = provider.start_resident(&handle).await.unwrap();
        let error = provider.stop(&handle).await.unwrap_err();
        assert_eq!(error.to_string(), "Compute error: lost child");
        let end = ActivationOutcome::Driver(DriverCause::LostChild);
        assert_eq!(activation.ended().await, end);
        assert_eq!(activation.outcome(), Some(end));
    }

    #[tokio::test]
    async fn stop_reports_an_abnormal_worker_exit() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let handle = provider
            .register_worker(manifest, false, [0; 32], |ready, stop, _, _| async move {
                ready.send(()).unwrap();
                let _ = stop.await;
                Err(DriverCause::AbnormalExit)
            })
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut activation = provider.start_resident(&handle).await.unwrap();
        let error = provider.stop(&handle).await.unwrap_err();
        assert_eq!(error.to_string(), "Compute error: abnormal worker exit");
        let end = ActivationOutcome::Driver(DriverCause::AbnormalExit);
        assert_eq!(activation.ended().await, end);
        assert_eq!(activation.outcome(), Some(end));
    }

    #[tokio::test]
    async fn stop_reports_a_failed_driver() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let cause = DriverCause::Failed("compiler slot closed".into());
        let handle = provider
            .register_worker(manifest, false, [0; 32], |ready, stop, _, _| async move {
                ready.send(()).unwrap();
                let _ = stop.await;
                Err(DriverCause::Failed("compiler slot closed".into()))
            })
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut activation = provider.start_resident(&handle).await.unwrap();
        let error = provider.stop(&handle).await.unwrap_err();
        assert_eq!(error.to_string(), "Compute error: compiler slot closed");
        let end = ActivationOutcome::Driver(cause);
        assert_eq!(activation.ended().await, end);
        assert_eq!(activation.outcome(), Some(end));
    }

    /// Records that its owner was dropped without being run: a launch that a
    /// guard releases instead of driving.
    struct LaunchProbe(Arc<AtomicBool>);
    impl Drop for LaunchProbe {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    /// A worker whose driver was never claimed must be released by `stop`, not
    /// awaited: the unclaimed-entry guard removes the entry instead of waiting
    /// for an activation that will never publish an outcome.
    #[tokio::test]
    async fn stop_before_the_first_start_drops_an_unclaimed_worker_launch() {
        let provider = ComponentProvider::new();
        let host_state = provider.host_state();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let launched = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let probe = LaunchProbe(dropped.clone());
        let handle = provider
            .register_worker(manifest, false, [0; 32], {
                let launched = launched.clone();
                move |ready, stop, _, _| {
                    launched.store(true, Ordering::Release);
                    async move {
                        let _probe = probe;
                        ready.send(()).unwrap();
                        stop.await.unwrap();
                        Ok(Outcome::Stopped)
                    }
                }
            })
            .await
            .unwrap();
        provider
            .testing_hold_grant(
                &handle.id,
                "picture",
                "localhost://Public/picture.png",
                "read",
            )
            .await;
        assert!(host_state.guest_holds_grant(&handle.id, "picture"));
        tokio::time::timeout(Duration::from_secs(2), provider.stop(&handle))
            .await
            .expect("stop returns without waiting for the unclaimed driver")
            .expect("stop succeeds");
        assert!(provider.status(&handle).await.is_err());
        assert!(!launched.load(Ordering::Acquire));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dropped.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the unclaimed launch is dropped");
        assert!(!host_state.guest_holds_grant(&handle.id, "picture"));
    }

    /// `forget_instance` before the first start releases the unclaimed worker
    /// entry instead of leaving it parked on a claim that will never come.
    #[tokio::test]
    async fn forget_before_the_first_start_drops_an_unclaimed_worker_launch() {
        let provider = ComponentProvider::new();
        let host_state = provider.host_state();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let launched = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let probe = LaunchProbe(dropped.clone());
        let handle = provider
            .register_worker(manifest, false, [0; 32], {
                let launched = launched.clone();
                move |ready, stop, _, _| {
                    launched.store(true, Ordering::Release);
                    async move {
                        let _probe = probe;
                        ready.send(()).unwrap();
                        stop.await.unwrap();
                        Ok(Outcome::Stopped)
                    }
                }
            })
            .await
            .unwrap();
        provider
            .testing_hold_grant(
                &handle.id,
                "picture",
                "localhost://Public/picture.png",
                "read",
            )
            .await;
        provider.forget_instance(&handle.id).await;
        assert!(provider.status(&handle).await.is_err());
        assert!(!launched.load(Ordering::Acquire));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dropped.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the unclaimed launch is dropped");
        assert!(!host_state.guest_holds_grant(&handle.id, "picture"));
    }

    /// Dropping the provider releases an unclaimed worker (its claim is taken,
    /// so the driver never starts) and stops a live worker (its driver sees
    /// the stop request); both host-state guests close.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_releases_an_unclaimed_and_stops_a_live_worker() {
        let provider = ComponentProvider::new();
        let host_state = provider.host_state();
        let (_, mut manifest) = component_fixture();
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        let unclaimed_launched = Arc::new(AtomicBool::new(false));
        let unclaimed_dropped = Arc::new(AtomicBool::new(false));
        let unclaimed_probe = LaunchProbe(unclaimed_dropped.clone());
        let unclaimed = provider
            .register_worker(manifest.clone(), false, [0; 32], {
                let launched = unclaimed_launched.clone();
                move |ready, stop, _, _| {
                    launched.store(true, Ordering::Release);
                    async move {
                        let _probe = unclaimed_probe;
                        ready.send(()).unwrap();
                        stop.await.unwrap();
                        Ok(Outcome::Stopped)
                    }
                }
            })
            .await
            .unwrap();
        let live_stopped = Arc::new(AtomicBool::new(false));
        let live = provider
            .register_worker(manifest, false, [0; 32], {
                let stopped = live_stopped.clone();
                move |ready, stop, _, _| async move {
                    ready.send(()).unwrap();
                    stop.await.unwrap();
                    stopped.store(true, Ordering::Release);
                    Ok(Outcome::Stopped)
                }
            })
            .await
            .unwrap();
        for id in [&unclaimed.id, &live.id] {
            provider
                .testing_hold_grant(id, "picture", "localhost://Public/picture.png", "read")
                .await;
            assert!(host_state.guest_holds_grant(id, "picture"));
        }
        bind_worker_order(&provider, &live).await;
        provider.start_resident(&live).await.unwrap();
        tokio::task::spawn_blocking(move || drop(provider))
            .await
            .expect("drop provider");
        assert!(!unclaimed_launched.load(Ordering::Acquire));
        for (flag, message) in [
            (&unclaimed_dropped, "the unclaimed launch is dropped"),
            (&live_stopped, "the live driver sees the stop"),
        ] {
            tokio::time::timeout(Duration::from_secs(2), async {
                while !flag.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect(message);
        }
        for id in [&unclaimed.id, &live.id] {
            assert!(!host_state.guest_holds_grant(id, "picture"));
        }
    }

    #[tokio::test]
    async fn start_refuses_when_the_exit_is_reserved_without_a_ready() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let (release, hold) = oneshot::channel();
        let (entered, gate) = oneshot::channel();
        let handle = provider
            .register_worker(
                manifest,
                false,
                [0; 32],
                |ready, _stop, order, _| async move {
                    order.observe_process_exit();
                    entered.send(()).unwrap();
                    hold.await.unwrap();
                    drop(ready);
                    Ok(Outcome::Returned)
                },
            )
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let start = provider.start_resident(&handle);
        tokio::pin!(start);
        tokio::select! {
            biased;
            result = &mut start => match result {
                Ok(_) => panic!("a start without a Ready was accepted"),
                Err(error) => panic!("start failed before the guest returned: {error}"),
            },
            _ = gate => {}
        }
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            provider.status(&handle).await.unwrap(),
            CapsuleStatus::Loading
        );
        tokio::select! {
            biased;
            result = &mut start => match result {
                Ok(_) => panic!("a start without a Ready was accepted"),
                Err(error) => panic!("start failed before the guest returned: {error}"),
            },
            _ = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        let error = match start.await {
            Err(error) => error,
            Ok(_) => panic!("a start without a Ready was accepted"),
        };
        assert!(error.to_string().contains(STOPPED_BEFORE_RUN), "{error}");
        assert!(provider.status(&handle).await.is_err());
    }

    #[tokio::test]
    async fn fast_returning_guest_still_completes_its_start() {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let (release, hold) = oneshot::channel();
        let handle = provider
            .register_worker(
                manifest,
                false,
                [0; 32],
                |ready, _stop, order, _| async move {
                    order.observe_process_exit();
                    ready.send(()).unwrap();
                    hold.await.unwrap();
                    Ok(Outcome::Returned)
                },
            )
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut activation =
            tokio::time::timeout(Duration::from_secs(2), provider.start_resident(&handle))
                .await
                .unwrap_or_else(|_| panic!("a fast-returning guest did not complete its start"))
                .unwrap();
        // The exit was reserved before Ready, so the entry is never Running.
        assert_eq!(
            provider.status(&handle).await.unwrap(),
            CapsuleStatus::Loading
        );
        release.send(()).unwrap();
        assert_eq!(activation.ended().await, ActivationOutcome::Returned);
        assert!(provider.status(&handle).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn late_stop_preserves_a_fast_returning_worker_start() {
        check_stop_after_worker_ready(true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_stop_keeps_a_ready_worker_stopping_until_reap() {
        check_stop_after_worker_ready(false).await;
    }

    async fn check_stop_after_worker_ready(returned_before_stop: bool) {
        let provider = ComponentProvider::new();
        let (_, manifest) = component_fixture();
        let (launch, launched) = oneshot::channel();
        let (reap, held) = oneshot::channel();
        let handle = provider
            .register_worker(
                manifest,
                false,
                [0; 32],
                |ready, stop, order, _| async move {
                    assert!(launch.send((ready, order)).is_ok());
                    stop.await.unwrap();
                    held.await.unwrap();
                    Ok(Outcome::Returned)
                },
            )
            .await
            .unwrap();
        bind_worker_order(&provider, &handle).await;
        let mut start = provider.start_resident(&handle);
        let (ready, order) = tokio::select! {
            _ = &mut start => panic!("start completed before Ready"),
            result = launched => result.unwrap(),
        };
        // On this single-thread runtime, poll Stop before yielding to the Ready receiver.
        ready.send(()).unwrap();
        if returned_before_stop {
            order.observe_worker_end(Outcome::Returned);
        }
        let intent = order.stop_intent();
        let mut stop = provider.stop(&handle);
        let mut activation = tokio::select! { biased;
            _ = &mut stop => panic!("stop completed before reap"),
            result = tokio::time::timeout(Duration::from_secs(2), start) => result
                .expect("Ready must complete start before reap")
                .expect("Stop after Ready must preserve the successful start"),
        };
        assert_eq!(
            provider.status(&handle).await.unwrap(),
            CapsuleStatus::Stopping
        );
        assert_eq!(provider.compile_slot.available_permits(), 0);
        if !returned_before_stop {
            order.observe_worker_end(Outcome::Returned);
        }
        assert_eq!(order.precedes_exit(intent), !returned_before_stop);
        reap.send(()).unwrap();
        stop.await.unwrap();
        assert_eq!(activation.ended().await, ActivationOutcome::Returned);
        assert_eq!(provider.compile_slot.available_permits(), 1);
        assert!(provider.status(&handle).await.is_err());
    }

    #[tokio::test]
    async fn resident_start_waits_for_failed_instantiation() {
        let provider = ComponentProvider::new();
        let (_, mut manifest) = component_fixture();
        manifest.entrypoint = "failing-start.component.wasm".into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(&manifest.entrypoint),
            lifecycle_component_bytes(true, true),
        )
        .unwrap();
        let handle = provider.load(dir.path(), manifest).await.unwrap();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .fuel = 1;
        let order = Arc::new(ActivationOrder::default());
        provider
            .set_activation_order(&handle.id, order.clone())
            .await;
        let before = order.stop_intent();
        let error = match provider.start_resident(&handle).await {
            Ok(_) => panic!("a failed start function returned a resident handle"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("Failed to instantiate component capsule"),
            "{error}"
        );
        assert!(provider.instances.read().await.get(&handle.id).is_none());
        assert!(order.ended_by_runtime_limit());
        assert!(order.precedes_exit(before));
        let late = order.stop_intent();
        assert!(
            !order.precedes_exit(late),
            "worker records the limit before publishing failed start"
        );
    }

    #[test]
    fn runtime_limit_classification_uses_engine_traps_only() {
        for label in [
            ENDING_FUEL_EXHAUSTED,
            ENDING_EPOCH_DEADLINE,
            ENDING_EXECUTION_BOUND,
        ] {
            let guest_text = format!("guest denied (ending: {label})");
            assert!(!ActivationOutcome::Trapped(guest_text.clone()).is_runtime_limit());
            assert!(
                !activation_trap("guest", wasmtime::Error::msg(guest_text.clone()), false)
                    .is_runtime_limit()
            );
            let trap = wasmtime::Error::new(Trap::UnreachableCodeReached).context(guest_text);
            assert!(!activation_trap("guest symbol", trap, false).is_runtime_limit());
        }
        for trap in [Trap::OutOfFuel, Trap::Interrupt] {
            assert!(activation_trap("engine", wasmtime::Error::new(trap), false).is_runtime_limit());
        }
        assert_eq!(
            activation_trap("engine", wasmtime::Error::new(Trap::Interrupt), true),
            ActivationOutcome::Stopped
        );
    }

    fn state_with_deadline(run_deadline: Duration) -> ComponentState {
        ComponentState {
            fuel: u64::MAX,
            run_deadline,
            ..ComponentState::new(None, "capsule-1".into(), None)
        }
    }

    /// Runs the production activation on its own thread and gives up after
    /// 20 s, so a run that no deadline stops fails here instead of hanging.
    fn run_to_its_end(
        component: Component,
        state: ComponentState,
    ) -> (std::result::Result<(), ActivationOutcome>, Duration) {
        let engine = ComponentProvider::engine().expect("component engine");
        let (done, ended) = std::sync::mpsc::channel();
        let began = Instant::now();
        std::thread::spawn(move || {
            let result = ComponentProvider::instantiate_component(&engine, &component, state, None);
            let _ = done.send(result);
        });
        let result = ended
            .recv_timeout(Duration::from_secs(20))
            .expect("the run was still going after 20 s: no deadline stopped it");
        (result, began.elapsed())
    }

    fn assert_ended_by_the_deadline(result: std::result::Result<(), ActivationOutcome>) {
        let err = result.expect_err("a loop that never ends must not finish");
        let text = err.to_string();
        let first_line = text.lines().next().unwrap_or_default();
        assert!(
            first_line.ends_with(": wasm trap: interrupt (ending: epoch-deadline)"),
            "the first line must end with the cause and the named deadline ending, was: {text}"
        );
    }

    #[test]
    fn a_quick_run_finishes_under_its_deadline() {
        let component = lifecycle_component(false, false);
        let (result, _) = run_to_its_end(component, state_with_deadline(Duration::from_secs(5)));
        result.expect("a run that returns at once is not ended by the deadline");
    }

    #[test]
    fn a_runaway_run_ends_by_the_deadline() {
        let component = lifecycle_component(true, false);
        let (result, lasted) =
            run_to_its_end(component, state_with_deadline(Duration::from_millis(200)));
        assert_ended_by_the_deadline(result);
        assert!(
            lasted < Duration::from_secs(2),
            "a 200 ms limit ended the run only after {lasted:?}"
        );
    }

    #[test]
    fn a_runaway_start_function_ends_by_the_deadline() {
        let component = lifecycle_component(true, true);
        let (result, lasted) =
            run_to_its_end(component, state_with_deadline(Duration::from_millis(200)));
        assert_ended_by_the_deadline(result);
        assert!(
            lasted < Duration::from_secs(2),
            "a 200 ms limit ended the start function only after {lasted:?}"
        );
    }

    /// A v1 component whose core `run` executes `body` before returning 0, so a
    /// test can fault the guest where a native fault is what raises the trap.
    fn trap_component_bytes(body: &str) -> Vec<u8> {
        let text = format!(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) {body} (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#
        );
        wat::parse_str(text).expect("component text")
    }

    /// The trap a guest body ends with, named as Wasmtime names it, on the one
    /// engine the provider runs it on.
    fn trap_named_by(run: &str) -> String {
        let engine = ComponentProvider::engine().expect("component engine");
        let component = Component::new(&engine, trap_component_bytes(run)).expect("compiles");
        let (result, _) = run_to_its_end(component, state_with_deadline(Duration::from_secs(5)));
        let text = result.expect_err("the guest body must trap").to_string();
        text.lines().next().unwrap_or_default().to_string()
    }

    /// The first byte past a one-page memory is a guard page: the load faults in
    /// native code and only the installed trap handler turns that into a trap.
    /// On macOS this is the SIGBUS the signal handler receives; a Mach-port
    /// engine would take the fault down the other path entirely.
    #[test]
    fn a_guest_out_of_bounds_load_traps_as_a_named_trap() {
        assert_eq!(
            trap_named_by("(drop (i32.load (i32.const 0x1_0000)))"),
            "Compute error: Component lifecycle run failed: \
             wasm trap: out of bounds memory access"
        );
    }

    /// `unreachable` is a native illegal instruction, so the trap again comes
    /// from the handler rather than from a check the compiler emits.
    #[test]
    fn a_guest_unreachable_traps_as_a_named_trap() {
        assert_eq!(
            trap_named_by("unreachable"),
            "Compute error: Component lifecycle run failed: \
             wasm trap: wasm `unreachable` instruction executed"
        );
    }

    /// Wasmtime has no getter for `macos_use_mach_ports` (the field is
    /// crate-private and `Config` exposes no accessor, unlike
    /// `get_signals_based_traps`), so the two call sites are pinned in the
    /// source: the setting is process-global, chosen by the first Engine in the
    /// process, and a second Engine with the other value panics.
    #[test]
    fn both_engines_are_built_for_signal_traps_not_mach_ports() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/providers/component.rs"
        ))
        .expect("the compute source");
        // The rows themselves name the setting, and a `#[cfg(test)]` item sits
        // inside the production engine code, so cut at the test module's own
        // header rather than at the first `#[cfg(test)]`.
        let production = source
            .split_once("#[cfg(test)]\nmod tests {")
            .expect("the test module")
            .0;
        let (v1, v2) = production
            .split_once("pub(crate) fn v2_engine()")
            .expect("the v2 engine initializer");
        for (name, half) in [("v1", v1), ("v2", v2)] {
            assert_eq!(
                half.matches("macos_use_mach_ports(false)").count(),
                1,
                "the {name} engine initializer must set macos_use_mach_ports(false) exactly once"
            );
            let set = half
                .find("config.macos_use_mach_ports")
                .expect("the setting");
            let built = half.find("Engine::new(&config)").expect("Engine::new");
            assert!(
                set < built,
                "the {name} setting must precede its Engine::new"
            );
        }
    }

    #[test]
    fn time_inside_bus_calls_is_not_counted_as_running() {
        // One second already spent inside Bus calls: the 200 ms of own running
        // time is only used up once the run has lasted longer than that second.
        let mut state = state_with_deadline(Duration::from_millis(200));
        state.in_bus = Duration::from_secs(1);
        let (result, lasted) = run_to_its_end(lifecycle_component(true, false), state);
        assert_ended_by_the_deadline(result);
        assert!(
            lasted >= Duration::from_secs(1),
            "the run was ended after {lasted:?}, before its Bus time was used up"
        );
        // And not much later: Bus time is taken off once, not more than once.
        assert!(
            lasted < Duration::from_secs(3),
            "the run went on for {lasted:?} with 1.2 s allowed"
        );
    }

    #[test]
    fn a_bus_call_adds_its_time_to_the_time_inside_the_bus() {
        let mut state = ComponentState {
            hostcall: Some(Arc::new(|_line, _capsule, _principal| {
                std::thread::sleep(Duration::from_millis(50));
                Ok(serde_json::json!({
                    "id": 1,
                    "response": { "type": "capability_token", "token": "grant-token" }
                })
                .to_string())
            })),
            ..ComponentState::new(None, "capsule-1".into(), None)
        };
        assert_eq!(state.in_bus, Duration::ZERO);
        let asked = Instant::now();
        elastos::bus::capabilities::Host::request(
            &mut state,
            elastos::bus::types::CapabilityRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                actions: vec!["read".into()],
                reason: "test".into(),
            },
        )
        .expect("the grant");
        let wall = asked.elapsed();
        assert!(
            state.in_bus >= Duration::from_millis(50) && state.in_bus <= wall,
            "the 50 ms Bus call took {wall:?} and was counted as {:?}",
            state.in_bus
        );
    }

    #[test]
    fn a_new_activation_has_ten_seconds_of_its_own_running_time() {
        let state = ComponentState::new(None, "capsule-1".into(), None);
        assert_eq!(state.run_deadline, Duration::from_secs(10));
        assert_eq!(state.in_bus, Duration::ZERO);
        assert_eq!(state.fuel, 100_000_000);
    }

    #[test]
    fn a_runaway_run_with_the_shipped_limits_ends_by_fuel_with_its_cause_and_name() {
        // The shipped fuel and time limit: an ordinary loop uses up 100M fuel long before 10 s.
        let state = ComponentState::new(None, "capsule-1".into(), None);
        let (result, _) = run_to_its_end(lifecycle_component(true, false), state);
        let err = result
            .expect_err("a loop that never ends must not finish")
            .to_string();
        assert_eq!(
            err.lines().next(),
            Some(
                "Compute error: Component lifecycle run failed: \
                 wasm trap: all fuel consumed by WebAssembly (ending: fuel-exhausted)"
            )
        );
        assert!(
            err.contains("\nerror while executing at wasm backtrace"),
            "the backtrace stays, after the cause: {err}"
        );
    }

    /// The same through the provider's own load and start, as a launch does it.
    /// Follows the photo line's test of the same name.
    #[tokio::test]
    async fn fuel_exhaustion_reaches_the_caller_with_its_cause() {
        let (_, mut manifest) = component_fixture();
        manifest.entrypoint = "spin.component.wasm".into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(&manifest.entrypoint),
            lifecycle_component_bytes(true, false),
        )
        .unwrap();
        let provider = ComponentProvider::new();
        let handle = provider.load(dir.path(), manifest).await.unwrap();

        let err = provider.start(&handle).await.unwrap_err().to_string();

        let first_line = err.lines().next().unwrap_or_default();
        assert!(
            first_line.contains("Component lifecycle run failed: ")
                && first_line.contains("all fuel consumed"),
            "the cause must lead the message: {err}"
        );
        assert!(err.contains("wasm backtrace"), "the backtrace stays: {err}");
    }

    #[test]
    fn a_failure_that_is_no_limit_keeps_its_cause_and_gets_no_ending() {
        let err = ActivationOutcome::Trapped(run_ending(
            "Component lifecycle run failed",
            wasmtime::Error::from(Trap::UnreachableCodeReached).context("outer"),
            false,
        ))
        .to_string();
        assert_eq!(
            err,
            "Compute error: Component lifecycle run failed: \
             wasm trap: wasm `unreachable` instruction executed\nouter"
        );
    }

    #[test]
    fn component_provider_supports_only_wasm_type() {
        let provider = ComponentProvider::new();
        assert!(provider.supports(&CapsuleType::Wasm));
        assert!(!provider.supports(&CapsuleType::MicroVM));
        assert!(!provider.supports(&CapsuleType::WebProjection));
        assert!(!provider.supports(&CapsuleType::NativeProvider));
        assert!(!provider.supports(&CapsuleType::NativeHost));
    }

    #[test]
    fn provider_invoke_uses_runtime_bridge() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_host = captured.clone();
        let mut state = ComponentState {
            hostcall: Some(Arc::new(move |line, _capsule, _principal| {
                captured_host.lock().unwrap().push(line.to_string());
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": { "status": "ok", "data": { "ok": true } },
                        "audit": "runtime-audit-1"
                    }
                })
                .to_string())
            })),
            capsule_id: "capsule-1".into(),
            principal_id: Some("person:local:test".into()),
            ..ComponentState::new(None, String::new(), None)
        };

        let result = elastos::bus::providers::Host::invoke(
            &mut state,
            elastos::bus::types::InvokeRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                operation: "read".into(),
                body: b"{}".to_vec(),
                grant: Some("grant-token".into()),
            },
        )
        .unwrap();

        assert_eq!(result.status, "ok");
        assert_eq!(result.audit.as_deref(), Some("runtime-audit-1"));
        let line = captured.lock().unwrap().pop().unwrap();
        let expected = guest_bus::bridge_envelope_json(
            1,
            guest_bus::invoke_request(guest_bus::InvokeRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                operation: "read".into(),
                body: serde_json::json!({}),
                grant: Some("grant-token".into()),
            }),
        )
        .unwrap();
        assert_eq!(json_line(&line), json_line(&expected));
    }

    #[test]
    fn provider_invoke_maps_runtime_denial_without_altering_request_shape() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_host = captured.clone();
        let mut state = ComponentState {
            hostcall: Some(Arc::new(move |line, _capsule, _principal| {
                captured_host.lock().unwrap().push(line.to_string());
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "error",
                        "code": "capability_denied",
                        "message": "Capability validation failed"
                    }
                })
                .to_string())
            })),
            capsule_id: "capsule-1".into(),
            principal_id: Some("person:local:test".into()),
            ..ComponentState::new(None, String::new(), None)
        };

        let err = elastos::bus::providers::Host::invoke(
            &mut state,
            elastos::bus::types::InvokeRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                operation: "read".into(),
                body: b"{}".to_vec(),
                grant: Some("wrong-action-token".into()),
            },
        )
        .unwrap_err();

        assert!(matches!(err, elastos::bus::types::BusError::Denied(_)));
        let line = captured.lock().unwrap().pop().unwrap();
        let expected = guest_bus::bridge_envelope_json(
            1,
            guest_bus::provider_invoke(
                "localhost://Users/self/Documents/test.json",
                "read",
                serde_json::json!({}),
                Some("wrong-action-token".into()),
            ),
        )
        .unwrap();
        assert_eq!(json_line(&line), json_line(&expected));
    }

    #[test]
    fn numbered_exit_stops_before_either_bus_sends() {
        let mut state = ComponentState::new(None, String::new(), None);
        for scheme in ["exit:01-02", "EXIT:01-02"] {
            for op in ["read", "open_stream"] {
                let resource = format!("elastos://{scheme}/open_stream");
                let mut read = read_request(4);
                read.resource = resource.clone();
                read.operation = op.into();
                assert!(matches!(state.begin_read(&read, false),
                    Err(V2BusError::Denied(m)) if m == "Runtime owns this backend"));
                let result = elastos::bus::providers::Host::invoke(
                    &mut state,
                    elastos::bus::types::InvokeRequest {
                        resource,
                        operation: op.into(),
                        body: b"{}".to_vec(),
                        grant: Some("grant".into()),
                    },
                );
                assert!(
                    matches!(result, Err(elastos::bus::types::BusError::Denied(m))
                    if m == "Runtime owns this backend")
                );
            }
        }
    }

    /// The hosted owner gate answers the bridge with this code and sentence.
    /// The guest must see a denial that still carries that sentence.
    #[test]
    fn hosted_agent_run_refused_reaches_the_guest_as_denied() {
        const SENTENCE: &str = "An agent's hosted run needs its stored owner to be an admin with a current approval of this offer.";
        let mut state = ComponentState {
            hostcall: Some(Arc::new(|_line, _capsule, _principal| {
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "error",
                        "code": "hosted_agent_run_refused",
                        "message": SENTENCE
                    }
                })
                .to_string())
            })),
            capsule_id: "capsule-1".into(),
            principal_id: Some("person:local:test".into()),
            ..ComponentState::new(None, String::new(), None)
        };

        let err = elastos::bus::providers::Host::invoke(
            &mut state,
            elastos::bus::types::InvokeRequest {
                resource: "elastos://model/offers/sha256/be60d7427fae2c71a9d5ccaddf389cb74d9819df01e10a1dd3f36ca1e151b3a5/runs"
                    .into(),
                operation: "runs_create".into(),
                body: b"{}".to_vec(),
                grant: Some("grant-token".into()),
            },
        )
        .unwrap_err();

        assert!(
            matches!(
                err,
                elastos::bus::types::BusError::Denied(ref message) if message == SENTENCE
            ),
            "{err:?}"
        );
    }

    #[test]
    fn bridge_refusals_made_before_storage_are_invalid() {
        let invoke_with = |code: &'static str| {
            let mut state = ComponentState {
                hostcall: Some(Arc::new(move |_line, _capsule, _principal| {
                    Ok(serde_json::json!({
                        "id": 1,
                        "response": { "type": "error", "code": code, "message": "refused" }
                    })
                    .to_string())
                })),
                capsule_id: "capsule-1".into(),
                principal_id: Some("person:local:test".into()),
                ..ComponentState::new(None, String::new(), None)
            };
            elastos::bus::providers::Host::invoke(
                &mut state,
                elastos::bus::types::InvokeRequest {
                    resource: "localhost://Users/self/.AppData/Agents/demo/tasks/t/journal".into(),
                    operation: "write".into(),
                    body: br#"{"content":[1]}"#.to_vec(),
                    grant: Some("grant-token".into()),
                },
            )
            .unwrap_err()
        };
        for code in [
            "revision_required",
            "revision_conflict",
            "principal_root_protection_required",
            "invalid_localhost_path",
            "append_not_allowed",
            "operation_not_allowed",
            "invalid_content",
        ] {
            assert!(
                matches!(invoke_with(code), elastos::bus::types::BusError::Invalid(_)),
                "{code}"
            );
        }
        // A failure that may come after storage stays Internal, and a token
        // refusal stays Denied.
        for code in [
            "write_failed",
            "read_failed",
            "provider_error",
            "something_new",
        ] {
            assert!(
                matches!(
                    invoke_with(code),
                    elastos::bus::types::BusError::Internal(_)
                ),
                "{code}"
            );
        }
        assert!(matches!(
            invoke_with("capability_denied"),
            elastos::bus::types::BusError::Denied(_)
        ));
        assert!(
            matches!(
                invoke_with("principal_context_required"),
                elastos::bus::types::BusError::Internal(message) if message == "refused"
            ),
            "a v1 read keeps principal_context_required as Internal"
        );
    }

    #[test]
    fn provider_invoke_without_a_grant_is_denied_before_the_bridge() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_host = captured.clone();
        let mut state = ComponentState {
            hostcall: Some(Arc::new(move |line, _capsule, _principal| {
                captured_host.lock().unwrap().push(line.to_string());
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": { "status": "ok" }
                    }
                })
                .to_string())
            })),
            capsule_id: "capsule-1".into(),
            principal_id: Some("person:local:test".into()),
            ..ComponentState::new(None, String::new(), None)
        };

        for grant in [None, Some(String::new())] {
            let err = elastos::bus::providers::Host::invoke(
                &mut state,
                elastos::bus::types::InvokeRequest {
                    resource: "localhost://Users/self/Documents/note.txt".into(),
                    operation: "read".into(),
                    body: b"{}".to_vec(),
                    grant,
                },
            )
            .unwrap_err();
            assert!(matches!(err, elastos::bus::types::BusError::Denied(_)));
        }
        assert!(
            captured.lock().unwrap().is_empty(),
            "a read with no grant must not reach the bridge"
        );
    }

    #[test]
    fn capability_request_preserves_requested_resource() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_host = captured.clone();
        let mut state = ComponentState {
            hostcall: Some(Arc::new(move |line, _capsule, _principal| {
                captured_host.lock().unwrap().push(line.to_string());
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "capability_token",
                        "token": "grant-token"
                    }
                })
                .to_string())
            })),
            capsule_id: "capsule-1".into(),
            principal_id: None,
            ..ComponentState::new(None, String::new(), None)
        };

        let grant = elastos::bus::capabilities::Host::request(
            &mut state,
            elastos::bus::types::CapabilityRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                actions: vec!["read".into()],
                reason: "test".into(),
            },
        )
        .unwrap();

        assert_eq!(grant.id, "grant-token");
        assert_eq!(grant.resource, "localhost://Users/self/Documents/test.json");
        assert_eq!(grant.actions, vec!["read"]);
        let line = captured.lock().unwrap().pop().unwrap();
        let expected = guest_bus::bridge_envelope_json(
            1,
            guest_bus::capability_request(guest_bus::CapabilityRequest {
                resource: "localhost://Users/self/Documents/test.json".into(),
                actions: vec!["read".into()],
                reason: "test".into(),
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(json_line(&line), json_line(&expected));
    }

    /// Loads the local agent-host guest in this process. It does not start
    /// `elastos serve` and it does not open the Home data directory.
    #[tokio::test]
    #[ignore = "loads examples/agent-host/agent-host.component.wasm; run examples/agent-host/run-local.sh"]
    async fn agent_host_example_keeps_the_head_across_a_compaction() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/agent-host");
        let manifest: CapsuleManifest = serde_json::from_str(
            &std::fs::read_to_string(root.join("capsule.json")).expect("agent-host capsule.json"),
        )
        .expect("agent-host manifest");
        let engine = ComponentProvider::engine().expect("component engine");
        let component = Component::from_file(&engine, root.join("agent-host.component.wasm"))
            .expect("compile agent-host component");
        let ty = component.component_type();
        let mut imports: Vec<String> = ty
            .imports(&engine)
            .map(|(name, _item)| name.to_string())
            .collect();
        imports.sort();
        // `capabilities` asks for the two journal grants; `providers` writes
        // and reads the guest's own task journal with them.
        let mut expected = vec![
            "elastos:bus/capabilities@1.0.0".to_string(),
            "elastos:bus/identity@1.0.0".to_string(),
            "elastos:bus/providers@1.0.0".to_string(),
            "elastos:bus/runtime@1.0.0".to_string(),
            "elastos:bus/types@1.0.0".to_string(),
        ];
        expected.sort();
        assert_eq!(
            imports, expected,
            "agent-host may import only the Bus calls it uses"
        );
        let exports: Vec<String> = ty
            .exports(&engine)
            .map(|(name, _item)| name.to_string())
            .collect();
        assert!(
            exports
                .iter()
                .any(|name| name.starts_with("elastos:bus/") && name.contains("lifecycle")),
            "agent-host exports were {exports:?}"
        );

        let provider = ComponentProvider::new();
        let bridge_lines = Arc::new(Mutex::new(Vec::new()));
        let bridge_seen = bridge_lines.clone();
        provider.set_bus_hostcall(Arc::new(move |line, _capsule, _principal| {
            bridge_seen.lock().unwrap().push(line.to_string());
            Err("this test gives the guest no bridge".to_string())
        }));
        let parent = provider
            .load(&root, manifest.clone())
            .await
            .expect("load agent-host component");
        let child = provider
            .load(&root, manifest)
            .await
            .expect("load a second agent-host component");
        assert_ne!(
            parent.id, child.id,
            "two loads must not share one component id"
        );
        provider
            .start(&parent)
            .await
            .expect("agent-host lifecycle run");
        provider
            .start(&child)
            .await
            .expect("the second component lifecycle run");
        // With no Runtime to answer, each guest asks for exactly two grants on
        // its own journal and, refused, sends no resource call.
        let lines: Vec<serde_json::Value> = bridge_lines
            .lock()
            .unwrap()
            .iter()
            .map(|line| json_line(line))
            .collect();
        let journal = "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal";
        let asked: Vec<(String, String)> = lines
            .iter()
            .map(|line| {
                assert_eq!(line["request"]["type"], "request_capability", "{line}");
                assert_eq!(line["request"]["resource"], journal, "{line}");
                (
                    line["request"]["resource"].as_str().unwrap().to_string(),
                    line["request"]["action"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let pair = [
            (journal.to_string(), "write".to_string()),
            (journal.to_string(), "read".to_string()),
        ];
        assert_eq!(asked, [pair.clone(), pair].concat());
    }

    /// A12-R at the compute provider's own tables: the end of an activation
    /// takes its entry away, so the provider can neither run it nor let it
    /// ask again, and takes the principal it ran for away with it. The
    /// Runtime's `end_instance` is the one caller (`runtime.rs::release`).
    #[tokio::test]
    async fn forgetting_an_instance_takes_its_entry_and_principal_away() {
        let provider = ComponentProvider::new();
        let (path, manifest) = component_fixture();
        let bytes = std::fs::read(path.join("bus-v1-conformance.component.wasm"))
            .expect("the conformance component is readable");
        let handle = provider
            .load_admitted(bytes, manifest)
            .await
            .expect("the conformance component loads");
        provider
            .set_bridge_principal(&handle.id, Some("person:local:ended".to_string()))
            .await;
        assert!(
            provider.instances.read().await.contains_key(&handle.id),
            "the load holds an activation entry"
        );
        assert_eq!(
            provider.bridge_principals.read().await.get(&handle.id),
            Some(&Some("person:local:ended".to_string())),
            "the start's principal is held for the activation"
        );

        provider.forget_instance(&handle.id).await;

        assert!(
            !provider.instances.read().await.contains_key(&handle.id),
            "the end leaves no activation entry"
        );
        assert!(
            provider
                .bridge_principals
                .read()
                .await
                .get(&handle.id)
                .is_none(),
            "the end leaves no principal"
        );
        assert_eq!(
            provider.status(&handle).await.unwrap_err().to_string(),
            format!("Capsule not found: {}", handle.id.0),
            "the provider cannot run the ended activation"
        );
    }

    #[test]
    fn hold_refuses_a_revoked_id_and_a_closed_book() {
        let mut book = crate::providers::bus2_ui::GrantBook::default();
        book.revoke("grant-token");
        assert!(!book.hold(
            "grant-token",
            "localhost://Users/self/Documents/note.bin",
            "read"
        ));
        book.clear();
        assert!(!book.hold(
            "fresh-grant",
            "localhost://Users/self/Documents/note.bin",
            "read"
        ));
        assert!(book.blocks_read("fresh-grant"));
    }

    /// The host is inside the read. Revoke runs, then the bytes come back.
    /// The bytes are not given to the guest, and the revoke stays.
    #[test]
    fn a_revoke_during_a_read_is_not_undone() {
        let gate = TestGate::new();
        let host_gate = gate.clone();
        let mut state = ComponentState::new(
            Some(Arc::new(move |_line, _capsule, _principal| {
                host_gate.wait();
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": {
                            "status": "ok",
                            "data": { "content": "hello", "size": 5 }
                        }
                    }
                })
                .to_string())
            })),
            "capsule-1".into(),
            None,
        );
        hold_note_grant(&state.grants);
        let book = state.grants.clone();
        let revoker_gate = gate.clone();
        let revoker = std::thread::spawn(move || {
            revoker_gate.entered();
            book.lock().expect("grant book").revoke("grant-token");
            revoker_gate.open();
        });
        let err = state
            .windowed_read(&read_request(64), false)
            .expect_err("a revoked read returns no bytes");
        revoker.join().expect("revoker");
        assert!(
            matches!(err, V2BusError::Denied(ref message) if message.contains("closed")),
            "{err:?}"
        );
        let mut book = state.grants.lock().expect("grant book");
        assert!(book.blocks_read("grant-token"));
        assert!(!book.hold(
            "grant-token",
            "localhost://Users/self/Documents/note.bin",
            "read"
        ));
    }

    /// Present holds the book until the frame is stored. The revoke waits,
    /// then drops the frame. The frame does not outlive the revoke.
    #[test]
    fn a_revoke_during_present_does_not_leave_the_frame() {
        let gate = TestGate::new();
        let mut state = ComponentState::new(Some(use_spent_host()), "capsule-1".into(), None);
        state.present_gate = Some(gate.clone());
        hold_note_grant(&state.grants);
        let book = state.grants.clone();
        state
            .grants
            .lock()
            .expect("grant book")
            .note_bytes("grant-token", b"\x89PNG\r\n\x1a\n");
        let frames = state.frames.clone();
        let id = state.capsule_id.clone();
        let revoker_gate = gate.clone();
        let revoker = std::thread::spawn(move || {
            revoker_gate.entered();
            let mut book = book.lock().expect("grant book");
            book.revoke("grant-token");
            blank_named(&frames, &id, "grant-token");
        });
        let waiter = gate.clone();
        let opener = std::thread::spawn(move || {
            waiter.entered();
            std::thread::sleep(Duration::from_millis(40));
            waiter.open();
        });
        state
            .present_document(typed_doc(
                r#"{"frame":[{"image":{"grant":"grant-token"}}]}"#,
            ))
            .expect("present stores under the lock");
        opener.join().expect("opener");
        revoker.join().expect("revoker");
        assert!(
            state
                .frames
                .lock()
                .expect("frames")
                .values()
                .all(|stored| view(&stored.frame.nodes).is_empty()),
            "the picture of a grant revoked during present is gone"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_revoke_during_a_request_is_not_undone() {
        let gate = TestGate::new();
        let host_gate = gate.clone();
        let host: BridgeHostcallAsync = Arc::new(move |_line, _capsule, _principal| {
            let host_gate = host_gate.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || host_gate.wait())
                    .await
                    .expect("gate");
                Ok(serde_json::json!({
                    "id": 1,
                    "response": { "type": "capability_token", "token": "late-token" }
                })
                .to_string())
            })
        });
        let mut state = ComponentState::new(None, "capsule-1".into(), None);
        state.async_hostcall = Some(host);
        let pending = state
            .begin_grant(elastos::bus::types::CapabilityRequest {
                resource: "localhost://Users/self/Documents/note.bin".into(),
                actions: vec!["read".into()],
                reason: "to read".into(),
            })
            .expect("the request can start");
        let bridge = pending.bridge.clone();
        let calling =
            tokio::spawn(async move { await_v2_bridge(&bridge, V2_APPROVAL_DEADLINE).await });
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        state.grants.lock().expect("grant book").revoke_all_held();
        gate.open();
        let raw = calling.await.expect("call");
        let err = state
            .finish_grant(pending, raw)
            .expect_err("the token is not recorded");
        assert!(
            matches!(err, elastos::bus::types::BusError::Denied(_)),
            "{err:?}"
        );
        assert!(state
            .grants
            .lock()
            .expect("grant book")
            .blocks_read("late-token"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn revoke_all_includes_a_grant_recorded_while_it_waits() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(
                &handle.id,
                "kept",
                "localhost://Users/self/Documents/note.bin",
                "read",
            )
            .await;
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![FrameNode::Text("one".into())]),
        );
        let gate = TestGate::new();
        *provider.revoke_gate.lock().expect("revoke gate") = Some(gate.clone());
        let sweeping = {
            let provider = provider.clone();
            tokio::spawn(async move { provider.deliver_revoke_all().await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        provider
            .testing_hold_grant(
                &handle.id,
                "late",
                "localhost://Users/self/Documents/note.bin",
                "read",
            )
            .await;
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![FrameNode::Text("two".into())]),
        );
        gate.open();
        sweeping.await.expect("sweep");
        let book = provider.instances.read().await[&handle.id].grants.clone();
        let mut book = book.lock().expect("grant book");
        assert!(book.blocks_read("kept"));
        assert!(book.blocks_read("late"));
        assert!(!book.hold("late", "localhost://Users/self/Documents/note.bin", "read"));
        drop(book);
        assert!(provider
            .host_state
            .frames
            .lock()
            .expect("frames")
            .get(handle.id.as_str())
            .is_none());
    }

    struct OpenOnDrop(Arc<TestGate>);
    impl Drop for OpenOnDrop {
        fn drop(&mut self) {
            self.0.open();
        }
    }

    /// A burn of six ticks can be over before the test has looked at its
    /// entry. The entry stays until the test drops this.
    async fn held_after_its_end(
        provider: &ComponentProvider,
        handle: &CapsuleHandle,
    ) -> OpenOnDrop {
        let gate = TestGate::new();
        let mut entries = provider.instances.write().await;
        let guest = entries.get_mut(&handle.id).expect("loaded");
        guest.exit_gate = Some(gate.clone());
        guest.test_max_ticks = 6;
        OpenOnDrop(gate)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unawaited_read_does_not_park_a_burn() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "i32.const -1 i32.eq\n        if\n          global.get $events global.get $set call $join",
            "i32.const -1 i32.eq\n        if\n          i32.const 0 i32.const 0 i32.const 65536 memory.fill\n          (loop $burn br $burn)\n          global.get $events global.get $set call $join",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        let ended = held_after_its_end(&provider, &handle).await;
        provider.start(&handle).await.expect("the burner starts");
        v2_pending_read(&provider, &handle).await;
        drop(ended);
        let ending = tokio::time::timeout(Duration::from_secs(1), v2_ending(&provider, &handle))
            .await
            .expect("the burn must reach the tick cap");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "an unawaited read left the burn running: {ending}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unawaited_read_plus_a_burn_plus_an_event_each_15ms_is_ended() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "i32.const -1 i32.eq\n        if\n          global.get $events global.get $set call $join",
            "i32.const -1 i32.eq\n        if\n          i32.const 0 i32.const 0 i32.const 65536 memory.fill\n          (loop $burn br $burn)\n          global.get $events global.get $set call $join",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        let ended = held_after_its_end(&provider, &handle).await;
        provider.start(&handle).await.expect("the burner starts");
        v2_pending_read(&provider, &handle).await;
        let sender = provider.instances.read().await[&handle.id]
            .events
            .clone()
            .expect("events");
        drop(ended);
        let source = tokio::spawn(async move {
            while sender
                .send(v2::elastos::bus::types::Event::Message(Vec::new()))
                .is_ok()
            {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        });
        let ending = tokio::time::timeout(Duration::from_secs(1), v2_ending(&provider, &handle))
            .await
            .expect("events every 15 ms must not keep the burn alive");
        source.abort();
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "an event during the burn kept it alive: {ending}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_resident_that_sleeps_and_wakes_2000_times_lives() {
        let provider = ComponentProvider::new();
        let source = include_str!("../../../../tests/fixtures/components/v2-sleep.wat")
            .replace(
                "(global $phase (mut i32) (i32.const 0))",
                "(global $phase (mut i32) (i32.const 0))\n    (global $left (mut i32) (i32.const 2000))",
            )
            .replace(
                "(func $begin (result i32)\n      (local $code i32)\n      ;; 400 ms on this guest's clock. The test's tick cap is shorter.\n      i64.const 400 call $sleep local.set $code\n      local.get $code i32.const 15 i32.and i32.const 2 i32.eq\n      if call $after-sleep return end\n      i32.const 0 global.set $phase\n      local.get $code i32.const 4 i32.shr_u call $park)",
                "(func $one-sleep (result i32)\n      (local $code i32)\n      (loop $again\n        global.get $left i32.eqz\n        if call $after-sleep return end\n        global.get $left i32.const 1 i32.sub global.set $left\n        i32.const 2000 global.get $left i32.sub i64.extend_i32_u call $sleep local.set $code\n        local.get $code i32.const 15 i32.and i32.const 2 i32.eq\n        br_if $again)\n      i32.const 0 global.set $phase\n      local.get $code i32.const 4 i32.shr_u call $park)\n    (func $begin (result i32)\n      call $one-sleep)",
            )
            .replace(
                "local.get $result i32.const 15 i32.and i32.const 2 i32.ne\n        if unreachable end\n        call $after-sleep",
                "local.get $result i32.const 15 i32.and i32.const 2 i32.ne\n        if unreachable end\n        call $one-sleep",
            );
        assert!(
            source.contains("i32.const 2000"),
            "the sleep loop was not patched"
        );
        let handle = load_v2_fixture(&provider, wat::parse_str(source).unwrap()).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            // A 1 ms sleep ends inside one tick, so it does not clear the window.
            .test_max_ticks = 500;
        let started = Instant::now();
        provider.start(&handle).await.expect("the sleeper starts");
        let ending = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("2000 sleeps did not finish");
        assert_eq!(ending, "returned", "{ending}");
        assert!(
            started.elapsed() >= Duration::from_millis(1_500),
            "2000 one-millisecond sleeps returned in {:?}",
            started.elapsed()
        );
    }

    /// Present's bridge wait is a host wait. Ten slow presents stay inside a
    /// four-tick cap, and the events read is still pending when they finish.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ten_slow_presents_do_not_spend_the_tick_window() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |_line, _capsule, _principal| {
            let seen = seen.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(12)).await;
                seen.fetch_add(1, Ordering::Release);
                Ok(serde_json::json!({
                    "id": 1,
                    "response": {
                        "type": "resource_result",
                        "result": {"status": "ok"},
                        "use_spent": true
                    }
                })
                .to_string())
            })
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-present-loop.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "g", "localhost://Local/note.txt", "read")
            .await;
        provider.instances.read().await[&handle.id]
            .grants
            .lock()
            .expect("grant book")
            .note_bytes("g", b"\x89PNG\r\n\x1a\n");
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .test_max_ticks = 4;
        let pending = provider.instances.read().await[&handle.id]
            .pending_read
            .clone();
        let started = Instant::now();
        provider.start(&handle).await.expect("the presenter starts");
        let ending = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("ten presents did not finish");
        let elapsed = started.elapsed();
        assert_eq!(ending, "returned", "{ending} after {elapsed:?}");
        assert_eq!(
            calls.load(Ordering::Acquire),
            20,
            "check and count for each present"
        );
        assert!(
            pending.load(Ordering::Acquire),
            "the events read must still be pending"
        );
        assert!(
            elapsed >= Duration::from_millis(200),
            "ten presents of two 12 ms waits finished in {elapsed:?}"
        );
    }

    /// Host work after the deadline arm (scheduler delay on a slow machine)
    /// is not guest time: a short tick budget still lives beside a pending
    /// events read and several slow invokes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_host_tail_after_deadline_arm_does_not_cut_a_pending_guest() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |_line, _capsule, _principal| {
            let seen = seen.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                seen.fetch_add(1, Ordering::Release);
                Ok("{}".to_string())
            })
        }));
        let bytes = wat::parse_str(
            include_str!("../../../../tests/fixtures/components/v2-invoke-loop.wat")
                .replace("(i32.const 2000)", "(i32.const 6)"),
        )
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "g", "localhost://Local/note.txt", "read")
            .await;
        let pending = {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            guest.test_max_ticks = 3;
            guest.host_deadline_tail_ms.store(40, Ordering::Release);
            guest.pending_read.clone()
        };
        provider.start(&handle).await.expect("the invoker starts");
        let ending = tokio::time::timeout(Duration::from_secs(8), v2_ending(&provider, &handle))
            .await
            .expect("six invokes with a host tail did not finish");
        assert_eq!(ending, "returned", "{ending}");
        assert_eq!(calls.load(Ordering::Acquire), 6, "host calls");
        assert!(
            pending.load(Ordering::Acquire),
            "the events read must still be pending"
        );
    }

    const INVOKE_LOOP: &str =
        include_str!("../../../../tests/fixtures/components/v2-invoke-loop.wat");

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pending_events_read_beside_two_thousand_slow_invokes_lives() {
        check_slow_invokes(INVOKE_LOOP, 2000, Duration::from_secs(20)).await;
    }

    // Ten 50 ms guest slices cross the short test budget (30 x 10 ms)
    // even on an idle runner. Host waits do not refill guest ticks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_invokes_survive_more_than_thirty_guest_ticks() {
        let source = INVOKE_LOOP
            .replace("(i32.const 2000)", "(i32.const 10)")
            .replace("(i64.const 0)", "(i64.const 50)");
        check_slow_invokes(&source, 10, Duration::from_millis(500)).await;
    }

    // A read first polled at the end fools a check of the final flag alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[should_panic(expected = "events read missing during invokes")]
    async fn slow_invokes_that_starve_the_events_read_fail_the_load_check() {
        let read = "global.get $events i32.const 8 i32.const 1 call $read drop";
        let finish = "(func $finish (result i32)";
        let source = INVOKE_LOOP
            .replace("(i32.const 2000)", "(i32.const 2)")
            .replace(read, "")
            .replace(finish, &format!("{finish}\n      {read}"));
        check_slow_invokes(&source, 2, Duration::from_millis(20)).await;
    }

    async fn check_slow_invokes(source: &str, expected: usize, minimum: Duration) {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(source).unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "g", "localhost://Local/note.txt", "read")
            .await;
        let pending = {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            // The 2,000 brief guest resumes share one tick window. Use the
            // normal guest limit here, leaving the short spin tests intact.
            guest.test_max_ticks = V2_EPOCH_TICKS;
            guest.test_wall_clock = true;
            guest.pending_read.clone()
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicBool::new(true));
        let seen = calls.clone();
        let during = overlap.clone();
        let read = pending.clone();
        provider.set_bus_hostcall_async(Arc::new(move |_line, _capsule, _principal| {
            let seen = seen.clone();
            let during = during.clone();
            let read = read.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(12)).await;
                during.fetch_and(read.load(Ordering::Acquire), Ordering::Release);
                seen.fetch_add(1, Ordering::Release);
                Ok("{}".to_string())
            })
        }));
        // Each bridge has a 2 s deadline. Allow 90 s for startup and all
        // 2,000 waits (24 s minimum plus scheduling on a two-CPU runner).
        let started = Instant::now();
        let outcome = tokio::time::timeout(Duration::from_secs(90), async {
            let mut resident = provider.start_resident(&handle).await?;
            Ok::<_, ElastosError>(resident.ended().await)
        })
        .await;
        let elapsed = started.elapsed();
        let calls = calls.load(Ordering::Acquire);
        let pending = pending.load(Ordering::Acquire);
        let overlap = overlap.load(Ordering::Acquire);
        let progress = format!(
            "outcome={outcome:?}, host calls={calls}/{expected}, pending={pending}, \
             pending at every completion={overlap}, elapsed={elapsed:?}"
        );
        assert!(
            matches!(outcome, Ok(Ok(ActivationOutcome::Returned))),
            "expected Returned within 90 s, {progress}"
        );
        assert_eq!(calls, expected, "{progress}");
        assert!(
            elapsed >= minimum,
            "expected at least {minimum:?}, {progress}"
        );
        assert!(pending, "the events read must still be pending, {progress}");
        assert!(overlap, "events read missing during invokes, {progress}");
    }

    /// The limit counts the ticks in which the guest ran. So each yield of this
    /// guest is one tick, and a spin has a length in fuel. By a clock, a spin
    /// also ends while its thread waits for a processor or the ticker is late.
    #[tokio::test(flavor = "current_thread")]
    async fn a_guest_that_spins_between_invokes_is_cut() {
        const LIMIT: u64 = 20;
        const SLICE: u64 = 1_000;
        let clock = "call $now local.set $start
      (loop $again
        call $now
        local.get $start i64.sub
        global.get $spin-ms i64.lt_s
        br_if $again))";
        // Seven units of fuel for each pass, so a spin is five ticks and a half.
        let count = "(loop $again
        local.get $start i64.const 1 i64.add local.tee $start
        global.get $spin-ms i64.lt_s
        br_if $again))";
        let source = INVOKE_LOOP
            .replace("(i32.const 2000)", "(i32.const 6)")
            .replace("(i64.const 0)", "(i64.const 786)")
            .replace(clock, count);
        assert!(source.contains(count), "the spin was not patched");
        let engine = quiet_v2_engine();
        let component = Component::new(&engine, wat::parse_str(source).unwrap()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let mut state = ComponentState::new(None, "spinner".into(), None);
        state.async_hostcall = Some(Arc::new(move |_, _, _| {
            seen.fetch_add(1, Ordering::Relaxed);
            // Ticks that pass in Home are not the guest's.
            Box::pin(async {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
                Ok("{}".into())
            })
        }));
        state
            .grants
            .lock()
            .unwrap()
            .hold("g", "localhost://Local/note.txt", "read");
        let control = V2RunControl {
            exit_order: None,
            runtime_limit: Arc::new(AtomicBool::new(false)),
            stop_requested: state.stop_requested.clone(),
            cancel_requested: state.cancel_requested.clone(),
            stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
            max_ticks: LIMIT,
            fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
            fuel_slice: SLICE,
            pending_read: Arc::new(AtomicBool::new(false)),
            wall_clock: false,
            delivered_ticks: None,
            #[cfg(feature = "test-fixtures")]
            observed_inputs: None,
        };
        let (_events, receiver) = mpsc::unbounded_channel();
        let (ready, _started) = tokio::sync::oneshot::channel();
        let run =
            ComponentProvider::run_v2(engine.clone(), component, state, receiver, control, ready);
        let mut run = std::pin::pin!(run);
        let mut ticks = 0;
        let ending = loop {
            let poll =
                std::future::poll_fn(|cx| Poll::Ready(std::future::Future::poll(run.as_mut(), cx)));
            if let Poll::Ready(ending) = poll.await {
                break ending;
            }
            engine.increment_epoch();
            ticks += 1;
            assert!(ticks < 10 * LIMIT, "the spin between invokes did not end");
            tokio::task::yield_now().await;
        };
        let ending = ending.map_or_else(|err| err.to_string(), str::to_owned);
        let calls = calls.load(Ordering::Relaxed);
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "spin between invokes ended {ending} after {ticks} ticks and {calls} calls"
        );
        assert!(
            ticks < 4 * LIMIT && calls == 3,
            "the fourth spin of five ticks must be cut, and no earlier one; \
             {calls} calls after {ticks} ticks"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sleep_until_zero_loop_is_cut_like_a_spin() {
        let provider = ComponentProvider::new();
        let spin = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
        )]);
        let spin_handle = load_v2_fixture(&provider, spin).await;
        let ten_ticks = async |handle: &CapsuleHandle| {
            let mut entries = provider.instances.write().await;
            entries.get_mut(&handle.id).unwrap().test_max_ticks = 10;
        };
        ten_ticks(&spin_handle).await;
        let spin_started = Instant::now();
        provider.start(&spin_handle).await.expect("spin starts");
        let spin_ending =
            tokio::time::timeout(Duration::from_secs(2), v2_ending(&provider, &spin_handle))
                .await
                .expect("the spin did not end");
        let spin_elapsed = spin_started.elapsed();
        assert!(
            spin_ending.contains(ENDING_EPOCH_DEADLINE),
            "spin ending {spin_ending}"
        );

        let source = include_str!("../../../../tests/fixtures/components/v2-sleep.wat").replace(
            "(func $begin (result i32)\n      (local $code i32)\n      ;; 400 ms on this guest's clock. The test's tick cap is shorter.\n      i64.const 400 call $sleep local.set $code\n      local.get $code i32.const 15 i32.and i32.const 2 i32.eq\n      if call $after-sleep return end\n      i32.const 0 global.set $phase\n      local.get $code i32.const 4 i32.shr_u call $park)",
            "(func $begin (result i32)\n      (local $code i32)\n      (loop $again\n        i64.const 0 call $sleep local.set $code\n        local.get $code i32.const 15 i32.and i32.const 2 i32.eq\n        br_if $again)\n      i32.const 0 global.set $phase\n      local.get $code i32.const 4 i32.shr_u call $park)",
        );
        let handle = load_v2_fixture(&provider, wat::parse_str(source).unwrap()).await;
        ten_ticks(&handle).await;
        let started = Instant::now();
        provider.start(&handle).await.expect("sleep 0 starts");
        let ending = tokio::time::timeout(Duration::from_secs(2), v2_ending(&provider, &handle))
            .await
            .expect("sleep 0 did not end");
        let elapsed = started.elapsed();
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "sleep(0) ending {ending} after {elapsed:?}; spin was {spin_elapsed:?}"
        );
        assert!(elapsed > Duration::from_millis(50) && elapsed < Duration::from_secs(2));
        assert!(spin_elapsed > Duration::from_millis(50) && spin_elapsed < Duration::from_secs(2));
    }

    async fn grant_event_guest(provider: &ComponentProvider) -> CapsuleHandle {
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-grant-event.wat"
        ))
        .unwrap();
        load_v2_fixture(provider, bytes).await
    }

    fn grant_gate_host(gate: Arc<TestGate>, token: &'static str) -> super::BridgeHostcallAsync {
        Arc::new(move |_line, _capsule, _principal| {
            let gate = gate.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || gate.wait())
                    .await
                    .expect("gate");
                Ok(token_line(token, ""))
            })
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_repeated_grant_revoked_event_keeps_the_next_grant() {
        let gate = TestGate::new();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(grant_gate_host(gate.clone(), "g2"));
        let handle = grant_event_guest(&provider).await;
        let book = provider.instances.read().await[&handle.id].grants.clone();
        book.lock().expect("grant book").revoke("g1");
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![FrameNode::Image {
                grant: "g1".into(),
                resource: "localhost://Local/a".into(),
            }]),
        );
        provider.start(&handle).await.expect("the guest starts");
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        let sender = provider.instances.read().await[&handle.id]
            .events
            .clone()
            .expect("events");
        sender
            .send(v2::elastos::bus::types::Event::GrantRevoked("g1".into()))
            .expect("deliver");
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let gone = provider
                    .host_state
                    .frames
                    .lock()
                    .expect("frames")
                    .get(handle.id.as_str())
                    .is_none_or(|stored| view(&stored.frame.nodes).is_empty());
                if gone {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the grant-revoked event was not delivered");
        gate.open();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let held = {
                    let book = book.lock().expect("grant book");
                    !book.closed && book.epoch() == 1 && !book.blocks_read("g2")
                };
                if held {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("g2 was not held");
        provider.stop(&handle).await.expect("stop");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_real_revoke_during_a_request_refuses_the_new_grant() {
        let gate = TestGate::new();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(grant_gate_host(gate.clone(), "g2"));
        let handle = grant_event_guest(&provider).await;
        provider
            .testing_hold_grant(&handle.id, "kept", "localhost://Local/a", "read")
            .await;
        let book = provider.instances.read().await[&handle.id].grants.clone();
        provider.start(&handle).await.expect("the guest starts");
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        book.lock().expect("grant book").revoke("kept");
        gate.open();
        tokio::time::sleep(Duration::from_millis(200)).await;
        {
            let book = book.lock().expect("grant book");
            assert!(!book.closed, "the guest must still be running");
            assert!(book.blocks_read("kept"), "the real revoke removed kept");
            assert!(book.blocks_read("g2"), "the in-flight grant is refused");
        }
        provider.stop(&handle).await.expect("stop");
    }

    #[test]
    fn a_resident_woken_every_5ms_lives() {
        check_resident_wakes(400, 5, 30);
    }

    impl WakeProbe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                origin: Instant::now(),
                elapsed_ms: AtomicU64::new(0),
                tick_on_resume: AtomicBool::new(false),
                delivered: AtomicUsize::new(0),
                read: tokio::sync::watch::channel(None).0,
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_resident_lives_through_2000_short_wakes() {
        // Give manual polls their own budget, independent of Tokio's scheduler.
        tokio::task::unconstrained(async { check_resident_wakes(2_000, 12, 30) }).await;
        let probe = WakeProbe::new();
        let mut reads = probe.read.subscribe();
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .wake_probe = Some(probe.clone());
        provider.start(&handle).await.expect("the resident starts");
        // One message in flight. A new blocked read acknowledges it.
        for count in 0..=2_000 {
            let next = reads.wait_for(|read| read.is_some_and(|(seen, _)| seen >= count));
            let read = tokio::time::timeout(V2_HOST_DEADLINE, next)
                .await
                .expect("worker read")
                .unwrap();
            assert_eq!(read.unwrap().0, count);
            drop(read); // Release the watch before another send or Stop.
            if count == 2_000 {
                break;
            }
            let sender = provider
                .instances
                .read()
                .await
                .get(&handle.id)
                .and_then(|instance| instance.events.clone());
            let Some(sender) = sender else {
                panic!(
                    "the resident ended during the short wakes: {:?}",
                    provider.endings.read().await.get(&handle.id)
                );
            };
            probe.elapsed_ms.fetch_add(12, Ordering::Relaxed);
            sender
                .send(v2::elastos::bus::types::Event::Message(Vec::new()))
                .unwrap();
        }
        assert!(!provider.endings.read().await.contains_key(&handle.id));
        cooperative_stop(&provider, &handle, provider.stop(&handle)).await;
        assert_eq!(v2_ending(&provider, &handle).await, "stopped");
        assert_eq!(probe.delivered.load(Ordering::Relaxed), 2_001);
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
    }

    fn assert_resident_stopped(ending: Poll<impl AsRef<str>>) {
        let Poll::Ready(ending) = ending else {
            panic!("resident still running after the events stream closed");
        };
        assert_eq!(ending.as_ref(), "stopped");
    }

    // V2_STOP_GRACE protects the worker join from an uncooperative guest.
    // Here the only thing the guest awaits is its next event. Drive the real
    // task on this thread, with one poll per input and no background ticker.
    fn check_resident_wakes(wakes: usize, interval_ms: u64, max_ticks: u64) {
        let engine = quiet_v2_engine();
        let component = Component::new(&engine, v2_variant(&[])).expect("resident");
        let probe = WakeProbe::new();
        let mut state = ComponentState::new(None, "resident".into(), None);
        state.wake_probe = Some(probe.clone());
        let stop = state.stop_requested.clone();
        let wake = state.wake.clone();
        let pending = Arc::new(AtomicBool::new(false));
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let control = V2RunControl {
            exit_order: None,
            runtime_limit: Arc::new(AtomicBool::new(false)),
            stop_requested: stop.clone(),
            cancel_requested: state.cancel_requested.clone(),
            stop_deadline_elapsed: Arc::new(AtomicBool::new(false)),
            max_ticks,
            fuel: crate::providers::fuel_bucket::V2_BUCKET_CAPACITY,
            fuel_slice: V2_FUEL_SLICE,
            pending_read: pending.clone(),
            wall_clock: false,
            delivered_ticks: Some(deliveries.clone()),
            #[cfg(feature = "test-fixtures")]
            observed_inputs: None,
        };
        let (sender, receiver) = mpsc::unbounded_channel();
        let (ready_tx, mut ready_rx) = tokio::sync::oneshot::channel();
        let mut task = std::pin::pin!(ComponentProvider::run_v2(
            engine.clone(),
            component,
            state,
            receiver,
            control,
            ready_tx,
        ));
        let signal = Arc::new(TaskWake::default());
        let parks = Duration::from_millis(interval_ms) > DEADLINE_TICK;
        let mut expect_read = |count: usize, expected_ticks: u64| {
            assert!(count == 0 || signal.was_woken(), "missed wake {count}");
            let result = signal.poll_once(task.as_mut());
            assert!(result.is_pending(), "event {count}: {result:?}");
            // At delivery the previous tick survives a short wait. Once the
            // guest runs, its next read must reflect the new epoch charge.
            let retained = u64::from(!parks && count > 1);
            let mut ticks = deliveries.lock().expect("deliveries");
            let expected = (count > 0).then_some(retained);
            assert_eq!(ticks.pop(), expected, "event {count}");
            assert!(ticks.is_empty(), "more than one event per wake");
            drop(ticks);
            let read = *probe.read.borrow();
            assert_eq!(read, Some((count, expected_ticks)), "read {count}");
            assert!(pending.swap(false, Ordering::AcqRel), "read {count}");
        };
        expect_read(0, 0);
        ready_rx.try_recv().expect("ready signal").expect("start");

        // At 5 ms only the first wake charges a tick, which must survive
        // every later wait. At 12/15 ms each quiet wait must refill it.
        // Leave wake 2 uncharged to catch stale deadlines on guest re-entry.
        let mut elapsed = Duration::ZERO;
        for count in 1..=wakes {
            probe.elapsed_ms.fetch_add(interval_ms, Ordering::Relaxed);
            let charge = count == 1 || (parks && count != 2 && count < wakes);
            probe.tick_on_resume.store(charge, Ordering::Relaxed);
            elapsed += Duration::from_millis(interval_ms);
            while elapsed >= DEADLINE_TICK {
                engine.increment_epoch();
                elapsed -= DEADLINE_TICK;
            }
            sender
                .send(v2::elastos::bus::types::Event::Message(Vec::new()))
                .expect("resident accepts the wake");
            expect_read(count, u64::from(charge || !parks));
        }

        // Stop sends Closed before it drops the last sender. The guest reads
        // again after Closed and must return when the stream reaches EOF.
        raise_flag(&stop, &wake);
        sender
            .send(v2::elastos::bus::types::Event::Closed)
            .expect("resident accepts Closed");
        expect_read(wakes + 1, u64::from(!parks));
        drop(sender);
        let woken_by_close = signal.was_woken();
        let ending = signal.poll_once(task.as_mut());
        assert_resident_stopped(ending.map(|result| result.expect("stop")));
        assert!(woken_by_close, "stream closure missed the resident");
    }

    #[test]
    fn read_cap_bounds_a_large_object_before_the_scan() {
        let mut big = Vec::new();
        big.extend_from_slice(br#"{"max_bytes":1,"#);
        big.resize(2 * 1024 * 1024, b'x');
        let read = || {
            let started = Instant::now();
            let err =
                crate::providers::bus2_stream::read_cap(&big).expect_err("over the param cap");
            (started.elapsed(), err)
        };
        // A scan takes its time in every one. A thread that lost its processor
        // in the middle of one does not.
        let (took, err) = (0..5).map(|_| read()).min_by_key(|read| read.0).unwrap();
        assert!(
            took < Duration::from_millis(50),
            "a {} byte object took {took:?}",
            big.len()
        );
        assert!(err.contains("over 256"), "{err}");
        let duplicate = br#"{"max_bytes":1,"max_bytes":2}"#;
        let err = crate::providers::bus2_stream::read_cap(duplicate).expect_err("duplicate key");
        assert!(err.contains("duplicate"), "{err}");
        let broken = br#"{"max_bytes":1,}"#;
        let err = crate::providers::bus2_stream::read_cap(broken).expect_err("malformed");
        assert!(!err.contains("over 256"), "{err}");
    }

    #[tokio::test]
    async fn bridge_calls_add_no_thread_across_timeouts() {
        // The other tests of this process start and end threads all the time.
        // So the calls are made, and the threads counted, in one of its own.
        const ALONE: &str = "ELASTOS_TEST_BRIDGE_THREADS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "providers::component::tests::bridge_calls_add_no_thread_across_timeouts",
                ])
                .env(ALONE, "1")
                .output()
                .expect("a process of its own");
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && said.contains("1 passed"),
                "{said}"
            );
            return;
        }
        fn threads() -> usize {
            if let Some(count) = task_threads(std::path::Path::new("/proc/self/task")) {
                return count;
            }
            let output = std::process::Command::new("ps")
                .args(["-M", &std::process::id().to_string()])
                .output()
                .expect("ps");
            String::from_utf8_lossy(&output.stdout).lines().count()
        }
        let before = threads();
        assert!(before > 0, "this process has a thread");
        let ready: BridgeHostcallAsync =
            Arc::new(|_line, _capsule, _principal| Box::pin(async { Ok("{}".to_string()) }));
        for _ in 0..200 {
            test_bridge(Some(ready.clone()), None, V2_HOST_DEADLINE)
                .await
                .expect("call");
        }
        let slow: BridgeHostcallAsync = Arc::new(|_line, _capsule, _principal| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(String::new())
            })
        });
        for _ in 0..50 {
            let err = test_bridge(Some(slow.clone()), None, Duration::from_millis(20))
                .await
                .expect_err("timeout");
            assert!(err.contains("timeout"), "{err}");
        }
        let after = threads();
        assert!(after > 0, "this process has a thread");
        // One thread per call would add 200. One thread per timeout would add
        // 50, and each of those still sleeps for 30s when this count is taken.
        assert!(
            after <= before,
            "thread count moved from {before} to {after}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_approval_answered_after_10_seconds_succeeds() {
        let host: BridgeHostcallAsync = Arc::new(|_line, _capsule, _principal| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(serde_json::json!({
                    "id": 1,
                    "response": { "type": "capability_token", "token": "late-grant" }
                })
                .to_string())
            })
        });
        let mut state = ComponentState::new(None, "capsule-1".into(), None);
        state.async_hostcall = Some(host);
        let pending = state
            .begin_grant(elastos::bus::types::CapabilityRequest {
                resource: "localhost://Users/self/Documents/note.bin".into(),
                actions: vec!["read".into()],
                reason: "to read".into(),
            })
            .expect("begin");
        let raw = await_v2_bridge(&pending.bridge, V2_APPROVAL_DEADLINE)
            .await
            .expect("an answer inside 30s succeeds");
        let grant = state.finish_grant(pending, Ok(raw)).expect("recorded");
        assert_eq!(grant.id, "late-grant");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_task_is_in_hand_before_the_worker_is_published() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .publish_gate = Some(gate.clone());
        let provider = Arc::new(provider);
        let starting = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.start(&handle).await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        {
            let instances = provider.instances.read().await;
            let instance = &instances[&handle.id];
            assert!(instance.task.is_none());
            assert!(instance.worker.is_none());
            assert!(instance.starting);
            assert!(instance.join.is_some());
        }
        let id = &handle.id;
        let mut accepted = [false; 9];
        for (slot, byte) in accepted.iter_mut().zip(b'0'..=b'8') {
            let result = provider
                .deliver_launch_selector(id, "person:startup", vec![byte])
                .await;
            *slot = result.is_ok();
        }
        gate.open();
        starting.await.expect("start task").expect("start");
        {
            let instances = provider.instances.read().await;
            let instance = &instances[&handle.id];
            assert!(instance.task.is_some());
            assert!(instance.worker.is_none());
            assert!(!instance.starting);
            assert!(instance.join.is_some());
            assert_eq!(instance.status, CapsuleStatus::Running);
        }
        assert_eq!(accepted[..8], [true; 8]);
        assert!(!accepted[8]);
        let queued = provider.instances.read().await[id].queued_selectors.clone();
        tokio::time::timeout(Duration::from_secs(2), async {
            while queued.load(Ordering::Relaxed) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("guest reads all eight selectors");
        provider.stop(&handle).await.expect("stop");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unawaited_sleep_until_max_plus_a_burn_is_ended() {
        let provider = ComponentProvider::new();
        let source = include_str!("../../../../tests/fixtures/components/v2-sleep.wat").replace(
            "(func $begin (result i32)\n      (local $code i32)\n      ;; 400 ms on this guest's clock. The test's tick cap is shorter.\n      i64.const 400 call $sleep local.set $code\n      local.get $code i32.const 15 i32.and i32.const 2 i32.eq\n      if call $after-sleep return end\n      i32.const 0 global.set $phase\n      local.get $code i32.const 4 i32.shr_u call $park)",
            "(func $begin (result i32)\n      i64.const -1 call $sleep drop\n      i32.const 0 i32.const 0 i32.const 65536 memory.fill\n      (loop $burn br $burn)\n      i32.const 0)",
        );
        assert!(
            source.contains("i64.const -1 call $sleep drop"),
            "the sleep-until u64::MAX was not patched"
        );
        assert!(source.contains("loop $burn"), "the burn was not patched");
        let handle = load_v2_fixture(&provider, wat::parse_str(source).unwrap()).await;
        let sleeping = {
            let mut instances = provider.instances.write().await;
            let guest = instances.get_mut(&handle.id).expect("the burner is loaded");
            guest.test_max_ticks = 6;
            guest.in_clock_sleep.clone()
        };
        provider.start(&handle).await.expect("the burner starts");
        let ending = tokio::time::timeout(Duration::from_secs(1), v2_ending(&provider, &handle))
            .await
            .expect("the burn must reach the tick cap");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "an unawaited sleep left the burn running: {ending}"
        );
        assert!(
            !sleeping.load(Ordering::Acquire),
            "an epoch interrupt leaves the clock-sleep probe set"
        );
    }

    async fn burn_sleep_guest(cancel: bool) -> (ComponentProvider, CapsuleHandle) {
        let provider = ComponentProvider::new();
        let source = include_str!("../../../../tests/fixtures/components/v2-tick-burn.wat");
        let source = if cancel {
            source.replacen(
                "(i32.const 0)) ;; park-mode",
                "(i32.const 1)) ;; park-mode",
                1,
            )
        } else {
            source.to_string()
        };
        assert!(
            source.contains(if cancel {
                "(i32.const 1)) ;; park-mode"
            } else {
                "(i32.const 0)) ;; park-mode"
            }),
            "the park mode was not patched"
        );
        let handle = load_v2_fixture(&provider, wat::parse_str(&source).unwrap()).await;
        {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            // A burn of 40 ms has at most five ticks, so the sixth is behind
            // a sleep.
            guest.test_max_ticks = 6;
            guest.test_wall_clock = true;
            // On this clock no sleep outlasts a tick. On a loaded machine a
            // real one of 1 ms can, and is a park then.
            guest.wake_probe = Some(WakeProbe::new());
        }
        (provider, handle)
    }

    /// Cheap burn, then cancel and drop a sleep, on every pass. The sleep never
    /// parks, so the tick window reaches the bound.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_burn_and_a_cancelled_sleep_ends_at_the_tick_bound() {
        let (provider, handle) = burn_sleep_guest(true).await;
        provider.start(&handle).await.expect("the burner starts");
        let ending = tokio::time::timeout(Duration::from_secs(3), v2_ending(&provider, &handle))
            .await
            .expect("a cancelled sleep must not keep the burn alive");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "a cancelled sleep left the burn running: {ending}"
        );
    }

    /// Cheap burn, then sleep for one guest millisecond, on every pass. That
    /// wait ends inside one tick, so the window reaches the bound.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_burn_and_a_one_millisecond_sleep_ends_at_the_tick_bound() {
        let (provider, handle) = burn_sleep_guest(false).await;
        provider.start(&handle).await.expect("the burner starts");
        let ending = tokio::time::timeout(Duration::from_secs(3), v2_ending(&provider, &handle))
            .await
            .expect("a 1 ms sleep must not keep the burn alive");
        assert!(
            ending.contains(ENDING_EPOCH_DEADLINE),
            "a 1 ms sleep left the burn running: {ending}"
        );
    }

    /// A 40 ms burn and an invoke, then a real one-second sleep, four times.
    /// The sleep is a park, so the tick window starts again and the guest returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_one_second_sleep_between_invokes_keeps_the_guest() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |_line, _capsule, _principal| {
            let seen = seen.clone();
            Box::pin(async move {
                seen.fetch_add(1, Ordering::Release);
                Ok("{}".to_string())
            })
        }));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-sleep-between-invokes.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .testing_hold_grant(&handle.id, "g", "localhost://Local/note.txt", "read")
            .await;
        {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            guest.test_max_ticks = 10;
            guest.test_wall_clock = true;
        }
        let started = Instant::now();
        provider.start(&handle).await.expect("the sleeper starts");
        let ending = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Some(ending) = provider.endings.read().await.get(&handle.id).cloned() {
                    return ending;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("four one-second sleeps did not finish");
        let elapsed = started.elapsed();
        assert_eq!(ending, "returned", "{ending} after {elapsed:?}");
        assert_eq!(
            calls.load(Ordering::Acquire),
            4,
            "one invoke before each sleep"
        );
        assert!(
            elapsed >= Duration::from_millis(3_500),
            "four 1 s sleeps finished in {elapsed:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_starts_on_one_handle_the_second_is_refused() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .publish_gate = Some(gate.clone());
        let starting = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.start(&handle).await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        let err = provider
            .start(&handle)
            .await
            .expect_err("second start")
            .to_string();
        assert!(err.contains("already running"), "{err}");
        gate.open();
        starting.await.expect("start task").expect("first start");
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 1);
        provider.stop(&handle).await.expect("stop");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_held_at_the_gate_counts_toward_the_cap() {
        let provider = Arc::new(ComponentProvider::new().with_resident_cap(2));
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let first = load_v2_fixture(&provider, bytes.clone()).await;
        provider.start(&first).await.expect("first");
        let gate = TestGate::new();
        let second = load_v2_fixture(&provider, bytes.clone()).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&second.id)
            .unwrap()
            .publish_gate = Some(gate.clone());
        let starting = {
            let provider = provider.clone();
            let second = second.clone();
            tokio::spawn(async move { provider.start(&second).await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        let third = load_v2_fixture(&provider, bytes).await;
        let err = provider
            .start(&third)
            .await
            .expect_err("over the cap")
            .to_string();
        assert!(err.contains("v2 resident cap"), "{err}");
        gate.open();
        starting.await.expect("start task").expect("second");
        provider.stop(&first).await.expect("stop");
        provider.stop(&second).await.expect("stop");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_in_the_publish_gap_joins_the_worker() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .publish_gate = Some(gate.clone());
        let starting = {
            let provider = provider.clone();
            let handle = handle.clone();
            tokio::spawn(async move { provider.start(&handle).await })
        };
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        assert!(provider.threads_live.load(Ordering::Acquire) >= 1);
        assert!(provider.instances.read().await[&handle.id].starting);
        provider.stop(&handle).await.expect("stop");
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
        assert!(!provider.instances.read().await.contains_key(&handle.id));
        gate.open();
        let err = starting
            .await
            .expect("start task")
            .expect_err("stopped")
            .to_string();
        assert!(
            err.contains("stopped before it was published")
                || err.contains("removed before its thread was stored"),
            "{err}"
        );
    }

    /// A fuel end clears the stored frame, text included, on the same exit
    /// path a trap uses.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fuel_end_clears_the_stored_frame() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .v2_fuel = 1_000;
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![FrameNode::Text("kept".into())]),
        );
        provider.start(&handle).await.unwrap();
        let ending = tokio::time::timeout(Duration::from_secs(5), v2_ending(&provider, &handle))
            .await
            .expect("the fuel end finishes");
        assert!(ending.contains(ENDING_EXECUTION_BOUND), "{ending}");
        assert!(provider
            .host_state
            .frames
            .lock()
            .expect("frames")
            .get(&handle.id.0)
            .is_none());
        assert!(provider
            .read_v2_frame(None, handle.id.as_str())
            .await
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_natural_exit_joins_the_worker_before_the_slot_is_freed() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done\n      i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .exit_gate = Some(gate.clone());
        provider.start(&handle).await.expect("start");
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        assert!(
            provider.instances.read().await.contains_key(&handle.id),
            "the slot is freed before the worker is joined"
        );
        assert!(provider.threads_live.load(Ordering::Acquire) >= 1);
        gate.open();
        assert_eq!(v2_ending(&provider, &handle).await, "returned");
        assert!(provider.instances.read().await.is_empty());
        tokio::time::timeout(Duration::from_secs(2), async {
            while provider.threads_live.load(Ordering::Acquire) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker is joined");
    }

    /// The frame, text included, is gone while the slot is still held for the join.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_natural_end_clears_the_frame_before_the_join() {
        let provider = ComponentProvider::new();
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done\n      i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        provider.testing_store_v2_frame(
            handle.id.as_str(),
            None,
            blocks(vec![
                FrameNode::Text("kept".into()),
                FrameNode::Image {
                    grant: "pic".into(),
                    resource: "localhost://photo".into(),
                },
            ]),
        );
        let gate = TestGate::new();
        // A failed poll still releases the worker, so the harness can exit.
        struct Release(Arc<TestGate>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.open();
            }
        }
        let _release = Release(gate.clone());
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .exit_gate = Some(gate.clone());
        provider.start(&handle).await.expect("start");
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let gone = provider
                    .host_state
                    .frames
                    .lock()
                    .expect("frames")
                    .get(&handle.id.0)
                    .is_none()
                    && provider
                        .read_v2_frame(None, handle.id.as_str())
                        .await
                        .is_none();
                let slot = provider.instances.read().await.contains_key(&handle.id);
                if gone && slot {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the frame stays until the worker is joined");
        gate.open();
        assert_eq!(v2_ending(&provider, &handle).await, "returned");
    }

    /// Stop arrives after the natural-exit task has taken the worker. Both
    /// wait on the one join, so the slot stays until that worker is joined.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_during_natural_exit_waits_for_the_same_join() {
        let provider = Arc::new(ComponentProvider::new());
        let bytes = v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      i32.const 0 i32.const 0 i32.const 0 i32.const 0 call $done\n      i32.const 0)",
        )]);
        let handle = load_v2_fixture(&provider, bytes).await;
        let gate = TestGate::new();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .exit_gate = Some(gate.clone());
        provider.start(&handle).await.expect("start");
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("entered");
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let published = provider
                    .instances
                    .read()
                    .await
                    .get(&handle.id)
                    .is_some_and(|instance| instance.join.is_some());
                if published {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the exit did not publish the join");
        let stop = tokio::spawn({
            let provider = provider.clone();
            let handle = handle.clone();
            async move { provider.stop(&handle).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !stop.is_finished(),
            "stop returned while the worker was still inside the exit gate"
        );
        assert!(
            provider.instances.read().await.contains_key(&handle.id),
            "the slot was freed before the worker joined"
        );
        assert!(provider.threads_live.load(Ordering::Acquire) >= 1);
        gate.open();
        stop.await.expect("stop task").expect("stop");
        assert!(provider.instances.read().await.is_empty());
        tokio::time::timeout(Duration::from_secs(2), async {
            while provider.threads_live.load(Ordering::Acquire) != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker is joined");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_closes_guests_in_shared_host_state() {
        use crate::providers::bus2_ui::Block;

        let provider = ComponentProvider::new();
        let host_state = provider.host_state();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let started = load_v2_fixture(&provider, bytes.clone()).await;
        provider.start(&started).await.expect("start");
        v2_pending_read(&provider, &started).await;
        let loaded = load_v2_fixture(&provider, bytes).await;
        let resource = "localhost://Public/picture.png";
        for handle in [&started, &loaded] {
            provider
                .testing_hold_grant(&handle.id, "picture", resource, "read")
                .await;
            provider
                .testing_note_read(&handle.id, "picture", b"\x89PNG\r\n\x1a\n")
                .await;
            provider.testing_store_v2_frame(
                handle.id.as_str(),
                Some("owner"),
                vec![Block::image("picture", resource)],
            );
            assert!(host_state.guest_holds_grant(&handle.id, "picture"));
            assert!(host_state
                .read_v2_frame(Some("owner"), handle.id.as_str())
                .is_some());
            assert_eq!(
                host_state
                    .presented_picture_grant(Some("owner"), handle.id.as_str(), resource)
                    .as_deref(),
                Some("picture")
            );
        }
        let mut open = provider
            .testing_open_read(&started.id, "picture", b"picture")
            .await
            .expect("open read");
        assert_eq!(open.pull(1).unwrap(), b"p");
        tokio::task::spawn_blocking(move || drop(provider))
            .await
            .expect("drop provider");
        for handle in [&started, &loaded] {
            assert!(!host_state.guest_holds_grant(&handle.id, "picture"));
            assert!(host_state
                .read_v2_frame(Some("owner"), handle.id.as_str())
                .is_none());
            assert!(host_state
                .presented_picture_grant(Some("owner"), handle.id.as_str(), resource)
                .is_none());
        }
        assert!(open.pull(1).is_none());
        assert!(matches!(open.trailer(), Some(Err(_))));
        assert!(host_state.books.lock().expect("books").is_empty());
        assert!(host_state.frames.lock().expect("frames").is_empty());
    }

    #[tokio::test]
    async fn drop_closes_guest_events() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        let (sender, mut receiver) = mpsc::unbounded_channel::<v2::elastos::bus::types::Event>();
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .events = Some(sender);
        drop(provider);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_joins_while_a_reader_holds_the_instance_lock() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider.start(&handle).await.expect("start");
        tokio::time::timeout(Duration::from_secs(2), async {
            while provider.threads_live.load(Ordering::Acquire) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker is live");
        let instances = provider.instances.clone();
        let live = provider.threads_live.clone();
        let gate = TestGate::new();
        let reader_gate = gate.clone();
        let reader = std::thread::spawn(move || {
            let _lock = instances.blocking_read();
            reader_gate.wait();
        });
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("the reader holds the lock");
        assert!(live.load(Ordering::Acquire) >= 1);
        let dropping = std::thread::spawn(move || drop(provider));
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !dropping.is_finished(),
            "drop returned while the instance lock was held"
        );
        assert!(live.load(Ordering::Acquire) >= 1);
        gate.open();
        reader.join().expect("reader");
        dropping.join().expect("drop");
        let deadline = Instant::now() + Duration::from_secs(2);
        while live.load(Ordering::Acquire) != 0 {
            if Instant::now() > deadline {
                panic!("the worker was not joined");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drop_past_the_deadline_keeps_the_map_while_the_lock_is_held() {
        let provider = ComponentProvider::new();
        let bytes = wat::parse_str(include_str!(
            "../../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let handle = load_v2_fixture(&provider, bytes).await;
        provider.start(&handle).await.expect("start");
        tokio::time::timeout(Duration::from_secs(2), async {
            while provider.threads_live.load(Ordering::Acquire) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the worker is live");
        let instances = provider.instances.clone();
        let live = provider.threads_live.clone();
        let gate = TestGate::new();
        let reader_gate = gate.clone();
        let reader = std::thread::spawn(move || {
            let _lock = instances.blocking_read();
            reader_gate.wait();
        });
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.entered()
        })
        .await
        .expect("the reader holds the lock");
        let dropping = std::thread::spawn(move || drop(provider));
        std::thread::sleep(V2_HOST_DEADLINE + Duration::from_millis(400));
        assert!(
            dropping.is_finished(),
            "drop must return once the deadline passes"
        );
        assert!(
            live.load(Ordering::Acquire) >= 1,
            "the worker stays while the forgotten map holds it"
        );
        dropping.join().expect("drop");
        gate.open();
        reader.join().expect("reader");
    }

    const STOP_LIMIT: Duration = V2_STOP_GRACE
        .saturating_add(DEADLINE_TICK.saturating_mul(2))
        .saturating_add(Duration::from_millis(100));

    fn spin_guest() -> Vec<u8> {
        v2_variant(&[(
            "call $new global.set $set\n      call $next)",
            "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
        )])
    }

    #[tokio::test]
    async fn v2_stop_joins_a_busy_guest_without_stopping_an_idle_peer() {
        let provider = ComponentProvider::new();
        let idle = load_v2_fixture(
            &provider,
            wat::parse_str(include_str!(
                "../../../../tests/fixtures/components/v2-resident.wat"
            ))
            .unwrap(),
        )
        .await;
        let mut idle_activation = provider.start_resident(&idle).await.unwrap();
        v2_pending_read(&provider, &idle).await;
        // Stop must beat the guest execution budget.
        in_time(STOP_LIMIT, async || {
            let busy = load_v2_fixture(&provider, spin_guest()).await;
            only_stop_ends(&provider, &busy).await;
            let mut busy_activation = provider.start_resident(&busy).await.unwrap();
            let stopped_at = Instant::now();
            provider.stop_resident(&busy).await.unwrap();
            let took = stopped_at.elapsed();
            assert_eq!(
                busy_activation.ended().await.to_string(),
                "interrupted-at-stop-deadline"
            );
            assert!(provider.status(&busy).await.is_err());
            provider.stop_resident(&busy).await.unwrap();
            took
        })
        .await;
        assert_eq!(
            provider.status(&idle).await.unwrap(),
            CapsuleStatus::Running
        );

        cooperative_stop(&provider, &idle, provider.stop_resident(&idle)).await;
        assert_eq!(idle_activation.ended().await, ActivationOutcome::Stopped);
        assert!(provider.instances.read().await.is_empty());
        assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn v2_join_accepts_worker_exit_before_grace() {
        let provider = ComponentProvider::new();
        let handle = load_v2_fixture(&provider, v2_variant(&[])).await;
        provider.start(&handle).await.unwrap();
        v2_pending_read(&provider, &handle).await;

        // The worker runs on its own thread. After closing the stream, do
        // not yield to the natural exit task until the sender disconnects.
        // Release the instance map before taking the worker_done lock.
        let join = {
            let mut entries = provider.instances.write().await;
            let guest = entries.get_mut(&handle.id).unwrap();
            raise_flag(&guest.stop_requested, &guest.wake);
            drop(guest.events.take());
            guest.join.clone().unwrap()
        };
        let (done, deadline) = {
            let slot = join.worker_done.lock().expect("join");
            let exit = slot.as_ref().expect("worker exit");
            let done = exit.done.recv_timeout(V2_HOST_DEADLINE);
            (done, exit.stop_deadline_elapsed.clone())
        };
        assert_eq!(done, Err(thread_mpsc::RecvTimeoutError::Disconnected));
        assert!(!join.was_started());

        // Stop starts the join with the channel already disconnected. The
        // 20 ms grace check runs inside the existing 2 s join bound.
        provider.stop(&handle).await.unwrap();
        assert!(join.finished());
        assert!(join.join_on_exit.get().is_none());
        assert!(!join.is_aborted(), "Stop aborted an exited worker");
        assert!(!deadline.load(Ordering::Acquire), "Stop recorded a timeout");
        assert_eq!(v2_ending(&provider, &handle).await, "stopped");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn v2_stop_interrupts_a_spin_before_the_abort_handle_is_attached() {
        let provider = Arc::new(ComponentProvider::new());
        // Without the task handle, only the guest's epoch check can stop
        // this loop.
        in_time(STOP_LIMIT, async || {
            let handle = load_v2_fixture(&provider, spin_guest()).await;
            let gate = TestGate::new();
            {
                let mut instances = provider.instances.write().await;
                let instance = instances.get_mut(&handle.id).unwrap();
                instance.attach_gate = Some(gate.clone());
                instance.test_max_ticks = 500;
                instance.v2_fuel = 100_000_000_000;
            }
            let starting = {
                let provider = provider.clone();
                let handle = handle.clone();
                tokio::spawn(async move { provider.start_resident(&handle).await })
            };
            tokio::task::spawn_blocking({
                let gate = gate.clone();
                move || gate.entered()
            })
            .await
            .unwrap();

            // Open the gate before asserting so a failure still joins.
            let stopped_at = Instant::now();
            let stopped = provider.stop_resident(&handle).await;
            let took = stopped_at.elapsed();
            gate.open();
            let started = starting.await.unwrap();
            stopped.expect("epoch must interrupt the spin without the task handle");
            assert!(started.is_err());
            assert!(provider.instances.read().await.is_empty());
            assert_eq!(provider.threads_live.load(Ordering::Acquire), 0);
            took
        })
        .await;
    }

    async fn a_late_attach_ends_with(forget: bool) {
        // No later, or the guest is still up.
        in_time(Duration::from_secs(1), async || {
            let provider = Arc::new(ComponentProvider::new());
            let handle = load_v2_fixture(&provider, spin_guest()).await;
            let gate = TestGate::new();
            {
                let mut entries = provider.instances.write().await;
                let instance = entries.get_mut(&handle.id).unwrap();
                instance.attach_gate = Some(gate.clone());
                instance.test_max_ticks = 500;
            }
            let running = Arc::clone(&provider);
            let starting_handle = handle.clone();
            let starting = tokio::spawn(async move { running.start(&starting_handle).await });
            let entered = Arc::clone(&gate);
            tokio::task::spawn_blocking(move || entered.entered())
                .await
                .unwrap();
            // Taken first: the end that starts now also removes the slot.
            let watched = provider
                .instances
                .read()
                .await
                .get(&handle.id)
                .expect("the slot is held at the race")
                .join
                .clone()
                .expect("join");
            let began = Instant::now();
            let ending = Arc::clone(&provider);
            let ending_handle = handle.clone();
            let finished = tokio::spawn(async move {
                if forget {
                    ending.forget_instance(&ending_handle.id).await;
                } else {
                    ending.stop(&ending_handle).await.expect("stop");
                }
            });
            let release = gate;
            tokio::task::spawn_blocking(move || {
                while !watched.is_aborted() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                release.open();
            })
            .await
            .unwrap();
            finished.await.expect("end task");
            let took = began.elapsed();
            assert!(
                provider.instances.read().await.get(&handle.id).is_none(),
                "the slot stayed"
            );
            let started = starting.await.expect("start task");
            let message = format!("{started:?}");
            assert!(
                message.contains("stopped before it was published")
                    || message.contains("removed before its thread was stored"),
                "{message}"
            );
            took
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_attached_after_stop_took_the_slot_is_aborted() {
        a_late_attach_ends_with(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_attached_after_forget_took_the_slot_is_aborted() {
        a_late_attach_ends_with(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_attached_after_drop_took_the_slot_is_aborted() {
        let provider = ComponentProvider::new();
        let handle = load_v2_fixture(&provider, spin_guest()).await;
        let gate = TestGate::new();
        let task = tokio::spawn(std::future::pending::<()>());
        let abort = task.abort_handle();
        let watch = abort.clone();
        let worker = std::thread::spawn(move || {
            let started = Instant::now();
            while !watch.is_finished() && started.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let join = V2Join::prepare(
            None,
            Some(worker),
            None,
            Arc::new(AtomicBool::new(false)),
            Arc::new(tokio::sync::Notify::new()),
            false,
            Some(Arc::clone(&gate)),
        );
        provider
            .instances
            .write()
            .await
            .get_mut(&handle.id)
            .unwrap()
            .join = Some(Arc::clone(&join));
        let passed = abort.clone();
        let attacher = std::thread::spawn(move || join.attach_task(passed));
        gate.entered();
        let watched = provider
            .instances
            .read()
            .await
            .get(&handle.id)
            .unwrap()
            .join
            .clone()
            .unwrap();
        let release = Arc::clone(&gate);
        let opener = std::thread::spawn(move || {
            while !watched.is_aborted() {
                std::thread::sleep(Duration::from_millis(1));
            }
            release.open();
        });
        let began = Instant::now();
        tokio::task::spawn_blocking(move || drop(provider))
            .await
            .unwrap();
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "drop left the worker up for {:?}",
            began.elapsed()
        );
        opener.join().expect("opener");
        attacher.join().expect("attacher");
        assert!(abort.is_finished(), "the late task was not aborted");
    }

    #[test]
    fn owns_thread_is_true_only_when_a_thread_was_spawned() {
        let wake = Arc::new(tokio::sync::Notify::new());
        let inline = V2Join::prepare(
            None,
            None,
            None,
            Arc::new(AtomicBool::new(false)),
            wake.clone(),
            true,
            None,
        );
        inline.start();
        assert!(inline.started.load(Ordering::Acquire));
        assert!(!inline.owns_thread());
        let threaded = V2Join::prepare(
            None,
            None,
            None,
            Arc::new(AtomicBool::new(false)),
            wake,
            false,
            None,
        );
        threaded.start();
        assert!(threaded.owns_thread());
    }

    #[tokio::test]
    async fn engine_traps_cleanly_and_survives_tokio_child_exits() {
        let engine = ComponentProvider::engine().unwrap();
        let module = wasmtime::Module::new(
            &engine,
            wat::parse_str(
                r#"(module
                (memory 1)
                (func (export "boom") unreachable)
                (func (export "oob") (result i32) (i32.load (i32.const 65536)))
                (func (export "ok") (result i32) (i32.const 42))
            )"#,
            )
            .unwrap(),
        )
        .unwrap();

        let mut store = Store::new(&engine, ());
        store.set_fuel(COMPONENT_FUEL).unwrap();
        store.set_epoch_deadline(u64::MAX / 2);
        let instance = wasmtime::Instance::new(&mut store, &module, &[]).unwrap();
        let err = instance
            .get_typed_func::<(), ()>(&mut store, "boom")
            .unwrap()
            .call(&mut store, ())
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<wasmtime::Trap>(),
            Some(&wasmtime::Trap::UnreachableCodeReached)
        );

        #[cfg(unix)]
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            for _ in 0..40 {
                let status = tokio::process::Command::new("sh")
                    .args(["-c", "exit 0"])
                    .status()
                    .await
                    .unwrap();
                assert!(status.success());
            }
        })
        .await
        .expect("child exits timed out");

        let mut after_store = Store::new(&engine, ());
        after_store.set_fuel(COMPONENT_FUEL).unwrap();
        after_store.set_epoch_deadline(u64::MAX / 2);
        let after_instance = wasmtime::Instance::new(&mut after_store, &module, &[]).unwrap();
        let oob_err = after_instance
            .get_typed_func::<(), i32>(&mut after_store, "oob")
            .unwrap()
            .call(&mut after_store, ())
            .unwrap_err();
        assert_eq!(
            oob_err.downcast_ref::<wasmtime::Trap>(),
            Some(&wasmtime::Trap::MemoryOutOfBounds)
        );
        let value = after_instance
            .get_typed_func::<(), i32>(&mut after_store, "ok")
            .unwrap()
            .call(&mut after_store, ())
            .unwrap();
        assert_eq!(value, 42);
    }
}
