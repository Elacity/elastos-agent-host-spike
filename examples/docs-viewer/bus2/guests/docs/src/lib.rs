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
//!   exceeds gets one final "more" line, and a list is never drawn empty.
//!
//! A refused grant or a denied read ends the run with its reason (pattern 1:
//! authority stops). A document that is not shown (the wrong kind, not text,
//! too long, a read that fails another way) gets a frame that says so, and
//! the reader goes on (content is skipped). It stops when its events close;
//! it does not look at `stop-requested`.

wit_bindgen::generate!({ path: "../../../../bus2-proof/wit", world: "product-capsule-v2" });

use capsule_kit_guest::v2::{self, read_bounded, resident};
use docs_model::text;
use docs_model::{Block, Kind, ModelError, Span, Style};
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block as UiBlock, Image, Item, Nested, Span as UiSpan};
use elastos::bus::{capabilities, providers, ui};
use wit_bindgen::{StreamReader, StreamResult};
use UiBlock::{Card, FilePickerIntent, MediaSurface, ModalConfirm, StatusBadge, Table, Tabs};

pub use elastos_frame_rules::{
    control_refusal, is_image, ANSWER_DOES_NOT_FIT, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DEPTH,
    MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_QUOTE_PARAGRAPHS, MAX_SPANS, MAX_TEXT_BYTES,
};

/// A name that cannot be shown. The name itself stays out of the line.
const PLAIN_NOT_SHOWN: &str = "Not shown: the name has a control character";
/// A present the host refused for a reason that is not a limit.
const NOT_DISPLAYED: &str = "Not shown: this document could not be displayed";

/// The same block cap as `elastos_frame_rules`, which the Runtime and the proof host use.
const MAX_NODES: usize = MAX_BLOCKS;
const TRUNCATION_NOTICE: &str = "… more content is not shown";
#[cfg(test)]
const TEXT_RESERVE: usize = TRUNCATION_NOTICE.len();

// wire_answer uses at most two encoded bytes per allowed text byte. These
// bounds exceed the JSON punctuation/key overhead of each host wire unit.
const _: () = assert!(TRUNCATION_NOTICE.len() <= MAX_TEXT_BYTES);
const _: () = assert!(
    2 * MAX_DOCUMENT_BYTES
        + 128 * MAX_BLOCKS
        + 64 * MAX_SPANS
        + 32 * MAX_ITEMS
        + 4 * MAX_QUOTE_PARAGRAPHS
        + 32
        <= MAX_ANSWER_BYTES
);

struct Reader;

capsule_kit_guest::v2_error_conversions!(BusError);
capsule_kit_guest::v2_byte_stream!(Stream, StreamReader<u8>, StreamResult);
capsule_kit_guest::v2_event_stream!(Events, StreamReader<Event>, Event);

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
    let (_status, stream, trailer) = match providers::invoke(request, None).await {
        Ok(read) => read,
        Err(BusError::Denied(why)) => return Err(BusError::Denied(why)),
        Err(other) => return Ok(Err(reason(&other))),
    };
    match read_bounded(
        Stream(stream),
        async { trailer.await.map_err(Into::into) },
        MAX_DOCUMENT_BYTES,
        MAX_DOCUMENT_BYTES,
    )
    .await
    {
        Ok(bytes) => Ok(Ok((grant_id, bytes))),
        Err(v2::BusError::Denied(why)) => Err(BusError::Denied(why)),
        Err(other) => Ok(Err(reason(&other.into()))),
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
            let text = span.text.clone();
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
        Block::Code { text } => UiBlock::CodeBlock(text.clone()),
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

#[cfg(test)]
fn span_len(span: &UiSpan) -> usize {
    match span {
        UiSpan::Plain(t) | UiSpan::Strong(t) | UiSpan::Emphasis(t) | UiSpan::Code(t) => t.len(),
    }
}

/// Remaining host budgets. Every emitted unit consumes its budget here.
struct Room {
    nodes: usize,
    spans: usize,
    items: usize,
    paragraphs: usize,
    bytes: usize,
    cut: bool,
}

impl Room {
    fn new(notice: bool) -> Self {
        let reserve = usize::from(notice);
        Self {
            nodes: MAX_NODES - reserve,
            spans: MAX_SPANS - reserve,
            items: MAX_ITEMS,
            paragraphs: MAX_QUOTE_PARAGRAPHS,
            bytes: MAX_DOCUMENT_BYTES - reserve * TRUNCATION_NOTICE.len(),
            cut: false,
        }
    }

    fn take(&mut self, available: fn(&mut Self) -> &mut usize) -> bool {
        let left = available(self);
        if *left == 0 {
            self.cut = true;
            false
        } else {
            *left -= 1;
            true
        }
    }

    /// Keep the longest valid UTF-8 prefix of this string, then stop the walk.
    fn text(&mut self, text: &str) -> String {
        let controls = text
            .char_indices()
            .find(|(_, c)| (*c as u32) < 0x20 && *c != '\n' && *c != '\t')
            .map_or(text.len(), |(at, _)| at);
        let mut end = text.len().min(MAX_TEXT_BYTES).min(self.bytes).min(controls);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.bytes -= end;
        self.cut |= end < text.len();
        text[..end].to_string()
    }

    fn pieces(&mut self, spans: &[UiSpan]) -> Vec<UiSpan> {
        let mut out = Vec::new();
        for span in spans {
            if !self.take(|r| &mut r.spans) {
                break;
            }
            let (UiSpan::Plain(t) | UiSpan::Strong(t) | UiSpan::Emphasis(t) | UiSpan::Code(t)) =
                span;
            let text = self.text(t);
            // A refused nonempty string contributes no empty placeholder.
            if text.is_empty() && !t.is_empty() {
                self.spans += 1;
                break;
            }
            out.push(match span {
                UiSpan::Plain(_) => UiSpan::Plain(text),
                UiSpan::Strong(_) => UiSpan::Strong(text),
                UiSpan::Emphasis(_) => UiSpan::Emphasis(text),
                UiSpan::Code(_) => UiSpan::Code(text),
            });
            if self.cut {
                break;
            }
        }
        out
    }

    fn block(&mut self, block: &UiBlock, extra: usize, depth: usize) -> Option<UiBlock> {
        if depth > MAX_DEPTH || !self.take(|r| &mut r.nodes) {
            self.cut = true;
            return None;
        }
        let node = match block {
            UiBlock::Heading((level, spans)) => {
                if !(1..=6).contains(level) {
                    self.cut = true;
                    return None;
                }
                UiBlock::Heading((*level, self.pieces(spans)))
            }
            UiBlock::Paragraph(spans) => UiBlock::Paragraph(self.pieces(spans)),
            UiBlock::Quote(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    if !self.take(|r| &mut r.paragraphs) {
                        break;
                    }
                    let kept = self.pieces(part);
                    if kept.is_empty() && !part.is_empty() {
                        break;
                    }
                    out.push(kept);
                    if self.cut {
                        break;
                    }
                }
                UiBlock::Quote(out)
            }
            UiBlock::List((ordered, items)) => {
                let mut out = Vec::new();
                for item in items {
                    if !self.take(|r| &mut r.items) {
                        break;
                    }
                    let kept = match item {
                        Item::Spans(spans) => {
                            let kept = self.pieces(spans);
                            if kept.is_empty() && !spans.is_empty() {
                                break;
                            }
                            Item::Spans(kept)
                        }
                        Item::Blocks(blocks) => {
                            let mut kept = Vec::new();
                            for block in blocks {
                                // Nested images are outside the reader's input: their
                                // resource byte cost is supplied only for root images.
                                if matches!(block, Nested::Image(_)) {
                                    self.cut = true;
                                    break;
                                }
                                let block = nested_block(block);
                                if let Some(block) = self.block(&block, 0, depth + 1) {
                                    kept.push(as_nested(block));
                                }
                                if self.cut {
                                    break;
                                }
                            }
                            if kept.is_empty() && !blocks.is_empty() {
                                break;
                            }
                            Item::Blocks(kept)
                        }
                    };
                    out.push(kept);
                    if self.cut {
                        break;
                    }
                }
                if out.is_empty() && !items.is_empty() {
                    self.cut = true;
                    return None;
                }
                UiBlock::List((*ordered, out))
            }
            UiBlock::CodeBlock(text) => UiBlock::CodeBlock(self.text(text)),
            UiBlock::Button(_)
            | UiBlock::Composer(_)
            | UiBlock::Choice(_)
            | Table(_)
            | Card(_)
            | StatusBadge(_)
            | UiBlock::Tabs(_)
            | UiBlock::ModalConfirm(_)
            | FilePickerIntent(_)
            | MediaSurface(_) => {
                self.cut = true;
                return None;
            }
            UiBlock::Rule => UiBlock::Rule,
            UiBlock::Image(image) => {
                // nodes_for supplies the pending URI or the resolved grant,
                // and the resource byte cost, before each fit.
                if image.grant.is_empty() || extra > MAX_TEXT_BYTES || extra > self.bytes {
                    self.cut = true;
                    return None;
                }
                self.bytes -= extra;
                UiBlock::Image(Image {
                    grant: image.grant.clone(),
                    alt: self.text(&image.alt),
                })
            }
        };
        let empty_cut = self.cut
            && match &node {
                UiBlock::Paragraph(s) | UiBlock::Heading((_, s)) => s.is_empty(),
                UiBlock::Quote(p) => p.is_empty(),
                UiBlock::CodeBlock(t) => t.is_empty(),
                _ => false,
            };
        (!empty_cut).then_some(node)
    }
}

fn nested_block(block: &Nested) -> UiBlock {
    match block {
        Nested::Heading(v) => UiBlock::Heading(v.clone()),
        Nested::Paragraph(v) => UiBlock::Paragraph(v.clone()),
        Nested::CodeBlock(v) => UiBlock::CodeBlock(v.clone()),
        Nested::Quote(v) => UiBlock::Quote(v.clone()),
        Nested::List((ordered, items)) => {
            UiBlock::List((*ordered, items.iter().cloned().map(Item::Spans).collect()))
        }
        Nested::Button(v) => UiBlock::Button(v.clone()),
        Nested::Composer(v) => UiBlock::Composer(v.clone()),
        Nested::Choice(v) => UiBlock::Choice(v.clone()),
        Nested::Rule => UiBlock::Rule,
        Nested::Image(v) => UiBlock::Image(v.clone()),
    }
}

fn as_nested(block: UiBlock) -> Nested {
    match block {
        UiBlock::Heading(v) => Nested::Heading(v),
        UiBlock::Paragraph(v) => Nested::Paragraph(v),
        UiBlock::CodeBlock(v) => Nested::CodeBlock(v),
        UiBlock::Quote(v) => Nested::Quote(v),
        UiBlock::List((ordered, items)) => Nested::List((
            ordered,
            items
                .into_iter()
                .map(|i| match i {
                    Item::Spans(s) => s,
                    Item::Blocks(_) => unreachable!("Nested lists have spans only"),
                })
                .collect(),
        )),
        UiBlock::Button(v) => Nested::Button(v),
        UiBlock::Composer(v) => Nested::Composer(v),
        UiBlock::Choice(v) => Nested::Choice(v),
        Table(_)
        | Card(_)
        | StatusBadge(_)
        | Tabs(_)
        | ModalConfirm(_)
        | FilePickerIntent(_)
        | MediaSurface(_) => {
            unreachable!("Docs uses static nested blocks")
        }
        UiBlock::Rule => Nested::Rule,
        UiBlock::Image(v) => Nested::Image(v),
    }
}

fn prefix(blocks: &[(UiBlock, usize)], notice: bool) -> (Vec<UiBlock>, bool) {
    let mut room = Room::new(notice);
    let mut out = Vec::new();
    for (block, extra) in blocks {
        if let Some(block) = room.block(block, *extra, 1) {
            out.push(block);
        }
        if room.cut {
            break;
        }
    }
    (out, room.cut)
}

/// For any input, return a host-valid frame and exactly one final truncation
/// notice iff content was cut. Keep the longest ordered prefix, preserving
/// block/item/span boundaries and allowing a final UTF-8 text prefix; stop at
/// the first invalid unit or exhausted budget. A whole fitting input uses all
/// host budgets; a cut input reserves the notice's node, span and exact bytes.
/// Shared frame-rules limits cover nodes (including nested nodes), spans,
/// items, quote paragraphs, depth, individual strings and document bytes.
/// Allowed text escapes at most double its bytes; structural overhead under
/// these caps keeps the host's encoded answer below MAX_ANSWER_BYTES as well.
/// Image grants remain owned by nodes_for: each root image has a current read
/// grant for a verified image and `extra` is its valid resource string's bytes.
/// Nested images have no resource metadata here, so they end the prefix.
fn fit(blocks: Vec<(UiBlock, usize)>) -> Vec<UiBlock> {
    if blocks.is_empty() {
        return vec![paragraph("(this document is empty)")];
    }
    let (whole, cut) = prefix(&blocks, false);
    if !cut {
        return whole;
    }
    let (mut out, _) = prefix(&blocks, true);
    out.push(paragraph(TRUNCATION_NOTICE));
    out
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
                // Use the URI as a pending image key. Only the fitted prefix
                // acquires grants, so discarded images cannot evict its grants.
                let extra = image.len();
                blocks.push((UiBlock::Image(Image { grant: image, alt }), extra));
            }
        }
    }
    let mut resolved = Vec::new();
    for block in fit(blocks) {
        if let UiBlock::Image(Image { grant: image, alt }) = block {
            let shown = match read_document(&image).await? {
                Ok((grant, bytes)) if is_image(&bytes) => {
                    vec![UiBlock::Image(Image { grant, alt })]
                }
                Ok(_) => not_shown(&image, "is not an image"),
                Err(why) => not_shown(&image, &why),
            };
            let extra = if matches!(shown.as_slice(), [UiBlock::Image(_)]) {
                image.len()
            } else {
                0
            };
            resolved.extend(shown.into_iter().map(|block| (block, extra)));
        } else {
            resolved.push((block, 0));
        }
    }
    // A read failure can replace an image with a longer explanatory line.
    Ok(fit(resolved))
}

impl resident::Resident for Reader {
    type Event = Event;
    async fn handle(&mut self, event: Event) -> Result<resident::Flow, v2::BusError> {
        if let Event::Message(uri) = event {
            let uri = String::from_utf8(uri)
                .map_err(|_| BusError::Invalid("a document URI is UTF-8".to_string()))?;
            let nodes = nodes_for(&uri).await?;
            if let Err(error) = ui::present(nodes).await {
                // Denied ends the run. Any other refusal, including
                // Invalid, is one visible line and the reader continues.
                if matches!(error, BusError::Denied(_)) {
                    return Err(error.into());
                }
                // The answer size is the one limit `fit` cannot see, so
                // it stays a "more" line. Any other refusal is plain.
                let line = match &error {
                    BusError::Invalid(why) if why == ANSWER_DOES_NOT_FIT => "… more is not shown",
                    _ => NOT_DISPLAYED,
                };
                ui::present(vec![paragraph(line)]).await?;
            }
        }
        Ok(resident::Flow::Continue)
    }
    fn cleanup(&mut self) {}
}

impl exports::elastos::bus::lifecycle::Guest for Reader {
    async fn run(events: StreamReader<Event>) -> Result<(), BusError> {
        resident::run(Events(events), &mut Reader).await?;
        Ok(())
    }
}

export!(Reader);

// Compile the host's actual validator against the guest's identical WIT types.
// Only the authority store is a fixture; validation and wire encoding are unmodified.
#[cfg(test)]
#[derive(Default)]
struct HostState {
    grants: Vec<TestGrant>,
    seen_image: std::collections::HashMap<String, bool>,
    revoked: Vec<String>,
    dropped: Vec<String>,
    now_ms: u64,
}
#[cfg(test)]
struct TestGrant {
    id: String,
    resource: String,
    actions: Vec<String>,
    expires_at_ms: Option<u64>,
}
#[cfg(test)]
#[path = "../../../../../bus2-proof/host/src/ui/document.rs"]
mod host_validator;

#[cfg(test)]
mod tests {
    use super::*;
    use UiBlock::{Paragraph, Rule};

    #[test]
    fn document_prefix_stops_at_app_display_blocks() {
        let (headers, rows) = (vec!["File".into()], vec![]);
        let (title, body) = ("Note".into(), "Text".into());
        let (label, state) = ("Save".into(), "Ready".into());
        let badge = StatusBadge(ui::StatusBadge { label, state });
        for (block, kind) in [
            (Table(ui::Table { headers, rows }), "tables"),
            (Card(ui::Card { title, body }), "cards"),
            (badge, "status badges"),
        ] {
            let result =
                host_validator::check_document(&HostState::default(), std::slice::from_ref(&block));
            assert!(matches!(result, Err(BusError::Invalid(why))
                if why == format!("the proof renderer cannot display {kind}")));
            let kept = fit(vec![(UiBlock::Rule, 0), (block, 0), (UiBlock::Rule, 0)]);
            assert!(
                matches!(&kept[..], [UiBlock::Rule, UiBlock::Paragraph(spans)]
                if matches!(&spans[..], [UiSpan::Plain(s)] if s == TRUNCATION_NOTICE))
            );
        }
    }

    fn block_spans(block: &UiBlock) -> usize {
        match block {
            UiBlock::Heading((_, s)) | Paragraph(s) => s.len(),
            UiBlock::Quote(p) => p.iter().map(Vec::len).sum(),
            UiBlock::List((_, items)) => items
                .iter()
                .map(|i| match i {
                    Item::Spans(s) => s.len(),
                    Item::Blocks(b) => b.iter().map(|b| block_spans(&nested_block(b))).sum(),
                })
                .sum(),
            _ => 0,
        }
    }
    fn block_items(block: &UiBlock) -> usize {
        match block {
            UiBlock::List((_, items)) => {
                items.len()
                    + items
                        .iter()
                        .map(|i| match i {
                            Item::Spans(_) => 0,
                            Item::Blocks(b) => {
                                b.iter().map(|b| block_items(&nested_block(b))).sum()
                            }
                        })
                        .sum::<usize>()
            }
            _ => 0,
        }
    }
    fn block_bytes(block: &UiBlock) -> usize {
        match block {
            UiBlock::Heading((_, s)) | Paragraph(s) => s.iter().map(span_len).sum(),
            UiBlock::Quote(p) => p.iter().flatten().map(span_len).sum(),
            UiBlock::List((_, items)) => items
                .iter()
                .map(|i| match i {
                    Item::Spans(s) => s.iter().map(span_len).sum::<usize>(),
                    Item::Blocks(b) => b
                        .iter()
                        .map(|b| block_bytes(&nested_block(b)))
                        .sum::<usize>(),
                })
                .sum(),
            UiBlock::CodeBlock(t) => t.len(),
            UiBlock::Image(i) => i.alt.len(),
            UiBlock::Button(b) | UiBlock::Composer(b) => {
                b.action.len() + b.label.iter().map(span_len).sum::<usize>()
            }
            UiBlock::Choice(choice) => {
                let control = &choice.control;
                control.action.len() + control.label.iter().map(span_len).sum::<usize>()
            }
            Table(_)
            | Card(_)
            | StatusBadge(_)
            | Tabs(_)
            | ModalConfirm(_)
            | FilePickerIntent(_)
            | MediaSurface(_) => {
                unreachable!("Docs uses static blocks")
            }
            Rule => 0,
        }
    }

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

    fn assert_contract(input: Vec<(UiBlock, usize)>, case: usize) {
        let mut state = HostState::default();
        state.grants.push(TestGrant {
            id: "image".into(),
            resource: "localhost://picture".into(),
            actions: vec!["read".into()],
            expires_at_ms: None,
        });
        state.seen_image.insert("image".into(), true);
        let original: Vec<_> = input.iter().map(|(b, _)| b.clone()).collect();
        let fits = host_validator::check_document(&state, &original).is_ok();
        let output = fit(input);
        let result = host_validator::check_document(&state, &output);
        assert!(result.is_ok(), "case {case}: {result:?}; {output:?}");
        let is_notice = |b: &&UiBlock| {
            matches!(b, Paragraph(s)
            if matches!(&s[..], [UiSpan::Plain(t)] if t == TRUNCATION_NOTICE))
        };
        let notices = output.iter().filter(is_notice).count();
        assert_eq!(
            notices,
            usize::from(!fits && !original.is_empty()),
            "case {case}"
        );
        if fits {
            assert_eq!(
                format!("{output:?}"),
                format!("{original:?}"),
                "case {case}"
            );
        } else if !original.is_empty() {
            assert!(is_notice(&output.last().unwrap()), "case {case}");
            // The reader keeps an ordered prefix: the first differing root
            // is partial, and every later root is excluded.
            let content = &output[..output.len() - 1];
            let matching = content
                .iter()
                .zip(&original)
                .take_while(|(a, b)| format!("{a:?}") == format!("{b:?}"))
                .count();
            assert!(content.len() <= matching + 1, "case {case}");
            let flatten = |blocks: &[UiBlock]| {
                fn text(b: &UiBlock, out: &mut String) {
                    match b {
                        Paragraph(s) | UiBlock::Heading((_, s)) => {
                            for s in s {
                                let (UiSpan::Plain(t)
                                | UiSpan::Strong(t)
                                | UiSpan::Emphasis(t)
                                | UiSpan::Code(t)) = s;
                                out.push_str(t);
                            }
                        }
                        UiBlock::Quote(p) => {
                            for s in p {
                                text(&Paragraph(s.clone()), out);
                            }
                        }
                        UiBlock::List((_, items)) => {
                            for item in items {
                                match item {
                                    Item::Spans(s) => text(&Paragraph(s.clone()), out),
                                    Item::Blocks(b) => {
                                        for b in b {
                                            text(&nested_block(b), out);
                                        }
                                    }
                                }
                            }
                        }
                        UiBlock::CodeBlock(t) => out.push_str(t),
                        UiBlock::Image(i) => out.push_str(&i.alt),
                        UiBlock::Button(b) | UiBlock::Composer(b) => {
                            text(&Paragraph(b.label.clone()), out)
                        }
                        UiBlock::Choice(choice) => {
                            text(&Paragraph(choice.control.label.clone()), out)
                        }
                        Table(_)
                        | Card(_)
                        | StatusBadge(_)
                        | Tabs(_)
                        | ModalConfirm(_)
                        | FilePickerIntent(_)
                        | MediaSurface(_) => {
                            unreachable!("Docs uses static blocks")
                        }
                        Rule => {}
                    }
                }
                let mut out = String::new();
                for b in blocks {
                    text(b, &mut out);
                }
                out
            };
            assert!(
                flatten(&original).starts_with(&flatten(content)),
                "case {case}"
            );
        }
    }

    #[test]
    fn generated_documents_obey_the_host_contract() {
        // Fixed xorshift64 seed: failures are reproducible without extra crates.
        struct Rng(u64);
        impl Rng {
            fn pick(&mut self, max: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % max as u64) as usize
            }
            fn text(&mut self) -> String {
                let len = if self.pick(8) == 0 {
                    [999, 1000, 1001, 4000][self.pick(4)]
                } else {
                    self.pick(12)
                };
                ["a", "é", "界", "\\", "\"", "\t", "\n"][self.pick(7)].repeat(len)
            }
            fn spans(&mut self) -> Vec<UiSpan> {
                let count = if self.pick(8) == 0 {
                    [31, 63, 64, 65, 100][self.pick(5)]
                } else {
                    self.pick(4)
                };
                (0..count)
                    .map(|_| {
                        let t = self.text();
                        match self.pick(4) {
                            0 => UiSpan::Plain(t),
                            1 => UiSpan::Strong(t),
                            2 => UiSpan::Emphasis(t),
                            _ => UiSpan::Code(t),
                        }
                    })
                    .collect()
            }
            fn block(&mut self, nested: bool) -> UiBlock {
                match self.pick(if nested { 7 } else { 8 }) {
                    0 => Paragraph(self.spans()),
                    1 => UiBlock::Heading((1 + self.pick(6) as u8, self.spans())),
                    2 => {
                        let count = if self.pick(8) == 0 { 33 } else { self.pick(4) };
                        UiBlock::Quote((0..count).map(|_| self.spans()).collect())
                    }
                    3 => {
                        let items = (0..1 + self.pick(40))
                            .map(|_| {
                                if !nested && self.pick(3) == 0 {
                                    Item::Blocks(
                                        (0..1 + self.pick(4))
                                            .map(|_| as_nested(self.block(true)))
                                            .collect(),
                                    )
                                } else {
                                    Item::Spans(self.spans())
                                }
                            })
                            .collect();
                        UiBlock::List((self.pick(2) == 0, items))
                    }
                    4 => UiBlock::CodeBlock(self.text()),
                    5 => Rule,
                    6 => paragraph("tiny"),
                    _ => UiBlock::Image(Image {
                        grant: "image".into(),
                        alt: self.text(),
                    }),
                }
            }
        }
        let mut rng = Rng(0x5241_335f_4649_5404);
        for case in 0..5000 {
            let count = [0, 1, 2, 3, 31, 32, 33, 100][rng.pick(8)];
            let input = (0..count)
                .map(|_| {
                    let block = match case % 10 {
                        0 => paragraph("tiny"),
                        1 => Paragraph(plain_spans(1 + rng.pick(70))),
                        2 => item_list(1 + rng.pick(40)),
                        3 => Rule,
                        _ => rng.block(false),
                    };
                    let extra = if matches!(block, UiBlock::Image(_)) {
                        "localhost://picture".len()
                    } else {
                        0
                    };
                    (block, extra)
                })
                .collect();
            assert_contract(input, case);
        }
    }

    #[test]
    fn exact_budgets_keep_the_longest_prefix() {
        let frame = fit(vec![(Paragraph(plain_spans(65)), 0)]);
        assert_eq!(block_spans(&frame[0]), MAX_SPANS - 1);
        let frame = fit(vec![(item_list(33), 0)]);
        assert_eq!(block_items(&frame[0]), MAX_ITEMS);
        let frame = fit(vec![(UiBlock::CodeBlock("é".repeat(1000)), 0)]);
        assert!(matches!(&frame[0], UiBlock::CodeBlock(t) if t.len() == MAX_TEXT_BYTES));
        let mut blocks = vec![(UiBlock::CodeBlock("x".repeat(1000)), 0); 17];
        let frame = fit(blocks.clone());
        assert_eq!(
            frame.iter().map(block_bytes).sum::<usize>(),
            MAX_DOCUMENT_BYTES
        );
        blocks.truncate(16);
        blocks.push((UiBlock::CodeBlock("x".repeat(384)), 0));
        assert_contract(blocks, 5001);
    }

    #[test]
    fn review_regressions_and_invalid_units_obey_the_contract() {
        assert_contract(
            vec![
                (Paragraph(plain_spans(63)), 0),
                (paragraph("second"), 0),
                (paragraph("third"), 0),
            ],
            5002,
        );
        let mut blocks = vec![(Paragraph(plain_spans(20)), 0), (item_list(32), 0)];
        blocks.extend((0..20).map(|_| (item_list(1), 0)));
        assert_contract(blocks, 5003);
        let mut blocks = vec![(paragraph(&"x".repeat(1000)), 0); 16];
        let mut spans = vec![UiSpan::Plain("x".repeat(257))];
        spans.extend((0..46).map(|_| UiSpan::Plain("x".into())));
        blocks.extend([
            (Paragraph(spans), 0),
            (paragraph("a"), 0),
            (paragraph("b"), 0),
        ]);
        assert_contract(blocks, 5004);
        for block in [
            Paragraph(vec![UiSpan::Plain("valid\u{0001}cut".into())]),
            UiBlock::Heading((0, plain_spans(1))),
        ] {
            assert_contract(vec![(block, 0), (paragraph("later"), 0)], 5005);
        }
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
                    text.matches(TRUNCATION_NOTICE).count(),
                    1,
                    "{shape}, tail {tail}"
                );
            }
        }
    }

    #[test]
    fn a_partly_kept_multi_span_block_names_its_cut_once() {
        // Exercise the final notice with zero, four or 54 bytes left in
        // the content budget, including the frame's last two slots.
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
                    assert_eq!(frame.len(), prefix + 2, "{context}");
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
                                UiSpan::Strong(part)
                                | UiSpan::Emphasis(part)
                                | UiSpan::Code(part) => text.push_str(part),
                            }
                        }
                    }
                    assert_eq!(text.matches("more").count(), 1, "{context}");
                    assert!(text.ends_with(TRUNCATION_NOTICE), "{context}");
                    assert_eq!(text.matches('y').count(), first, "{context}");
                    assert!(!text.contains("later block"), "{context}");
                }
            }
        }
    }

    /// The merge-round boundary: a cut list in slot 31 leaves slot 32 for
    /// the single notice, and the later rule stays outside the prefix.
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
        assert!(
            matches!(frame.last(), Some(Paragraph(s)) if matches!(&s[..], [UiSpan::Plain(t)] if t == TRUNCATION_NOTICE))
        );
    }

    #[test]
    fn the_review_boundary_with_31_spans_stays_within_the_host_cap() {
        let mut blocks = vec![(Paragraph(plain_spans(31)), 0)];
        blocks.extend(std::iter::repeat_n((Rule, 0), 29));
        blocks.push((item_list(33), 0));
        blocks.push((Rule, 0));
        let frame = fit(blocks);
        assert_eq!(frame.len(), MAX_NODES);
        assert!(
            matches!(frame.last(), Some(Paragraph(s)) if matches!(&s[..], [UiSpan::Plain(t)] if t == TRUNCATION_NOTICE))
        );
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
                if text == TRUNCATION_NOTICE)));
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
