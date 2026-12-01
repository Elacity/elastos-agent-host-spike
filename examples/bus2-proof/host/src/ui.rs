//! Typed document validation and image grant bookkeeping.

mod document;
pub use document::*;
pub use elastos_frame_rules::{is_image, MAX_REVOKED};

use crate::HostState;

pub fn note_read(state: &mut HostState, id: &str, bytes: &[u8]) {
    state.seen_image.insert(id.to_string(), is_image(bytes));
}

pub fn revoke(state: &mut HostState, id: &str) {
    state.grants.retain(|grant| grant.id != id);
    state.seen_image.remove(id);
    elastos_frame_rules::push_revoke(&mut state.revoked, &mut state.dropped, id);
}
