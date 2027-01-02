//! Elastos Numbers: a short number for a person, like a phone number.
//!
//! First version for review; Home uses it only when its owner turns it on. What it is and what is
//! open: `docs/ELASTOS_NUMBERS.md`. This crate has no files, no clock and no connection: Home gives
//! it the time, the random bytes and the papers, and moves its questions and answers.
//!
//! - [`ElastosNumber`]: 8 or 12 digits, the last one a check digit, and the address
//!   `elastos://<service>:<number>`.
//! - [`Said`]: one thing that a person's device says to a book, signed by the device, with the
//!   signed Profile that names the device.
//! - [`Card`]: this number belongs to this person, for so long. Its turn counts the changes.
//! - [`Book`]: which number belongs to whom, and where each person is now. An [`Issuer`] chooses
//!   the numbers and signs a [`Card`] for each. [`LocalIssuer`] is a stand-in.
//! - [`Authority`]: whom the asking Home takes a card from. One key, a [`Plan`] or a [`Record`].
//! - [`read_found`]: what the asking Home believes of an answer. It trusts the issuer for the
//!   number and the person's own Profile for the devices, and the keeper of the book for nothing.
//!   [`Found::follows`]: what even the issuer cannot say to a Home that knew the number before.

mod authority;
mod book;
mod number;
mod paper;

pub use authority::{Authority, Block, Plan, Record, Recorded};
pub use book::{
    from_wire, held_back, to_wire, Answer, Book, Issuer, LocalIssuer, Mine, Offer, Refused,
    PEOPLE_MAX,
};
pub use number::{BadNumber, ElastosNumber, NumberAddress};
pub use paper::{
    read_card, read_found, still_offered, Ask, Card, Found, Known, Line, Order, Profile,
    ProfileReader, Said, Signed, Signs, ASK_WINDOW_SECS, CARD_SECS, HERE_SECS,
};

/// A plain signed Profile for the tests and the example. Home reads its own.
#[cfg(test)]
#[path = "../examples/plain_profile/mod.rs"]
mod plain_profile;
#[cfg(test)]
mod tests;
