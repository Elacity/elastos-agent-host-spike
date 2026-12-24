//! Typed UI document. The guest sends blocks. The host stores blocks.
//!
//! Guests send no document JSON, markup, media URLs, or raw media bytes.
//! A media surface names a grant. The host supplies bytes from its read.
//!
//! Bounds: 32 blocks, 64 spans, 32 list items, 32 quote paragraphs, depth 2,
//! 1000 text bytes in one string, 16 KiB of text and resource names in one
//! document. Depth 1 is the document. A list item's blocks are depth 2. A
//! list at depth 2 holds spans only. A text may contain newline and tab. Any
//! other C0 control is refused by name. A document that passes here fits the
//! 48 KiB answer. Tables (1 to 8 columns and up to 32 rows), cards and
//! status badges belong at the top level.
//!
//! A picture goes when the grant is revoked or the app stops. A token's own
//! expiry is honoured when it has one, and today's read grants have none.
//! An old bridge answer without `expires_at_ms` is a grant with no time limit.
//! The picture is a named empty place from the next frame read after either.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use elastos_common::localhost::canonicalize_resource_uri;
use elastos_common::worker_load::app::serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use PresentError::Invalid;

use super::component::{decode_b64, encode_b64};

pub use elastos_frame_rules::{
    is_image, MAX_ACTION_BYTES, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_BUTTONS, MAX_DEPTH,
    MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_QUOTE_PARAGRAPHS, MAX_SPANS, MAX_TEXT_BYTES,
};
use elastos_frame_rules::{MAX_COLUMNS, MAX_OPTIONS, MAX_ROWS};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub enum Span {
    Plain(String),
    Strong(String),
    Emphasis(String),
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub enum Item {
    Spans(Vec<Span>),
    Blocks(Vec<Block>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub enum Choice {
    Toggle(bool),
    Select {
        options: Vec<String>,
        selected: String,
    },
}

fn valid_options(options: impl Iterator<Item = impl AsRef<str>>, selected: &str) -> bool {
    let mut seen = HashSet::new();
    for option in options {
        let option = option.as_ref();
        if seen.len() == MAX_OPTIONS
            || elastos_frame_rules::action_refusal(option).is_some()
            || !seen.insert(option.to_owned())
        {
            return false;
        }
    }
    seen.contains(selected)
}

#[derive(Clone, Copy)]
pub enum InputKind {
    Press,
    Submit,
    Change,
    Picker,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub struct FrameControl {
    pub action: String,
    pub grant: Option<String>,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub struct Tab {
    pub spans: Vec<Span>,
    pub content: Vec<Span>,
    pub selection: Option<FrameControl>,
}

#[derive(Clone, Copy)]
pub enum ControlKind<'a> {
    Press,
    Submit,
    Tab,
    Confirm,
    Change(&'a Choice),
    Picker,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    Code {
        text: String,
    },
    Quote {
        paragraphs: Vec<Vec<Span>>,
    },
    List {
        ordered: bool,
        items: Vec<Item>,
    },
    Table(Vec<String>, Vec<Vec<String>>),
    Card(String, String),
    StatusBadge(String, String),
    Rule,
    Button {
        action: String,
        spans: Vec<Span>,
        grant: Option<String>,
        disabled: bool,
    },
    Composer {
        action: String,
        spans: Vec<Span>,
        grant: Option<String>,
        disabled: bool,
    },
    Choice {
        action: String,
        spans: Vec<Span>,
        grant: Option<String>,
        disabled: bool,
        state: Choice,
    },
    FilePickerIntent {
        action: String,
        spans: Vec<Span>,
        grant: Option<String>,
        disabled: bool,
    },
    Tabs {
        tabs: Vec<Tab>,
    },
    ModalConfirm {
        spans: Vec<Span>,
        prompt: Vec<Span>,
        control: FrameControl,
    },
    MediaSurface {
        grant: String,
        alt: String,
        /// Home fills in these two. An app's own process that names either one
        /// is refused.
        #[serde(skip)]
        resource: String,
        #[serde(skip)]
        media: Option<Media>,
    },
    Image {
        grant: String,
        alt: String,
        resource: String,
        empty: bool,
    },
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Block::Paragraph {
            spans: vec![Span::Plain(text.into())],
        }
    }

    pub fn image(grant: impl Into<String>, resource: impl Into<String>) -> Self {
        Block::Image {
            grant: grant.into(),
            alt: String::new(),
            resource: resource.into(),
            empty: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub revision: u64,
    pub nodes: Vec<Block>,
}

// One surface per frame.
const MAX_MEDIA_BYTES: usize = elastos_frame_rules::MAX_PICTURE_BYTES;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    mime: &'static str,
    /// Width and height from the file's framing. The page needs them to give
    /// the picture a place that fits.
    size: (u32, u32),
    bytes: std::sync::Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MediaRead {
    TooLarge,
    TooWide,
    Unsupported,
    Ready(Media),
}

fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

impl Frame {
    pub(super) fn has_live_media(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(node, Block::MediaSurface { media: Some(_), .. }))
    }
}

/// A guest holds at most this many grants. The oldest leaves. Leaving is not a revoke.
const MAX_HELD_GRANTS: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantBook {
    grants: Vec<HeldGrant>,
    revoked: Vec<String>,
    /// Ids no longer held: pushed out of `revoked`, or evicted from `grants`.
    dropped: Vec<String>,
    /// Set by [`GrantBook::clear`]. A later read or present stays denied.
    pub(crate) closed: bool,
    /// Bumped when every held grant is revoked together. An in-flight request
    /// captured the previous value and will not record its token.
    epoch: u64,
    /// The name the guest knows a shared file's grant by, and the grant. The
    /// grant itself spells out the person's folder and the file's name, so
    /// the guest never gets it. Kept after a revoke, which names it once more.
    picked: Vec<(String, String)>,
    /// A shared file made room for another grant. See [`GrantBook::take_let_go`].
    let_go: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldGrant {
    id: String,
    resource: String,
    actions: Vec<String>,
    /// What a finished read of this grant found: an image or not. `None`
    /// until a read finishes. Only a finished read decides the type, so a
    /// picture needs a read of image bytes first.
    image: Option<bool>,
    media: Option<MediaRead>,
    picked: bool,
    uses_left: Option<u32>,
    expires_at_ms: Option<u64>,
}

const SHARED_NAME: &str = "shared-file:";

/// What an app reads a shared file by, together with its grant.
pub(super) const SELECTION: &str = "localhost://picker/selection";

/// A new name for a shared file. It says nothing about the file.
pub(super) fn shared_name() -> String {
    format!("{SHARED_NAME}{}", uuid::Uuid::new_v4())
}

fn is_shared_name(grant: &str) -> bool {
    grant.starts_with(SHARED_NAME)
}

/// Unix wall time in milliseconds.
pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Picks a held grant only. The Runtime checks the grant it backs again.
fn grant_covers(pattern: &str, resource: &str) -> bool {
    use elastos_common::localhost::canonicalize_resource_uri as one_name;
    let (pattern, resource) = (one_name(pattern), one_name(resource));
    pattern == resource
        || (pattern.ends_with("/*") && resource.starts_with(&pattern[..pattern.len() - 1]))
}

impl GrantBook {
    /// Records a grant the host just gave. A closed book, or an id already
    /// revoked, is refused: a late hold must not undo that revoke.
    pub fn hold(&mut self, id: &str, resource: &str, action: &str) -> bool {
        self.hold_limited(id, resource, action, None, None)
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn testing_expire(&mut self, id: &str) {
        if let Some(held) = self.grants.iter_mut().find(|grant| grant.id == id) {
            held.expires_at_ms = Some(1);
        }
    }

    /// `uses_left` is the grant's remaining uses. `None` does not run out.
    /// `expires_at_ms` is the token's unix expiry in milliseconds. `None`
    /// does not expire. A second hold of a held id keeps the earlier of the
    /// two expiries, so a later answer cannot lengthen a grant.
    pub fn hold_limited(
        &mut self,
        id: &str,
        resource: &str,
        action: &str,
        uses_left: Option<u32>,
        expires_at_ms: Option<u64>,
    ) -> bool {
        if self.closed || self.revoked.iter().any(|kept| kept == id) {
            return false;
        }
        self.dropped.retain(|kept| kept != id);
        if let Some(held) = self.grants.iter_mut().find(|grant| grant.id == id) {
            held.expires_at_ms = match (held.expires_at_ms, expires_at_ms) {
                (Some(old), Some(new)) => Some(old.min(new)),
                (old, new) => old.or(new),
            };
            return true;
        }
        if self.grants.len() == MAX_HELD_GRANTS {
            let old = self.grants.remove(0);
            self.let_go |= old.picked;
            if self.dropped.len() == elastos_frame_rules::MAX_REVOKED {
                self.dropped.remove(0);
            }
            self.dropped.push(old.id);
        }
        self.grants.push(HeldGrant {
            id: id.to_string(),
            resource: resource.to_string(),
            actions: vec![action.to_string()],
            image: None,
            media: None,
            picked: false,
            uses_left,
            expires_at_ms,
        });
        true
    }

    /// Holds `token` for one shared file. The guest knows it as `name`.
    pub(super) fn hold_picked(&mut self, name: &str, token: &str, resource: &str) {
        if self.hold_limited(name, resource, "read", None, None) {
            if let Some(grant) = self.grants.iter_mut().find(|grant| grant.id == name) {
                grant.picked = true;
            }
            self.picked.push((name.to_string(), token.to_string()));
            // Names of files that made room, long enough to tell the guest.
            if self.picked.len() > 2 * MAX_HELD_GRANTS {
                self.picked.remove(0);
            }
        }
    }

    /// Whether a shared file made room since the last call. Its right has to
    /// end in the Runtime too.
    pub(super) fn take_let_go(&mut self) -> bool {
        std::mem::take(&mut self.let_go)
    }

    /// The Runtime's token for a grant the guest named.
    pub(super) fn token_of<'a>(&'a self, name: &'a str) -> &'a str {
        let known = self.picked.iter().find(|(known, _)| known == name);
        known.map_or(name, |(_, token)| token)
    }

    /// The guest's name for a grant. Only a shared file has one of its own.
    pub(super) fn name_of<'a>(&'a self, token: &'a str) -> &'a str {
        let known = self.picked.iter().find(|(_, known)| known == token);
        known.map_or(token, |(name, _)| name)
    }

    pub(super) fn is_picked(&self, name: &str) -> bool {
        self.picked.iter().any(|(known, _)| known == name)
    }

    /// Picker reads name the handle, not a caller-selected path.
    pub(super) fn read_resource<'a>(&'a self, id: &str, resource: &'a str) -> Option<&'a str> {
        let selection = canonicalize_resource_uri(resource) == SELECTION;
        match self
            .grants
            .iter()
            .find(|grant| grant.id == id && grant.picked)
        {
            Some(grant) => selection.then_some(grant.resource.as_str()),
            None => (!selection).then_some(resource),
        }
    }

    /// The bytes of a read this guest finished. An image is PNG, JPEG, or WebP.
    pub fn note_bytes(&mut self, id: &str, bytes: &[u8]) {
        if let Some(grant) = self.grants.iter_mut().find(|grant| grant.id == id) {
            grant.image = Some(is_image(bytes));
            if grant.actions.iter().any(|action| action == "read") {
                grant.media = Some(if bytes.len() > MAX_MEDIA_BYTES {
                    MediaRead::TooLarge
                } else if is_image(bytes) && !elastos_frame_rules::picture_measures_ok(bytes) {
                    MediaRead::TooWide
                } else if let (Some(mime), Some(size)) =
                    (media_type(bytes), elastos_frame_rules::picture_size(bytes))
                {
                    MediaRead::Ready(Media {
                        mime,
                        size,
                        bytes: encode_b64(bytes).into(),
                    })
                } else {
                    MediaRead::Unsupported
                });
            }
        }
    }

    /// A successful read spends one use. An unlimited grant stays unlimited.
    pub fn spend(&mut self, id: &str) {
        if let Some(held) = self.grants.iter_mut().find(|grant| grant.id == id) {
            if let Some(left) = held.uses_left.as_mut() {
                *left = left.saturating_sub(1);
            }
        }
    }

    /// `spent`, `expired`, or `missing`. A live grant is `None`.
    fn refusal(&self, id: &str) -> Option<&'static str> {
        let Some(held) = self.grants.iter().find(|grant| grant.id == id) else {
            return Some("missing");
        };
        if held.uses_left == Some(0) {
            return Some("spent");
        }
        if held.expires_at_ms.is_some_and(|exp| wall_ms() >= exp) {
            return Some("expired");
        }
        None
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Revokes every grant this guest holds and bumps [`Self::epoch`].
    /// A stop uses [`Self::clear`] instead, which closes the book.
    pub fn revoke_all_held(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        let ids: Vec<String> = self.grants.iter().map(|grant| grant.id.clone()).collect();
        for id in ids {
            self.revoke(&id);
        }
    }

    pub fn revoke(&mut self, id: &str) {
        let held = self.grants.iter().position(|grant| grant.id == id);
        if held.is_none()
            && (self.revoked.iter().any(|kept| kept == id)
                || self.dropped.iter().any(|kept| kept == id))
        {
            return;
        }
        // A change moves the epoch. A repeated revoke does not, so a late
        // event cannot refuse a grant requested after the real change.
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(pos) = held {
            self.grants.remove(pos);
        }
        elastos_frame_rules::push_revoke(&mut self.revoked, &mut self.dropped, id);
    }

    /// Drops every grant this guest holds, including the revoked ids. A stop
    /// does this. A revoke of one grant does not.
    pub fn clear(&mut self) {
        self.grants.clear();
        self.revoked.clear();
        self.dropped.clear();
        self.picked.clear();
        self.closed = true;
    }

    /// The newest held grant that can still back `action` on `resource`: not
    /// spent, expired or revoked. A closed book has none.
    pub fn live_grant_for(&self, resource: &str, action: &str) -> Option<String> {
        self.grants
            .iter()
            .rev()
            .find(|held| {
                !self.closed
                    && self.refusal(&held.id).is_none()
                    && held.actions.iter().any(|kept| kept == action)
                    && grant_covers(&held.resource, resource)
            })
            .map(|held| held.id.clone())
    }

    /// A revoked, forgotten, or closed grant cannot back a read. An id that
    /// is not one of the grants this guest holds cannot either, including an
    /// id that has fallen out of the dropped ring.
    pub fn blocks_read(&self, id: &str) -> bool {
        self.closed || self.refusal(id).is_some()
    }

    /// A live guest still uses this grant: it is held and unexpired.
    /// Spending its last use does not end that. Revoke, eviction, expiry, or a
    /// closed book does. A presented image and an open WindowRead use this.
    pub fn holds_unexpired(&self, id: &str) -> bool {
        if self.closed {
            return false;
        }
        let Some(held) = self.grants.iter().find(|grant| grant.id == id) else {
            return false;
        };
        held.expires_at_ms.is_none_or(|exp| wall_ms() < exp)
    }

    /// Whether the guest holds a live approval of exactly this name, in the
    /// `localhost://` or the older `elastos://` spelling. A pattern over more
    /// names does not count: the person was not shown this one.
    pub(super) fn holds_read_of(&self, name: &str) -> bool {
        self.grants.iter().any(|grant| {
            elastos_common::localhost::canonicalize_resource_uri(&grant.resource) == name
                && grant.actions.iter().any(|action| action == "read")
                && !self.blocks_read(&grant.id)
        })
    }

    /// An expired held grant is distinct from a revoked or missing grant.
    pub(super) fn held_grant_expired(&self, id: &str) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.id == id && grant.expires_at_ms.is_some_and(|exp| wall_ms() >= exp))
    }

    /// A presented image stays while [`Self::holds_unexpired`] is true.
    pub fn blocks_presented_image(&self, id: &str) -> bool {
        !self.holds_unexpired(id)
    }

    /// `id` still backs a picture of `resource`: held unexpired, with read,
    /// for that resource, and a finished read of it found image bytes.
    pub fn backs_picture(&self, id: &str, resource: &str) -> bool {
        self.holds_unexpired(id)
            && self.grants.iter().any(|grant| {
                grant.id == id
                    && grant.resource == resource
                    && grant.image == Some(true)
                    && grant.actions.iter().any(|action| action == "read")
            })
    }

    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    #[cfg(test)]
    fn grant_slots(&self) -> usize {
        self.grants.len() + self.revoked.len()
    }
}

#[derive(Debug)]
pub enum PresentError {
    Invalid(String),
    Denied(String),
}

struct Counts {
    blocks: usize,
    spans: usize,
    items: usize,
    paragraphs: usize,
    text: usize,
    actions: HashSet<String>,
    media: bool,
}

/// Checks one document and fills each image from a grant this guest holds.
pub fn present_blocks(
    blocks: Vec<Block>,
    book: &GrantBook,
    now_ms: u64,
) -> Result<Frame, PresentError> {
    if book.closed {
        return Err(PresentError::Denied("the grant book is closed".into()));
    }
    if blocks.is_empty() || blocks.len() > MAX_BLOCKS {
        return Err(PresentError::Invalid(format!(
            "a document has 1 to {MAX_BLOCKS} blocks"
        )));
    }
    let mut counts = Counts {
        blocks: 0,
        spans: 0,
        items: 0,
        paragraphs: 0,
        text: 0,
        actions: HashSet::new(),
        media: false,
    };
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        out.push(check_block(block, 1, book, now_ms, &mut counts)?);
    }
    let mut frame = Frame {
        revision: u64::MAX,
        nodes: out,
    };
    let encoded = encode_frame(&frame);
    if encoded.is_empty() || encoded.len() > MAX_ANSWER_BYTES {
        return Err(PresentError::Invalid(
            elastos_frame_rules::ANSWER_DOES_NOT_FIT.into(),
        ));
    }
    frame.revision = 0;
    Ok(frame)
}

fn check_action(
    action: &str,
    grant: Option<&str>,
    book: &GrantBook,
    now_ms: u64,
    counts: &mut Counts,
) -> Result<(), PresentError> {
    if let Some(why) = elastos_frame_rules::action_refusal(action) {
        return Err(PresentError::Invalid(why.into()));
    }
    if !counts.actions.insert(action.to_owned()) {
        return Err(PresentError::Invalid(
            "actions are unique within a frame".into(),
        ));
    }
    if counts.actions.len() > MAX_BUTTONS {
        return Err(PresentError::Invalid(format!(
            "a document has at most {MAX_BUTTONS} buttons"
        )));
    }
    count_text(action, counts)?;
    if let Some(id) = grant {
        button_grant(id, book, now_ms)?;
    }
    Ok(())
}

fn top_level(depth: usize, kind: &str) -> Result<(), PresentError> {
    if depth != 1 {
        return Err(Invalid(format!("a {kind} belongs at the top level")));
    }
    Ok(())
}

fn table_size(columns: usize, rows: usize) -> Result<(), PresentError> {
    if !(1..=MAX_COLUMNS).contains(&columns) {
        return Err(Invalid(format!("a table has 1 to {MAX_COLUMNS} columns")));
    }
    if rows > MAX_ROWS {
        return Err(Invalid(format!("a table has at most {MAX_ROWS} rows")));
    }
    Ok(())
}

fn check_block(
    block: Block,
    depth: usize,
    book: &GrantBook,
    now_ms: u64,
    counts: &mut Counts,
) -> Result<Block, PresentError> {
    if depth > MAX_DEPTH {
        return Err(PresentError::Invalid(format!("depth cap {MAX_DEPTH}")));
    }
    counts.blocks += 1;
    if counts.blocks > MAX_BLOCKS {
        return Err(PresentError::Invalid(format!(
            "a document has at most {MAX_BLOCKS} blocks"
        )));
    }
    let composer = matches!(block, Block::Composer { .. });
    match block {
        Block::Heading { level, spans } => {
            if !(1..=6).contains(&level) {
                return Err(PresentError::Invalid("a heading level is 1 to 6".into()));
            }
            Ok(Block::Heading {
                level,
                spans: check_spans(spans, counts)?,
            })
        }
        Block::Paragraph { spans } => Ok(Block::Paragraph {
            spans: check_spans(spans, counts)?,
        }),
        Block::Code { text } => {
            count_text(&text, counts)?;
            Ok(Block::Code { text })
        }
        Block::Quote { paragraphs } => {
            let mut out = Vec::new();
            for paragraph in paragraphs {
                counts.paragraphs += 1;
                if counts.paragraphs > MAX_QUOTE_PARAGRAPHS {
                    return Err(PresentError::Invalid(format!(
                        "a document has at most {MAX_QUOTE_PARAGRAPHS} quote paragraphs"
                    )));
                }
                out.push(check_spans(paragraph, counts)?);
            }
            Ok(Block::Quote { paragraphs: out })
        }
        Block::List { ordered, items } => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                counts.items += 1;
                if counts.items > MAX_ITEMS {
                    return Err(PresentError::Invalid(format!(
                        "a document has at most {MAX_ITEMS} list items"
                    )));
                }
                out.push(match item {
                    Item::Spans(spans) => Item::Spans(check_spans(spans, counts)?),
                    Item::Blocks(blocks) => {
                        if depth == MAX_DEPTH {
                            return Err(PresentError::Invalid(format!("depth cap {MAX_DEPTH}")));
                        }
                        let mut nested = Vec::with_capacity(blocks.len());
                        for block in blocks {
                            nested.push(check_block(block, depth + 1, book, now_ms, counts)?);
                        }
                        Item::Blocks(nested)
                    }
                });
            }
            Ok(Block::List {
                ordered,
                items: out,
            })
        }
        Block::Table(ref headers, ref rows) => {
            top_level(depth, "table")?;
            table_size(headers.len(), rows.len())?;
            if rows.iter().any(|row| row.len() != headers.len()) {
                return Err(Invalid("a table row has one cell per column".into()));
            }
            for cell in headers.iter().chain(rows.iter().flatten()) {
                count_text(cell, counts)?;
            }
            Ok(block)
        }
        Block::Card(ref title, ref body) => {
            top_level(depth, "card")?;
            count_text(title, counts)?;
            count_text(body, counts)?;
            Ok(block)
        }
        Block::StatusBadge(ref label, ref state) => {
            top_level(depth, "status badge")?;
            if label.is_empty() || state.is_empty() {
                return Err(Invalid("a status badge names a label and a state".into()));
            }
            count_text(label, counts)?;
            count_text(state, counts)?;
            Ok(block)
        }
        Block::Rule => Ok(Block::Rule),
        Block::Button {
            action,
            spans,
            grant,
            ..
        }
        | Block::Composer {
            action,
            spans,
            grant,
            ..
        } => {
            check_action(&action, grant.as_deref(), book, now_ms, counts)?;
            let spans = check_spans(spans, counts)?;
            Ok(if composer {
                Block::Composer {
                    action,
                    spans,
                    grant,
                    disabled: false,
                }
            } else {
                Block::Button {
                    action,
                    spans,
                    grant,
                    disabled: false,
                }
            })
        }
        Block::Choice {
            action,
            spans,
            grant,
            state,
            ..
        } => {
            check_action(&action, grant.as_deref(), book, now_ms, counts)?;
            let spans = check_spans(spans, counts)?;
            if let Choice::Select { options, selected } = &state {
                if !valid_options(options.iter(), selected) {
                    return Err(PresentError::Invalid(format!(
                        "a select needs 1 to {MAX_OPTIONS} unique option ids and a declared selection"
                    )));
                }
                for option in options {
                    count_text(option, counts)?;
                }
                count_text(selected, counts)?;
            }
            Ok(Block::Choice {
                action,
                spans,
                grant,
                state,
                disabled: false,
            })
        }
        Block::FilePickerIntent {
            action,
            spans,
            grant,
            ..
        } => {
            check_action(&action, grant.as_deref(), book, now_ms, counts)?;
            Ok(Block::FilePickerIntent {
                action,
                spans: check_spans(spans, counts)?,
                grant,
                disabled: false,
            })
        }
        Block::Tabs { mut tabs } => {
            if tabs.is_empty() || tabs.len() > MAX_ITEMS - counts.items {
                return Err(PresentError::Invalid(
                    "tab count is outside the document item budget".into(),
                ));
            }
            counts.items += tabs.len();
            for tab in &mut tabs {
                tab.spans = check_spans(std::mem::take(&mut tab.spans), counts)?;
                tab.content = check_spans(std::mem::take(&mut tab.content), counts)?;
                if let Some(control) = &mut tab.selection {
                    check_action(
                        &control.action,
                        control.grant.as_deref(),
                        book,
                        now_ms,
                        counts,
                    )?;
                    control.disabled = false;
                }
            }
            Ok(Block::Tabs { tabs })
        }
        Block::ModalConfirm {
            spans,
            prompt,
            mut control,
        } => {
            check_action(
                &control.action,
                control.grant.as_deref(),
                book,
                now_ms,
                counts,
            )?;
            control.disabled = false;
            Ok(Block::ModalConfirm {
                spans: check_spans(spans, counts)?,
                prompt: check_spans(prompt, counts)?,
                control,
            })
        }
        Block::MediaSurface { grant, alt, .. } => {
            if depth != 1 || std::mem::replace(&mut counts.media, true) {
                return Err(PresentError::Invalid(
                    "one top-level media surface is allowed".into(),
                ));
            }
            count_text(&alt, counts)?;
            // Only the words a person reads count, here and in the app library.
            // The file's own name can be long, and the app does not know it.
            let held = media_grant(&grant, book, now_ms)?;
            let media = match held.media.as_ref() {
                Some(MediaRead::Ready(media)) => media.clone(),
                Some(MediaRead::TooLarge) => {
                    return Err(PresentError::Invalid(format!(
                        "{grant} media exceeds {MAX_MEDIA_BYTES} bytes"
                    )))
                }
                Some(MediaRead::TooWide) => {
                    return Err(PresentError::Invalid(format!(
                        "{grant} media measures too many pixels, or does not say how many"
                    )))
                }
                Some(MediaRead::Unsupported) => {
                    return Err(PresentError::Invalid(format!(
                        "{grant} media type is not allowed"
                    )))
                }
                None => {
                    return Err(PresentError::Denied(format!(
                        "{grant} has no completed media read"
                    )))
                }
            };
            Ok(Block::MediaSurface {
                grant,
                alt,
                resource: held.resource.clone(),
                media: Some(media),
            })
        }
        Block::Image { grant, alt, .. } => {
            count_text(&alt, counts)?;
            let resource = image_grant(&grant, book, now_ms)?;
            let shared = book.is_picked(&grant);
            count_text(if shared { &grant } else { &resource }, counts)?;
            Ok(Block::Image {
                grant,
                alt,
                resource,
                empty: false,
            })
        }
    }
}

fn check_spans(spans: Vec<Span>, counts: &mut Counts) -> Result<Vec<Span>, PresentError> {
    for span in &spans {
        counts.spans += 1;
        if counts.spans > MAX_SPANS {
            return Err(PresentError::Invalid(format!(
                "a document has at most {MAX_SPANS} spans"
            )));
        }
        count_text(span_text(span), counts)?;
    }
    Ok(spans)
}

fn span_text(span: &Span) -> &str {
    match span {
        Span::Plain(text) | Span::Strong(text) | Span::Emphasis(text) | Span::Code(text) => text,
    }
}

fn count_text(text: &str, counts: &mut Counts) -> Result<(), PresentError> {
    if let Some(why) = elastos_frame_rules::control_refusal(text) {
        return Err(PresentError::Invalid(why.into()));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(PresentError::Invalid(format!(
            "a text has at most {MAX_TEXT_BYTES} bytes"
        )));
    }
    counts.text += text.len();
    if counts.text > MAX_DOCUMENT_BYTES {
        return Err(PresentError::Invalid(format!(
            "size cap {MAX_DOCUMENT_BYTES}"
        )));
    }
    Ok(())
}

fn media_grant<'a>(
    id: &str,
    book: &'a GrantBook,
    now_ms: u64,
) -> Result<&'a HeldGrant, PresentError> {
    button_grant(id, book, now_ms)?;
    let held = book
        .grants
        .iter()
        .find(|grant| grant.id == id)
        .expect("grant checked");
    if held.uses_left == Some(0) {
        return Err(PresentError::Denied(format!("{id} is spent")));
    }
    if !held.actions.iter().any(|action| action == "read") {
        return Err(PresentError::Denied(format!("{id} does not allow read")));
    }
    Ok(held)
}

fn image_grant(grant: &str, book: &GrantBook, now_ms: u64) -> Result<String, PresentError> {
    let found = book.grants.iter().find(|item| item.id == grant);
    if found.is_some_and(|item| item.uses_left == Some(0)) {
        return Err(PresentError::Denied(format!("{grant} is spent")));
    }
    let held = found.map(|item| elastos_frame_rules::ImageGrant {
        resource: item.resource.as_str(),
        read: item.actions.iter().any(|action| action == "read"),
        image: item.image == Some(true),
        expires_at_ms: item.expires_at_ms,
    });
    if let Some(refusal) =
        elastos_frame_rules::image_refusal(grant, &book.revoked, &book.dropped, held, now_ms)
    {
        return Err(match refusal {
            elastos_frame_rules::Refusal::Invalid(text) => PresentError::Invalid(text.into()),
            elastos_frame_rules::Refusal::Denied(text) => PresentError::Denied(text),
        });
    }
    let found = found.expect("a grant that passed");
    Ok(found.resource.clone())
}

fn button_grant(id: &str, book: &GrantBook, now_ms: u64) -> Result<(), PresentError> {
    let held = book
        .grants
        .iter()
        .find(|g| g.id == id)
        .map(|g| elastos_frame_rules::ImageGrant {
            resource: &g.resource,
            read: false,
            image: false,
            expires_at_ms: g.expires_at_ms,
        });
    match elastos_frame_rules::grant_refusal(id, &book.revoked, &book.dropped, held, now_ms) {
        Some(elastos_frame_rules::Refusal::Invalid(why)) => Err(PresentError::Invalid(why.into())),
        Some(elastos_frame_rules::Refusal::Denied(why)) => Err(PresentError::Denied(why)),
        None => Ok(()),
    }
}

/// Finds a declared control of the requested kind, including nested blocks.
pub fn control<'a>(
    nodes: &'a [Block],
    action: &str,
    kind: InputKind,
) -> Option<(Option<&'a str>, bool, ControlKind<'a>)> {
    nodes.iter().find_map(|node| match node {
        Block::Button {
            action: named,
            grant,
            disabled,
            ..
        } if matches!(kind, InputKind::Press | InputKind::Picker) && named == action => {
            Some((grant.as_deref(), *disabled, ControlKind::Press))
        }
        Block::Composer {
            action: named,
            grant,
            disabled,
            ..
        } if matches!(kind, InputKind::Submit) && named == action => {
            Some((grant.as_deref(), *disabled, ControlKind::Submit))
        }
        Block::Choice {
            action: named,
            grant,
            disabled,
            state,
            ..
        } if matches!(kind, InputKind::Change) && named == action => {
            Some((grant.as_deref(), *disabled, ControlKind::Change(state)))
        }
        Block::FilePickerIntent {
            action: named,
            grant,
            disabled,
            ..
        } if matches!(kind, InputKind::Press | InputKind::Picker) && named == action => {
            Some((grant.as_deref(), *disabled, ControlKind::Picker))
        }
        Block::Tabs { tabs } if matches!(kind, InputKind::Press | InputKind::Picker) => tabs
            .iter()
            .filter_map(|tab| tab.selection.as_ref())
            .find(|control| control.action == action)
            .map(|control| (control.grant.as_deref(), control.disabled, ControlKind::Tab)),
        Block::ModalConfirm { control, .. }
            if matches!(kind, InputKind::Press | InputKind::Picker) && control.action == action =>
        {
            Some((
                control.grant.as_deref(),
                control.disabled,
                ControlKind::Confirm,
            ))
        }
        Block::List { items, .. } => items.iter().find_map(|item| match item {
            Item::Blocks(nodes) => control(nodes, action, kind),
            Item::Spans(_) => None,
        }),
        _ => None,
    })
}

/// Grant-bound buttons are blanked on expiry as well as revoke.
pub fn button_grants(nodes: &[Block]) -> Vec<String> {
    let mut grants = Vec::new();
    for node in nodes {
        match node {
            Block::Button {
                grant: Some(id), ..
            }
            | Block::FilePickerIntent {
                grant: Some(id), ..
            }
            | Block::Composer {
                grant: Some(id), ..
            }
            | Block::Choice {
                grant: Some(id), ..
            } => grants.push(id.clone()),
            Block::Tabs { tabs } => grants.extend(
                tabs.iter()
                    .filter_map(|tab| tab.selection.as_ref()?.grant.clone()),
            ),
            Block::ModalConfirm { control, .. } => grants.extend(control.grant.iter().cloned()),
            Block::List { items, .. } => {
                for item in items {
                    if let Item::Blocks(nodes) = item {
                        grants.extend(button_grants(nodes));
                    }
                }
            }
            _ => {}
        }
    }
    grants
}

/// The named place stays. The picture is gone.
pub fn blank_grant(frame: &mut Frame, grant: &str) -> bool {
    let mut hit = false;
    blank_nodes(&mut frame.nodes, &mut |image_grant, empty| {
        if image_grant == grant && !*empty {
            *empty = true;
            hit = true;
        }
    });
    hit
}

fn blank_nodes(nodes: &mut [Block], hit: &mut dyn FnMut(&str, &mut bool)) {
    for node in nodes {
        match node {
            Block::List { items, .. } => {
                for item in items {
                    if let Item::Blocks(nested) = item {
                        blank_nodes(nested, hit);
                    }
                }
            }
            Block::Image { grant, empty, .. } => hit(grant, empty),
            Block::MediaSurface { grant, media, .. } => {
                let mut empty = media.is_none();
                hit(grant, &mut empty);
                if empty {
                    *media = None;
                }
            }
            Block::Button {
                grant: Some(grant),
                disabled,
                ..
            }
            | Block::FilePickerIntent {
                grant: Some(grant),
                disabled,
                ..
            }
            | Block::Composer {
                grant: Some(grant),
                disabled,
                ..
            }
            | Block::Choice {
                grant: Some(grant),
                disabled,
                ..
            } => hit(grant, disabled),
            Block::Tabs { tabs } => {
                for control in tabs.iter_mut().filter_map(|tab| tab.selection.as_mut()) {
                    if let Some(grant) = &control.grant {
                        hit(grant, &mut control.disabled);
                    }
                }
            }
            Block::ModalConfirm { control, .. } => {
                if let Some(grant) = &control.grant {
                    hit(grant, &mut control.disabled);
                }
            }
            _ => {}
        }
    }
}

/// The grant id of a picture the frame still shows for `resource`. An
/// empty place names none.
pub fn presented_image_grant<'a>(nodes: &'a [Block], resource: &str) -> Option<&'a str> {
    if resource.is_empty() {
        return None;
    }
    nodes.iter().find_map(|node| match node {
        Block::Image {
            grant,
            resource: named,
            empty: false,
            ..
        } if named == resource => Some(grant.as_str()),
        Block::List { items, .. } => items.iter().find_map(|item| match item {
            Item::Blocks(nested) => presented_image_grant(nested, resource),
            Item::Spans(_) => None,
        }),
        _ => None,
    })
}

/// Each picture's grant and resource, once each, in document order.
pub fn image_grants(frame: &Frame) -> Vec<(String, String)> {
    let mut grants: Vec<(String, String)> = Vec::new();
    fn walk(nodes: &[Block], grants: &mut Vec<(String, String)>) {
        for node in nodes {
            match node {
                Block::List { items, .. } => {
                    for item in items {
                        if let Item::Blocks(nested) = item {
                            walk(nested, grants);
                        }
                    }
                }
                Block::Image {
                    grant, resource, ..
                }
                | Block::MediaSurface {
                    grant,
                    resource,
                    media: Some(_),
                    ..
                } if grants.iter().all(|(id, _)| id != grant) => {
                    grants.push((grant.clone(), resource.clone()));
                }
                _ => {}
            }
        }
    }
    walk(&frame.nodes, &mut grants);
    grants
}

pub fn image_grant_ids(frame: &Frame) -> Vec<String> {
    let mut ids = Vec::new();
    fn walk(nodes: &[Block], ids: &mut Vec<String>) {
        for node in nodes {
            match node {
                Block::List { items, .. } => {
                    for item in items {
                        if let Item::Blocks(nested) = item {
                            walk(nested, ids);
                        }
                    }
                }
                Block::Image {
                    grant,
                    empty: false,
                    ..
                }
                | Block::MediaSurface {
                    grant,
                    media: Some(_),
                    ..
                } if !grant.is_empty() && ids.iter().all(|id| id != grant) => {
                    ids.push(grant.clone());
                }
                _ => {}
            }
        }
    }
    walk(&frame.nodes, &mut ids);
    ids
}

/// Home's frame. Media bytes carry no grant id or resource path.
pub fn encode_frame(frame: &Frame) -> Vec<u8> {
    serde_json::to_vec(&json!({ "revision": frame.revision, "nodes": frame.nodes.iter().map(encode_block).collect::<Vec<_>>() }))
        .unwrap_or_default()
}

fn encode_block(block: &Block) -> Value {
    match block {
        Block::Heading { level, spans } => json!({
            "kind": "heading",
            "level": level,
            "spans": encode_spans(spans),
        }),
        Block::Paragraph { spans } => json!({ "kind": "paragraph", "spans": encode_spans(spans) }),
        Block::Code { text } => json!({ "kind": "code", "text": text }),
        Block::Quote { paragraphs } => json!({
            "kind": "quote",
            "paragraphs": paragraphs.iter().map(|spans| encode_spans(spans)).collect::<Vec<_>>(),
        }),
        Block::List { ordered, items } => json!({
            "kind": "list",
            "ordered": ordered,
            "items": items.iter().map(encode_item).collect::<Vec<_>>(),
        }),
        Block::Table(headers, rows) => json!({"kind":"table","headers":headers,"rows":rows}),
        Block::Card(title, body) => json!({"kind":"card","title":title,"body":body}),
        Block::StatusBadge(label, state) => {
            json!({"kind":"status_badge","label":label,"state":state})
        }
        Block::Rule => json!({ "kind": "rule" }),
        Block::Choice {
            action,
            spans,
            disabled,
            state,
            ..
        } => match state {
            Choice::Toggle(checked) => json!({
                "kind": "toggle", "action": action, "spans": encode_spans(spans),
                "disabled": disabled, "checked": checked,
            }),
            Choice::Select { options, selected } => json!({
                "kind": "select", "action": action, "spans": encode_spans(spans),
                "disabled": disabled, "options": options, "selected": selected,
            }),
        },
        Block::Button {
            action,
            spans,
            disabled,
            ..
        }
        | Block::Composer {
            action,
            spans,
            disabled,
            ..
        } => {
            let kind = if matches!(block, Block::Composer { .. }) {
                "composer"
            } else {
                "button"
            };
            json!({ "kind": kind, "action": action, "spans": encode_spans(spans), "disabled": disabled })
        }
        Block::FilePickerIntent {
            action,
            spans,
            disabled,
            ..
        } => json!({
            "kind": "file-picker-intent", "action": action, "spans": encode_spans(spans),
            "disabled": disabled,
        }),
        Block::Tabs { tabs } => json!({
            "kind": "tabs",
            "tabs": tabs.iter().map(|tab| {
                let mut value = json!({ "spans": encode_spans(&tab.spans), "content": encode_spans(&tab.content) });
                if let Some(control) = &tab.selection {
                    value["action"] = json!(control.action);
                    value["disabled"] = json!(control.disabled);
                }
                value
            }).collect::<Vec<_>>(),
        }),
        Block::ModalConfirm {
            spans,
            prompt,
            control,
        } => json!({
            "kind": "modal-confirm", "action": control.action, "disabled": control.disabled,
            "spans": encode_spans(spans), "prompt": encode_spans(prompt),
        }),
        Block::MediaSurface { alt, media, .. } => json!({
            "kind": "media-surface", "alt": alt,
            "mime": media.as_ref().map(|media| media.mime),
            "bytes": media.as_ref().map(|media| media.bytes.as_ref()),
            "size": media.as_ref().map(|media| [media.size.0, media.size.1]),
        }),
        Block::Image {
            grant,
            resource,
            alt,
            empty,
        } => json!({
            "kind": "image",
            // A shared file is counted and sent under the app's name for it.
            "resource": if is_shared_name(grant) { grant } else { resource },
            "alt": alt,
            "empty": empty,
        }),
    }
}

fn encode_spans(spans: &[Span]) -> Vec<Value> {
    spans
        .iter()
        .map(|span| {
            let (style, text) = match span {
                Span::Plain(text) => ("plain", text),
                Span::Strong(text) => ("strong", text),
                Span::Emphasis(text) => ("emphasis", text),
                Span::Code(text) => ("code", text),
            };
            json!({ "style": style, "text": text })
        })
        .collect()
}

fn encode_item(item: &Item) -> Value {
    match item {
        Item::Spans(spans) => json!({ "spans": encode_spans(spans) }),
        Item::Blocks(blocks) => {
            json!({ "blocks": blocks.iter().map(encode_block).collect::<Vec<_>>() })
        }
    }
}

struct Caps {
    blocks: usize,
    spans: usize,
    items: usize,
    paragraphs: usize,
    text: usize,
    actions: HashSet<String>,
    media: bool,
}

fn take(used: &mut usize, add: usize, max: usize) -> bool {
    match used.checked_add(add) {
        Some(next) if next <= max => {
            *used = next;
            true
        }
        _ => false,
    }
}

fn take_text(text: &str, caps: &mut Caps) -> bool {
    elastos_frame_rules::control_refusal(text).is_none()
        && text.len() <= MAX_TEXT_BYTES
        && take(&mut caps.text, text.len(), MAX_DOCUMENT_BYTES)
}

/// The validated wire frame, including the revision needed for a later press.
#[derive(Debug, PartialEq, Eq)]
pub struct AcceptedFrame {
    pub revision: u64,
    pub nodes: Vec<Value>,
}

/// A Home answer. One bad node, or a count past the document caps, refuses the
/// whole answer. Grant ids are not a field.
pub fn accept_frame(bytes: &[u8], max: usize) -> Option<AcceptedFrame> {
    if bytes.len() > max {
        return None;
    }
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let revision = object.get("revision")?.as_u64()?;
    let nodes = object.get("nodes")?.as_array()?;
    let mut caps = Caps {
        blocks: 0,
        spans: 0,
        items: 0,
        paragraphs: 0,
        text: 0,
        actions: HashSet::new(),
        media: false,
    };
    let mut out = Vec::new();
    for node in nodes {
        out.push(clean_block(node, 1, &mut caps)?);
    }
    Some(AcceptedFrame {
        revision,
        nodes: out,
    })
}

fn clean_block(value: &Value, depth: usize, caps: &mut Caps) -> Option<Value> {
    if depth > MAX_DEPTH || !take(&mut caps.blocks, 1, MAX_BLOCKS) {
        return None;
    }
    let object = value.as_object()?;
    let kind = object.get("kind")?.as_str()?;
    match kind {
        "heading" if object.len() == 3 => {
            let level = object.get("level")?.as_u64()?;
            if !(1..=6).contains(&level) {
                return None;
            }
            Some(json!({
                "kind": "heading",
                "level": level,
                "spans": clean_spans(object.get("spans")?, caps)?,
            }))
        }
        "paragraph" if object.len() == 2 => Some(json!({
            "kind": "paragraph",
            "spans": clean_spans(object.get("spans")?, caps)?,
        })),
        "code" if object.len() == 2 => {
            let text = object.get("text")?.as_str()?;
            take_text(text, caps).then_some(json!({ "kind": "code", "text": text }))
        }
        "quote" if object.len() == 2 => {
            let paragraphs = object.get("paragraphs")?.as_array()?;
            let mut clean = Vec::new();
            for paragraph in paragraphs {
                if !take(&mut caps.paragraphs, 1, MAX_QUOTE_PARAGRAPHS) {
                    return None;
                }
                clean.push(clean_spans(paragraph, caps)?);
            }
            Some(json!({ "kind": "quote", "paragraphs": clean }))
        }
        "list" if object.len() == 3 => {
            if !object.get("ordered")?.is_boolean() {
                return None;
            }
            let items = object.get("items")?.as_array()?;
            let mut clean = Vec::new();
            for item in items {
                clean.push(clean_item(item, depth, caps)?);
            }
            Some(json!({
                "kind": "list",
                "ordered": object.get("ordered")?.as_bool()?,
                "items": clean,
            }))
        }
        "button" | "composer" | "modal-confirm" | "toggle" | "select" | "file-picker-intent" => {
            let (action, disabled) = clean_action(value, caps)?;
            let mut clean = json!({ "kind": kind, "action": action, "disabled": disabled,
                "spans": clean_spans(object.get("spans")?, caps)? });
            match kind {
                "modal-confirm" if object.len() == 5 => {
                    clean["prompt"] = json!(clean_spans(object.get("prompt")?, caps)?);
                }
                "toggle" if object.len() == 5 => {
                    clean["checked"] = json!(object.get("checked")?.as_bool()?);
                }
                "select" if object.len() == 6 => {
                    let options = object.get("options")?.as_array()?;
                    let selected = object.get("selected")?.as_str()?;
                    if options.len() > MAX_OPTIONS {
                        return None;
                    }
                    let ids = options
                        .iter()
                        .map(Value::as_str)
                        .collect::<Option<Vec<_>>>()?;
                    if !valid_options(ids.iter(), selected)
                        || !ids.iter().all(|id| take_text(id, caps))
                        || !take_text(selected, caps)
                    {
                        return None;
                    }
                    clean["options"] = json!(ids);
                    clean["selected"] = json!(selected);
                }
                "button" | "composer" | "file-picker-intent" if object.len() == 4 => {}
                _ => return None,
            }
            Some(clean)
        }
        "tabs" if object.len() == 2 => {
            let tabs = object.get("tabs")?.as_array()?;
            if tabs.is_empty() || !take(&mut caps.items, tabs.len(), MAX_ITEMS) {
                return None;
            }
            let mut clean = Vec::new();
            for tab in tabs {
                let mut value = json!({ "spans": clean_spans(tab.get("spans")?, caps)?,
                    "content": clean_spans(tab.get("content")?, caps)? });
                match tab.as_object()?.len() {
                    2 => {}
                    4 => {
                        let (action, disabled) = clean_action(tab, caps)?;
                        value["action"] = json!(action);
                        value["disabled"] = json!(disabled);
                    }
                    _ => return None,
                }
                clean.push(value);
            }
            Some(json!({ "kind": "tabs", "tabs": clean }))
        }
        "table" if depth == 1 && object.len() == 3 => {
            let headers = object.get("headers")?.as_array()?;
            let rows = object.get("rows")?.as_array()?;
            table_size(headers.len(), rows.len()).ok()?;
            for cells in std::iter::once(Some(headers)).chain(rows.iter().map(Value::as_array)) {
                let cells = cells?;
                (cells.len() == headers.len()).then_some(())?;
                for cell in cells {
                    take_text(cell.as_str()?, caps).then_some(())?;
                }
            }
            Some(value.clone())
        }
        "card" if depth == 1 && object.len() == 3 => {
            let title = object.get("title")?.as_str()?;
            let body = object.get("body")?.as_str()?;
            (take_text(title, caps) && take_text(body, caps)).then(|| value.clone())
        }
        "status_badge" if depth == 1 && object.len() == 3 => {
            let label = object.get("label")?.as_str()?;
            let state = object.get("state")?.as_str()?;
            let named = !label.is_empty() && !state.is_empty();
            (named && take_text(label, caps) && take_text(state, caps)).then(|| value.clone())
        }
        "rule" if object.len() == 1 => Some(json!({ "kind": "rule" })),
        "media-surface" if depth == 1 && object.len() == 5 => {
            if std::mem::replace(&mut caps.media, true) {
                return None;
            }
            let alt = object.get("alt")?.as_str()?;
            if !take_text(alt, caps) {
                return None;
            }
            match (
                object.get("mime")?,
                object.get("bytes")?,
                object.get("size")?,
            ) {
                (Value::Null, Value::Null, Value::Null) => {}
                (Value::String(mime), Value::String(encoded), size) => {
                    if encoded.len() > MAX_MEDIA_BYTES / 3 * 4 {
                        return None;
                    }
                    let bytes = decode_b64(encoded)?;
                    let (width, height) = elastos_frame_rules::picture_size(&bytes)?;
                    if media_type(&bytes)? != mime
                        || !elastos_frame_rules::picture_measures_ok(&bytes)
                        || *size != json!([width, height])
                    {
                        return None;
                    }
                }
                _ => return None,
            }
            Some(value.clone())
        }
        "image" if object.len() == 4 => {
            if !object.get("empty")?.is_boolean() {
                return None;
            }
            let resource = object.get("resource")?.as_str()?;
            let alt = object.get("alt")?.as_str()?;
            if !take_text(resource, caps) || !take_text(alt, caps) {
                return None;
            }
            Some(json!({
                "kind": "image",
                "resource": resource,
                "alt": alt,
                "empty": object.get("empty")?.as_bool()?,
            }))
        }
        _ => None,
    }
}

fn clean_action<'a>(value: &'a Value, caps: &mut Caps) -> Option<(&'a str, bool)> {
    let action = value.get("action")?.as_str()?;
    let disabled = value.get("disabled")?.as_bool()?;
    (elastos_frame_rules::action_refusal(action).is_none()
        && caps.actions.insert(action.to_owned())
        && caps.actions.len() <= MAX_BUTTONS
        && take_text(action, caps))
    .then_some((action, disabled))
}

fn clean_spans(value: &Value, caps: &mut Caps) -> Option<Vec<Value>> {
    let spans = value.as_array()?;
    let mut out = Vec::new();
    for span in spans {
        let object = span.as_object()?;
        if object.len() != 2 || !take(&mut caps.spans, 1, MAX_SPANS) {
            return None;
        }
        let style = object.get("style")?.as_str()?;
        if !matches!(style, "plain" | "strong" | "emphasis" | "code") {
            return None;
        }
        let text = object.get("text")?.as_str()?;
        if !take_text(text, caps) {
            return None;
        }
        out.push(json!({ "style": style, "text": text }));
    }
    Some(out)
}

fn clean_item(value: &Value, depth: usize, caps: &mut Caps) -> Option<Value> {
    if !take(&mut caps.items, 1, MAX_ITEMS) {
        return None;
    }
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    if let Some(spans) = object.get("spans") {
        return Some(json!({ "spans": clean_spans(spans, caps)? }));
    }
    // `present_blocks` refuses a list item's blocks at the depth cap even
    // when the list is empty, so the cleaned route refuses them too.
    if depth == MAX_DEPTH {
        return None;
    }
    let blocks = object.get("blocks")?.as_array()?;
    let mut nested = Vec::new();
    for block in blocks {
        nested.push(clean_block(block, depth + 1, caps)?);
    }
    Some(json!({ "blocks": nested }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app knows the person's identity while it holds a live approval of
    /// exactly that name, and at no other time.
    #[test]
    fn a_person_is_named_only_while_they_allow_it() {
        let name = elastos_common::localhost::PERSON_IDENTITY_URI;
        let mut book = GrantBook::default();
        for (id, resource, action) in [
            ("pattern", "localhost://people/*", "read"),
            ("longer", "localhost://people/self/identity/more", "read"),
            ("action", name, "write"),
        ] {
            book.hold(id, resource, action);
            assert!(!book.holds_read_of(name), "{id}");
        }
        for spelling in [name, "elastos://people/self/identity"] {
            book.hold(spelling, spelling, "read");
            assert!(book.holds_read_of(name));
            book.revoke(spelling);
            assert!(!book.holds_read_of(name));
        }
        book.hold("short", name, "read");
        book.testing_expire("short");
        assert!(!book.holds_read_of(name));
        book.hold("last", name, "read");
        book.clear();
        assert!(!book.holds_read_of(name));
    }

    #[test]
    fn accept_frame_admits_bounded_table_card_and_status_badge_and_refuses_violations() {
        let accept = |nodes: Value| {
            let wire = serde_json::to_vec(&json!({"revision":7,"nodes":nodes})).unwrap();
            accept_frame(&wire, MAX_ANSWER_BYTES)
        };
        let table = json!({"kind":"table","headers":vec!["A";8],"rows":vec![vec!["v";8];32]});
        let card = json!({"kind":"card","title":"My file: 📄","body":"line\n\t2"});
        let badge = json!({"kind":"status_badge","label":"Run","state":"Ready"});
        for block in [table, card, badge] {
            let accepted = accept(json!([block])).expect("bounded display block");
            assert_eq!(accepted.nodes, std::slice::from_ref(&block));
            let mut extra = block;
            extra["grant"] = json!("unexpected");
            assert_eq!(accept(json!([extra])), None);
        }
        for block in [
            json!({"kind":"table","headers":vec!["a";9],"rows":[]}),
            json!({"kind":"table","headers":["a"],"rows":vec![["b"];33]}),
            json!({"kind":"table","headers":["a"],"rows":[["a","b"]]}),
            json!({"kind":"table","headers":["a"],"rows":[["\0"]]}),
            json!({"kind":"table","headers":["a"],"rows":[[1]]}),
            json!({"kind":"table","headers":[1],"rows":[]}),
            json!({"kind":"table","headers":["a"],"rows":[false]}),
            json!({"kind":"card","title":"x","body":{}}),
            json!({"kind":"status_badge","label":"x","state":false}),
        ] {
            assert_eq!(accept(json!([block])), None, "{block}");
        }
    }

    #[test]
    fn display_limits_match_on_presentation_and_wire() {
        use Block::Table;
        let book = GrantBook::default();
        let refuse = |nodes, why: &str| {
            let frame = Frame { revision: 1, nodes };
            let wire = encode_frame(&frame);
            assert_eq!(accept_frame(&wire, MAX_ANSWER_BYTES), None, "{why}");
            let err = present_blocks(frame.nodes, &book, 0).unwrap_err();
            assert!(matches!(&err, Invalid(msg) if msg == why), "{err:?}");
        };
        let card = |t: &str, b: &str| Block::Card(t.into(), b.into());
        let badge = |l: &str, s: &str| Block::StatusBadge(l.into(), s.into());
        let row = vec!["h".to_owned(); 8];
        let full = Table(row.clone(), vec![row; 32]);
        let mut nodes = vec![full.clone(), card(&"é".repeat(500), "b"), badge("l", "s")];
        // 264 one-byte cells, 1001 card bytes and two badge bytes.
        nodes.extend(vec![Block::text("x".repeat(1000)); 15]);
        nodes.push(Block::text("x".repeat(117)));
        let frame = present_blocks(nodes.clone(), &book, 0).unwrap();
        assert!(accept_frame(&encode_frame(&frame), MAX_ANSWER_BYTES).is_some());
        nodes.push(Block::text("x"));
        refuse(nodes, "size cap 16384");
        let one = |cell: &str| vec![cell.to_owned()];
        for width in [0, 9] {
            let table = Table(vec!["h".into(); width], vec![]);
            refuse(vec![table], "a table has 1 to 8 columns");
        }
        let tall = Table(one("h"), vec![one("v"); 33]);
        refuse(vec![tall], "a table has at most 32 rows");
        let ragged = Table(one("h"), vec![vec![]]);
        refuse(vec![ragged], "a table row has one cell per column");
        for block in [badge("", "s"), badge("l", "")] {
            refuse(vec![block], "a status badge names a label and a state");
        }
        for (block, why) in [
            (full, "a table belongs at the top level"),
            (card("t", "b"), "a card belongs at the top level"),
            (badge("l", "s"), "a status badge belongs at the top level"),
        ] {
            let items = vec![Item::Blocks(vec![block])];
            let ordered = false;
            refuse(vec![Block::List { ordered, items }], why);
        }
        for (bad, why) in [
            ("\r", elastos_frame_rules::CONTROL),
            (&"x".repeat(1001), "a text has at most 1000 bytes"),
        ] {
            for block in [
                Table(one(bad), vec![]),
                Table(one("h"), vec![one(bad)]),
                card(bad, "b"),
                card("t", bad),
                badge(bad, "s"),
                badge("l", bad),
            ] {
                refuse(vec![block], why);
            }
        }
    }

    fn accepted_nodes(bytes: &[u8], max: usize) -> Vec<Value> {
        accept_frame(bytes, max)
            .map(|frame| frame.nodes)
            .unwrap_or_default()
    }

    fn book_with_photo() -> (GrantBook, &'static str) {
        let mut book = GrantBook::default();
        let photo = "localhost://Users/self/Pictures/a.png";
        book.hold("g1", photo, "read");
        book.note_bytes("g1", b"\x89PNG\r\n\x1a\n");
        (book, photo)
    }

    fn control(action: &str, grant: Option<&str>) -> Block {
        Block::Button {
            action: action.into(),
            spans: vec![Span::Plain("Save".into())],
            grant: grant.map(str::to_string),
            disabled: false,
        }
    }

    #[test]
    fn bus2_ui_picker_grant_resolves_only_the_selection_in_its_own_book() {
        let mut book = GrantBook::default();
        let mut other = GrantBook::default();
        let resource = "localhost://Users/owner/Documents/selected.txt";
        let alias = "elastos://picker/selection";
        assert!(book.blocks_read("picked"));
        book.hold_picked("picked", "token with the folder", resource);
        assert_eq!(book.token_of("picked"), "token with the folder");
        assert_eq!(book.name_of("token with the folder"), "picked");
        assert_eq!(
            other.name_of("token with the folder"),
            "token with the folder"
        );
        assert_eq!(book.read_resource("picked", alias), Some(resource));
        assert_eq!(
            book.read_resource("picked", "localhost://Users/owner/Documents/other.txt"),
            None
        );
        assert!(other.hold_limited("regular", resource, "read", None, None));
        assert_eq!(other.read_resource("regular", alias), None);
        assert!(other.blocks_read("picked"));
        book.revoke("picked");
        assert!(book.blocks_read("picked"));
        assert_eq!(book.read_resource("picked", alias), None);
    }

    #[test]
    fn choice_frame_checks_declared_options_and_keeps_typed_state_on_the_wire() {
        let control = |state| Block::Choice {
            action: "mode".into(),
            spans: Vec::new(),
            grant: None,
            disabled: false,
            state,
        };
        let book = GrantBook::default();
        let select = |options: &[&str], selected: &str| Choice::Select {
            options: options.iter().map(|id| id.to_string()).collect(),
            selected: selected.into(),
        };
        for count in [16, 17] {
            let options = (0..count).map(|i| i.to_string()).collect();
            let selected = "0".into();
            let nodes = vec![control(Choice::Select { options, selected })];
            let frame = Frame { revision: 1, nodes };
            let wire = encode_frame(&frame);
            assert_eq!(accept_frame(&wire, MAX_ANSWER_BYTES).is_some(), count == 16);
            let result = present_blocks(frame.nodes, &book, 0);
            let why = "a select needs 1 to 16 unique option ids and a declared selection";
            match count {
                16 => assert!(result.is_ok()),
                _ => assert!(matches!(result, Err(Invalid(msg)) if msg == why)),
            }
        }
        for invalid in [
            select(&[], "quiet"),
            select(&["quiet", "quiet"], "quiet"),
            select(&["quiet"], "missing"),
            select(&["<bad>"], "<bad>"),
        ] {
            assert!(present_blocks(vec![control(invalid)], &book, 0).is_err());
        }
        for (state, kind, key, value) in [
            (Choice::Toggle(false), "toggle", "checked", json!(false)),
            (
                select(&["quiet", "loud"], "quiet"),
                "select",
                "selected",
                json!("quiet"),
            ),
        ] {
            let frame = present_blocks(vec![control(state)], &book, 0).unwrap();
            let wire = encode_frame(&frame);
            let nodes = accepted_nodes(&wire, MAX_ANSWER_BYTES);
            assert_eq!(nodes[0]["kind"], kind);
            assert_eq!(nodes[0][key], value);
            let mut bad: Value = serde_json::from_slice(&wire).unwrap();
            bad["nodes"][0][key] = json!("undeclared");
            assert!(
                accepted_nodes(&serde_json::to_vec(&bad).unwrap(), MAX_ANSWER_BYTES).is_empty()
            );
        }
    }

    #[test]
    fn button_caps_apply_across_nested_blocks_and_wire_answers() {
        let book = GrantBook::default();
        let valid: Vec<_> = (0..MAX_BUTTONS)
            .map(|i| control(&format!("save-{i}"), None))
            .collect();
        let frame = present_blocks(valid.clone(), &book, 0).unwrap();
        assert_eq!(
            accepted_nodes(&encode_frame(&frame), MAX_ANSWER_BYTES).len(),
            MAX_BUTTONS
        );
        let mut too_many = valid;
        too_many.push(control("extra", None));
        assert!(present_blocks(too_many, &book, 0).is_err());
        assert!(present_blocks(
            vec![
                control("save", None),
                Block::List {
                    ordered: false,
                    items: vec![Item::Blocks(vec![control("save", None)])]
                }
            ],
            &book,
            0
        )
        .is_err());
        for action in [
            "",
            "Save",
            "save now",
            "é",
            &"a".repeat(MAX_ACTION_BYTES + 1),
        ] {
            assert!(present_blocks(vec![control(action, None)], &book, 0).is_err());
        }
        assert!(
            present_blocks(vec![control(&"a".repeat(MAX_ACTION_BYTES), None)], &book, 0).is_ok()
        );
        let mut wire: Value = serde_json::from_slice(&encode_frame(&frame)).unwrap();
        wire["nodes"][1]["action"] = wire["nodes"][0]["action"].clone();
        assert!(accepted_nodes(&serde_json::to_vec(&wire).unwrap(), MAX_ANSWER_BYTES).is_empty());
        wire["nodes"][1]["action"] = json!("unique");
        wire["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"kind":"button", "action":"extra", "spans":[], "disabled":false}));
        assert!(accepted_nodes(&serde_json::to_vec(&wire).unwrap(), MAX_ANSWER_BYTES).is_empty());
    }

    #[test]
    fn a_button_grant_needs_ownership_and_expiry_but_confers_no_read() {
        let mut book = GrantBook::default();
        assert!(present_blocks(vec![control("save", Some("g"))], &book, 0).is_err());
        book.hold_limited("g", "localhost://note", "write", None, Some(10));
        let mut frame = present_blocks(vec![control("save", Some("g"))], &book, 9).unwrap();
        assert!(present_blocks(vec![control("save", Some("g"))], &book, 10).is_err());
        assert!(blank_grant(&mut frame, "g"));
        assert!(matches!(
            super::control(&frame.nodes, "save", InputKind::Press),
            Some((Some("g"), true, super::ControlKind::Press))
        ));
        let bytes = encode_frame(&frame);
        assert!(!String::from_utf8_lossy(&bytes).contains("localhost"));
        assert_eq!(
            accepted_nodes(&bytes, MAX_ANSWER_BYTES)[0]["disabled"],
            true
        );
        book.revoke("g");
        assert!(present_blocks(vec![control("save", Some("g"))], &book, 9).is_err());
    }

    #[test]
    fn a_live_grant_backs_only_its_own_resource_and_action() {
        const SEND: &str = "elastos://messaging/inbox/send";
        let mut book = GrantBook::default();
        book.hold("read", SEND, "read");
        book.hold("next", "elastos://messaging/inbox/next_event", "message");
        book.hold("near", "elastos://messaging/inboxes/*", "message");
        book.hold_limited("old", SEND, "message", None, Some(1));
        book.hold_limited("once", SEND, "message", Some(1), None);
        assert_eq!(
            book.live_grant_for(SEND, "message").as_deref(),
            Some("once")
        );
        book.spend("once");
        assert_eq!(book.live_grant_for(SEND, "message"), None);
        book.hold("all", "elastos://messaging/inbox/*", "message");
        assert_eq!(book.live_grant_for(SEND, "message").as_deref(), Some("all"));
        book.revoke("all");
        assert_eq!(book.live_grant_for(SEND, "message"), None);
        book.hold("last", SEND, "message");
        book.clear();
        assert_eq!(book.live_grant_for(SEND, "message"), None);
    }

    #[test]
    fn frame_wire_requires_exactly_revision_and_nodes() {
        for wire in [
            json!({"nodes":[{"kind":"rule"}]}),
            json!({"revision":-1,"nodes":[{"kind":"rule"}]}),
            json!({"revision":1,"nodes":[{"kind":"rule"}],"extra":true}),
        ] {
            assert!(
                accepted_nodes(&serde_json::to_vec(&wire).unwrap(), MAX_ANSWER_BYTES).is_empty()
            );
        }
        let bytes = encode_frame(&Frame {
            revision: 42,
            nodes: vec![Block::Rule],
        });
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["revision"],
            42
        );
        let accepted = accept_frame(&bytes, MAX_ANSWER_BYTES).unwrap();
        assert_eq!(accepted.revision, 42);
        assert_eq!(accepted.nodes.len(), 1);
    }

    #[test]
    fn a_script_shaped_string_is_text() {
        let (book, _) = book_with_photo();
        let frame =
            present_blocks(vec![Block::text("<script>alert(1)</script>")], &book, 0).unwrap();
        assert_eq!(frame.nodes, vec![Block::text("<script>alert(1)</script>")]);
        let answer = encode_frame(&frame);
        let accepted = accepted_nodes(&answer, 48 * 1024);
        assert_eq!(accepted[0]["spans"][0]["text"], "<script>alert(1)</script>");
        let mut with_grant = serde_json::from_slice::<Value>(&answer).unwrap();
        with_grant["nodes"][0]["grant"] = json!("g1");
        assert!(accepted_nodes(&serde_json::to_vec(&with_grant).unwrap(), 48 * 1024).is_empty());
    }

    #[test]
    fn an_image_needs_a_read_grant_on_an_image() {
        let (mut book, photo) = book_with_photo();
        book.hold("g-write", photo, "write");
        book.hold(
            "g-text",
            "localhost://Users/self/Documents/note.txt",
            "read",
        );
        book.note_bytes("g-text", b"note");
        book.hold_limited("g-old", photo, "read", None, Some(5));
        book.note_bytes("g-old", b"\x89PNG\r\n\x1a\n");
        let now = 10;
        let show = present_blocks(vec![Block::image("g1", "")], &book, now).unwrap();
        assert_eq!(show.nodes, vec![Block::image("g1", photo)]);
        let missing = present_blocks(vec![Block::image("g-missing", "")], &book, now).unwrap_err();
        assert!(
            matches!(missing, PresentError::Denied(ref message) if message.contains("not a grant"))
        );
        book.revoke("g1");
        let revoked = present_blocks(vec![Block::image("g1", "")], &book, now).unwrap_err();
        assert!(
            matches!(revoked, PresentError::Denied(ref message) if message.contains("was revoked"))
        );
        let write = present_blocks(vec![Block::image("g-write", "")], &book, now).unwrap_err();
        assert!(
            matches!(write, PresentError::Denied(ref message) if message.contains("does not allow read"))
        );
        let text = present_blocks(vec![Block::image("g-text", "")], &book, now).unwrap_err();
        assert!(
            matches!(text, PresentError::Denied(ref message) if message.contains("is not an image"))
        );
        let expired = present_blocks(vec![Block::image("g-old", "")], &book, now).unwrap_err();
        assert!(
            matches!(expired, PresentError::Denied(ref message) if message.contains("expired"))
        );
    }

    #[test]
    fn an_unread_grant_does_not_back_a_picture() {
        let (mut book, photo) = book_with_photo();
        book.hold("g-unread", photo, "read");
        let unread = present_blocks(vec![Block::image("g-unread", "")], &book, 0).unwrap_err();
        assert!(
            matches!(&unread, PresentError::Denied(message) if message.contains("is not an image"))
        );
        book.note_bytes("g-unread", b"\x89PNG\r\n\x1a\n");
        let read = present_blocks(vec![Block::image("g-unread", "")], &book, 0).unwrap();
        assert_eq!(read.nodes, vec![Block::image("g-unread", photo)]);
    }

    #[test]
    fn quote_paragraphs_are_capped() {
        let (book, _) = book_with_photo();
        let many = vec![Vec::new(); MAX_QUOTE_PARAGRAPHS + 1];
        let error = present_blocks(vec![Block::Quote { paragraphs: many }], &book, 0).unwrap_err();
        assert!(
            matches!(&error, PresentError::Invalid(message) if message.contains("32 quote paragraphs"))
        );
        let fits = vec![Vec::new(); MAX_QUOTE_PARAGRAPHS];
        let frame = present_blocks(vec![Block::Quote { paragraphs: fits }], &book, 0).unwrap();
        assert_eq!(frame.nodes.len(), 1);
        // The cleaned route holds the same cap: one paragraph over refuses
        // the whole answer, the cap exactly passes.
        let over = json!({
            "revision": 0,
            "nodes": [{
                "kind": "quote",
                "paragraphs": vec![Vec::<Value>::new(); MAX_QUOTE_PARAGRAPHS + 1],
            }],
        });
        let bytes = serde_json::to_vec(&over).unwrap();
        assert!(accepted_nodes(&bytes, 48 * 1024).is_empty());
        let answer = encode_frame(&frame);
        assert_eq!(accepted_nodes(&answer, 48 * 1024).len(), 1);
    }

    #[test]
    fn a_nested_list_at_the_depth_cap_holds_no_blocks() {
        let deep = json!({
            "revision": 0,
            "nodes": [{
                "kind": "list",
                "ordered": false,
                "items": [{
                    "blocks": [{
                        "kind": "list",
                        "ordered": false,
                        "items": [{ "blocks": [] }],
                    }],
                }],
            }],
        });
        let bytes = serde_json::to_vec(&deep).unwrap();
        assert!(accepted_nodes(&bytes, 48 * 1024).is_empty());
    }

    #[test]
    fn one_grant_across_two_images_names_one_grant() {
        let frame = Frame {
            revision: 0,
            nodes: vec![
                Block::image("g1", "localhost://Users/self/Pictures/a.png"),
                Block::image("g1", "localhost://Users/self/Pictures/b.png"),
            ],
        };
        assert_eq!(image_grant_ids(&frame), vec!["g1".to_string()]);
    }

    #[test]
    fn a_revoke_leaves_a_named_empty_place() {
        let mut frame = Frame {
            revision: 0,
            nodes: vec![
                Block::text("stay"),
                Block::Image {
                    grant: "g1".into(),
                    alt: "a cat".into(),
                    resource: "localhost://Users/self/Pictures/a.png".into(),
                    empty: false,
                },
            ],
        };
        assert!(blank_grant(&mut frame, "g1"));
        match &frame.nodes[1] {
            Block::Image {
                empty,
                alt,
                resource,
                ..
            } => {
                assert!(*empty);
                assert_eq!(alt, "a cat");
                assert_eq!(resource, "localhost://Users/self/Pictures/a.png");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(frame.nodes[0], Block::text("stay"));
        assert_eq!(
            presented_image_grant(&frame.nodes, "localhost://Users/self/Pictures/a.png"),
            None
        );
    }

    #[test]
    fn a_second_hold_keeps_the_earlier_expiry() {
        let mut book = GrantBook::default();
        let photo = "localhost://Users/self/Pictures/a.png";
        assert!(book.hold("g1", photo, "read"));
        assert!(book.hold_limited("g1", photo, "read", None, Some(1)));
        assert!(book.blocks_read("g1"), "the tighter expiry applies");
        assert!(book.hold("g1", photo, "read"));
        assert!(
            book.blocks_read("g1"),
            "a later open hold does not clear it"
        );
    }

    #[test]
    fn a_repeat_revoke_does_not_move_the_epoch() {
        let mut book = GrantBook::default();
        book.hold("g1", "localhost://Local/a", "read");
        book.revoke("g1");
        let epoch = book.epoch();
        book.revoke("g1");
        book.revoke("g1");
        assert_eq!(book.epoch(), epoch, "a repeated revoke changes nothing");
        book.hold("g2", "localhost://Local/b", "read");
        book.revoke("g2");
        assert_ne!(book.epoch(), epoch, "a held grant still moves the epoch");
        let again = book.epoch();
        book.revoke("never-held");
        assert_ne!(book.epoch(), again, "a new id is a change");
        let parked = book.epoch();
        book.revoke("never-held");
        assert_eq!(book.epoch(), parked);
        book.revoke("drop-0");
        for n in 1..=32 {
            book.revoke(&format!("drop-{n}"));
        }
        let parked = book.epoch();
        book.revoke("drop-0");
        assert_eq!(
            book.epoch(),
            parked,
            "an id already in the dropped ring is not a change"
        );
    }

    #[test]
    fn a_spent_grant_still_backs_a_presented_image() {
        let mut book = GrantBook::default();
        book.hold_limited(
            "once",
            "localhost://Users/self/Pictures/a.png",
            "read",
            Some(1),
            None,
        );
        book.spend("once");
        assert!(book.blocks_read("once"), "the last use is spent");
        assert!(
            book.holds_unexpired("once"),
            "holds_unexpired is the one hold rule"
        );
        assert!(
            !book.blocks_presented_image("once"),
            "spending the last use keeps the presented image"
        );
        book.hold_limited(
            "old",
            "localhost://Users/self/Pictures/a.png",
            "read",
            None,
            Some(1),
        );
        assert!(
            book.blocks_presented_image("old"),
            "an expired grant drops it"
        );
        book.revoke("once");
        assert!(
            book.blocks_presented_image("once"),
            "a revoke drops the presented image"
        );
    }

    #[test]
    fn an_id_that_left_the_dropped_ring_still_blocks_a_read() {
        let mut book = GrantBook::default();
        for n in 0..(MAX_HELD_GRANTS + elastos_frame_rules::MAX_REVOKED + 1) {
            book.hold(
                &format!("g{n}"),
                "localhost://Users/self/Pictures/a.png",
                "read",
            );
        }
        assert!(
            book.dropped.iter().all(|id| id != "g0"),
            "g0 has left the dropped ring"
        );
        assert!(
            book.blocks_read("g0"),
            "an id that is not a held grant cannot be read"
        );
    }

    #[test]
    fn bounds_refuse_depth_size_and_level() {
        let (book, _) = book_with_photo();
        let deep = Block::List {
            ordered: false,
            items: vec![Item::Blocks(vec![Block::List {
                ordered: false,
                items: vec![Item::Blocks(vec![Block::text("too deep")])],
            }])],
        };
        let err = present_blocks(vec![deep], &book, 0).unwrap_err();
        assert!(matches!(err, PresentError::Invalid(ref message) if message.contains("depth cap")));
        let err = present_blocks(vec![Block::text("x".repeat(MAX_TEXT_BYTES + 1))], &book, 0)
            .unwrap_err();
        assert!(matches!(err, PresentError::Invalid(ref message) if message.contains("1000")));
        let err = present_blocks(
            vec![Block::Heading {
                level: 0,
                spans: vec![Span::Plain("x".into())],
            }],
            &book,
            0,
        )
        .unwrap_err();
        assert!(matches!(err, PresentError::Invalid(ref message) if message.contains("1 to 6")));
        let mut book = GrantBook::default();
        for n in 0..40 {
            let id = format!("g{n}");
            book.hold(&id, "localhost://Users/self/Pictures/a.png", "read");
            book.note_bytes(&id, b"\x89PNG\r\n\x1a\n");
            book.revoke(&id);
        }
        assert!(book.grant_slots() <= 32);
        let latest = present_blocks(vec![Block::image("g39", "")], &book, 0).unwrap_err();
        assert!(
            matches!(latest, PresentError::Denied(ref message) if message.contains("was revoked")),
            "{latest:?}"
        );
        let oldest = present_blocks(vec![Block::image("g0", "")], &book, 0).unwrap_err();
        assert!(
            matches!(oldest, PresentError::Denied(ref message) if message.contains("not among the 32")),
            "{oldest:?}"
        );
        let never = present_blocks(vec![Block::image("never", "")], &book, 0).unwrap_err();
        assert!(
            matches!(never, PresentError::Denied(ref message) if message.contains("not a grant") && !message.contains("not among the 32")),
            "an id that was never revoked must not claim the revoke list, got {never:?}"
        );
    }

    #[test]
    fn an_evicted_grant_blocks_a_read() {
        let mut book = GrantBook::default();
        book.hold("old", "localhost://Users/self/Pictures/a.png", "read");
        for n in 0..MAX_HELD_GRANTS {
            book.hold(
                &format!("g{n}"),
                "localhost://Users/self/Pictures/a.png",
                "read",
            );
        }
        assert!(
            book.blocks_read("old"),
            "evicting a grant must block a later read"
        );
        let err = present_blocks(vec![Block::image("old", "")], &book, 0).unwrap_err();
        assert!(
            matches!(err, PresentError::Denied(ref message) if message.contains("old")),
            "{err:?}"
        );
    }

    #[test]
    fn a_control_other_than_newline_or_tab_is_refused_by_name() {
        let (book, _) = book_with_photo();
        let err = present_blocks(vec![Block::text("a\u{0000}b")], &book, 0).unwrap_err();
        assert!(
            matches!(err, PresentError::Invalid(ref message) if message == "a text has a control character other than newline or tab"),
            "{err:?}"
        );
        let frame = present_blocks(vec![Block::text("a\nb\tc\"\\")], &book, 0).unwrap();
        let encoded = encode_frame(&frame);
        let accepted = accepted_nodes(&encoded, MAX_ANSWER_BYTES);
        assert_eq!(accepted[0]["spans"][0]["text"], "a\nb\tc\"\\");
        let control = serde_json::json!({
            "revision": 0,
            "nodes": [{
                "kind": "paragraph",
                "spans": [{ "style": "plain", "text": "a\u{0001}b" }]
            }]
        });
        assert!(
            accepted_nodes(&serde_json::to_vec(&control).unwrap(), MAX_ANSWER_BYTES).is_empty(),
            "page input checks the control rule again"
        );
    }

    #[test]
    fn the_worst_legal_document_fits_the_answer_and_round_trips() {
        let (book, photo) = book_with_photo();
        let slash = "\\".repeat(MAX_TEXT_BYTES);
        let mut spans = Vec::new();
        let mut left = MAX_DOCUMENT_BYTES - photo.len();
        while left > 0 {
            let n = left.min(MAX_TEXT_BYTES);
            spans.push(Span::Plain("\\".repeat(n)));
            left -= n;
        }
        assert_eq!(slash.len(), MAX_TEXT_BYTES);
        let frame = present_blocks(
            vec![Block::Paragraph { spans }, Block::image("g1", photo)],
            &book,
            0,
        )
        .unwrap();
        let encoded = encode_frame(&frame);
        assert!(encoded.len() <= MAX_ANSWER_BYTES, "{}", encoded.len());
        let accepted = accepted_nodes(&encoded, MAX_ANSWER_BYTES);
        assert_eq!(accepted.len(), 2);
        let text: String = accepted[0]["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|span| span["text"].as_str().unwrap())
            .collect();
        assert_eq!(text.len(), MAX_DOCUMENT_BYTES - photo.len());
        assert!(text.chars().all(|ch| ch == '\\'));
        assert_eq!(accepted[1]["resource"], photo);
        let mut wide = Vec::new();
        for _ in 0..MAX_BLOCKS + 1 {
            wide.push(json!({ "kind": "rule" }));
        }
        assert!(accepted_nodes(
            &serde_json::to_vec(&json!({ "revision": 0, "nodes": wide })).unwrap(),
            MAX_ANSWER_BYTES
        )
        .is_empty());
    }

    #[test]
    fn trip_frame_json_is_encode_frame() {
        let (mut book, _) = book_with_photo();
        let photo = "localhost://Users/self/Pictures/cat.png";
        book.hold("cat", photo, "read");
        book.note_bytes("cat", b"\x89PNG\r\n\x1a\n");
        let frame = present_blocks(
            vec![
                Block::Heading {
                    level: 1,
                    spans: vec![Span::Plain("Trip notes".into())],
                },
                Block::Paragraph {
                    spans: vec![
                        Span::Plain("Pack ".into()),
                        Span::Strong("boots".into()),
                        Span::Plain(", ".into()),
                        Span::Emphasis("socks".into()),
                        Span::Plain(" and a ".into()),
                        Span::Code("map".into()),
                        Span::Plain(".".into()),
                    ],
                },
                Block::List {
                    ordered: false,
                    items: vec![
                        Item::Spans(vec![Span::Plain("tent".into())]),
                        Item::Spans(vec![Span::Plain("stove".into())]),
                    ],
                },
                Block::List {
                    ordered: true,
                    items: vec![
                        Item::Spans(vec![Span::Plain("drive".into())]),
                        Item::Spans(vec![Span::Plain("walk".into())]),
                    ],
                },
                Block::Quote {
                    paragraphs: vec![vec![Span::Plain("Leave early.".into())]],
                },
                Block::Rule,
                Block::Code {
                    text: "fn go() {}".into(),
                },
                Block::Image {
                    grant: "cat".into(),
                    alt: "a cat".into(),
                    resource: String::new(),
                    empty: false,
                },
            ],
            &book,
            0,
        )
        .unwrap();
        let encoded = encode_frame(&frame);
        let fixture =
            include_bytes!("../../../../../examples/docs-viewer/bus2/fixtures/trip-frame.json");
        assert_eq!(encoded, fixture);
    }

    /// 16,384 `[`, the same many `{"a":`, and a 16 KiB string. Each ends
    fn document_paragraphs(total: usize) -> Vec<Block> {
        let mut blocks = Vec::new();
        let mut used = 0;
        while used < total {
            let take = (total - used).min(962);
            blocks.push(Block::text("a".repeat(take)));
            used += take;
        }
        blocks.push(Block::Button {
            action: "view.outline".into(),
            spans: vec![Span::Plain("Outline".into())],
            grant: None,
            disabled: false,
        });
        blocks.push(Block::Button {
            action: "view.document".into(),
            spans: vec![Span::Plain("Document".into())],
            grant: None,
            disabled: false,
        });
        blocks
    }

    #[test]
    fn document_buttons_count_toward_the_size_cap() {
        let book = GrantBook::default();
        assert!(present_blocks(document_paragraphs(16_344), &book, 0).is_ok());
        let over = present_blocks(document_paragraphs(16_345), &book, 0).unwrap_err();
        assert!(format!("{over:?}").contains("size cap 16384"), "{over:?}");
        let large = present_blocks(document_paragraphs(20 * 1024), &book, 0).unwrap_err();
        assert!(format!("{large:?}").contains("size cap 16384"), "{large:?}");
    }

    /// Invalid. The check runs in a child: a stack overflow there fails this
    /// row, and the suite process stays up.
    #[test]
    fn hostile_json_does_not_kill_the_process() {
        if std::env::var_os("RA3_HOSTILE_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "providers::bus2_ui::tests::hostile_json_does_not_kill_the_process",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env("RA3_HOSTILE_CHILD", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}{stderr}");
            assert!(stdout.contains("deep document: Invalid"), "{stdout}");
            return;
        }
        let mut deep = String::new();
        for _ in 0..200 {
            deep.push_str("{\"a\":");
        }
        deep.push('0');
        for _ in 0..200 {
            deep.push('}');
        }
        let err = serde_json::from_str::<Value>(&deep).unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("recursion"),
            "{err}"
        );
        assert!(accepted_nodes(deep.as_bytes(), usize::MAX).is_empty());
        let many = "[".repeat(16 * 1024);
        assert!(accepted_nodes(many.as_bytes(), usize::MAX).is_empty());
        let read_err = crate::providers::bus2_stream::read_cap(many.as_bytes()).unwrap_err();
        assert!(read_err.contains("over 256"), "{read_err}");
        let deep_read = crate::providers::bus2_stream::read_cap(deep.as_bytes()).unwrap_err();
        assert!(deep_read.contains("over 256"), "{deep_read}");
        let nested = "[".repeat(100);
        let nested_read = crate::providers::bus2_stream::read_cap(nested.as_bytes()).unwrap_err();
        assert!(nested_read.contains("depth cap"), "{nested_read}");
        let wide: Vec<_> = (0..1000).map(|_| json!({ "kind": "rule" })).collect();
        assert!(accepted_nodes(
            &serde_json::to_vec(&json!({ "revision": 0, "nodes": wide })).unwrap(),
            usize::MAX
        )
        .is_empty());
        let mut keys = serde_json::Map::new();
        keys.insert("nodes".into(), json!([]));
        for n in 0..1000 {
            keys.insert(format!("k{n}"), json!(1));
        }
        assert!(accepted_nodes(
            &serde_json::to_vec(&Value::Object(keys)).unwrap(),
            usize::MAX
        )
        .is_empty());
        println!("deep document: Invalid");
    }
}
