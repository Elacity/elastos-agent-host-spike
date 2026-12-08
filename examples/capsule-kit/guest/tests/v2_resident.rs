use capsule_kit_guest::v2::resident::{run, Ended, Events, Flow, Resident};
use capsule_kit_guest::v2::BusError;
use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// The proof host's default grace period after it closes the events stream.
const GRACE: Duration = Duration::from_millis(300);

/// Events the host sent, then the close; `then_wait` keeps the stream open.
struct Fake {
    events: Vec<&'static str>,
    then_wait: bool,
}
impl Events for Fake {
    type Event = &'static str;
    async fn next(&mut self) -> Option<&'static str> {
        if self.events.is_empty() && self.then_wait {
            std::future::pending::<()>().await;
        }
        (!self.events.is_empty()).then(|| self.events.remove(0))
    }
}

#[derive(Default)]
struct Counted {
    handled: Vec<&'static str>,
    cleanups: Rc<Cell<u32>>,
}
impl Resident for Counted {
    type Event = &'static str;
    async fn handle(&mut self, event: &'static str) -> Result<Flow, BusError> {
        self.handled.push(event);
        match event {
            "return-now" => Ok(Flow::Return),
            "fail" => Err(BusError::Conflict("the selected object changed".into())),
            "wait" => std::future::pending().await,
            _ => Ok(Flow::Continue),
        }
    }
    fn cleanup(&mut self) {
        self.cleanups.set(self.cleanups.get() + 1);
    }
}

fn fake(events: &[&'static str]) -> Fake {
    Fake {
        events: events.to_vec(),
        then_wait: false,
    }
}

fn poll<T>(future: std::pin::Pin<&mut impl Future<Output = T>>) -> Poll<T> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

// Acceptance: Stream close runs cleanup exactly once and returns within the grace period
#[test]
fn stream_close_runs_cleanup_exactly_once_and_returns_within_the_grace_period() {
    let mut resident = Counted::default();
    let started = Instant::now();
    let ended = {
        let mut future = std::pin::pin!(run(fake(&["hi", "abc"]), &mut resident));
        // Nothing is awaited after the close: the first poll already returns.
        match poll(future.as_mut()) {
            Poll::Ready(ended) => ended,
            Poll::Pending => panic!("the loop must return once the stream closes"),
        }
    };
    assert!(started.elapsed() < GRACE, "{:?}", started.elapsed());
    assert_eq!(ended, Ok(Ended::Closed));
    assert_eq!(resident.handled, ["hi", "abc"]);
    assert_eq!(resident.cleanups.get(), 1);
    drop(resident);
}

#[test]
fn a_handler_error_runs_cleanup_once_and_keeps_the_error() {
    let mut resident = Counted::default();
    let ended = poll(std::pin::pin!(run(fake(&["fail", "never"]), &mut resident)));
    assert_eq!(
        ended,
        Poll::Ready(Err(BusError::Conflict(
            "the selected object changed".into()
        )))
    );
    assert_eq!(resident.handled, ["fail"]);
    assert_eq!(resident.cleanups.get(), 1);
}

#[test]
fn an_early_return_runs_cleanup_once() {
    let mut resident = Counted::default();
    let ended = poll(std::pin::pin!(run(
        fake(&["return-now", "never"]),
        &mut resident
    )));
    assert_eq!(ended, Poll::Ready(Ok(Ended::Returned)));
    assert_eq!(resident.handled, ["return-now"]);
    assert_eq!(resident.cleanups.get(), 1);
}

#[test]
fn a_cancelled_loop_runs_cleanup_once_whatever_it_was_waiting_for() {
    for (events, then_wait) in [(&["hi"][..], true), (&["wait"][..], false)] {
        let mut resident = Counted::default();
        let cleanups = resident.cleanups.clone();
        {
            let future = std::pin::pin!(run(
                Fake {
                    events: events.to_vec(),
                    then_wait
                },
                &mut resident
            ));
            assert!(poll(future).is_pending());
            assert_eq!(cleanups.get(), 0);
            // The host cancels: the loop is dropped while it waits.
        }
        assert_eq!(cleanups.get(), 1);
        assert_eq!(resident.handled, events);
    }
}
