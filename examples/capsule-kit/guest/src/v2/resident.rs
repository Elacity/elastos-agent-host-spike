//! A resident guest's loop: it handles events until the host closes the
//! events stream, then runs its cleanup exactly once and returns.
//!
//! The cleanup runs however the loop ends: the close, an early return, an
//! error from a handler, or the loop being dropped while it waits (the host
//! cancelling it). It is synchronous, so nothing it does is awaited between
//! the close and the return, and the grace period after the close is spent
//! only on the guest's own code after `run`.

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
    /// Releases what the session kept. `run` calls it exactly once.
    fn cleanup(&mut self);
}

/// Calls the cleanup when dropped, which happens exactly once on every way
/// out of `run`, including the loop itself being dropped.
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
