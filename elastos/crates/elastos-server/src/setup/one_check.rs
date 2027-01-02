//! One check for everyone who asked before it began.
//!
//! A page asks for dozens of files at once, and every file needs a whole check
//! of its app: each byte of the app, of what it depends on and of its archive.
//! Made one after the other for each file, those checks were most of the time a
//! page took to appear. Here all requests that are waiting when a check begins
//! take its answer. None of them gets less than its own check would say, for
//! that check would have begun no later; and nobody ever takes the answer of a
//! check that had begun before they asked.
//!
//! Only a good answer is shared. After a refusal everyone asks for themselves,
//! as if they had been alone, so that each hears their own reason.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// `Some(None)` after a check that refused or was cut short.
struct Turn<T>(OnceLock<Option<T>>);

struct Line<T> {
    /// Held by the one check that runs.
    running: tokio::sync::Mutex<()>,
    /// The check that has not begun. Whoever asks now may take its answer.
    next: Mutex<Arc<Turn<T>>>,
}

fn new_turn<T>() -> Arc<Turn<T>> {
    Arc::new(Turn(OnceLock::new()))
}

/// The checks of one kind, in one line for each `K`.
pub(super) struct OneCheck<K, T>(Mutex<HashMap<K, Weak<Line<T>>>>);

impl<K, T> Default for OneCheck<K, T> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

fn held<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|err| err.into_inner())
}

impl<K: Eq + Hash + Clone, T: Clone> OneCheck<K, T> {
    fn line(&self, of: &K) -> Arc<Line<T>> {
        let mut lines = held(&self.0);
        if let Some(line) = lines.get(of).and_then(Weak::upgrade) {
            return line;
        }
        // A line lives as long as somebody stands in it.
        lines.retain(|_, line| line.strong_count() > 0);
        let line = Arc::new(Line {
            running: tokio::sync::Mutex::new(()),
            next: Mutex::new(new_turn()),
        });
        lines.insert(of.clone(), Arc::downgrade(&line));
        line
    }

    /// Runs `check`, or takes the answer of one that began after this call.
    pub(super) async fn ask<E, F>(&self, of: &K, check: impl FnOnce() -> F) -> Result<T, E>
    where
        F: Future<Output = Result<T, E>>,
    {
        let line = self.line(of);
        let mine = held(&line.next).clone();
        let _one_at_a_time = line.running.lock().await;
        if let Some(Some(answer)) = mine.0.get() {
            return Ok(answer.clone());
        }
        // This request makes the check. Whoever asks from now on waits for the
        // next one, because this one has begun.
        {
            let mut next = held(&line.next);
            if Arc::ptr_eq(&next, &mine) {
                *next = new_turn();
            }
        }
        let answer = check().await;
        // The first answer of a turn stands. One that was cut short left none,
        // and then the next request of that turn comes here as well.
        let _ = mine.0.set(answer.as_ref().ok().cloned());
        answer
    }

    /// Always runs `check`, and gives its answer to nobody else. It waits for
    /// its place in the same line, so that two checks do not work side by side.
    pub(super) async fn alone<E, F>(&self, of: &K, check: impl FnOnce() -> F) -> Result<T, E>
    where
        F: Future<Output = Result<T, E>>,
    {
        let line = self.line(of);
        let _one_at_a_time = line.running.lock().await;
        check().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    type Checks = OneCheck<&'static str, usize>;

    /// A check that says when it has begun, waits until it may end, and
    /// answers with its number.
    struct Watched {
        begun: AtomicUsize,
        changed: Notify,
        go: tokio::sync::Semaphore,
    }

    impl Watched {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                begun: AtomicUsize::new(0),
                changed: Notify::new(),
                go: tokio::sync::Semaphore::new(0),
            })
        }

        async fn check(self: Arc<Self>) -> Result<usize, String> {
            let number = self.begun.fetch_add(1, Ordering::SeqCst) + 1;
            self.changed.notify_waiters();
            self.go.acquire().await.unwrap().forget();
            Ok(number)
        }

        async fn until_begun(&self, number: usize) {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.begun.load(Ordering::SeqCst) >= number {
                    return;
                }
                changed.await;
            }
        }
    }

    fn ask(
        checks: &Arc<Checks>,
        watched: &Arc<Watched>,
    ) -> tokio::task::JoinHandle<Result<usize, String>> {
        let (checks, watched) = (checks.clone(), watched.clone());
        tokio::spawn(async move { checks.ask(&"app", || watched.check()).await })
    }

    /// The requests stand in line: each has its turn, and none has run.
    async fn until_standing(checks: &Arc<Checks>, many: usize) {
        let line = checks.line(&"app");
        // One strong count for this line, one for every request in it.
        while Arc::strong_count(&line) < many + 1 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_page_of_requests_needs_two_checks_and_never_an_older_one() {
        let (checks, watched) = (Arc::new(Checks::default()), Watched::new());
        let first = ask(&checks, &watched);
        watched.until_begun(1).await;
        // These asked after the first check had begun, so it says nothing to them.
        let rest: Vec<_> = (0..30).map(|_| ask(&checks, &watched)).collect();
        until_standing(&checks, 31).await;
        watched.go.add_permits(1);
        assert_eq!(first.await.unwrap(), Ok(1));
        watched.until_begun(2).await;
        // The second check has begun. One more request has to wait for a third.
        let late = ask(&checks, &watched);
        until_standing(&checks, 31).await;
        watched.go.add_permits(1);
        for one in rest {
            assert_eq!(one.await.unwrap(), Ok(2));
        }
        watched.until_begun(3).await;
        watched.go.add_permits(1);
        assert_eq!(late.await.unwrap(), Ok(3));
        assert_eq!(watched.begun.load(Ordering::SeqCst), 3);
        assert_eq!(
            held(&checks.0)
                .values()
                .filter(|l| l.strong_count() > 0)
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn a_refusal_is_nobody_elses_answer() {
        let (checks, watched) = (Arc::new(Checks::default()), Watched::new());
        let first = ask(&checks, &watched);
        watched.until_begun(1).await;
        let refused = Arc::new(AtomicUsize::new(0));
        let rest: Vec<_> = (0..4)
            .map(|_| {
                let (checks, refused) = (checks.clone(), refused.clone());
                tokio::spawn(async move {
                    let check = || async {
                        Err::<usize, _>(format!("no {}", refused.fetch_add(1, Ordering::SeqCst)))
                    };
                    checks.ask(&"app", check).await.unwrap_err()
                })
            })
            .collect();
        until_standing(&checks, 5).await;
        watched.go.add_permits(1);
        first.await.unwrap().unwrap();
        let mut said = Vec::new();
        for one in rest {
            said.push(one.await.unwrap());
        }
        said.sort();
        assert_eq!(said, ["no 0", "no 1", "no 2", "no 3"]);
    }

    #[tokio::test]
    async fn a_request_that_leaves_in_the_middle_leaves_its_check_to_the_next() {
        let (checks, watched) = (Arc::new(Checks::default()), Watched::new());
        let first = ask(&checks, &watched);
        watched.until_begun(1).await;
        let rest: Vec<_> = (0..2).map(|_| ask(&checks, &watched)).collect();
        until_standing(&checks, 3).await;
        first.abort();
        // Whichever stood first makes the check for both.
        watched.until_begun(2).await;
        watched.go.add_permits(1);
        for one in rest {
            assert_eq!(one.await.unwrap(), Ok(2));
        }
    }

    #[tokio::test]
    async fn two_apps_do_not_wait_for_each_other() {
        let (checks, watched) = (Arc::new(Checks::default()), Watched::new());
        let slow = ask(&checks, &watched);
        watched.until_begun(1).await;
        let other = checks.ask(&"other", || async { Ok::<_, String>(7) }).await;
        assert_eq!(other, Ok(7));
        watched.go.add_permits(1);
        slow.await.unwrap().unwrap();
    }

    /// Who acts on the answer alone gets a check of its own, also while others
    /// share one, and gives its answer to nobody.
    #[tokio::test]
    async fn a_check_of_ones_own_is_made_and_kept() {
        let (checks, watched) = (Arc::new(Checks::default()), Watched::new());
        let first = ask(&checks, &watched);
        watched.until_begun(1).await;
        let own = {
            let checks = checks.clone();
            tokio::spawn(async move {
                let check = || async { Ok::<_, String>(70) };
                checks.alone(&"app", check).await
            })
        };
        let rest: Vec<_> = (0..2).map(|_| ask(&checks, &watched)).collect();
        until_standing(&checks, 4).await;
        watched.go.add_permits(2);
        assert_eq!(first.await.unwrap(), Ok(1));
        assert_eq!(own.await.unwrap(), Ok(70));
        for one in rest {
            assert_eq!(one.await.unwrap(), Ok(2));
        }
    }
}
