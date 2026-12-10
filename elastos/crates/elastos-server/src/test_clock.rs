//! Test-only wall-clock seam for production sites that must read the clock
//! once per operation.
//!
//! A test arms a script with two readings: the first read of the seamed
//! production function observes `first`, every later read observes `rest`.
//! That models a wall clock that steps between the two reads the old code
//! performed. Post-fix the operation reads once, so `rest` is never observed
//! and [`reads`] stays at 1.
//!
//! A step may also be [`Reading::Live`]: the real wall clock at the moment of
//! the read. A test uses it for the reads that judge stamps made by parties
//! on the real clock (child providers, in-process mocks), so a fixed script
//! value never falls behind those stamps when a loaded machine is slow.
//!
//! The script is process-wide and keyed by the test that armed it: the Tokio
//! runtime the arming test runs on, and its thread. A read anywhere on that
//! runtime (another worker, a blocking-pool thread) or on that thread takes
//! the script, so no read of the armed test silently falls back to the real
//! clock. A read from a concurrently running test has another runtime and
//! another thread, so it never sees the script.

use std::sync::Mutex;

/// One scripted clock reading.
#[derive(Clone, Copy)]
pub(crate) enum Reading {
    /// Exactly this value.
    At(u64),
    /// The real wall clock when the read happens.
    Live,
    #[cfg(unix)]
    /// The third reading plus an offset, after the specified number of reads.
    LiveUntil { reads: u64, offset: u64 },
}

impl Reading {
    fn value(self, _script: &Script) -> u64 {
        match self {
            Self::At(value) => value,
            Self::Live => crate::auth::now_ts(),
            #[cfg(unix)]
            Self::LiveUntil { reads, offset } if _script.reads >= reads => {
                _script.observed[2].saturating_add(offset)
            }
            #[cfg(unix)]
            Self::LiveUntil { .. } => crate::auth::now_ts(),
        }
    }
}

#[derive(Clone, Copy)]
struct Script {
    /// Readings in order. The last one repeats for every later read.
    steps: [Reading; 4],
    observed: [u64; 4],
    len: u8,
    reads: u64,
}

/// The test that armed a script: its Tokio runtime, when it has one, and its
/// thread.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    runtime: Option<tokio::runtime::Id>,
    thread: std::thread::ThreadId,
}

impl Owner {
    fn current() -> Self {
        Self {
            runtime: tokio::runtime::Handle::try_current()
                .ok()
                .map(|handle| handle.id()),
            thread: std::thread::current().id(),
        }
    }

    /// Whether a read by `reader` belongs to the test that armed this script.
    fn admits(&self, reader: &Self) -> bool {
        self.thread == reader.thread || (self.runtime.is_some() && self.runtime == reader.runtime)
    }
}

struct Armed {
    id: u64,
    owner: Owner,
    script: Script,
}

struct Scripts {
    next_id: u64,
    armed: Vec<Armed>,
}

static SCRIPTS: Mutex<Scripts> = Mutex::new(Scripts {
    next_id: 0,
    armed: Vec::new(),
});

fn with_scripts<T>(f: impl FnOnce(&mut Scripts) -> T) -> T {
    let mut scripts = SCRIPTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut scripts)
}

/// The armed script the current reader belongs to, if any. When the reader
/// belongs to more than one (a test armed outside its runtime, then again on
/// another thread inside it), the latest arming wins.
fn with_current_script<T>(f: impl FnOnce(&mut Script) -> T) -> Option<T> {
    let reader = Owner::current();
    with_scripts(|scripts| {
        scripts
            .armed
            .iter_mut()
            .rev()
            .find(|armed| armed.owner.admits(&reader))
            .map(|armed| f(&mut armed.script))
    })
}

/// Disarms the script when dropped, on whichever thread drops it.
pub(crate) struct ClockGuard {
    id: u64,
}

impl Drop for ClockGuard {
    fn drop(&mut self) {
        with_scripts(|scripts| scripts.armed.retain(|armed| armed.id != self.id));
    }
}

/// Script `first` for the operation's first clock read and `rest` for every
/// later read.
pub(crate) fn arm(first: u64, rest: u64) -> ClockGuard {
    arm_steps(&[Reading::At(first), Reading::At(rest)])
}

/// Script up to four readings. The last one repeats after the list is used.
/// Arming again from the same test replaces its earlier script, from any
/// thread whose reads that script would take: another worker or a
/// blocking-pool thread of the same runtime, or the same thread.
pub(crate) fn arm_steps(steps: &[Reading]) -> ClockGuard {
    assert!(!steps.is_empty() && steps.len() <= 4);
    let mut stored = [Reading::Live; 4];
    stored[..steps.len()].copy_from_slice(steps);
    let owner = Owner::current();
    let script = Script {
        steps: stored,
        observed: [0; 4],
        len: u8::try_from(steps.len()).expect("step count fits"),
        reads: 0,
    };
    with_scripts(|scripts| {
        scripts.armed.retain(|armed| !armed.owner.admits(&owner));
        let id = scripts.next_id;
        scripts.next_id += 1;
        scripts.armed.push(Armed { id, owner, script });
        ClockGuard { id }
    })
}

fn step_index(script: &Script) -> usize {
    usize::try_from(script.reads.min(u64::from(script.len - 1))).expect("step index")
}

/// The next scripted reading, or `None` when no test armed the seam.
pub(crate) fn next() -> Option<u64> {
    with_current_script(|script| {
        let value = script.steps[step_index(script)].value(script);
        if let Some(observed) = usize::try_from(script.reads)
            .ok()
            .and_then(|index| script.observed.get_mut(index))
        {
            *observed = value;
        }
        script.reads += 1;
        value
    })
}

/// Replace the next unserved reading without changing the served count.
///
/// A test uses this to advance the script while an operation is queued, so
/// the operation's read happens after the test's chosen step.
pub(crate) fn set_next(value: u64) {
    with_current_script(|script| {
        let index = step_index(script);
        script.steps[index] = Reading::At(value);
    });
}

/// Number of clock reads served by the armed script.
pub(crate) fn reads() -> u64 {
    with_current_script(|script| script.reads).unwrap_or(0)
}

/// Return one of the first four readings without consuming a clock step.
#[cfg(unix)]
pub(crate) fn observed(index: usize) -> Option<u64> {
    with_current_script(|script| {
        if u64::try_from(index).ok()? >= script.reads {
            return None;
        }
        script.observed.get(index).copied()
    })?
}

mod tests {
    use super::*;

    /// A read on a worker or a blocking-pool thread of the arming test's
    /// runtime takes the script; a read from another test's runtime and
    /// thread does not, and nothing is left armed after the guard drops.
    #[test]
    fn script_reaches_every_thread_of_the_arming_runtime_only() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .build()
            .unwrap();
        let other = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let _clock = arm(7, 9);
            let blocking = tokio::task::spawn_blocking(next).await.unwrap();
            let worker = tokio::spawn(async { next() }).await.unwrap();
            assert_eq!((blocking, worker), (Some(7), Some(9)));
            let foreign = std::thread::spawn(move || other.block_on(async { next() }))
                .join()
                .unwrap();
            assert_eq!(foreign, None);
            assert_eq!(reads(), 2);
        });
        assert_eq!(reads(), 0);
        assert_eq!(runtime.block_on(async { next() }), None);
    }

    /// Arming again replaces the test's earlier script from any thread whose
    /// reads that script would take, while the earlier guard is still alive.
    /// The earlier script is gone, not only shadowed: dropping the later
    /// guard leaves nothing armed.
    #[test]
    fn arming_again_replaces_the_script_from_any_thread_of_the_test() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .build()
            .unwrap();
        // Another thread of the same runtime re-arms.
        runtime.block_on(async {
            let _first = arm(1, 1);
            let second = tokio::task::spawn_blocking(|| arm(2, 2)).await.unwrap();
            assert_eq!(next(), Some(2));
            assert_eq!(tokio::spawn(async { next() }).await.unwrap(), Some(2));
            drop(second);
            assert_eq!(next(), None);
        });

        // The same thread re-arms inside a runtime after arming outside it.
        let current = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _replaced = arm(3, 3);
        current.block_on(async {
            let _inside = arm(4, 4);
            assert_eq!(next(), Some(4));
        });
        assert_eq!(next(), None);

        // A script armed outside the runtime shares no thread or runtime with
        // one armed on a blocking-pool thread, so both stay; a read that
        // belongs to both takes the later one.
        let _kept = arm(5, 5);
        runtime.block_on(async {
            let _blocking = tokio::task::spawn_blocking(|| arm(6, 6)).await.unwrap();
            assert_eq!(next(), Some(6));
        });
        assert_eq!(next(), Some(5));
    }
}
