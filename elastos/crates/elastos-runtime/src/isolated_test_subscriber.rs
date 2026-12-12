//! One test subscriber that another thread cannot switch off.
//!
//! tracing-core stores one interest value per callsite for the whole process.
//! While a single dispatcher is registered, a thread with no subscriber can
//! cache that callsite as never, and the listening thread then drops the event.
//! A second dispatcher keeps the decision on the thread that is listening.
//! Rebuilding the cache applies that decision to callsites already cached.
//!
//! `elastos-server` compiles this file through `#[path]` under `#[cfg(test)]`.
//! `#[cfg(test)]` is not visible across crates. The core counter refuses a
//! `#[path]` that leaves this crate, so the text stays here.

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

fn on_a_subscriber_less_thread(log: fn()) {
    std::thread::spawn(log)
        .join()
        .expect("subscriber-less thread");
}

/// The process filter starts at OFF, so an event does not register its callsite
/// until a dispatcher has raised the filter. This dispatcher enables every
/// callsite and then drops. While one dispatcher is registered, the next event
/// on a subscriber-less thread caches that callsite as never.
fn open_interest_registration() {
    let raise = tracing::Dispatch::new(Flag(Arc::new(AtomicBool::new(false))));
    drop(raise);
}

fn cached_before_with_isolated() {
    tracing::info!("callsite cached before with_isolated_test_subscriber");
}

fn cached_after_with_isolated() {
    tracing::info!("callsite cached after with_isolated_test_subscriber");
}

fn cached_before_carried() {
    tracing::info!("callsite cached before carried subscriber");
}

fn cached_after_carried() {
    tracing::info!("callsite cached after carried subscriber");
}

fn assert_this_thread_records(seen: &AtomicBool, log: fn(), case: &str) {
    seen.store(false, Ordering::SeqCst);
    log();
    assert!(
        seen.load(Ordering::SeqCst),
        "listening thread dropped the {case} callsite"
    );
}

fn assert_dispatch_records(seen: &AtomicBool, dispatch: &tracing::Dispatch, log: fn(), case: &str) {
    seen.store(false, Ordering::SeqCst);
    tracing::dispatcher::with_default(dispatch, log);
    assert!(
        seen.load(Ordering::SeqCst),
        "carried dispatch dropped the {case} callsite"
    );
}

#[test]
fn with_isolated_test_subscriber_records_callsite_cached_without_a_subscriber() {
    open_interest_registration();
    on_a_subscriber_less_thread(cached_before_with_isolated);
    let seen = Arc::new(AtomicBool::new(false));
    let _guard = with_isolated_test_subscriber(Flag(Arc::clone(&seen)));
    on_a_subscriber_less_thread(cached_after_with_isolated);
    assert_this_thread_records(&seen, cached_before_with_isolated, "pre-cached");
    assert_this_thread_records(&seen, cached_after_with_isolated, "post-install");
}

#[test]
fn carried_subscriber_records_callsite_cached_without_a_subscriber() {
    open_interest_registration();
    on_a_subscriber_less_thread(cached_before_carried);
    let seen = Arc::new(AtomicBool::new(false));
    let isolated = IsolatedTestSubscriber::carried(Flag(Arc::clone(&seen)));
    on_a_subscriber_less_thread(cached_after_carried);
    let dispatch = isolated.dispatch();
    assert_dispatch_records(&seen, &dispatch, cached_before_carried, "pre-cached");
    assert_dispatch_records(&seen, &dispatch, cached_after_carried, "post-install");
}
