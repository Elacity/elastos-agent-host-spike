//! Typed UI document. The guest sends blocks. The host stores blocks.
//!
//! There is no media type and no document JSON, so there is no key scan and
//! no blocklist. A string is text. An image is a grant id. Script, a URI,
//! and raw bytes are not values of this type.
//!
//! Bounds: 32 blocks, 64 spans, 32 list items, depth 2, 1000 text bytes in
//! one string, 16 KiB of text and resource names in one document. Depth 1 is
//! the document. A list item's blocks are depth 2. A list at depth 2 holds
//! spans only. A text may contain newline and tab. Any other C0 control is
//! refused by name. A document that passes here fits the 48 KiB answer.
//!
//! A picture goes when the grant is revoked or the app stops. A token's own
//! expiry is honoured when it has one, and today's read grants have none.
//! An old bridge answer without `expires_at_ms` is a grant with no time limit.

use serde_json::{json, Value};

pub use elastos_frame_rules::{
    is_image, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DEPTH, MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_SPANS,
    MAX_TEXT_BYTES,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    Plain(String),
    Strong(String),
    Emphasis(String),
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Spans(Vec<Span>),
    Blocks(Vec<Block>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    Rule,
    Image {
        grant: String,
        alt: String,
        resource: String,
        empty: bool,
        expires_at_ms: Option<u64>,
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
            expires_at_ms: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub nodes: Vec<Block>,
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
    closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldGrant {
    id: String,
    resource: String,
    actions: Vec<String>,
    image: bool,
    expires_at_ms: Option<u64>,
}

impl GrantBook {
    pub fn hold(&mut self, id: &str, resource: &str, action: &str) {
        self.hold_until(id, resource, action, None);
    }

    /// `expires_at_ms` is the token's unix expiry in milliseconds, when the
    /// token has one. A picture goes when the grant is revoked or the app
    /// stops. A token's own expiry is honoured when it has one, and today's
    /// read grants have none. An old bridge answer without `expires_at_ms`
    /// is a grant with no time limit. The monotonic half of a token expiry
    /// does not cross the bridge, so the picture can blank at the start of
    /// the expiry second.
    pub fn hold_until(
        &mut self,
        id: &str,
        resource: &str,
        action: &str,
        expires_at_ms: Option<u64>,
    ) {
        elastos_frame_rules::forget(&mut self.revoked, &mut self.dropped, id);
        if let Some(grant) = self.grants.iter_mut().find(|grant| grant.id == id) {
            grant.expires_at_ms = expires_at_ms;
            return;
        }
        if self.grants.len() == MAX_HELD_GRANTS {
            let old = self.grants.remove(0);
            if self.dropped.len() == elastos_frame_rules::MAX_REVOKED {
                self.dropped.remove(0);
            }
            self.dropped.push(old.id);
        }
        self.grants.push(HeldGrant {
            id: id.to_string(),
            resource: resource.to_string(),
            actions: vec![action.to_string()],
            image: false,
            expires_at_ms,
        });
    }

    /// The bytes of a read this guest finished. An image is PNG, JPEG, or WebP.
    pub fn note_bytes(&mut self, id: &str, bytes: &[u8]) {
        if let Some(grant) = self.grants.iter_mut().find(|grant| grant.id == id) {
            grant.image = is_image(bytes);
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
        if let Some(pos) = held {
            self.grants.remove(pos);
        }
        elastos_frame_rules::push_revoke(&mut self.revoked, &mut self.dropped, id);
    }

    pub fn due(&self, now_ms: u64) -> Vec<String> {
        self.grants
            .iter()
            .filter(|grant| grant.expires_at_ms.is_some_and(|at| now_ms >= at))
            .map(|grant| grant.id.clone())
            .collect()
    }

    pub fn clear(&mut self) {
        self.grants.clear();
        self.revoked.clear();
        self.dropped.clear();
        self.closed = true;
    }

    /// A revoked, forgotten, or closed grant cannot back a read.
    pub fn blocks_read(&self, id: &str) -> bool {
        self.closed
            || self.revoked.iter().any(|kept| kept == id)
            || self.dropped.iter().any(|kept| kept == id)
    }

    /// The same refusal as a revoked, dropped, or expired grant on a read.
    /// A grant this book does not hold yet has no expiry here, so the first
    /// read still reaches the bridge. Today's read grants carry no expiry.
    pub fn read_refusal(&self, id: &str, now_ms: u64) -> Option<String> {
        let expires_at_ms = self
            .grants
            .iter()
            .find(|grant| grant.id == id)
            .and_then(|grant| grant.expires_at_ms);
        elastos_frame_rules::read_refusal(id, &self.revoked, &self.dropped, expires_at_ms, now_ms)
    }

    /// A read grant for `resource` that a finished read marked as an image,
    /// still held, and not past its own expiry. A closed book has none.
    /// Today's grants carry no expiry, so they stay until revoke.
    pub fn live_picture(&self, resource: &str, now_ms: u64) -> Option<String> {
        if self.closed || resource.is_empty() {
            return None;
        }
        self.grants.iter().find_map(|grant| {
            let live = grant.resource == resource
                && grant.image
                && grant.actions.iter().any(|action| action == "read")
                && grant.expires_at_ms.is_none_or(|at| now_ms < at);
            live.then(|| grant.id.clone())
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
    text: usize,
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
        text: 0,
    };
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        out.push(check_block(block, 1, book, now_ms, &mut counts)?);
    }
    let encoded = encode_frame(&out);
    if encoded.is_empty() || encoded.len() > MAX_ANSWER_BYTES {
        return Err(PresentError::Invalid("the answer does not fit".into()));
    }
    Ok(Frame { nodes: out })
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
            let mut out = Vec::with_capacity(paragraphs.len());
            for paragraph in paragraphs {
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
        Block::Rule => Ok(Block::Rule),
        Block::Image { grant, alt, .. } => {
            count_text(&alt, counts)?;
            let (resource, expires_at_ms) = image_grant(&grant, book, now_ms)?;
            count_text(&resource, counts)?;
            Ok(Block::Image {
                grant,
                alt,
                resource,
                empty: false,
                expires_at_ms,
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

fn image_grant(
    grant: &str,
    book: &GrantBook,
    now_ms: u64,
) -> Result<(String, Option<u64>), PresentError> {
    let found = book.grants.iter().find(|item| item.id == grant);
    let held = found.map(|item| elastos_frame_rules::ImageGrant {
        resource: item.resource.as_str(),
        read: item.actions.iter().any(|action| action == "read"),
        image: item.image,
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
    Ok((found.resource.clone(), found.expires_at_ms))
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

/// An image whose grant time has passed becomes a named empty place.
pub fn blank_expired(frame: &mut Frame, now_ms: u64) -> Vec<String> {
    let mut due = Vec::new();
    fn walk(nodes: &mut [Block], now_ms: u64, due: &mut Vec<String>) {
        for node in nodes {
            match node {
                Block::List { items, .. } => {
                    for item in items {
                        if let Item::Blocks(nested) = item {
                            walk(nested, now_ms, due);
                        }
                    }
                }
                Block::Image {
                    grant,
                    empty,
                    expires_at_ms,
                    ..
                } if expires_at_ms.is_some_and(|at| now_ms >= at) && !*empty => {
                    *empty = true;
                    due.push(grant.clone());
                }
                _ => {}
            }
        }
    }
    walk(&mut frame.nodes, now_ms, &mut due);
    due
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
            _ => {}
        }
    }
}

/// The frame still shows `resource` as a picture.
pub fn shows_picture(nodes: &[Block], resource: &str) -> bool {
    !resource.is_empty()
        && nodes.iter().any(|node| match node {
            Block::Image {
                resource: named,
                empty,
                ..
            } => !empty && named == resource,
            Block::List { items, .. } => items.iter().any(
                |item| matches!(item, Item::Blocks(nested) if shows_picture(nested, resource)),
            ),
            _ => false,
        })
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
                Block::Image { grant, empty, .. } if !empty && !grant.is_empty() => {
                    ids.push(grant.clone());
                }
                _ => {}
            }
        }
    }
    walk(&frame.nodes, &mut ids);
    ids
}

/// Home's frame. No grant id and no image bytes.
pub fn encode_frame(nodes: &[Block]) -> Vec<u8> {
    serde_json::to_vec(&json!({ "nodes": nodes.iter().map(encode_block).collect::<Vec<_>>() }))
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
        Block::Rule => json!({ "kind": "rule" }),
        Block::Image {
            resource,
            alt,
            empty,
            ..
        } => json!({
            "kind": "image",
            "resource": resource,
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
    text: usize,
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

/// A Home answer. One bad node, or a count past the document caps, refuses the
/// whole answer. Grant ids are not a field.
pub fn accept_frame(bytes: &[u8], max: usize) -> Vec<Value> {
    if bytes.len() > max {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let Some(object) = value.as_object() else {
        return Vec::new();
    };
    if object.len() != 1 {
        return Vec::new();
    }
    let Some(nodes) = object.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut caps = Caps {
        blocks: 0,
        spans: 0,
        items: 0,
        text: 0,
    };
    let mut out = Vec::new();
    for node in nodes {
        let Some(clean) = clean_block(node, 1, &mut caps) else {
            return Vec::new();
        };
        out.push(clean);
    }
    out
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
        "rule" if object.len() == 1 => Some(json!({ "kind": "rule" })),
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
    let blocks = object.get("blocks")?.as_array()?;
    let mut nested = Vec::new();
    for block in blocks {
        nested.push(clean_block(block, depth + 1, caps)?);
    }
    Some(json!({ "blocks": nested }))
}

/// Wall time when the test clock is unset. `0` on the provider clock means this.
pub fn host_now(set: u64) -> u64 {
    if set != 0 {
        return set;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book_with_photo() -> (GrantBook, &'static str) {
        let mut book = GrantBook::default();
        let photo = "localhost://Users/self/Pictures/a.png";
        book.hold("g1", photo, "read");
        book.note_bytes("g1", b"\x89PNG\r\n\x1a\n");
        (book, photo)
    }

    #[test]
    fn a_script_shaped_string_is_text() {
        let (book, _) = book_with_photo();
        let frame =
            present_blocks(vec![Block::text("<script>alert(1)</script>")], &book, 0).unwrap();
        assert_eq!(frame.nodes, vec![Block::text("<script>alert(1)</script>")]);
        let answer = encode_frame(&frame.nodes);
        let accepted = accept_frame(&answer, 48 * 1024);
        assert_eq!(accepted[0]["spans"][0]["text"], "<script>alert(1)</script>");
        let mut with_grant = serde_json::from_slice::<Value>(&answer).unwrap();
        with_grant["nodes"][0]["grant"] = json!("g1");
        assert!(accept_frame(&serde_json::to_vec(&with_grant).unwrap(), 48 * 1024).is_empty());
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
        book.hold_until("g-old", photo, "read", Some(5));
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
    fn revoke_and_expiry_leave_a_named_empty_place() {
        let mut frame = Frame {
            nodes: vec![
                Block::text("stay"),
                Block::Image {
                    grant: "g1".into(),
                    alt: "a cat".into(),
                    resource: "localhost://Users/self/Pictures/a.png".into(),
                    empty: false,
                    expires_at_ms: Some(10),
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
        frame.nodes[1] = Block::Image {
            grant: "g1".into(),
            alt: "a cat".into(),
            resource: "localhost://Users/self/Pictures/a.png".into(),
            empty: false,
            expires_at_ms: Some(10),
        };
        assert_eq!(blank_expired(&mut frame, 10), vec!["g1".to_string()]);
        assert!(matches!(frame.nodes[1], Block::Image { empty: true, .. }));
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
        let encoded = encode_frame(&frame.nodes);
        let accepted = accept_frame(&encoded, MAX_ANSWER_BYTES);
        assert_eq!(accepted[0]["spans"][0]["text"], "a\nb\tc\"\\");
        let control = serde_json::json!({
            "nodes": [{
                "kind": "paragraph",
                "spans": [{ "style": "plain", "text": "a\u{0001}b" }]
            }]
        });
        assert!(
            accept_frame(&serde_json::to_vec(&control).unwrap(), MAX_ANSWER_BYTES).is_empty(),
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
        let encoded = encode_frame(&frame.nodes);
        assert!(encoded.len() <= MAX_ANSWER_BYTES, "{}", encoded.len());
        let accepted = accept_frame(&encoded, MAX_ANSWER_BYTES);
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
        assert!(accept_frame(
            &serde_json::to_vec(&json!({ "nodes": wide })).unwrap(),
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
                    expires_at_ms: None,
                },
            ],
            &book,
            0,
        )
        .unwrap();
        let encoded = encode_frame(&frame.nodes);
        let fixture =
            include_bytes!("../../../../../examples/docs-viewer/bus2/fixtures/trip-frame.json");
        assert_eq!(encoded, fixture);
    }

    /// 16,384 `[`, the same many `{"a":`, and a 16 KiB string. Each ends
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
        assert!(accept_frame(deep.as_bytes(), usize::MAX).is_empty());
        let many = "[".repeat(16 * 1024);
        assert!(accept_frame(many.as_bytes(), usize::MAX).is_empty());
        let read_err = crate::providers::bus2_stream::read_cap(many.as_bytes()).unwrap_err();
        assert!(read_err.contains("not JSON"), "{read_err}");
        let deep_read = crate::providers::bus2_stream::read_cap(deep.as_bytes()).unwrap_err();
        assert!(deep_read.contains("not JSON"), "{deep_read}");
        let wide: Vec<_> = (0..1000).map(|_| json!({ "kind": "rule" })).collect();
        assert!(accept_frame(
            &serde_json::to_vec(&json!({ "nodes": wide })).unwrap(),
            usize::MAX
        )
        .is_empty());
        let mut keys = serde_json::Map::new();
        keys.insert("nodes".into(), json!([]));
        for n in 0..1000 {
            keys.insert(format!("k{n}"), json!(1));
        }
        assert!(accept_frame(
            &serde_json::to_vec(&Value::Object(keys)).unwrap(),
            usize::MAX
        )
        .is_empty());
        println!("deep document: Invalid");
    }
}
