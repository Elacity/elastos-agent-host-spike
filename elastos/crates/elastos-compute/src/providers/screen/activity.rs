use super::*;

impl AppScreen {
    /// The person closed the first window. This waits until the app has dealt
    /// with that and asks what comes next, or until `limit`. `false` when the
    /// person came back meanwhile.
    pub async fn is_left(&self, limit: Duration) -> bool {
        self.wait_for_close(limit, false).await
    }

    /// A game keeps its window until it confirms that the last save succeeded.
    pub async fn confirmed_close(&self, limit: Duration) -> bool {
        if self.wait_for_close(limit, true).await {
            return true;
        }
        // Give the page a fresh view so it can report that it is still shown.
        let _ = self.show(|inner| {
            inner.newer();
            Ok(())
        });
        false
    }

    pub(super) async fn wait_for_close(&self, limit: Duration, needs_confirmation: bool) -> bool {
        let until = Instant::now() + limit;
        loop {
            let asks = self.asks.notified();
            tokio::pin!(asks);
            asks.as_mut().enable();
            {
                let inner = self.inner();
                if inner.closed || !inner.left || inner.is_settled() {
                    return inner.left
                        && !inner.closed
                        && (!needs_confirmation || inner.close_confirmed == Some(true));
                }
            }
            if tokio::time::timeout_at(until, asks).await.is_err() {
                return !needs_confirmation && self.inner().left;
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner().closed
    }

    pub(super) async fn next_events(&self, wait_ms: u32) -> Answered<Vec<(u64, Event)>> {
        let until = Instant::now() + Duration::from_millis(u64::from(wait_ms));
        loop {
            let heard = self.heard.notified();
            tokio::pin!(heard);
            heard.as_mut().enable();
            {
                let mut inner = self.inner();
                if inner.closed {
                    return Err(closed());
                }
                let waited = !inner.events.is_empty();
                let events = inner.take_events();
                inner.asks = events.is_empty();
                self.asks.notify_waiters();
                if waited || wait_ms == 0 {
                    drop(inner);
                    // Home may have something to say about one of them.
                    self.show(|_| Ok(()))?;
                    if !events.is_empty() || wait_ms == 0 {
                        return Ok(events);
                    }
                }
            }
            if tokio::time::timeout_at(until, heard).await.is_err() {
                return Ok(Vec::new());
            }
        }
    }

    /// Whether a person has this window in front of them.
    pub(super) fn is_looked_at(&self, window: u32) -> bool {
        let inner = self.inner();
        inner.is_watched()
            && inner
                .windows
                .get(&window)
                .is_some_and(|it| it.shown.is_some())
    }

    /// Tells the worker how much the app may work now, when that changed.
    pub(super) fn settle_work(&self) {
        let work = {
            let inner = self.inner();
            match inner.is_watched() && inner.windows.values().any(|it| it.shown.is_some()) {
                false => Work::Hidden,
                true if self.media.moves() => Work::Moving,
                true => Work::Shown,
            }
        };
        self.work.send_if_modified(|known| {
            let other = *known != work;
            *known = work;
            other
        });
    }

    /// Whether a page that has seen `after` finds something new, or the end.
    pub fn is_newer(&self, after: u64) -> bool {
        let inner = self.inner();
        inner.closed || inner.revision > after
    }

    /// Waits until that is so. It counts as a look all the while, for an app
    /// that nobody looks at rests.
    pub async fn newer(&self, after: u64) {
        let Some(_look) = Looking::begin(self) else {
            return;
        };
        let mut revision = self.revision.subscribe();
        loop {
            revision.mark_unchanged();
            if self.is_newer(after) || revision.changed().await.is_err() {
                return;
            }
        }
    }
}
