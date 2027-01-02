//! Goods that last: an app built today runs unchanged on every later Home.
//!
//! `elastos/goods/<version>/` is a shelf. It holds real apps as their makers
//! signed them, and beside each app a [`tape`]: what Home told it once and what
//! it answered. [`player`] plays the tape on the engine that runs apps in this
//! version and compares every line. [`rule`] holds this version to the
//! interfaces and limits that were frozen with the shelf.
//!
//! See docs/LASTING_GOODS.md.

pub mod player;
pub mod rule;
pub mod shelf;
pub mod tape;
mod wire;

/// The shelf that was frozen with ElastOS 3.0.
pub fn shelf_3_0() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../goods/3.0")
}
