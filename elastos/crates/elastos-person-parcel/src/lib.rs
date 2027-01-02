//! A person's things on the way from one Home to another.
//!
//! The Home that a person leaves makes a [`List`]: every folder and file, with
//! the SHA-256 of each file and of each piece of it. The Home they go to asks
//! for the list and then for the pieces, one after the other, and keeps what it
//! has. A break costs at most the piece that was on its way.
//!
//! Every piece is sealed with a key that only the [`MoveCode`] gives. The person
//! carries that code from one Home to the other. What passes a piece on can
//! neither read it nor put another one in its place.
//!
//! This crate knows files, pieces and checks. It does not know who a person is,
//! what a Home may give away, or how two Homes reach each other.
#![cfg(unix)]

mod code;
mod list;
mod pack;
mod place;
mod seal;
mod store;

pub use code::{MoveCode, ParcelId, Secret};
pub use list::{
    AppNote, FileEntry, Folder, Head, List, Place, Receipt, Stays, MAX_LIST_BYTES, PIECE_BYTES,
};
pub use pack::{changed_since, piece_of, Changing, Packer};
pub use place::{place, PlaceOf, SameName};
pub use seal::{Address, ParcelKeys, SEAL_BYTES};
pub use store::{NotThePiece, Store};

use sha2::{Digest, Sha256};

/// SHA-256 as 64 small hex digits, the one form in lists and file names here.
pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
