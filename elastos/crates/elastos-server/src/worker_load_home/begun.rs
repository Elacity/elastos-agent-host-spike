//! The worker that a press begins while its app is still being checked.
//!
//! Checking the worker's bytes and starting it takes about as long as checking
//! the app, and neither needs the other, so they go on side by side. A begun
//! worker is found, checked, started and confined like every other one. It has
//! been given nothing: only an app that passed its own checks gets it, and only
//! while the signed release still names the very program it was started from.
//!
//! None waits for a press that has not come, and there is never more than one
//! that does not run its app yet: a second press at the same moment starts its
//! worker when its turn comes. One that no app claims ends with the launch that
//! began it.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use elastos_runtime::provider::Confined;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// A worker ends by itself when its app does not come within 5 s. One that has
/// waited for half of that is not given an app any more.
const WAITS: Duration = Duration::from_millis(2500);

/// The worker, the pin of its program, and since when it waits for its app.
type Start = JoinHandle<Result<(Confined, String, Instant)>>;

pub(super) struct Begun {
    /// How many were begun so far, and the one that no app has claimed yet.
    last: Mutex<(u64, Option<Claimed>)>,
    /// For the one worker that is begun and does not run its app yet.
    place: Arc<Semaphore>,
}

impl Default for Begun {
    fn default() -> Self {
        Self {
            last: Mutex::default(),
            place: Arc::new(Semaphore::new(1)),
        }
    }
}

/// Held by the launch that began a worker. If no app has claimed that one when
/// this is dropped, it ends.
struct Held(Arc<Begun>, u64);

impl Drop for Held {
    fn drop(&mut self) {
        let mut begun = self.0.lock();
        // A later number: this one was claimed, and another launch began that.
        if begun.0 == self.1 {
            drop(begun.1.take());
        }
    }
}

/// A begun worker. Whoever holds it owns it: it ends when this is dropped.
pub(crate) struct Claimed(Option<(Start, OwnedSemaphorePermit)>);

impl Claimed {
    /// The worker, if it runs the program of this pin and still waits. `None`
    /// lets the caller start one, which also says why this one did not.
    pub async fn ready(mut self, pin: &str) -> Option<Confined> {
        let (start, _place) = self.0.take()?;
        let (worker, made, ready) = start.await.ok()?.ok()?;
        let exit = worker.bridge().clone_exit_watch().await;
        let runs = exit.is_some_and(|exit| exit.borrow().is_none());
        if made == pin && runs && ready.elapsed() < WAITS {
            return Some(worker);
        }
        // Dropping a worker waits for its end.
        tokio::task::spawn_blocking(move || drop(worker));
        None
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        // Without a runtime this process is ending, and its workers with it.
        let runtime = tokio::runtime::Handle::try_current();
        if let (Some((start, place)), Ok(runtime)) = (self.0.take(), runtime) {
            runtime.spawn(async move {
                if let Ok(Ok((worker, ..))) = start.await {
                    tokio::task::spawn_blocking(move || drop((worker, place)));
                }
            });
        }
    }
}

impl Begun {
    fn lock(&self) -> MutexGuard<'_, (u64, Option<Claimed>)> {
        self.last.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn begin(
        self: &Arc<Self>,
        start: impl std::future::Future<Output = Result<(Confined, String)>> + Send + 'static,
    ) -> Option<Box<dyn Send + Sync>> {
        let place = self.place.clone().try_acquire_owned().ok()?;
        let start = tokio::spawn(async move {
            let (worker, pin) = start.await?;
            Ok((worker, pin, Instant::now()))
        });
        let mut begun = self.lock();
        begun.0 += 1;
        begun.1 = Some(Claimed(Some((start, place))));
        Some(Box::new(Held(self.clone(), begun.0)))
    }

    /// The begun worker, for an app that has passed its checks.
    pub fn claim(&self) -> Option<Claimed> {
        self.lock().1.take()
    }

    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub fn waits(&self) -> bool {
        self.lock().1.is_some()
    }
}
