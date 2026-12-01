//! The documents reader on the DRAFT Bus v2: a resident guest that shows each
//! document it is pointed at, until its events close.
//!
//! The host sends a document's URI as a `message` event. The guest:
//! - names the kind from the name (`.md`, `.markdown`, `.txt`);
//! - asks for a read grant on exactly that URI, and reads it through
//!   `providers.invoke`, asking for at most 16 KiB and refusing more even if
//!   more arrives;
//! - uses the bytes only once the read's trailing future says `ok`;
//! - checks they are text and parses them into blocks (`docs-model`, the same
//!   model as the Bus v1 core);
//! - draws one frame with `ui.present`, cut to the host caps. Each limit it
//!   passes gets its own "more" line, and a list is never drawn empty.
//!
//! A refused grant or a denied read ends the run with its reason (pattern 1:
//! authority stops). A document that is not shown (the wrong kind, not text,
//! too long, a read that fails another way) gets a frame that says so, and
//! the reader goes on (content is skipped). It stops when its events close;
//! it does not look at `stop-requested`.

wit_bindgen::generate!({ path: "../../../../bus2-proof/wit", world: "product-capsule-v2" });

use docs_model::text;
use docs_model::{Block, Kind, ModelError, Span, Style};
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block as UiBlock, Image, Item, Nested, Span as UiSpan};
use elastos::bus::{capabilities, providers, ui};
use wit_bindgen::StreamResult;

pub use elastos_frame_rules::{
    control_refusal, is_image, ANSWER_DOES_NOT_FIT, MAX_BLOCKS, MAX_DOCUMENT_BYTES, MAX_ITEMS,
    MAX_SPANS, MAX_TEXT_BYTES,
};

/// A name that cannot be shown. The name itself stays out of the line.
const PLAIN_NOT_SHOWN: &str = "Not shown: the name has a control character";
/// A present the host refused for a reason that is not a limit.
const NOT_DISPLAYED: &str = "Not shown: this document could not be displayed";

/// Bytes the guest asks for per read of the stream.
const READ_BUFFER: usize = 16 * 1024;
/// The same block cap as `elastos_frame_rules`, which the Runtime and the proof host use.
const MAX_NODES: usize = MAX_BLOCKS;
const TEXT_RESERVE: usize = 80;

struct Reader;

/// Why a document is not shown. Authority failures are not here: they end
/// the run.
fn not_shown(uri: &str, why: &str) -> Vec<UiBlock> {
    vec![paragraph(&format!("Not shown: {uri} {why}"))]
}

/// The whole object, a refusal that ends the run (`Err`), or one that only
/// means this document is not shown (`Ok(Err)`). Nothing partial is returned.
async fn read_document(uri: &str) -> Result<Result<(String, Vec<u8>), String>, BusError> {
    let grant = capabilities::request(
        uri.to_string(),
        vec!["read".to_string()],
        "show this document".to_string(),
    )
    .await?;
    let grant_id = grant.id.clone();
    let request = InvokeRequest {
        resource: uri.to_string(),
        operation: "read".to_string(),
        grant: Some(grant.id),
        params: format!(r#"{{"max_bytes":{MAX_DOCUMENT_BYTES}}}"#).into_bytes(),
    };
    let (_status, mut stream, trailer) = match providers::invoke(request, None).await {
        Ok(read) => read,
        Err(BusError::Denied(why)) => return Err(BusError::Denied(why)),
        Err(other) => return Ok(Err(reason(&other))),
    };
    let mut bytes = Vec::new();
    loop {
        let (result, chunk) = stream.read(Vec::with_capacity(READ_BUFFER)).await;
        if bytes.len() + chunk.len() > MAX_DOCUMENT_BYTES {
            return Ok(Err(format!(
                "sent more than the {MAX_DOCUMENT_BYTES} bytes asked for; none are used"
            )));
        }
        bytes.extend_from_slice(&chunk);
        match result {
            StreamResult::Complete(_) => continue,
            StreamResult::Dropped => break,
            StreamResult::Cancelled => return Ok(Err("could not be read whole".to_string())),
        }
    }
    // Only the trailing future says whether these bytes are the document.
    match trailer.await {
        Ok(()) => Ok(Ok((grant_id, bytes))),
        Err(BusError::Denied(why)) => Err(BusError::Denied(why)),
        Err(other) => Ok(Err(reason(&other))),
    }
}

fn reason(error: &BusError) -> String {
    match error {
        // Bus v2 names a conflict; it is not one of the read failures.
        BusError::Conflict(why) => format!("in conflict: {why}"),
        BusError::Denied(why)
        | BusError::NotFound(why)
        | BusError::Invalid(why)
        | BusError::Unavailable(why)
        | BusError::Timeout(why)
        | BusError::Internal(why) => format!("could not be read: {why}"),
    }
}

fn cut_bytes(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text.to_string();
    }
    let mark = "\n… more";
    let mut end = MAX_TEXT_BYTES - mark.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{mark}", &text[..end])
}

fn paragraph(text: &str) -> UiBlock {
    UiBlock::Paragraph(vec![UiSpan::Plain(cut_bytes(text))])
}

fn ui_spans(spans: &[Span]) -> Vec<UiSpan> {
    spans
        .iter()
        .map(|span| {
            let text = cut_bytes(&span.text);
            match span.style {
                Style::Plain => UiSpan::Plain(text),
                Style::Strong => UiSpan::Strong(text),
                Style::Em => UiSpan::Emphasis(text),
                Style::Code => UiSpan::Code(text),
            }
        })
        .collect()
}

fn ui_block(block: &Block) -> UiBlock {
    match block {
        Block::Heading { level, spans } => UiBlock::Heading((*level, ui_spans(spans))),
        Block::Paragraph { spans } => UiBlock::Paragraph(ui_spans(spans)),
        Block::Quote { spans } => UiBlock::Quote(vec![ui_spans(spans)]),
        Block::List { ordered, items } => UiBlock::List((
            *ordered,
            items
                .iter()
                .map(|item| Item::Spans(ui_spans(item)))
                .collect(),
        )),
        Block::Code { text } => UiBlock::CodeBlock(cut_bytes(text)),
        Block::Rule => UiBlock::Rule,
    }
}

/// A whole line `![alt](localhost://...)`. An http target stays text.
fn localhost_image(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("![")?;
    let (alt, after) = rest.split_once("](")?;
    let uri = after.strip_suffix(')')?;
    if alt.is_empty() || uri.len() <= "localhost://".len() || !uri.starts_with("localhost://") {
        return None;
    }
    if uri
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ')'))
    {
        return None;
    }
    Some((alt.to_string(), uri.to_string()))
}

fn span_len(span: &UiSpan) -> usize {
    match span {
        UiSpan::Plain(t) | UiSpan::Strong(t) | UiSpan::Emphasis(t) | UiSpan::Code(t) => t.len(),
    }
}

struct Room {
    s: usize,
    i: usize,
    t: usize,
    sc: usize,
    tc: usize,
    /// A text was refused, even if a smaller note still fits.
    text_exhausted: bool,
    /// A limit whose note did not fit inside the block that passed it.
    pending: Vec<(&'static str, usize)>,
}

impl Room {
    fn remember(&mut self, kind: &'static str, left: usize) {
        if left == 0 || self.pending.iter().any(|(kept, _)| *kept == kind) {
            return;
        }
        self.pending.push((kind, left));
    }

    fn mark(&mut self, left: usize, kind: &str) -> Option<UiSpan> {
        let note = format!("… {left} more {kind} are not shown");
        if self.s >= self.sc || self.t + note.len() > self.tc {
            return None;
        }
        self.s += 1;
        self.t += note.len();
        Some(UiSpan::Plain(note))
    }

    fn cut(&mut self, spans: Vec<UiSpan>) -> Option<Vec<UiSpan>> {
        if spans.is_empty() {
            return Some(spans);
        }
        let total = spans.len();
        let mut out = Vec::new();
        for (at, span) in spans.into_iter().enumerate() {
            let left = total - at;
            let len = span_len(&span);
            let stop =
                self.s >= self.sc || left > 1 && self.s + 1 >= self.sc || self.t + len > self.tc;
            if stop {
                self.text_exhausted |= self.t + len > self.tc;
                if let Some(note) = self.mark(left, "spans") {
                    out.push(note);
                } else {
                    self.remember("spans", left);
                }
                break;
            }
            self.s += 1;
            self.t += len;
            out.push(span);
        }
        (!out.is_empty()).then_some(out)
    }

    /// Spans that fit, or a pending spans note when none of them fit.
    fn kept_spans(&mut self, spans: Vec<UiSpan>) -> Option<Vec<UiSpan>> {
        let left = spans.len().max(1);
        match self.cut(spans) {
            Some(spans) => Some(spans),
            None => {
                self.remember("spans", left);
                None
            }
        }
    }

    fn list(&mut self, ordered: bool, items: Vec<Item>) -> Option<UiBlock> {
        let total = items.len();
        if total == 0 || self.i >= MAX_ITEMS {
            self.remember("items", total);
            return None;
        }
        let mut out = Vec::new();
        for (at, item) in items.into_iter().enumerate() {
            if self.i >= MAX_ITEMS {
                self.remember("items", total - at);
                break;
            }
            let left = total - at;
            if left > 1 && self.i + 1 >= MAX_ITEMS {
                if let Some(note) = self.mark(left, "items") {
                    self.i += 1;
                    out.push(Item::Spans(vec![note]));
                } else {
                    self.remember("items", left);
                }
                break;
            }
            let Item::Spans(spans) = item else {
                self.remember("items", left);
                break;
            };
            match self.cut(spans) {
                Some(spans) => {
                    out.push(Item::Spans(spans));
                    self.i += 1;
                    if self.text_exhausted {
                        break;
                    }
                }
                None => {
                    // The span or text budget is full. The list still names
                    // its own limit, and it is not drawn empty.
                    self.remember("items", left);
                    break;
                }
            }
        }
        if out.is_empty() {
            if self.pending.is_empty() {
                self.remember("items", total);
            }
            None
        } else {
            Some(UiBlock::List((ordered, out)))
        }
    }

    fn take_text(&mut self, len: usize) -> bool {
        if self.t + len > self.tc {
            self.text_exhausted = true;
            return false;
        }
        self.t += len;
        true
    }

    /// `extra` is the text the host adds to this block: an image's resource name.
    fn block(&mut self, block: UiBlock, extra: usize) -> Option<UiBlock> {
        match block {
            UiBlock::Heading((level, spans)) => self
                .kept_spans(spans)
                .map(|spans| UiBlock::Heading((level, spans))),
            UiBlock::Paragraph(spans) => self.kept_spans(spans).map(UiBlock::Paragraph),
            UiBlock::Quote(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    match self.kept_spans(part) {
                        Some(part) => {
                            out.push(part);
                            if self.text_exhausted {
                                break;
                            }
                        }
                        None => {
                            return if out.is_empty() {
                                None
                            } else {
                                Some(UiBlock::Quote(out))
                            };
                        }
                    }
                }
                if out.is_empty() {
                    None
                } else {
                    Some(UiBlock::Quote(out))
                }
            }
            UiBlock::List((ordered, items)) => self.list(ordered, items),
            UiBlock::CodeBlock(text) if self.take_text(text.len()) => {
                Some(UiBlock::CodeBlock(text))
            }
            UiBlock::CodeBlock(_) => None,
            UiBlock::Rule => Some(UiBlock::Rule),
            UiBlock::Image(image) => {
                let Image { grant, alt } = image;
                let alt = cut_bytes(&alt);
                if extra > MAX_TEXT_BYTES || !self.take_text(alt.len() + extra) {
                    return None;
                }
                Some(UiBlock::Image(Image { grant, alt }))
            }
        }
    }
}

fn more(left: usize) -> UiBlock {
    paragraph(&format!(
        "… {left} more blocks are not shown: a frame holds {MAX_NODES} blocks"
    ))
}

fn block_spans(block: &UiBlock) -> usize {
    match block {
        UiBlock::Heading((_, spans)) | UiBlock::Paragraph(spans) => spans.len(),
        UiBlock::Quote(parts) => parts.iter().map(Vec::len).sum(),
        UiBlock::List((_, items)) => items
            .iter()
            .map(|item| match item {
                Item::Spans(spans) => spans.len(),
                Item::Blocks(blocks) => blocks.iter().map(nested_spans).sum(),
            })
            .sum(),
        UiBlock::CodeBlock(_) | UiBlock::Rule | UiBlock::Image(_) => 0,
    }
}

fn nested_spans(block: &Nested) -> usize {
    match block {
        Nested::Heading((_, spans)) | Nested::Paragraph(spans) => spans.len(),
        Nested::Quote(parts) => parts.iter().map(Vec::len).sum(),
        Nested::List((_, items)) => items.iter().map(Vec::len).sum(),
        Nested::CodeBlock(_) | Nested::Rule | Nested::Image(_) => 0,
    }
}

fn block_items(block: &UiBlock) -> usize {
    match block {
        UiBlock::List((_, items)) => items.len(),
        _ => 0,
    }
}

fn spans_bytes(spans: &[UiSpan]) -> usize {
    spans.iter().map(span_len).sum()
}

fn nested_bytes(block: &Nested) -> usize {
    match block {
        Nested::Heading((_, spans)) | Nested::Paragraph(spans) => spans_bytes(spans),
        Nested::Quote(parts) | Nested::List((_, parts)) => {
            parts.iter().map(|p| spans_bytes(p)).sum()
        }
        Nested::CodeBlock(text) => text.len(),
        Nested::Image(image) => image.alt.len(),
        Nested::Rule => 0,
    }
}

fn block_bytes(block: &UiBlock) -> usize {
    match block {
        UiBlock::Heading((_, spans)) | UiBlock::Paragraph(spans) => spans_bytes(spans),
        UiBlock::Quote(parts) => parts.iter().map(|p| spans_bytes(p)).sum(),
        UiBlock::List((_, items)) => items
            .iter()
            .map(|item| match item {
                Item::Spans(spans) => spans_bytes(spans),
                Item::Blocks(blocks) => blocks.iter().map(nested_bytes).sum(),
            })
            .sum(),
        UiBlock::CodeBlock(text) => text.len(),
        UiBlock::Image(image) => image.alt.len(),
        UiBlock::Rule => 0,
    }
}

/// A note that did not fit inside its block. It uses a span reserved up front,
/// so the frame stays inside the span cap, and it is never an empty list.
/// `limit` caps the frame: a caller that still has blocks to draw keeps one
/// slot free, so the next block can name its limit.
fn push_pending(out: &mut Vec<UiBlock>, room: &mut Room, limit: usize) {
    for (kind, left) in room.pending.drain(..) {
        if out.len() >= limit {
            break;
        }
        let note = format!("… {left} more {kind} are not shown");
        if room.t + note.len() > MAX_DOCUMENT_BYTES {
            break;
        }
        room.t += note.len();
        out.push(paragraph(&note));
    }
}

/// Each block comes with the text the host adds to it (see [`Room::block`]).
fn fit(blocks: Vec<(UiBlock, usize)>) -> Vec<UiBlock> {
    if blocks.is_empty() {
        return vec![paragraph("(this document is empty)")];
    }
    let many = blocks.len() > MAX_NODES;
    let span_total: usize = blocks.iter().map(|(block, _)| block_spans(block)).sum();
    let item_total: usize = blocks.iter().map(|(block, _)| block_items(block)).sum();
    let text_total: usize = blocks
        .iter()
        .map(|(block, extra)| block_bytes(block) + extra)
        .sum();
    let mut reserve = usize::from(many)
        + usize::from(span_total > MAX_SPANS)
        + usize::from(item_total > MAX_ITEMS)
        + usize::from(text_total > MAX_DOCUMENT_BYTES);
    if reserve >= MAX_SPANS {
        reserve = MAX_SPANS - 1;
    }
    let mut room = Room {
        s: 0,
        i: 0,
        t: 0,
        sc: MAX_SPANS - reserve,
        tc: MAX_DOCUMENT_BYTES.saturating_sub(reserve * TEXT_RESERVE),
        text_exhausted: false,
        pending: Vec::new(),
    };
    let total = blocks.len();
    let mut out = Vec::new();
    for (at, (block, extra)) in blocks.into_iter().enumerate() {
        if out.len() >= MAX_NODES {
            break;
        }
        let left = total - at;
        if left > 1 && out.len() + 1 >= MAX_NODES {
            out.push(more(left));
            break;
        }
        let node = room.block(block, extra);
        let pending_limit = if left > 1 && !room.text_exhausted {
            MAX_NODES - 1
        } else {
            MAX_NODES
        };
        match node {
            Some(node) => {
                out.push(node);
                push_pending(&mut out, &mut room, pending_limit);
            }
            None => {
                if room.pending.is_empty() {
                    out.push(more(left));
                    break;
                }
                push_pending(&mut out, &mut room, pending_limit);
                if room.text_exhausted {
                    break;
                }
                if room.s >= room.sc || out.len() >= MAX_NODES {
                    let rest = left.saturating_sub(1);
                    if rest > 0 && out.len() < MAX_NODES {
                        out.push(more(rest));
                    }
                    break;
                }
            }
        }
        if room.text_exhausted {
            break;
        }
    }
    if out.is_empty() {
        vec![paragraph("… more is not shown")]
    } else {
        out
    }
}

enum Segment {
    Text(String),
    Image { alt: String, uri: String },
}

fn segments(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut chunk = String::new();
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if let Some((alt, uri)) = localhost_image(bare) {
            if !chunk.is_empty() {
                out.push(Segment::Text(std::mem::take(&mut chunk)));
            }
            out.push(Segment::Image { alt, uri });
        } else {
            chunk.push_str(line);
        }
    }
    if !chunk.is_empty() {
        out.push(Segment::Text(chunk));
    }
    out
}

fn parse_chunk(kind: Kind, text: &str) -> Result<Vec<UiBlock>, ModelError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(docs_model::blocks(kind, text)?
        .iter()
        .map(ui_block)
        .collect())
}

/// What to show for one message.
async fn nodes_for(uri: &str) -> Result<Vec<UiBlock>, BusError> {
    if control_refusal(uri).is_some() {
        return Ok(vec![paragraph(PLAIN_NOT_SHOWN)]);
    }
    let Some(kind) = Kind::from_name(uri) else {
        return Ok(not_shown(uri, "is not a .md, .markdown or .txt document"));
    };
    let bytes = match read_document(uri).await? {
        Ok((_grant, bytes)) => bytes,
        Err(why) => return Ok(not_shown(uri, &why)),
    };
    let text = match text::check_whole(&bytes) {
        Ok(text) => text,
        Err(_) => return Ok(not_shown(uri, "is not UTF-8 text")),
    };
    let mut blocks = Vec::new();
    for segment in segments(text) {
        match segment {
            Segment::Text(chunk) => match parse_chunk(kind, &chunk) {
                Ok(parsed) => blocks.extend(parsed.into_iter().map(|block| (block, 0))),
                Err(ModelError::TooLong) => {
                    return Ok(not_shown(uri, "has too many blocks or spans"));
                }
            },
            Segment::Image { alt, uri: image } => {
                if control_refusal(&image).is_some() || control_refusal(&alt).is_some() {
                    blocks.push((paragraph(PLAIN_NOT_SHOWN), 0));
                    continue;
                }
                let shown = match read_document(&image).await? {
                    Ok((grant, bytes)) if is_image(&bytes) => {
                        vec![UiBlock::Image(Image { grant, alt })]
                    }
                    Ok(_) => not_shown(&image, "is not an image"),
                    Err(why) => not_shown(&image, &why),
                };
                let extra = match shown.as_slice() {
                    [UiBlock::Image(_)] => image.len(),
                    _ => 0,
                };
                blocks.extend(shown.into_iter().map(|block| (block, extra)));
            }
        }
    }
    Ok(fit(blocks))
}

impl exports::elastos::bus::lifecycle::Guest for Reader {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        while let Some(event) = events.next().await {
            if let Event::Message(uri) = event {
                let uri = String::from_utf8(uri)
                    .map_err(|_| BusError::Invalid("a document URI is UTF-8".to_string()))?;
                let nodes = nodes_for(&uri).await?;
                if let Err(error) = ui::present(nodes).await {
                    // Denied ends the run. Any other refusal, including
                    // Invalid, is one visible line and the reader continues.
                    if matches!(error, BusError::Denied(_)) {
                        return Err(error);
                    }
                    // The answer size is the one limit `fit` cannot see, so
                    // it stays a "more" line. Any other refusal is plain.
                    let line = match &error {
                        BusError::Invalid(why) if why == ANSWER_DOES_NOT_FIT => {
                            "… more is not shown"
                        }
                        _ => NOT_DISPLAYED,
                    };
                    ui::present(vec![paragraph(line)]).await?;
                }
            }
        }
        Ok(())
    }
}

export!(Reader);

#[cfg(test)]
mod tests {
    use super::*;
    use UiBlock::{Paragraph, Rule};

    fn plain_spans(count: usize) -> Vec<UiSpan> {
        (0..count)
            .map(|at| UiSpan::Plain(format!("s{at}")))
            .collect()
    }

    fn item_list(items: usize) -> UiBlock {
        UiBlock::List((
            false,
            (0..items)
                .map(|_| Item::Spans(vec![UiSpan::Plain("item".to_string())]))
                .collect(),
        ))
    }

    #[test]
    fn text_budget_stops_with_one_note_before_other_caps() {
        // Fill the host budget, leave room for an inline note, exactly fill
        // the reserved content budget, or leave too little room for a note.
        for tail in [
            MAX_DOCUMENT_BYTES % MAX_TEXT_BYTES,
            0,
            MAX_DOCUMENT_BYTES % MAX_TEXT_BYTES - TEXT_RESERVE,
            MAX_DOCUMENT_BYTES % MAX_TEXT_BYTES - TEXT_RESERVE - 4,
        ] {
            for shape in ["paragraphs", "quote", "list"] {
                let mut parts = vec![
                    vec![UiSpan::Plain("x".repeat(MAX_TEXT_BYTES))];
                    MAX_DOCUMENT_BYTES / MAX_TEXT_BYTES
                ];
                if tail > 0 {
                    parts.push(vec![UiSpan::Plain("x".repeat(tail))]);
                }
                parts.extend(vec![vec![UiSpan::Plain("x".repeat(MAX_TEXT_BYTES))]; 3]);
                let blocks: Vec<_> = match shape {
                    "quote" => vec![(UiBlock::Quote(parts), 0)],
                    "list" => vec![(
                        UiBlock::List((false, parts.into_iter().map(Item::Spans).collect())),
                        0,
                    )],
                    _ => parts
                        .into_iter()
                        .map(|spans| (Paragraph(spans), 0))
                        .collect(),
                };
                assert!(blocks.len() < MAX_NODES);
                assert!(blocks.iter().map(|(b, _)| block_spans(b)).sum::<usize>() < MAX_SPANS);
                assert!(blocks.iter().map(|(b, _)| block_items(b)).sum::<usize>() < MAX_ITEMS);
                assert!(
                    (MAX_DOCUMENT_BYTES / MAX_TEXT_BYTES + 3) * MAX_TEXT_BYTES + tail
                        > MAX_DOCUMENT_BYTES
                );

                let frame = fit(blocks);
                let mut text = String::new();
                for block in frame {
                    let parts = match block {
                        Paragraph(spans) => vec![spans],
                        UiBlock::Quote(parts) => parts,
                        UiBlock::List((_, items)) => items
                            .into_iter()
                            .map(|item| match item {
                                Item::Spans(spans) => spans,
                                _ => panic!("expected spans"),
                            })
                            .collect(),
                        _ => panic!("expected text"),
                    };
                    for span in parts.into_iter().flatten() {
                        match span {
                            UiSpan::Plain(part) => text.push_str(&part),
                            _ => panic!("expected plain text"),
                        }
                    }
                }
                assert!(
                    text.len() <= MAX_DOCUMENT_BYTES,
                    "{shape}, tail {tail}: {} bytes",
                    text.len()
                );
                assert_eq!(
                    text.matches("are not shown").count(),
                    1,
                    "{shape}, tail {tail}"
                );
            }
        }
    }

    #[test]
    fn a_partly_kept_multi_span_block_names_its_cut_once() {
        // Exercise an inline note and pending notes with zero or four bytes
        // left in the content budget, including the frame's last two slots.
        for gap in [0, 4, 54] {
            for last_slots in [false, true] {
                for shape in ["paragraph", "heading", "quote", "list"] {
                    let mut blocks = vec![
                        (
                            Paragraph(vec![UiSpan::Plain("x".repeat(MAX_TEXT_BYTES))]),
                            0
                        );
                        MAX_DOCUMENT_BYTES / MAX_TEXT_BYTES
                    ];
                    if last_slots {
                        blocks.resize_with(MAX_NODES - 2, || (Rule, 0));
                    }
                    let prefix = blocks.len();
                    let first = MAX_DOCUMENT_BYTES % MAX_TEXT_BYTES - TEXT_RESERVE - gap;
                    let spans = vec![
                        UiSpan::Plain("y".repeat(first)),
                        UiSpan::Strong("cut".repeat(MAX_TEXT_BYTES / 3)),
                        UiSpan::Emphasis("also cut".to_string()),
                    ];
                    let block = match shape {
                        "heading" => UiBlock::Heading((1, spans)),
                        "quote" => UiBlock::Quote(vec![spans]),
                        "list" => UiBlock::List((false, vec![Item::Spans(spans)])),
                        _ => Paragraph(spans),
                    };
                    blocks.push((block, 0));
                    blocks.push((paragraph("later block"), 0));

                    let frame = fit(blocks);
                    let context = format!("{shape}, gap {gap}, last slots {last_slots}");
                    assert!(frame.len() <= MAX_NODES, "{context}");
                    assert!(frame.iter().map(block_spans).sum::<usize>() <= MAX_SPANS);
                    assert!(frame.iter().map(block_items).sum::<usize>() <= MAX_ITEMS);
                    assert!(frame.iter().map(block_bytes).sum::<usize>() <= MAX_DOCUMENT_BYTES);
                    assert_eq!(
                        frame.len(),
                        prefix + if gap == 54 { 1 } else { 2 },
                        "{context}"
                    );
                    let mut text = String::new();
                    for block in &frame {
                        let spans: Vec<_> = match block {
                            Paragraph(spans) | UiBlock::Heading((_, spans)) => {
                                spans.iter().collect()
                            }
                            UiBlock::Quote(parts) => parts.iter().flatten().collect(),
                            UiBlock::List((_, items)) => items
                                .iter()
                                .flat_map(|item| match item {
                                    Item::Spans(spans) => spans.iter(),
                                    _ => panic!("expected spans"),
                                })
                                .collect(),
                            Rule => Vec::new(),
                            _ => panic!("expected text or rule"),
                        };
                        for span in spans {
                            match span {
                                UiSpan::Plain(part) => text.push_str(part),
                                _ => panic!("a cut span was kept: {context}"),
                            }
                        }
                    }
                    assert_eq!(text.matches("more").count(), 1, "{context}");
                    assert!(text.ends_with("… 2 more spans are not shown"), "{context}");
                    assert_eq!(text.matches('y').count(), first, "{context}");
                    assert!(!text.contains("later block"), "{context}");
                }
            }
        }
    }

    /// The merge-round boundary: a 32-block document whose list pends its
    /// overflow note on the frame's last slot. The paragraph leaves the list
    /// one span, the list draws one item and pends the rest, and the final
    /// rule takes the last slot: the frame holds exactly `MAX_NODES` blocks —
    /// never one more.
    #[test]
    fn a_full_document_fills_the_frame_without_overrunning_it() {
        let mut blocks: Vec<(UiBlock, usize)> = Vec::new();
        blocks.push((Paragraph(plain_spans(MAX_SPANS - 3)), 0));
        blocks.extend(std::iter::repeat_n((Rule, 0), 29));
        blocks.push((item_list(MAX_ITEMS + 1), 0));
        blocks.push((Rule, 0));
        assert_eq!(blocks.len(), MAX_NODES);

        let frame = fit(blocks);
        assert_eq!(frame.len(), MAX_NODES);
        assert!(matches!(frame.last(), Some(Rule)));
    }

    #[test]
    fn the_review_boundary_with_31_spans_stays_within_the_host_cap() {
        let mut blocks = vec![(Paragraph(plain_spans(31)), 0)];
        blocks.extend(std::iter::repeat_n((Rule, 0), 29));
        blocks.push((item_list(33), 0));
        blocks.push((Rule, 0));
        let frame = fit(blocks);
        assert_eq!(frame.len(), MAX_NODES);
        assert!(matches!(frame.last(), Some(Rule)));
    }

    #[test]
    fn exactly_32_rules_fit_and_a_33rd_uses_the_last_slot_for_a_note() {
        let frame = fit(vec![(Rule, 0); MAX_NODES]);
        assert_eq!(frame.len(), MAX_NODES);
        assert!(frame.iter().all(|block| matches!(block, Rule)));

        let frame = fit(vec![(Rule, 0); MAX_NODES + 1]);
        assert_eq!(frame.len(), MAX_NODES);
        assert!(frame[..MAX_NODES - 1]
            .iter()
            .all(|block| matches!(block, Rule)));
        assert!(matches!(frame.last(), Some(Paragraph(spans))
            if matches!(spans.as_slice(), [UiSpan::Plain(text)]
                if text.contains("2 more blocks"))));
    }

    /// Any document, however shaped, never draws more blocks than the host
    /// accepts (`ui::present` refuses above `MAX_BLOCKS`).
    #[test]
    fn fit_never_passes_the_host_block_cap() {
        let shapes = [
            MAX_NODES + 1,
            2 * MAX_NODES,
            3 * MAX_NODES + 7,
            MAX_NODES,
            MAX_NODES - 1,
        ];
        for count in shapes {
            for spans in [1, MAX_SPANS - 1, MAX_SPANS, MAX_SPANS + 5] {
                for items in [1, MAX_ITEMS, MAX_ITEMS + 3] {
                    let mut blocks: Vec<(UiBlock, usize)> = Vec::new();
                    blocks.push((Paragraph(plain_spans(spans)), 0));
                    blocks.extend(std::iter::repeat_n((Rule, 0), count.saturating_sub(2)));
                    blocks.push((item_list(items), 0));
                    assert!(
                        fit(blocks).len() <= MAX_NODES,
                        "{count} blocks, {spans} spans, {items} items"
                    );
                }
            }
        }
    }
}
