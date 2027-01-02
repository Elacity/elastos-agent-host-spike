//! Two Shelves: your books, and what they have in common with a friend's.
//!
//! The shelf is a file in your own Documents. One switch, off in a new shelf,
//! decides whether anything is compared: see [`app::Shelves::on`]. With it on,
//! the open books go to one friend, the friend's come here, and a module that
//! another maker made finds the links. [`home`] is the only file that knows how
//! to call Home; everything else runs and is tested without it.

pub mod app;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod friend;
#[cfg(target_arch = "wasm32")]
mod home;
pub mod links;
pub mod maker;
pub mod page;
pub mod shelf;
