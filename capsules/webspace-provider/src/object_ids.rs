//! What an object of a Space is called, and whether it is still the one that a
//! caller looked at. Every save gives a new id, so a later object with the same
//! name has another one.

use super::*;

impl ProviderState {
    /// Why a change must not begin: somebody else was at this place since the
    /// caller looked. One request is done after the other, so what is true here
    /// is still true when the change is made.
    pub(super) fn refusal_for_a_late_look(
        &self,
        path: &str,
        create_only: bool,
        if_object: Option<&str>,
    ) -> Option<Response> {
        if create_only {
            // A path that cannot be written to is refused by the change itself.
            let (record, parts) = self.mutable_mount_for_path(path).ok()?;
            let refs = parts.iter().map(String::as_str).collect::<Vec<_>>();
            if self.exact_object(&record.moniker, &refs).is_some()
                || self.exact_index_entry(&record.moniker, &refs).is_some()
                || self.has_object_children(&record.moniker, &refs)
                || self.has_index_children(&record.moniker, &refs)
            {
                return Some(error("name_taken", format!("{path} is there already")));
            }
        }
        let expected = if_object?;
        let there = resolve_path(self, path).and_then(handle_from_resolved_path);
        if there.is_ok_and(|handle| handle.object_id == expected) {
            return None;
        }
        Some(error(
            "stale_object",
            format!("{path} is not the same any more"),
        ))
    }
}

pub(super) fn stable_hex(input: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub(super) fn object_id_for(handle: &WebSpaceHandle) -> String {
    format!(
        "object:webspace:{}",
        stable_hex(handle.target_uri.as_deref().unwrap_or(&handle.handle_uri))
    )
}

pub(super) fn head_id_for(handle_uri: &str) -> String {
    format!("head:webspace:{}", stable_hex(handle_uri))
}

pub(super) fn revision_for(handle: &WebSpaceHandle, updated_at: u64) -> String {
    format!(
        "rev:webspace:{}",
        stable_hex(&format!(
            "{}:{}:{}:{}",
            handle.handle_uri,
            handle.target_uri.as_deref().unwrap_or(""),
            handle.resolver,
            updated_at
        ))
    )
}

/// Each save makes another object, also one with the same content in the same
/// second. No clock and no content decides that, so a new name is drawn.
pub(super) fn new_object_revision() -> String {
    use std::hash::{BuildHasher, Hasher};
    let drawn = std::collections::hash_map::RandomState::new();
    format!("rev:webspace-object:{:016x}", drawn.build_hasher().finish())
}
