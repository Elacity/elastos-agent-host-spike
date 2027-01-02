//! The worker's end of a rest: the app's code stands still and nothing else.
//!
//! The guest of a worker is one future. While the app rests, that future is not
//! polled, so its memory, its open calls and its timers stay exactly as they
//! are. What wakes it in the meantime is noted, and Home hears of it once. When
//! Home gives the app a place again, it goes on where it stood.
//!
//! An app that has something to do, or waits for the answer to a call, is at
//! work. It does not rest, unless Home says that it must do so now.
use super::super::fuel_bucket::Held;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

/// What the app tells Home while it rests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// Its code stands still, and it holds this many bytes.
    Rested(usize),
    /// Something of its own is ready, such as a timer that ran out.
    Stirred,
    /// It is at work and does not rest now.
    Works,
    /// That work is done.
    Idle,
}

#[derive(Default)]
struct State {
    rests: bool,
    /// Also from its work.
    now: bool,
    /// It has a place again and must get one turn before it rests once more.
    owed: bool,
    told_rested: bool,
    told_stirred: bool,
    told_works: bool,
    /// A stop came. Nothing holds the app still after that.
    ending: bool,
    task: Option<Waker>,
    held: Option<Arc<Held>>,
}

#[derive(Default)]
pub(super) struct Rest(Mutex<State>);

impl Rest {
    fn change(&self, change: impl FnOnce(&mut State)) {
        let task = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            change(&mut state);
            state.task.take()
        };
        if let Some(task) = task {
            task.wake();
        }
    }

    pub fn begin(&self, now: bool) {
        self.change(|state| {
            state.rests = !state.ending;
            state.now = now;
            state.told_rested = false;
            state.told_stirred = false;
        });
    }

    /// The app has a place again, and may hold this much there.
    pub fn end(&self, may: usize) {
        self.change(|state| {
            if let Some(held) = &state.held {
                held.allow(may);
            }
            state.owed |= state.rests;
            state.rests = false;
        });
    }

    /// The app is being stopped, so it hears of that. It has no place, and so
    /// it holds no more than it did.
    pub fn stop(&self) {
        self.change(|state| {
            state.ending = true;
            state.rests = false;
        });
    }

    /// Runs `guest`, and holds it still while the app rests. `works` says
    /// whether it waits for the answer to a call.
    pub async fn hold<T>(
        &self,
        held: Arc<Held>,
        works: impl Fn() -> bool,
        tell: impl Fn(Told),
        guest: impl Future<Output = T>,
    ) -> T {
        self.change(|state| state.held = Some(held.clone()));
        let woken = Arc::new(Woken::default());
        // Its first turn is due.
        woken.set.store(true, Ordering::Release);
        let mut guest = std::pin::pin!(guest);
        std::future::poll_fn(|cx| {
            let at_work = || woken.is_set() || works();
            self.poll(cx, &held, &at_work, &tell, &woken, guest.as_mut())
        })
        .await
    }

    fn poll<T>(
        &self,
        cx: &mut Context<'_>,
        held: &Held,
        at_work: &impl Fn() -> bool,
        tell: &impl Fn(Told),
        woken: &Arc<Woken>,
        guest: Pin<&mut impl Future<Output = T>>,
    ) -> Poll<T> {
        woken.pass_on(cx.waker());
        let mut news = [None; 2];
        let rests = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.task = Some(cx.waker().clone());
            let mut rests = state.rests && !state.owed;
            if rests && !state.told_rested && !state.now && at_work() {
                rests = false;
                state.rests = false;
                state.told_works = true;
                news[0] = Some(Told::Works);
            }
            if rests {
                state.told_works = false;
                if !std::mem::replace(&mut state.told_rested, true) {
                    let all = held.all();
                    held.allow(all);
                    news[0] = Some(Told::Rested(all));
                }
                if woken.is_set() && !std::mem::replace(&mut state.told_stirred, true) {
                    news[1] = Some(Told::Stirred);
                }
            }
            state.owed = false;
            rests
        };
        news.into_iter().flatten().for_each(tell);
        if rests {
            return Poll::Pending;
        }
        woken.set.store(false, Ordering::Release);
        let turn = guest.poll(&mut Context::from_waker(&Waker::from(woken.clone())));
        if turn.is_pending() {
            let done = !at_work();
            let (done, rests) = {
                let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                (done && std::mem::take(&mut state.told_works), state.rests)
            };
            if done {
                tell(Told::Idle);
            }
            // It had the turn it was owed. Now it answers that it is to rest.
            if rests {
                cx.waker().wake_by_ref();
            }
        }
        turn
    }
}

/// The waker the guest gets. It remembers that it was called.
#[derive(Default)]
struct Woken {
    set: AtomicBool,
    task: Mutex<Option<Waker>>,
}

impl Woken {
    fn pass_on(&self, task: &Waker) {
        let mut known = self.task.lock().unwrap_or_else(PoisonError::into_inner);
        if !known.as_ref().is_some_and(|known| known.will_wake(task)) {
            *known = Some(task.clone());
        }
    }

    fn is_set(&self) -> bool {
        self.set.load(Ordering::Acquire)
    }
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.set.store(true, Ordering::Release);
        let task = self.task.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(task) = &*task {
            task.wake_by_ref();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::fuel_bucket::GuestMemory;
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use wasmtime::ResourceLimiter;

    const KIB: usize = 1024;

    /// An app that holds 7 KiB.
    fn memory() -> GuestMemory {
        let mut memory = GuestMemory::default();
        assert!(memory.memory_growing(0, 7 * KIB, None).unwrap());
        memory
    }

    /// Whether it may still grow by this much. It gives that back at once.
    fn may_grow(memory: &mut GuestMemory, bytes: usize) -> bool {
        memory.reserve_part(bytes).is_some()
    }

    /// One app that counts its turns, and what it told Home.
    struct App {
        rest: Rest,
        told: Mutex<Vec<Told>>,
        turns: AtomicUsize,
        waker: Mutex<Option<Waker>>,
        /// It waits for the answer to a call.
        calls: AtomicBool,
    }

    impl App {
        fn new() -> Self {
            Self {
                rest: Rest::default(),
                told: Mutex::default(),
                turns: AtomicUsize::new(0),
                waker: Mutex::default(),
                calls: AtomicBool::new(false),
            }
        }

        fn works(&self) -> bool {
            self.calls.load(Ordering::Acquire)
        }

        fn guest(&self) -> impl Future<Output = ()> + '_ {
            std::future::poll_fn(|cx| {
                self.turns.fetch_add(1, Ordering::AcqRel);
                *self.waker.lock().unwrap() = Some(cx.waker().clone());
                Poll::Pending
            })
        }

        /// A timer of the app, or an answer to it.
        fn wakes(&self) {
            self.waker.lock().unwrap().as_ref().unwrap().wake_by_ref();
        }

        fn turns(&self) -> usize {
            self.turns.load(Ordering::Acquire)
        }

        fn told(&self) -> Vec<Told> {
            std::mem::take(&mut self.told.lock().unwrap())
        }
    }

    /// Nothing runs during the rest, Home hears of it once, and what woke the
    /// app meanwhile is not lost.
    #[test]
    fn an_app_at_rest_has_no_turn_and_goes_on_where_it_stood() {
        let app = App::new();
        let mut memory = memory();
        let tell = |told| app.told.lock().unwrap().push(told);
        let mut run =
            std::pin::pin!(app
                .rest
                .hold(memory.held(), || app.works(), tell, app.guest()));
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = || assert!(run.as_mut().poll(&mut cx).is_pending());
        poll();
        assert_eq!((app.turns(), app.told()), (1, vec![]));
        app.rest.begin(false);
        poll();
        poll();
        assert_eq!((app.turns(), app.told()), (1, vec![Told::Rested(7 * KIB)]));
        assert!(!may_grow(&mut memory, 1), "it may not grow now");
        app.wakes();
        poll();
        app.wakes();
        poll();
        assert_eq!((app.turns(), app.told()), (1, vec![Told::Stirred]));
        app.rest.end(50 * KIB);
        poll();
        assert_eq!((app.turns(), app.told()), (2, vec![]));
        assert!(may_grow(&mut memory, 43 * KIB) && !may_grow(&mut memory, 43 * KIB + 1));
    }

    /// Home may want the place back before the app had its turn. It gets the
    /// turn first, so an app that is woken always gets on.
    #[test]
    fn a_place_is_worth_one_turn() {
        let app = App::new();
        let tell = |told| app.told.lock().unwrap().push(told);
        let mut run =
            std::pin::pin!(app
                .rest
                .hold(memory().held(), || app.works(), tell, app.guest()));
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = || assert!(run.as_mut().poll(&mut cx).is_pending());
        poll();
        app.rest.begin(false);
        poll();
        assert_eq!((app.turns(), app.told()), (1, vec![Told::Rested(7 * KIB)]));
        for turn in 2..5 {
            app.rest.end(50 * KIB);
            app.rest.begin(false);
            poll();
            assert_eq!((app.turns(), app.told()), (turn, vec![]));
            poll();
            assert_eq!(
                (app.turns(), app.told()),
                (turn, vec![Told::Rested(7 * KIB)])
            );
        }
    }

    /// A stop reaches an app at rest, and nothing holds it still afterwards.
    #[test]
    fn a_stop_ends_the_rest_for_good() {
        let app = App::new();
        let mut memory = memory();
        let mut run = std::pin::pin!(app.rest.hold(memory.held(), || false, |_| {}, app.guest()));
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = || assert!(run.as_mut().poll(&mut cx).is_pending());
        poll();
        app.rest.begin(false);
        poll();
        assert_eq!(app.turns(), 1);
        app.rest.stop();
        poll();
        app.rest.begin(false);
        poll();
        assert_eq!(app.turns(), 3);
        assert!(!may_grow(&mut memory, 1), "a stop gives no place");
    }

    /// Counts how often the task is to be polled again.
    #[derive(Default)]
    struct Again(AtomicUsize);

    impl Wake for Again {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Home gives the app a place and wants it back before the app had its turn.
    /// Nobody else wakes the app then, so it must come back by itself to answer.
    /// Home ends a process that does not.
    #[test]
    fn a_rest_right_after_a_place_is_answered_without_another_event() {
        let app = App::new();
        let again = Arc::new(Again::default());
        let waker = Waker::from(again.clone());
        let tell = |told| app.told.lock().unwrap().push(told);
        let guest = app
            .rest
            .hold(memory().held(), || app.works(), tell, app.guest());
        let mut run = std::pin::pin!(guest);
        let mut cx = Context::from_waker(&waker);
        let mut polls = || {
            // All wakes before a poll are worth that one poll.
            again.0.store(1, Ordering::Release);
            while again.0.swap(0, Ordering::AcqRel) > 0 {
                assert!(run.as_mut().poll(&mut cx).is_pending());
            }
        };
        polls();
        app.rest.begin(false);
        polls();
        assert_eq!(app.told(), [Told::Rested(7 * KIB)]);
        app.rest.end(50 * KIB);
        app.rest.begin(false);
        polls();
        assert_eq!((app.turns(), app.told()), (2, vec![Told::Rested(7 * KIB)]));
    }

    /// An app that waits for an answer, or has something to do, says so and goes
    /// on. When that is done it says that too. Told to rest now, it does.
    #[test]
    fn an_app_at_work_rests_only_if_it_must() {
        let app = App::new();
        let tell = |told| app.told.lock().unwrap().push(told);
        let guest = app
            .rest
            .hold(memory().held(), || app.works(), tell, app.guest());
        let mut run = std::pin::pin!(guest);
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = || assert!(run.as_mut().poll(&mut cx).is_pending());
        let both = || vec![Told::Works, Told::Idle];
        // It has not even begun.
        app.rest.begin(false);
        poll();
        assert_eq!((app.turns(), app.told()), (1, both()));

        app.calls.store(true, Ordering::Release);
        app.rest.begin(false);
        poll();
        poll();
        assert_eq!((app.turns(), app.told()), (3, vec![Told::Works]));
        app.calls.store(false, Ordering::Release);
        app.wakes();
        poll();
        assert_eq!((app.turns(), app.told()), (4, vec![Told::Idle]));

        app.wakes();
        app.rest.begin(false);
        poll();
        assert_eq!((app.turns(), app.told()), (5, both()));

        app.calls.store(true, Ordering::Release);
        app.rest.begin(true);
        poll();
        assert_eq!((app.turns(), app.told()), (5, vec![Told::Rested(7 * KIB)]));
        app.rest.end(50 * KIB);
        poll();
        assert_eq!((app.turns(), app.told()), (6, vec![]));
    }
}
