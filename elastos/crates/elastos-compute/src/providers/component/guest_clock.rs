//! The deadline ticks run only while app code can run.
//!
//! Wasmtime compares an engine's epoch with a store's deadline while guest code
//! executes and at no other moment. An app that waits for a press, a message or
//! its own sleep executes nothing, so its ticks would wake the processor a
//! hundred times a second for nobody. Each entry into guest code is counted
//! here, before the first instruction of it. The ticks go on for as long as one
//! entry is open and a little longer, so an app that runs in short bursts meets
//! them as before, and then the ticking thread sleeps until the next entry.

use super::DEADLINE_TICK;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use wasmtime::Engine;

/// Ticks without any guest code before the thread sleeps.
const QUIET_TICKS: u32 = 10;

/// All guest code of this process, whichever engine runs it.
static GUESTS: GuestClock = GuestClock::new();

pub(super) struct GuestClock {
    /// Entries that are open now.
    running: AtomicUsize,
    /// Every entry so far, so that one between two ticks is seen as well.
    entries: AtomicU64,
    /// Ticking threads that sleep, or are about to.
    resting: AtomicUsize,
    gate: Mutex<()>,
    wake: Condvar,
}

/// Guest code may run while this is held.
pub(in crate::providers) struct Entry(&'static GuestClock);

impl Drop for Entry {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, SeqCst);
    }
}

/// Held around every synchronous call into guest code.
pub(in crate::providers) fn enter() -> Entry {
    GUESTS.enter()
}

/// Guest code of an async call runs only inside a poll, so each poll is one entry.
pub(super) async fn counted<T>(guest: impl Future<Output = T>) -> T {
    let mut guest = std::pin::pin!(guest);
    std::future::poll_fn(|cx| GUESTS.poll(guest.as_mut(), cx)).await
}

/// The one ticker of an engine. A store with no deadline set traps at once, so
/// a run can never be left without one.
pub(super) fn start(engine: &Engine, name: &str) -> std::io::Result<()> {
    let engine = engine.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || GUESTS.tick(|| engine.increment_epoch()))
        .map(drop)
}

/// How many ticks in a row met no guest code, and the entries up to them.
#[derive(Default)]
struct Quiet {
    entries: u64,
    ticks: u32,
}

impl Quiet {
    fn long_enough(&mut self, running: bool, entries: u64) -> bool {
        let quiet = !running && entries == self.entries;
        self.ticks = if quiet { self.ticks + 1 } else { 0 };
        self.entries = entries;
        let long = self.ticks >= QUIET_TICKS;
        if long {
            self.ticks = 0;
        }
        long
    }
}

impl GuestClock {
    const fn new() -> Self {
        Self {
            running: AtomicUsize::new(0),
            entries: AtomicU64::new(0),
            resting: AtomicUsize::new(0),
            gate: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    /// A ticker that rests says so before it looks at the entries, and an entry
    /// is counted before it looks for one that rests. So one of them sees the other.
    fn enter(&'static self) -> Entry {
        self.running.fetch_add(1, SeqCst);
        self.entries.fetch_add(1, SeqCst);
        if self.resting.load(SeqCst) > 0 {
            drop(self.gate());
            self.wake.notify_all();
        }
        Entry(self)
    }

    fn poll<T>(
        &'static self,
        guest: Pin<&mut impl Future<Output = T>>,
        cx: &mut Context<'_>,
    ) -> Poll<T> {
        let _entry = self.enter();
        guest.poll(cx)
    }

    fn gate(&self) -> MutexGuard<'_, ()> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tick(&self, tick: impl Fn()) {
        let mut quiet = Quiet::default();
        loop {
            std::thread::sleep(DEADLINE_TICK);
            tick();
            let running = self.running.load(SeqCst) > 0;
            if quiet.long_enough(running, self.entries.load(SeqCst)) {
                self.rest(quiet.entries);
            }
        }
    }

    /// Sleeps until guest code is entered after `seen`.
    fn rest(&self, seen: u64) {
        let mut gate = self.gate();
        self.resting.fetch_add(1, SeqCst);
        while self.running.load(SeqCst) == 0 && self.entries.load(SeqCst) == seen {
            gate = self.wake.wait(gate).unwrap_or_else(PoisonError::into_inner);
        }
        self.resting.fetch_sub(1, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock of its own with one ticker. The tests beside this one run guests too.
    fn clock() -> (&'static GuestClock, &'static AtomicUsize) {
        let clock: &'static GuestClock = Box::leak(Box::new(GuestClock::new()));
        let ticks: &'static AtomicUsize = Box::leak(Box::default());
        std::thread::spawn(move || {
            clock.tick(|| {
                ticks.fetch_add(1, SeqCst);
            })
        });
        (clock, ticks)
    }

    fn until(sign: impl Fn() -> bool) {
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !sign() {
            assert!(std::time::Instant::now() < limit, "it never came");
            std::thread::yield_now();
        }
    }

    /// The count of ticks is what an open app costs while nobody touches it.
    #[test]
    fn no_tick_while_no_guest_runs_and_each_entry_starts_them_again() {
        let (clock, ticks) = clock();
        for _ in 0..3 {
            until(|| clock.resting.load(SeqCst) == 1);
            // The ticker is in a wait without a limit, or will not tick before it is.
            let asleep = ticks.load(SeqCst);
            std::thread::sleep(DEADLINE_TICK * 5);
            assert_eq!(ticks.load(SeqCst), asleep, "a tick without a guest");
            let entry = clock.enter();
            // Every guest that runs on meets its ticks, however long it runs.
            until(|| ticks.load(SeqCst) >= asleep + 2 * QUIET_TICKS as usize);
            assert_eq!(clock.resting.load(SeqCst), 0, "asleep beside a guest");
            drop(entry);
        }
    }

    /// A guest that runs on, and one whose runs open and close between two ticks, both keep the ticks going.
    #[test]
    fn a_run_between_two_ticks_keeps_them_going() {
        let mut quiet = Quiet::default();
        for tick in 1..=10_000 {
            assert!(!quiet.long_enough(false, tick), "short runs, tick {tick}");
        }
        for tick in 1..=10_000 {
            assert!(
                !quiet.long_enough(true, 10_000),
                "one long run, tick {tick}"
            );
        }
        let rests: Vec<u32> = (1..=2 * QUIET_TICKS)
            .filter(|_| quiet.long_enough(false, 10_000))
            .collect();
        assert_eq!(rests, [QUIET_TICKS, 2 * QUIET_TICKS]);
    }

    /// Each poll is an entry, and a guest that waits holds none.
    #[test]
    fn a_waiting_guest_is_not_counted_as_running() {
        let clock: &'static GuestClock = Box::leak(Box::new(GuestClock::new()));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut polls = 0;
        let mut guest = std::pin::pin!(std::future::poll_fn(|_| {
            polls += 1;
            assert_eq!(clock.running.load(SeqCst), 1, "guest code runs uncounted");
            match polls {
                3 => Poll::Ready(()),
                _ => Poll::Pending,
            }
        }));
        for entries in 1..=3 {
            let ended = clock.poll(guest.as_mut(), &mut cx).is_ready();
            assert_eq!(ended, entries == 3);
            assert_eq!(clock.entries.load(SeqCst), entries);
            assert_eq!(
                clock.running.load(SeqCst),
                0,
                "a waiting guest counts as running"
            );
        }
    }
}
