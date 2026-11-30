//! Grant and text rules for one typed document. The Runtime and the proof host
//! both call these. This crate has no runtime, server, or wasmtime dependency.

pub const MAX_BLOCKS: usize = 32;
pub const MAX_SPANS: usize = 64;
pub const MAX_ITEMS: usize = 32;
pub const MAX_DEPTH: usize = 2;
pub const MAX_TEXT_BYTES: usize = 1000;
pub const MAX_DOCUMENT_BYTES: usize = 16 * 1024;
pub const MAX_ANSWER_BYTES: usize = 48 * 1024;
pub const MAX_REVOKED: usize = 32;
pub const MAX_QUOTE_PARAGRAPHS: usize = 32;

pub const CONTROL: &str = "a text has a control character other than newline or tab";
/// The refusal of a document whose encoded answer is over [`MAX_ANSWER_BYTES`].
pub const ANSWER_DOES_NOT_FIT: &str = "the answer does not fit";

pub fn control_refusal(text: &str) -> Option<&'static str> {
    text.chars()
        .any(|ch| (ch as u32) < 0x20 && ch != '\n' && ch != '\t')
        .then_some(CONTROL)
}

pub fn is_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP")
}

pub struct ImageGrant<'a> {
    pub resource: &'a str,
    pub read: bool,
    pub image: bool,
    pub expires_at_ms: Option<u64>,
}

pub enum Refusal {
    Invalid(&'static str),
    Denied(String),
}

pub fn forget(revoked: &mut Vec<String>, dropped: &mut Vec<String>, id: &str) {
    revoked.retain(|kept| kept != id);
    dropped.retain(|kept| kept != id);
}

pub fn push_revoke(revoked: &mut Vec<String>, dropped: &mut Vec<String>, id: &str) {
    if revoked.iter().any(|kept| kept == id) {
        return;
    }
    if revoked.len() == MAX_REVOKED {
        let old = revoked.remove(0);
        if dropped.len() == MAX_REVOKED {
            dropped.remove(0);
        }
        dropped.push(old);
    }
    revoked.push(id.to_string());
}

/// Empty id, revoked, dropped, missing, not a read, expired, or not an image.
pub fn image_refusal(
    id: &str,
    revoked: &[String],
    dropped: &[String],
    held: Option<ImageGrant<'_>>,
    now_ms: u64,
) -> Option<Refusal> {
    if id.is_empty() {
        return Some(Refusal::Invalid("an image names a grant"));
    }
    if revoked.iter().any(|kept| kept == id) {
        return Some(Refusal::Denied(format!("{id} was revoked")));
    }
    if dropped.iter().any(|kept| kept == id) {
        return Some(Refusal::Denied(format!(
            "{id} is not among the {MAX_REVOKED}"
        )));
    }
    let Some(held) = held else {
        return Some(Refusal::Denied(format!(
            "{id} is not a grant this guest holds"
        )));
    };
    if !held.read {
        return Some(Refusal::Denied(format!("{id} does not allow read")));
    }
    if held.expires_at_ms.is_some_and(|at| now_ms >= at) {
        return Some(Refusal::Denied(format!("{id} expired")));
    }
    if !held.image {
        return Some(Refusal::Denied(format!(
            "{} is not an image",
            held.resource
        )));
    }
    None
}

/// A read of a grant that was revoked, dropped, or has passed its own expiry.
/// A grant with no expiry is not refused here.
pub fn read_refusal(
    id: &str,
    revoked: &[String],
    dropped: &[String],
    expires_at_ms: Option<u64>,
    now_ms: u64,
) -> Option<String> {
    if revoked.iter().any(|kept| kept == id) {
        return Some(format!("{id} was revoked"));
    }
    if dropped.iter().any(|kept| kept == id) {
        return Some(format!("{id} is not among the {MAX_REVOKED}"));
    }
    if expires_at_ms.is_some_and(|at| now_ms >= at) {
        return Some(format!("{id} expired"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_id_is_refused_even_when_a_stale_book_still_holds_it() {
        let revoked = vec!["gone".to_string()];
        let dropped = vec!["old".to_string()];
        let held = ImageGrant {
            resource: "localhost://photo",
            read: true,
            image: true,
            expires_at_ms: None,
        };
        assert!(matches!(
            &image_refusal("old", &revoked, &dropped, Some(held), 0),
            Some(Refusal::Denied(text)) if text.contains("not among the 32")
        ));
    }
}
