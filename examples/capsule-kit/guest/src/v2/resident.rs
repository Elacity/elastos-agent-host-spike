//! A resident guest's loop: it handles events until the host closes the
//! events stream, then runs its cleanup once and returns.
//!
//! The cleanup runs once when `run` returns (the close, an early return, or
//! a handler's error) and once if the guest's own code drops the `run`
//! future while it waits. It is synchronous, so nothing is awaited between
//! the close and the return, and the grace period after the close is spent
//! only on the guest's own code after `run`.
//!
//! Nothing is promised when the guest stops without either: a trap (a panic
//! in a `panic = "abort"` guest) or the host cancelling the guest after its
//! grace period. That cancel drops the guest's whole store; the proof host
//! records the run as cancelled-after-grace.

use super::BusError;
use std::future::Future;

/// A guest's events stream, over its own generated stream type. `None` means
/// the host closed it.
pub trait Events {
    type Event;
    fn next(&mut self) -> impl Future<Output = Option<Self::Event>>;
}

/// What a handled event asks of the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Wait for the next event.
    Continue,
    /// Return now, before the host closes the stream.
    Return,
}

/// How `run` ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The host closed the events stream.
    Closed,
    /// A handler asked to return first.
    Returned,
}

/// A resident guest's work for each event, and its one cleanup.
pub trait Resident {
    type Event;
    fn handle(&mut self, event: Self::Event) -> impl Future<Output = Result<Flow, BusError>>;
    /// Releases what the session kept. `run` calls it once when it returns,
    /// or once if its future is dropped while it waits. Nothing is promised
    /// on a trap or when the host cancels the guest after its grace period.
    fn cleanup(&mut self);
}

/// Calls the cleanup when dropped: once when `run` returns, or once when its
/// future is dropped while it waits.
struct Cleanup<'a, R: Resident>(&'a mut R);

impl<R: Resident> Drop for Cleanup<'_, R> {
    fn drop(&mut self) {
        self.0.cleanup();
    }
}

/// Handles each event in order until the stream closes, a handler returns
/// `Flow::Return`, or a handler fails; a failure is returned as it came.
pub async fn run<E, R>(mut events: E, resident: &mut R) -> Result<Ended, BusError>
where
    E: Events,
    R: Resident<Event = E::Event>,
{
    let session = Cleanup(resident);
    while let Some(event) = events.next().await {
        if session.0.handle(event).await? == Flow::Return {
            return Ok(Ended::Returned);
        }
    }
    Ok(Ended::Closed)
}
