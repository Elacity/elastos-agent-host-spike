//! Documents component. Derived from examples/docs-viewer/bus2/guests/docs.
//! Runtime sends one authorized localhost URI; presses repaint the retained blocks.
wit_bindgen::generate!({ path: "../../elastos/wit-bus-v2", world: "product-capsule-v2" });

use docs_model::text;
use docs_model::{Block, Kind, ModelError, Span, Style};
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block as UiBlock, Button, Image, Item, Nested, Span as UiSpan};
use elastos::bus::{capabilities, providers, ui};
use wit_bindgen::StreamResult;
use UiBlock::{Card, FilePickerIntent, MediaSurface, ModalConfirm, StatusBadge, Table, Tabs};

pub use elastos_frame_rules::{
    control_refusal, ANSWER_DOES_NOT_FIT, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DEPTH,
    MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_QUOTE_PARAGRAPHS, MAX_SPANS, MAX_TEXT_BYTES,
};

/// Bytes the guest asks for per read of the stream.
const READ_BUFFER: usize = 16 * 1024;
/// The same block cap as `elastos_frame_rules`, which the Runtime and the proof host use.
const MAX_NODES: usize = MAX_BLOCKS;
const TRUNCATION_NOTICE: &str = "… more content is not shown";
/// The controls every document frame appends. Room reserves their action and
/// label bytes, because the host counts both against the document cap.
const DOCUMENT_BUTTONS: &[(&str, &str)] =
    &[("view.outline", "Outline"), ("view.document", "Document")];

const fn document_button_bytes() -> usize {
    let mut total = 0;
    let mut index = 0;
    while index < DOCUMENT_BUTTONS.len() {
        total += DOCUMENT_BUTTONS[index].0.len();
        total += DOCUMENT_BUTTONS[index].1.len();
        index += 1;
    }
    total
}

const _: () = assert!(document_button_bytes() == 40);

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

fn document_blocks(uri: &str, text: &str) -> Vec<UiBlock> {
    let kind = Kind::from_name(uri);
    let blocks = match docs_model::blocks(kind.unwrap_or(Kind::Text), text) {
        Ok(blocks) => blocks,
        Err(ModelError::TooLong) => return not_shown(uri, "has too many blocks or spans"),
    };
    let mut nodes = Vec::new();
    if kind == Some(Kind::Text) {
        let file = uri.rsplit('/').next().unwrap_or_default();
        if let Some((title, _)) = file.rsplit_once('.') {
            if !title.trim().is_empty() {
                // The title is file metadata. Keep Markdown syntax in the body literal.
                nodes.push((
                    UiBlock::Heading((1, vec![UiSpan::Plain(cut_bytes(title))])),
                    0,
                ));
            }
        }
    }
    nodes.extend(blocks.iter().map(|block| (ui_block(block), 0)));
    fit(nodes)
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
            nodes: MAX_NODES - reserve - 2,
            spans: MAX_SPANS - reserve - 2,
            items: MAX_ITEMS,
            paragraphs: MAX_QUOTE_PARAGRAPHS,
            bytes: MAX_DOCUMENT_BYTES - reserve * TRUNCATION_NOTICE.len() - document_button_bytes(),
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
            unreachable!("Documents uses static nested blocks")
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

#[derive(Default)]
struct Session {
    opened: bool,
    blocks: Vec<UiBlock>,
}

impl Session {
    fn accept_uri(&mut self, bytes: Vec<u8>) -> Result<String, BusError> {
        if self.opened {
            return Err(BusError::Invalid("document already selected".into()));
        }
        self.opened = true;
        let uri = String::from_utf8(bytes)
            .map_err(|_| BusError::Invalid("document URI must be UTF-8".into()))?;
        if !uri.starts_with("localhost://")
            || uri.len() <= "localhost://".len()
            || control_refusal(&uri).is_some()
        {
            return Err(BusError::Invalid(
                "document requires a localhost URI".into(),
            ));
        }
        Ok(uri)
    }

    fn frame(&self, action: &str) -> Result<Vec<UiBlock>, BusError> {
        let mut blocks = match action {
            "view.document" => self.blocks.clone(),
            "view.outline" => {
                let mut outline = vec![paragraph("Document outline")];
                outline.extend(
                    self.blocks
                        .iter()
                        .filter(|b| matches!(b, UiBlock::Heading(_)))
                        .cloned(),
                );
                outline
            }
            _ => return Err(BusError::Invalid("unknown document action".into())),
        };
        // Reserve room for both controls in a host-valid frame.
        blocks = fit(blocks.into_iter().map(|block| (block, 0)).collect());
        for &(action, label) in DOCUMENT_BUTTONS {
            blocks.push(UiBlock::Button(Button {
                action: action.into(),
                label: vec![UiSpan::Plain(label.into())],
                grant: None,
            }));
        }
        Ok(blocks)
    }
}

impl exports::elastos::bus::lifecycle::Guest for Reader {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut session = Session::default();
        while let Some(event) = events.next().await {
            match event {
                Event::Message(bytes) => {
                    let uri = session.accept_uri(bytes)?;
                    session.blocks = match read_document(&uri).await? {
                        Ok((_, bytes)) => match text::check_whole(&bytes) {
                            Ok(text) => document_blocks(&uri, text),
                            Err(_) => not_shown(&uri, "is not UTF-8 text"),
                        },
                        Err(why) => not_shown(&uri, &why),
                    };
                    ui::present(session.frame("view.document")?).await?;
                }
                Event::Pressed(action) if session.opened => {
                    ui::present(session.frame(&action)?).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}
export!(Reader);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_message_is_the_only_read_target() {
        let mut session = Session::default();
        assert_eq!(
            session
                .accept_uri(b"localhost://Users/self/note.md".to_vec())
                .unwrap(),
            "localhost://Users/self/note.md"
        );
        assert!(session
            .accept_uri(b"localhost://Users/self/other.md".to_vec())
            .is_err());
        assert!(Session::default()
            .accept_uri(b"https://example.com/a.md".to_vec())
            .is_err());
    }
    #[test]
    fn a_space_in_the_file_or_folder_name_is_a_document_uri() {
        assert_eq!(
            Session::default()
                .accept_uri(b"localhost://Users/self/New File.txt".to_vec())
                .unwrap(),
            "localhost://Users/self/New File.txt"
        );
        assert_eq!(
            Session::default()
                .accept_uri(b"localhost://Users/self/Meeting Notes/plan.md".to_vec())
                .unwrap(),
            "localhost://Users/self/Meeting Notes/plan.md"
        );
        assert!(Session::default()
            .accept_uri(b"localhost://Users/self/bad\rname.md".to_vec())
            .is_err());
        assert!(Session::default()
            .accept_uri(b"localhost://Users/self/bad\0name.md".to_vec())
            .is_err());
    }
    #[test]
    fn document_prefix_stops_at_app_display_blocks() {
        let (headers, rows) = (vec!["File".into()], vec![]);
        let (title, body) = ("Note".into(), "Text".into());
        let (label, state) = ("Save".into(), "Ready".into());
        for block in [
            Table(ui::Table { headers, rows }),
            Card(ui::Card { title, body }),
            StatusBadge(ui::StatusBadge { label, state }),
        ] {
            let kept = fit(vec![(UiBlock::Rule, 0), (block, 0), (UiBlock::Rule, 0)]);
            assert!(
                matches!(&kept[..], [UiBlock::Rule, UiBlock::Paragraph(spans)]
                if matches!(&spans[..], [UiSpan::Plain(s)] if s == TRUNCATION_NOTICE))
            );
        }
    }

    #[test]
    fn plain_text_shows_the_file_title_and_preserves_the_literal_body() {
        let blocks = document_blocks(
            "localhost://Users/self/Documents/New File.txt",
            "# New File\n\nA name with a space.\n",
        );
        assert!(matches!(
            blocks.as_slice(),
            [UiBlock::Heading((1, title)), UiBlock::Paragraph(first), UiBlock::Paragraph(second)]
                if span_text(&title[0]) == "New File"
                    && span_text(&first[0]) == "# New File"
                    && span_text(&second[0]) == "A name with a space."
        ));
    }

    #[test]
    fn markdown_uses_its_own_heading_without_a_file_title() {
        let blocks = document_blocks(
            "localhost://Users/self/Documents/Other Name.md",
            "# Document heading\n",
        );
        assert!(matches!(
            blocks.as_slice(),
            [UiBlock::Heading((1, title))] if span_text(&title[0]) == "Document heading"
        ));
    }

    #[test]
    fn press_repaints_retained_document_and_refuses_unknown_action() {
        let session = Session {
            opened: true,
            blocks: vec![
                UiBlock::Heading((1, vec![UiSpan::Plain("Title".into())])),
                paragraph("Body"),
            ],
        };
        let outline = session.frame("view.outline").unwrap();
        assert!(
            matches!(&outline[0], UiBlock::Paragraph(s) if matches!(&s[0], UiSpan::Plain(t) if t == "Document outline"))
        );
        assert_eq!(session.frame("view.document").unwrap().len(), 4);
        assert!(session.frame("view.unknown").is_err());
    }

    fn paragraphs(total: usize) -> String {
        let mut body = String::new();
        let mut used = 0;
        while used < total {
            let take = (total - used).min(962);
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&"a".repeat(take));
            used += take;
        }
        body
    }

    fn span_len(spans: &[UiSpan]) -> usize {
        spans
            .iter()
            .map(|span| {
                let (UiSpan::Plain(text)
                | UiSpan::Strong(text)
                | UiSpan::Emphasis(text)
                | UiSpan::Code(text)) = span;
                text.len()
            })
            .sum()
    }

    fn block_len(block: &UiBlock) -> usize {
        match block {
            UiBlock::Heading((_, spans)) | UiBlock::Paragraph(spans) => span_len(spans),
            UiBlock::Quote(paragraphs) => paragraphs.iter().map(|spans| span_len(spans)).sum(),
            UiBlock::List((_, items)) => items.iter().map(item_len).sum(),
            UiBlock::CodeBlock(text) => text.len(),
            UiBlock::Rule => 0,
            UiBlock::Image(image) => image.alt.len(),
            UiBlock::Button(button) | UiBlock::Composer(button) => {
                button.action.len() + span_len(&button.label)
            }
            UiBlock::Choice(choice) => {
                choice.control.action.len() + span_len(&choice.control.label)
            }
            Table(_)
            | Card(_)
            | StatusBadge(_)
            | Tabs(_)
            | ModalConfirm(_)
            | FilePickerIntent(_)
            | MediaSurface(_) => {
                unreachable!("Documents only adds Outline and Document buttons")
            }
        }
    }

    fn item_len(item: &Item) -> usize {
        match item {
            Item::Spans(spans) => span_len(spans),
            Item::Blocks(blocks) => blocks
                .iter()
                .map(|block| block_len(&nested_block(block)))
                .sum(),
        }
    }

    fn host_text_bytes(blocks: &[UiBlock]) -> usize {
        blocks.iter().map(block_len).sum()
    }

    fn plain_text(blocks: &[UiBlock]) -> String {
        blocks
            .iter()
            .map(|block| match block {
                UiBlock::Paragraph(spans) | UiBlock::Heading((_, spans)) => {
                    spans.iter().map(span_text).collect()
                }
                _ => String::new(),
            })
            .collect()
    }

    fn span_text(span: &UiSpan) -> &str {
        let (UiSpan::Plain(text)
        | UiSpan::Strong(text)
        | UiSpan::Emphasis(text)
        | UiSpan::Code(text)) = span;
        text
    }

    /// The same walk the guest uses: model blocks, then `fit`, then `frame`.
    fn presented(total: usize) -> Vec<UiBlock> {
        let model = docs_model::blocks(docs_model::Kind::Text, &paragraphs(total)).unwrap();
        let session = Session {
            opened: true,
            blocks: fit(model.iter().map(|block| (ui_block(block), 0)).collect()),
        };
        session.frame("view.document").unwrap()
    }

    #[test]
    fn button_reservation_presents_at_and_over_the_old_limit() {
        assert_eq!(document_button_bytes(), 40);
        let exact = presented(16_344);
        assert_eq!(host_text_bytes(&exact), MAX_DOCUMENT_BYTES);
        assert!(!plain_text(&exact).contains(TRUNCATION_NOTICE));
        let exact_buttons: usize = exact
            .iter()
            .map(|block| match block {
                UiBlock::Button(button) => button.action.len() + span_len(&button.label),
                _ => 0,
            })
            .sum();
        assert_eq!(exact_buttons, 40);
        for total in [16_345_usize, 16_346, 20 * 1024] {
            let frame = presented(total);
            let bytes = host_text_bytes(&frame);
            assert!(
                bytes <= MAX_DOCUMENT_BYTES,
                "{total} bytes of text present as {bytes}"
            );
            let text = plain_text(&frame);
            assert!(text.contains(TRUNCATION_NOTICE), "{total}: {text}");
            assert!(text.contains('a'), "{total}");
            assert!(frame.iter().any(|block| {
                matches!(block, UiBlock::Button(button) if button.action == "view.outline")
            }));
            assert!(frame.iter().any(|block| {
                matches!(block, UiBlock::Button(button) if button.action == "view.document")
            }));
        }
    }
}
