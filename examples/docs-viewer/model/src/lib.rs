//! The documents model, shared by the Bus v1 core and the Bus v2 guest.
//!
//! Pure logic, no I/O: it checks that bytes are text ([`text`]) and turns a
//! document into typed blocks ([`markdown`]). A block holds text only. There
//! is no HTML, no link target the surface could follow, and no image source:
//! a link keeps its label and shows its target as text, and an image becomes
//! the text `[image: alt]`. The surface draws blocks with `textContent`, so
//! nothing in a document can become markup or a request.

#[path = "../../../../elastos/crates/elastos-common/src/document_model/mod.rs"]
mod blocks;
pub use blocks::*;

/// Is this text: the capsule kit's check, shared with every guest.
pub use capsule_kit_guest::text;
