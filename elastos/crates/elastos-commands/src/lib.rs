//! Home's side of the command set for people. `docs/COMMAND_SET.md` says what
//! the set is; `elastos_common::command_set` has its words.
//!
//! ```text
//! app ── commands, events ──▶ Switchboard ── signals ──▶ Module ──▶ the other Home
//!     ── media ────────────▶             ── frames ───▶
//! ```
//!
//! [`Switchboard`] is Home's dispatch. It holds every call, message and stream
//! of the people of one Home, applies the same rules whatever carries them, and
//! hands each to the module that the owner chose for that service. A [`Module`]
//! brings signals and frames from one person's Home to another's. It is told no
//! more than that, and an app never hears of it.
//!
//! [`SameComputer`] is the stand-in module: it joins Homes on one computer.

use std::future::Future;
use std::pin::Pin;
use std::sync::Weak;

use elastos_common::command_set::{CommandError, Frame, Service};
use serde::{Deserialize, Serialize};

#[cfg(unix)]
mod same_computer;
mod switchboard;

#[cfg(unix)]
pub use same_computer::SameComputer;
pub use switchboard::{Caller, Limits, Switchboard};

/// What one Home says to another about a command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Signal {
    Message {
        id: String,
        service: Service,
        subject: Option<String>,
        body: String,
        attachments: Vec<String>,
        answers: Option<String>,
    },
    /// An app of the recipient is finished with the message.
    Read {
        id: String,
    },
    Ring {
        session: String,
        service: Service,
        camera: bool,
        microphone: bool,
    },
    Answer {
        session: String,
        camera: bool,
        microphone: bool,
    },
    ShareScreen {
        session: String,
    },
    End {
        session: String,
        why: Option<CommandError>,
    },
    Subscribe {
        session: String,
        channel: String,
    },
    Pause {
        session: String,
    },
    Seek {
        session: String,
        position: u64,
    },
}

/// What a module knows about a signal it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carried {
    /// The other Home has it and took it.
    Arrived,
    /// It left, and nobody has said more.
    OnItsWay,
}

pub type Carrying<'a> = Pin<Box<dyn Future<Output = Result<Carried, CommandError>> + Send + 'a>>;

/// What a Carrier does for Home. A module says why something failed with the
/// one list of errors; anything more exact it can write to Home's log.
pub trait Module: Send + Sync {
    /// Take what comes for this person of this Home, and give it to `home`.
    fn here(&self, person: &str, home: Weak<dyn Receiver>) -> Result<(), CommandError>;
    /// Whether this person can be reached through it now.
    fn online(&self, person: &str) -> bool;
    fn away(&self, person: &str);
    fn signal<'a>(&'a self, from: &'a str, to: &'a str, signal: Signal) -> Carrying<'a>;
    /// A way for frames from `from` to `to`, beside the signals. The module
    /// says [`Receiver::lost`] at both ends when it breaks.
    fn open(&self, from: &str, to: &str, session: &str);
    /// Never waits. A frame that has no room is lost.
    fn frame(&self, from: &str, to: &str, session: &str, frame: &Frame);
    /// Everything given to [`Module::frame`] before may still arrive.
    fn close(&self, from: &str, to: &str, session: &str);
    /// Ends every way between the two at once, in both directions, with what is
    /// still in line. The other end hears [`Receiver::lost`]. Used when a signal
    /// would no longer be taken.
    fn cut(&self, me: &str, other: &str);
}

/// What Home does with what a module brings. The module has proof that `from`
/// sent it: see [`People`].
pub trait Receiver: Send + Sync {
    fn signal(&self, from: &str, to: &str, signal: Signal) -> Result<(), CommandError>;
    fn frame(&self, from: &str, to: &str, session: &str, frame: Frame);
    /// The way for frames of this session broke.
    fn lost(&self, me: &str, other: &str, session: &str);
}

/// What Home knows about people. A module gets no key: it asks Home to sign
/// and to check.
pub trait People: Send + Sync {
    /// `me` is a person of this Home, and `other` is one of their contacts now.
    fn know_each_other(&self, me: &str, other: &str) -> bool;
    fn sign(&self, me: &str, words: &[u8]) -> Option<String>;
    /// Whether the Home of `other`, as `me` knows it, signed these words.
    fn signed_by(&self, me: &str, other: &str, words: &[u8], signature: &str) -> bool;
}
