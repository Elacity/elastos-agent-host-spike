//! One test subscriber that another thread cannot switch off.
//!
//! tracing-core stores one interest value per callsite for the whole process.
//! While a single dispatcher is registered, a thread with no subscriber can
//! cache that callsite as never, and the listening thread then drops the event.
//! A second dispatcher keeps the decision on the thread that is listening.
//! Rebuilding the cache applies that decision to callsites already cached.
//!
//! `elastos-server` and `elastos-runtime` each compile this text. `#[cfg(test)]`
//! is not visible across crates, and the core counter refuses a `#[path]`
//! that leaves the crate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Field order is drop order. The thread-local guard drops first, then the
/// listening dispatcher, and the second dispatcher last.
#[must_use = "the captured events stop when this guard drops"]
pub(crate) struct IsolatedTestSubscriber {
    _local: Option<tracing::dispatcher::DefaultGuard>,
    dispatch: tracing::Dispatch,
    _second: tracing::Dispatch,
}

impl IsolatedTestSubscriber {
    /// The subscriber follows a spawned task. This thread's default is unchanged,
    /// because a thread-local subscriber does not move onto another worker.
    pub(crate) fn carried(subscriber: impl tracing::Subscriber + Send + Sync + 'static) -> Self {
        open(subscriber, false)
    }

    pub(crate) fn dispatch(&self) -> tracing::Dispatch {
        self.dispatch.clone()
    }
}

/// Install `subscriber` on this thread and keep a second dispatcher registered.
pub(crate) fn with_isolated_test_subscriber(
    subscriber: impl tracing::Subscriber + Send + Sync + 'static,
) -> IsolatedTestSubscriber {
    open(subscriber, true)
}

fn open(
    subscriber: impl tracing::Subscriber + Send + Sync + 'static,
    on_thread: bool,
) -> IsolatedTestSubscriber {
    let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let dispatch = tracing::Dispatch::new(subscriber);
    let local = on_thread.then(|| tracing::dispatcher::set_default(&dispatch));
    tracing::callsite::rebuild_interest_cache();
    IsolatedTestSubscriber {
        _local: local,
        dispatch,
        _second: second,
    }
}

struct Flag(Arc<AtomicBool>);

impl tracing::Subscriber for Flag {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, _event: &tracing::Event<'_>) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

#[test]
fn with_isolated_test_subscriber_records_on_this_thread() {
    let seen = Arc::new(AtomicBool::new(false));
    let _guard = with_isolated_test_subscriber(Flag(Arc::clone(&seen)));
    tracing::info!("isolated subscriber recorded");
    assert!(seen.load(Ordering::SeqCst));
}

#[test]
fn carried_subscriber_records_on_its_dispatch() {
    let seen = Arc::new(AtomicBool::new(false));
    let isolated = IsolatedTestSubscriber::carried(Flag(Arc::clone(&seen)));
    tracing::dispatcher::with_default(&isolated.dispatch(), || {
        tracing::info!("carried subscriber recorded");
    });
    assert!(seen.load(Ordering::SeqCst));
}
