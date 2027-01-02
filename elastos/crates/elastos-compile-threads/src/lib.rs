//! Shares the compiling of an app among a few threads.
//!
//! The engine compiles each function of an app by itself and puts the results
//! together in their order, so several threads make the same program as one
//! thread does. The engine asks for that work under the name of the rayon
//! crate. This crate answers there with the threads of the standard library.
//!
//! Nothing is shared until [`share`] is called. Every other program that links
//! this crate compiles on one thread, as before.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// The threads that compile together, the calling one among them.
const THREADS: usize = 4;
/// As much stack as the first thread of a program usually has.
const STACK: usize = 8 * 1024 * 1024;

static SHARED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HELPED: Cell<usize> = const { Cell::new(0) };
}

/// From now on this process compiles on several threads.
pub fn share() {
    SHARED.store(true, Ordering::Relaxed);
}

/// How many helping threads the calling thread has started.
pub fn helped() -> usize {
    HELPED.get()
}

/// Does `work` for every item and gives the results in the order of the items.
fn each<T: Send, B: Send>(items: Vec<T>, work: impl Fn(T) -> B + Sync) -> Vec<B> {
    if !SHARED.load(Ordering::Relaxed) || items.len() < 2 {
        return items.into_iter().map(work).collect();
    }
    let threads = THREADS.min(items.len());
    let waiting = Mutex::new(items.into_iter().enumerate());
    let next = || {
        waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next()
    };
    let take = || {
        let mut done = Vec::new();
        while let Some((place, item)) = next() {
            done.push((place, work(item)));
        }
        done
    };
    let mut done = std::thread::scope(|scope| {
        // A thread that cannot start leaves its share to the others.
        let helpers: Vec<_> = (1..threads)
            .filter_map(|_| {
                let builder = std::thread::Builder::new().stack_size(STACK);
                builder.spawn_scoped(scope, take).ok()
            })
            .collect();
        HELPED.set(HELPED.get() + helpers.len());
        let mut done = take();
        for helper in helpers {
            match helper.join() {
                Ok(theirs) => done.extend(theirs),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        done
    });
    done.sort_unstable_by_key(|(place, _)| *place);
    done.into_iter().map(|(_, result)| result).collect()
}

/// The few names that the engine uses.
pub mod prelude {
    pub struct Items<T>(Vec<T>);

    pub struct Work<T, F>(Vec<T>, F);

    pub trait IntoParallelIterator {
        type Item;
        fn into_par_iter(self) -> Items<Self::Item>;
    }

    impl<T> IntoParallelIterator for Vec<T> {
        type Item = T;
        fn into_par_iter(self) -> Items<T> {
            Items(self)
        }
    }

    impl<'a, T> IntoParallelIterator for &'a mut [T] {
        type Item = &'a mut T;
        fn into_par_iter(self) -> Items<&'a mut T> {
            Items(self.iter_mut().collect())
        }
    }

    impl<T> Items<T> {
        pub fn map<B, F: Fn(T) -> B>(self, work: F) -> Work<T, F> {
            Work(self.0, work)
        }
    }

    impl<T: Send, B: Send, F: Fn(T) -> B + Sync> Work<T, F> {
        pub fn collect<C: FromIterator<B>>(self) -> C {
            super::each(self.0, self.1).into_iter().collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::prelude::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[test]
    fn work_is_shared_only_when_asked_and_keeps_its_order() {
        let here = std::thread::current().id();
        let alone: Vec<_> = (0..8)
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|n| (n, std::thread::current().id()))
            .collect();
        assert!(alone.iter().all(|(_, thread)| *thread == here));
        assert_eq!(super::helped(), 0);

        super::share();
        // All waits of this test end at the same moment.
        let end = Instant::now() + Duration::from_secs(10);
        let until = |what: &dyn Fn() -> bool, missing: &str| {
            while !what() {
                assert!(Instant::now() < end, "{missing}");
                std::thread::yield_now();
            }
        };
        let seen = Mutex::new(HashSet::new());
        let finished = AtomicU32::new(0);
        let together: Vec<u32> = (0..32)
            .collect::<Vec<u32>>()
            .into_par_iter()
            .map(|n| {
                seen.lock().unwrap().insert(std::thread::current().id());
                until(&|| seen.lock().unwrap().len() == 4, "no four threads");
                // The calling thread ends last, so the results come out of order.
                if std::thread::current().id() == here {
                    until(&|| finished.load(Ordering::Relaxed) == 31, "unfinished");
                }
                finished.fetch_add(1, Ordering::Relaxed);
                n * 10
            })
            .collect();
        assert_eq!(together, (0..32).map(|n| n * 10).collect::<Vec<u32>>());
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(super::helped(), 3);

        let mut numbers = [1, 2, 3, 4, 5, 6];
        let done: Vec<()> = numbers[..].into_par_iter().map(|n| *n += 1).collect();
        assert_eq!(done.len(), 6);
        assert_eq!(numbers, [2, 3, 4, 5, 6, 7]);
    }
}
