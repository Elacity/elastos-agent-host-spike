//! The talk with a wallet on a phone, from the square code to the last answer.
//!
//! Written from the public WalletConnect specification
//! (<https://github.com/WalletConnect/walletconnect-specs>, protocol version 2).
//! Nothing here opens a connection, reads a clock or writes a file. [`Talk`]
//! takes one text frame of the relay service and gives back a [`Step`]: what
//! happened, and which frames have to go out. Its owner has the line, the time
//! and the place where the state is kept.
//!
//! The order for the owner, after every call that returns a [`Step`]:
//! 1. keep [`Talk::save`] under the lock of Home,
//! 2. act on `events`,
//! 3. send `frames`.
//!
//! The receipt for a delivered message is one of the frames. Sent too early,
//! the relay service forgets a message that Home could still lose.
//!
//! The relay service is not trusted. It can hold back, repeat and reorder
//! messages. It cannot read one or change one.
//!
//! The phone's program is not trusted either. An answer here has the right form
//! and belongs to its question, and that is all. Whoever uses a signature checks
//! first that the asked address made it for the asked words. A hash says what the
//! phone reports; only the chain says what was paid.

#![forbid(unsafe_code)]

mod approved;
mod relay;
mod saved;
mod seal;
mod sign_in;
#[cfg(any(test, feature = "test-fixtures"))]
#[path = "tests/stand_in.rs"]
pub mod stand_in;
mod talk;
#[cfg(test)]
mod tests;

pub use approved::Account;
pub use talk::Talk;

use std::time::Instant;
use zeroize::Zeroizing;

/// The largest text frame in either direction. Home's line has the same limit.
pub const MAX_FRAME: usize = 64 * 1024;

/// The moment of a call. Waiting ends when either clock says so: the clock of
/// the day can be put back, and the steady one stops while the computer sleeps.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// Seconds since 1970, by the clock of the day.
    pub unix: u64,
    pub steady: Instant,
}

/// How Home introduces itself. The phone shows these words.
#[derive(Clone, Debug)]
pub struct HomeCard {
    pub name: String,
    pub description: String,
    pub url: String,
}

/// What the square code holds. Whoever reads it can answer in the place of the
/// person's phone, so it is wiped after use and never printed.
pub struct PairingCode(pub(crate) Zeroizing<String>);

impl PairingCode {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingCode(..)")
    }
}

/// The number of one question to the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AskId(pub u64);

/// One question to the phone. Home asks it once.
#[derive(Clone, Debug)]
pub struct Ask {
    pub chain: u64,
    /// The address that signs or pays.
    pub address: String,
    pub what: What,
    /// How long the person has for the answer, in seconds: 300 to 604,800.
    pub seconds: u64,
}

#[derive(Clone, Debug)]
pub enum What {
    /// Words to sign (`personal_sign`).
    Words(Vec<u8>),
    /// A payment to sign and send (`eth_sendTransaction`), as the fields of the
    /// transaction in hex.
    Payment(serde_json::Map<String, serde_json::Value>),
}

/// A question that has no answer yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub id: AskId,
    /// The relay service says that it has the question. The phone may have it
    /// also without that.
    pub relay_has_it: bool,
    /// A payment whose time is over. If the phone tells its hash within a day,
    /// Home still says so.
    pub late: bool,
}

/// Where the talk is. Each `until` is in seconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    None,
    CodeShown {
        until: u64,
    },
    /// The phone said yes and has not said yet what it allows.
    Settling {
        until: u64,
    },
    Connected {
        until: u64,
    },
}

/// The connection that stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The name that the wallet gives itself. It proves nothing.
    pub phone: String,
    /// Only what Home asked for and the phone allowed, in the phone's order.
    pub accounts: Vec<Account>,
    /// Seconds since 1970.
    pub until: u64,
}

/// What happened, and what has to go out.
#[must_use = "keep the state, act on the events, then send the frames"]
#[derive(Debug, Default)]
pub struct Step {
    pub events: Vec<Event>,
    pub frames: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Connected(Connection),
    /// The square code led to no connection.
    NotConnected(Why),
    /// The phone changed what it allows, or for how long.
    Changed(Connection),
    /// The person chose another address on the phone. `None`: one that this
    /// connection does not have.
    AccountChosen(Option<String>),
    /// The same for the chain.
    ChainChosen(Option<u64>),
    Answer {
        id: AskId,
        /// It came after [`Event::NoAnswer`]. Only a payment has this, for one
        /// day: money that moved is told. A late signature is never handed out.
        late: bool,
        answer: Answer,
    },
    /// The time is over or the connection ended. Whether the phone signed or
    /// paid is not known.
    NoAnswer(AskId),
    Ended(End),
    /// The relay service refused something. This proves nothing about the phone.
    RelayRefused(Refused),
    /// A frame that changed nothing.
    Ignored(Ignored),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The person said no on the phone.
    Declined,
    /// The phone allowed nothing that Home can use.
    NothingAllowed,
    /// The phone's answer cannot be used.
    Unusable,
    /// Nobody finished it in time.
    TimeOver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Hex digits. Nobody has looked yet at who signed what.
    Signature(String),
    /// The hash under which the phone says that it sent the payment. It proves
    /// neither that it did nor what it paid.
    Paid(String),
    /// The person said no on the phone. Only this is a no.
    Declined,
    /// The phone reports an error. It does not say that nothing was sent.
    Failed(i64),
    /// Nobody can read the answer. The question stays open for a readable one.
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    ByHome,
    ByPhone,
    TimeOver,
    /// The phone sent more messages than one connection may.
    TooManyMessages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Home will hear nothing on this line. Open a new one.
    Listening,
    Sending(Option<AskId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ignored {
    /// No frame of the relay service that Home knows.
    UnknownFrame,
    /// For a code or a connection that is over.
    NotOurs,
    /// The seal does not hold: a changed byte, or another key.
    BrokenSeal,
    /// Sealed rightly, and no message that Home knows.
    UnknownMessage,
    /// Heard before.
    Repeated,
    /// No reply could be made: the computer gave no random number.
    NoRandom,
}

/// Why a call did nothing. Nothing was used up and nothing went out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    LineClosed,
    NoConnection,
    AlreadyConnected,
    /// The phone did not allow this address on this chain.
    AddressNotAllowed,
    /// The phone allowed the address, but not this kind of question.
    KindNotAllowed,
    TooLarge,
    TooManyOpen,
    /// What the caller gave cannot be used.
    BadInput(&'static str),
    NoRandom,
    /// The kept state cannot be read. That is not the same as no connection.
    SavedUnreadable,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LineClosed => "the line to the relay service is closed",
            Self::NoConnection => "no wallet is connected",
            Self::AlreadyConnected => "a wallet is connected already",
            Self::AddressNotAllowed => "the phone did not allow this address on this chain",
            Self::KindNotAllowed => "the phone did not allow this kind of question",
            Self::TooLarge => "the question is too large for one frame",
            Self::TooManyOpen => "too many questions wait for an answer",
            Self::BadInput(what) => return write!(f, "{what} cannot be used"),
            Self::NoRandom => "the computer gave no random number",
            Self::SavedUnreadable => "the kept state of the connection cannot be read",
        })
    }
}

impl std::error::Error for Refusal {}
