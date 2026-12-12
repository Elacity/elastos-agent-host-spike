//! Running a resident guest, and how a run ends.
//!
//! The host asks a guest to stop in one way: it closes the events stream.
//! If the guest has not returned within the grace period, the host cancels
//! the call (it stops driving it and drops the store); that holds during
//! start-up too. A guest that keeps executing, while starting up or running,
//! is ended by the epoch deadline. Every run records one `Ending`.
//!
//! A trap (an abort-style guest panic, or a limit) ends the guest without its
//! own cleanup, so the host releases its session for it, once, and reports
//! the run as a named `Internal` failure (`Ending::failure`), never a stop.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use wasmtime::component::{Component, Destination, StreamProducer, StreamReader, StreamResult};
use wasmtime::{Engine, Result, Store, StoreContextMut, UpdateDeadline};

use crate::{linker, BusError, Event, HostState, ProductCapsuleV2};

/// Time and fuel a run may use.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How long a guest has to return after its events close.
    pub grace: Duration,
    /// Fuel for instantiation alone. The run's own budget (`fuel_per_tick`)
    /// starts just before `lifecycle.run`, so it measures the run, not how
    /// much start-up code the guest compiled to.
    pub instantiate_fuel: u64,
    /// The longest a run may last, start-up included, in epoch ticks (the
    /// `Ticker`'s period).
    pub max_ticks: u64,
    /// Fuel a guest may use between two epoch ticks. The epoch callback
    /// refills the store to this amount at every tick; using more than this
    /// before the next tick ends the run (`fuel-exhausted`).
    pub fuel_per_tick: u64,
    /// A guest, starting up or running, yields to the executor after every
    /// `fuel_slice` units of fuel, and takes its next slice from what is left
    /// of its budget (`instantiate_fuel`, then `fuel_per_tick`).
    pub fuel_slice: u64,
    /// Whether a guest also yields to the executor at every tick.
    pub yield_each_tick: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            grace: Duration::from_millis(300),
            instantiate_fuel: 100_000_000,
            max_ticks: 500,
            fuel_per_tick: 10_000_000_000,
            fuel_slice: 10_000_000,
            yield_each_tick: true,
        }
    }
}

/// How a run ended. One per run.
#[derive(Debug, Clone, PartialEq)]
pub enum Ending {
    /// Returned `ok` after its events were closed.
    Stopped,
    /// Returned `ok` before its events were closed.
    Returned,
    /// Returned `err(bus-error)`.
    ReturnedError(BusError),
    /// Had not returned when the grace period after the close ran out; the
    /// host cancelled the call.
    CancelledAfterGrace,
    /// Was still starting up when the grace period after the close ran out;
    /// the host cancelled the start-up, and `lifecycle.run` was never called.
    CancelledDuringStartUp,
    /// Was still executing at the epoch deadline.
    EpochDeadline,
    /// Used up its fuel inside one slice.
    FuelExhausted,
    /// Any other trap.
    Trapped(String),
}

impl Ending {
    pub fn reason(&self) -> &'static str {
        match self {
            Ending::Stopped => "stopped",
            Ending::Returned => "returned",
            Ending::ReturnedError(_) => "returned-error",
            Ending::CancelledAfterGrace => "cancelled-after-grace",
            Ending::CancelledDuringStartUp => "cancelled-during-start-up",
            Ending::EpochDeadline => "epoch-deadline",
            Ending::FuelExhausted => "fuel-exhausted",
            Ending::Trapped(_) => "trapped",
        }
    }

    /// Whether a trap ended the guest, so it could not clean up after itself.
    pub fn is_trap(&self) -> bool {
        matches!(
            self,
            Ending::Trapped(_) | Ending::EpochDeadline | Ending::FuelExhausted
        )
    }

    /// The `bus-error` a caller reports for this run: a returned error as it
    /// is, and a trap as a named `Internal` failure. `None` for the other
    /// endings.
    pub fn failure(&self) -> Option<BusError> {
        match self {
            Ending::ReturnedError(error) => Some(error.clone()),
            Ending::Trapped(cause) => Some(BusError::Internal(format!("{GUEST_TRAPPED}: {cause}"))),
            ending if ending.is_trap() => Some(BusError::Internal(format!(
                "{GUEST_TRAPPED}: {}",
                ending.reason()
            ))),
            _ => None,
        }
    }
}

/// The name a trapped run's `Internal` failure starts with.
pub const GUEST_TRAPPED: &str = "the guest trapped";

/// Releases a trapped guest's session: every grant it holds is revoked, so
/// none can be used again. Called once per run, after the run has ended.
fn release_session(state: &mut HostState) {
    for grant in std::mem::take(&mut state.grants) {
        crate::ui::revoke(state, &grant.id);
    }
    state.sessions_released += 1;
}

/// The result of a run: how it ended, and what the host saw.
pub struct Outcome {
    pub ending: Ending,
    /// Whether instantiation finished and `lifecycle.run` was called.
    pub started: bool,
    /// How many times the guest's job (start-up, then the run) gave the
    /// thread back to the executor unfinished. A guest that is executing
    /// gives it back only when a fuel slice runs out or when a tick tells it
    /// to yield; a guest that is waiting gives it back each time it is polled.
    pub yields: u64,
    /// How many epoch ticks the run saw: the calls of its epoch callback.
    pub ticks: u64,
    pub state: HostState,
}

/// A live view of one run, for a caller that has to know how far the run has
/// got while it is still going on. Make one per run and pass it to
/// `run_resident_watched`; clones show the same run.
#[derive(Clone, Default)]
pub struct Progress {
    running: Arc<AtomicBool>,
    yields: Arc<AtomicU64>,
    ticks: Arc<AtomicU64>,
}

impl Progress {
    /// Whether start-up has finished and `lifecycle.run` has been called. It
    /// stays true after the run has ended.
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// `Outcome::yields` so far.
    pub fn yields(&self) -> u64 {
        self.yields.load(Ordering::Relaxed)
    }

    /// `Outcome::ticks` so far.
    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }
}

/// The host's write end of a guest's events. Dropping it closes the stream,
/// which is how the host asks the guest to stop.
pub struct Events(UnboundedSender<Event>);

impl Events {
    pub fn send(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

/// Feeds events to a guest; the end of the channel closes the stream.
struct EventFeed(UnboundedReceiver<Event>);

impl<D> StreamProducer<D> for EventFeed {
    type Item = Event;
    type Buffer = Option<Event>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        _store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        match self.0.poll_recv(cx) {
            Poll::Ready(Some(event)) => {
                destination.set_buffer(Some(event));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// The epoch deadline was reached.
#[derive(Debug)]
struct DeadlineReached;

impl std::fmt::Display for DeadlineReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the run reached its epoch deadline")
    }
}

impl std::error::Error for DeadlineReached {}

fn ending_of_trap(error: wasmtime::Error) -> Ending {
    if error.downcast_ref::<DeadlineReached>().is_some() {
        return Ending::EpochDeadline;
    }
    if let Some(wasmtime::Trap::OutOfFuel) = error.downcast_ref::<wasmtime::Trap>() {
        return Ending::FuelExhausted;
    }
    Ending::Trapped(format!("{error:#}"))
}

/// Instantiates the guest, then runs `lifecycle.run` with a fresh events
/// stream, while `drive` sends events. When `drive` returns, the events are
/// closed and the grace period starts, whether the guest is still starting
/// up or already running. Something must advance the epoch of `engine`: a
/// `Ticker` in real time, or the caller by hand, a counted number of times.
pub async fn run_resident(
    engine: &Engine,
    component: &Component,
    state: HostState,
    limits: Limits,
    drive: impl AsyncFnOnce(Events),
) -> Result<Outcome> {
    let progress = Progress::default();
    run_resident_watched(engine, component, state, limits, &progress, drive).await
}

/// `run_resident`, with a live view of the run: `progress` shows, while the
/// run goes on, the same flag and counts that the run itself keeps.
pub async fn run_resident_watched(
    engine: &Engine,
    component: &Component,
    state: HostState,
    limits: Limits,
    progress: &Progress,
    drive: impl AsyncFnOnce(Events),
) -> Result<Outcome> {
    let linker = linker(engine)?;
    let mut store = Store::new(engine, state);

    // Slicing and yield are on from the start, so start-up code is as fair to
    // other guests as a running guest is. Fuel set from the epoch callback
    // does not reach code that is already running (Wasmtime 48 keeps the
    // running count in the compiled code), so a slice ends by fuel: the guest
    // yields, and takes its next slice from the store's reserve. The epoch
    // deadline covers start-up and the run together.
    store.fuel_async_yield_interval(Some(limits.fuel_slice))?;
    store.set_epoch_deadline(1);
    let (max_ticks, fuel, yield_each_tick) = (
        limits.max_ticks,
        limits.fuel_per_tick,
        limits.yield_each_tick,
    );
    let running = progress.running.clone();
    let refill = running.clone();
    let ticks_seen = progress.ticks.clone();
    let seen = ticks_seen.clone();
    let mut ticks = 0u64;
    store.epoch_deadline_callback(move |mut context| {
        ticks += 1;
        seen.store(ticks, Ordering::Relaxed);
        if ticks > max_ticks {
            return Err(wasmtime::Error::new(DeadlineReached));
        }
        // Start-up has its own budget and is not refilled; the run's
        // reserve is refilled at every tick.
        if refill.load(Ordering::Relaxed) {
            context.set_fuel(fuel)?;
        }
        Ok(if yield_each_tick {
            UpdateDeadline::Yield(1)
        } else {
            UpdateDeadline::Continue(1)
        })
    });
    // Start-up, on its own budget. A trap here is a run ending like any other.
    store.set_fuel(limits.instantiate_fuel)?;

    let (sender, receiver) = unbounded_channel();
    let grace = limits.grace;
    let mut yields = 0u64;

    // Start-up and the run are one job, driven in the same `select` as the
    // driver and the grace timer, so a stop during start-up is seen too. The
    // driver and the grace timer sit outside `run_concurrent`: while a guest
    // always has work ready, Wasmtime 48 does not poll the host closure inside
    // `run_concurrent`, so a timer there would never fire.
    let ending = {
        let job = async {
            let world = ProductCapsuleV2::instantiate_async(&mut store, component, &linker).await?;
            // The run's budget, refilled at every tick from here on.
            store.set_fuel(limits.fuel_per_tick)?;
            running.store(true, Ordering::Relaxed);
            let events = StreamReader::new(&mut store, EventFeed(receiver))?;
            store
                .run_concurrent(async move |accessor| {
                    world
                        .elastos_bus_lifecycle()
                        .call_run(accessor, events)
                        .await
                })
                .await?
        };
        tokio::pin!(job);
        // Counted where it happens: each time the job is polled and gives the
        // thread back unfinished.
        let mut job = std::future::poll_fn(|context| {
            let poll = job.as_mut().poll(context);
            if poll.is_pending() {
                yields += 1;
                progress.yields.store(yields, Ordering::Relaxed);
            }
            poll
        });
        let drive = drive(Events(sender));
        tokio::pin!(drive);
        let mut closed = false;
        loop {
            tokio::select! {
                ran = &mut job => {
                    break match ran {
                        Ok(Ok(())) if closed => Ending::Stopped,
                        Ok(Ok(())) => Ending::Returned,
                        Ok(Err(error)) => Ending::ReturnedError(error),
                        Err(error) => ending_of_trap(error),
                    };
                }
                () = &mut drive, if !closed => {
                    // `drive` dropped its `Events`: the stream is closed.
                    closed = true;
                }
                () = tokio::time::sleep(grace), if closed => {
                    // Cancel: stop driving the job. It is dropped below.
                    break if running.load(Ordering::Relaxed) {
                        Ending::CancelledAfterGrace
                    } else {
                        Ending::CancelledDuringStartUp
                    };
                }
            }
        }
    };
    // A cancelled job leaves work in the store; the store is dropped here and
    // only its data is kept.
    let mut state = store.into_data();
    if ending.is_trap() {
        release_session(&mut state);
    }
    Ok(Outcome {
        ending,
        started: running.load(Ordering::Relaxed),
        yields,
        ticks: ticks_seen.load(Ordering::Relaxed),
        state,
    })
}
