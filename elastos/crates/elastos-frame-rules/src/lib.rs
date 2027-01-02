//! Grant and text rules for one typed document. The Runtime and the proof host
//! both call these. This crate has no runtime, server, or wasmtime dependency.

mod picture;
pub use picture::{gif_size, picture_measures_ok, picture_size, MAX_PICTURE_SIDE};

/// The larger screen, `elastos:ui@0.3`. What stands in this file is 0.2.
pub mod v3;

pub const MAX_BUTTONS: usize = 8;
pub const MAX_ACTION_BYTES: usize = 64;

pub const MAX_BLOCKS: usize = 32;
pub const MAX_SPANS: usize = 64;
pub const MAX_ITEMS: usize = 32;
pub const MAX_DEPTH: usize = 2;
pub const MAX_TEXT_BYTES: usize = 1000;
pub const MAX_DOCUMENT_BYTES: usize = 16 * 1024;
pub const MAX_ANSWER_BYTES: usize = 48 * 1024;
/// The largest picture Home shows for an app. In base64 it takes 16 KiB of the
/// answer above. A normal photo is larger.
pub const MAX_PICTURE_BYTES: usize = 12 * 1024;
pub const MAX_REVOKED: usize = 32;
pub const MAX_QUOTE_PARAGRAPHS: usize = 32;
pub const MAX_ROWS: usize = 32;
pub const MAX_COLUMNS: usize = 8;
pub const MAX_OPTIONS: usize = 16;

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

/// An action is a bounded, nonempty identifier, unique within its frame.
pub fn action_refusal(action: &str) -> Option<&'static str> {
    (action.is_empty()
        || action.len() > MAX_ACTION_BYTES
        || !action
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || b"._-".contains(&ch)))
    .then_some("an action has 1 to 64 bytes from [a-z0-9._-]")
}

/// Checks an input against the stored frame while its owner holds the frame lock.
pub fn input_refusal(
    revision: u64,
    current: u64,
    declared: bool,
    disabled: bool,
    consumed: bool,
    control: &str,
) -> Option<&'static str> {
    if revision != current {
        return Some("the frame revision is stale");
    }
    if !declared {
        return Some("the frame does not declare this action");
    }
    if disabled {
        return Some(match control {
            "composer" => "the composer is disabled",
            "choice" => "the choice is disabled",
            _ => "the button is disabled",
        });
    }
    if consumed {
        return Some(match control {
            "composer" => "the composer already submitted",
            "choice" => "the choice already changed",
            _ => "the button was already pressed",
        });
    }
    None
}

/// A button needs a held, unexpired grant when it declares one.
/// This checks grant ownership, without conferring an operation's authority.
pub fn grant_refusal(
    id: &str,
    revoked: &[String],
    dropped: &[String],
    held: Option<ImageGrant<'_>>,
    now_ms: u64,
) -> Option<Refusal> {
    if id.is_empty() {
        return Some(Refusal::Invalid("a control names a grant"));
    }
    if let Some(why) = read_refusal(
        id,
        revoked,
        dropped,
        held.as_ref().and_then(|g| g.expires_at_ms),
        now_ms,
    ) {
        return Some(Refusal::Denied(why));
    }
    if held.is_none() {
        return Some(Refusal::Denied(format!(
            "{id} is not a grant this guest holds"
        )));
    }
    None
}

/// A picture additionally needs read authority and a completed image read.
pub fn image_refusal(
    id: &str,
    revoked: &[String],
    dropped: &[String],
    held: Option<ImageGrant<'_>>,
    now_ms: u64,
) -> Option<Refusal> {
    let copy = held.as_ref().map(|g| ImageGrant {
        resource: g.resource,
        read: g.read,
        image: g.image,
        expires_at_ms: g.expires_at_ms,
    });
    if let Some(why) = grant_refusal(id, revoked, dropped, copy, now_ms) {
        return Some(why);
    }
    let held = held.expect("a grant that passed");
    if !held.read {
        return Some(Refusal::Denied(format!("{id} does not allow read")));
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

    #[test]
    fn capsule_os_crate_is_in_workspace_and_shares_table_limits() {
        let workspace = include_str!("../../../Cargo.toml");
        let rules = include_str!("lib.rs");
        let member = format!("\"{}\",", ["crates", "elastos-capsule-os"].join("/"));
        assert!(
            workspace.lines().any(|line| line.trim() == member),
            "missing workspace member {member}"
        );
        for (name, value) in [
            ("MAX_ROWS", 32_usize),
            ("MAX_COLUMNS", 8_usize),
            ("MAX_OPTIONS", 16_usize),
        ] {
            let declared = format!("pub const {name}: usize = {value};");
            assert!(
                rules.lines().any(|line| line.trim() == declared),
                "missing {declared}"
            );
        }
    }
}
