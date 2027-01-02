//! Documents component. Derived from examples/docs-viewer/bus2/guests/docs.
//! Runtime sends one authorized localhost URI; presses repaint the retained blocks.
//! An empty message says that no file was chosen, and Documents says how to open one.
wit_bindgen::generate!({
    path: ["../../elastos/wit/packages/core-0.1", "../../elastos/wit/packages/ui-0.2"],
    inline: "package elastos:documents-app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:documents-app/app",
    generate_all,
    // What owns a handle has no copy.
    additional_derives: [Clone, PartialEq],
    additional_derives_ignore: ["event", "input", "deed"],
});

#[macro_use]
mod words_en;

use docs_model::text;
use docs_model::{Block, Kind, ModelError, Span, Style};
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::core::{handles, providers};
use elastos::ui::ui;
use exports::elastos::core::lifecycle::{Deed, Event};
use ui::Block::{Card, FilePickerIntent, MediaSurface, ModalConfirm, StatusBadge, Table, Tabs};
use ui::{Button, Image, Item, Nested, Span as UiSpan};
use wit_bindgen::StreamResult;

/// A block of this app. It borrows no right: Documents shows text alone.
type UiBlock = ui::Block<'static>;

/// Two handles are the same when they are for the same right.
impl PartialEq for handles::Grant {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

pub use elastos_frame_rules::{
    control_refusal, ANSWER_DOES_NOT_FIT, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DEPTH,
    MAX_DOCUMENT_BYTES, MAX_ITEMS, MAX_QUOTE_PARAGRAPHS, MAX_SPANS, MAX_TEXT_BYTES,
};

/// Bytes the guest asks for per read of the stream.
const READ_BUFFER: usize = 16 * 1024;
/// The same block cap as `elastos_frame_rules`, which the Runtime and the proof host use.
const MAX_NODES: usize = MAX_BLOCKS;
const TRUNCATION_NOTICE: &str = say!("documents.more_content_is_not_shown_here_choose_next");
const EMPTY: &str = say!("documents.this_document_is_empty_documents_shows_text");
/// The control on each page but the last. Its action is `document.2` or
/// `outline.2`: the view and the page that it opens.
const NEXT_LABEL: &str = say!("documents.next");
const NEXT_BUTTON_BYTES: usize = "document.".len() + 5 + NEXT_LABEL.len();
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
    // The person knows the file by its name.
    let name = uri.rsplit('/').next().unwrap_or(uri);
    vec![says(&format!(
        say!("documents.not_shown_name_why"),
        name = name,
        why = why
    ))]
}

/// A sentence of this app. The empty piece at its end tells Home's page that it
/// is no text of the document, which stays as it is in every language.
fn says(text: &str) -> UiBlock {
    UiBlock::Paragraph(vec![
        UiSpan::Plain(cut_bytes(text)),
        UiSpan::Plain(String::new()),
    ])
}

/// The whole object, a refusal that ends the run (`Err`), or one that only
/// means this document is not shown (`Ok(Err)`). Nothing partial is returned.
async fn read_document(uri: &str) -> Result<Result<Vec<u8>, String>, BusError> {
    let grant = handles::request(
        uri.to_string(),
        vec!["read".to_string()],
        "show this document".to_string(),
    )
    .await?;
    let request = InvokeRequest {
        resource: uri.to_string(),
        operation: "read".to_string(),
        on: &grant,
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
            return Ok(Err(TOO_LARGE.into()));
        }
        bytes.extend_from_slice(&chunk);
        match result {
            StreamResult::Complete(_) => continue,
            StreamResult::Dropped => break,
            StreamResult::Cancelled => {
                return Ok(Err(
                    "could not be read in full. Open it again from Library.".into(),
                ))
            }
        }
    }
    // Only the trailing future says whether these bytes are the document.
    match trailer.await {
        Ok(()) => Ok(Ok(bytes)),
        Err(BusError::Denied(why)) => Err(BusError::Denied(why)),
        Err(other) => Ok(Err(reason(&other))),
    }
}

const TOO_LARGE: &str = "is too large to show. Download it from Library.";

fn reason(error: &BusError) -> String {
    match error {
        // Home measures the file first. Opening it again changes nothing.
        BusError::Invalid(why)
            if ["over the read cap", "over the cap of"]
                .iter()
                .any(|it| why.contains(it)) =>
        {
            TOO_LARGE
        }
        BusError::Invalid(_) => "cannot be shown in Documents. Look at it in Library.",
        BusError::NotFound(_) => "is no longer here. Look for it in Library.",
        BusError::Conflict(_) => "changed while it was open. Open it again from Library.",
        BusError::Timeout(_) => "took too long to open. Try again from Library.",
        _ => "could not be read. Try opening it again from Library.",
    }
    .into()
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

/// The same text in pieces that Home takes, cut after a line or a word where
/// there is one.
fn pieces(mut text: &str) -> Vec<String> {
    let mut out = Vec::new();
    while text.len() > MAX_TEXT_BYTES {
        let mut end = MAX_TEXT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let head = &text[..end];
        let at = head.rfind('\n').or(head.rfind(' ')).map_or(end, |i| i + 1);
        out.push(text[..at].to_string());
        text = &text[at..];
    }
    out.push(text.to_string());
    out
}

fn restyled(like: &UiSpan, text: String) -> UiSpan {
    match like {
        UiSpan::Plain(_) => UiSpan::Plain(text),
        UiSpan::Strong(_) => UiSpan::Strong(text),
        UiSpan::Emphasis(_) => UiSpan::Emphasis(text),
        UiSpan::Code(_) => UiSpan::Code(text),
    }
}

/// No piece of a document is empty: see [`says`].
fn ui_spans(spans: &[Span]) -> Vec<UiSpan> {
    let styled = |style: Style, text| match style {
        Style::Plain => UiSpan::Plain(text),
        Style::Strong => UiSpan::Strong(text),
        Style::Em => UiSpan::Emphasis(text),
        Style::Code => UiSpan::Code(text),
    };
    spans
        .iter()
        .filter(|span| !span.text.is_empty())
        .flat_map(|span| {
            pieces(&span.text)
                .into_iter()
                .map(move |t| styled(span.style, t))
        })
        .collect()
}

fn ui_blocks(block: &Block) -> Vec<UiBlock> {
    if let Block::Code { text } = block {
        return pieces(text).into_iter().map(UiBlock::CodeBlock).collect();
    }
    vec![ui_block(block)]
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

/// What a person sees who opens Documents itself and not a file.
fn nothing_open() -> Vec<UiBlock> {
    vec![
        UiBlock::Heading((
            1,
            vec![
                UiSpan::Plain(say!("documents.no_document_is_open").into()),
                UiSpan::Plain(String::new()),
            ],
        )),
        says(say!("documents.documents_shows_markdown_and_text_files")),
        says(say!(
            "documents.to_read_one_open_it_in_library_its_name_ends"
        )),
    ]
}

fn document_blocks(uri: &str, text: &str) -> Vec<UiBlock> {
    let kind = Kind::from_name(uri);
    // The oldest line end is a lone return, which Home does not take.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let blocks = match docs_model::blocks(kind.unwrap_or(Kind::Text), &text) {
        Ok(blocks) => blocks,
        // Too many parts to lay out: the text as it is written.
        Err(ModelError::TooLong) => vec![Block::Paragraph {
            spans: vec![Span::plain(text)],
        }],
    };
    let mut nodes = Vec::new();
    if kind == Some(Kind::Text) {
        let file = uri.rsplit('/').next().unwrap_or_default();
        if let Some((title, _)) = file.rsplit_once('.') {
            if !title.trim().is_empty() {
                // The title is file metadata. Keep Markdown syntax in the body literal.
                nodes.push(UiBlock::Heading((1, vec![UiSpan::Plain(cut_bytes(title))])));
            }
        }
    }
    if blocks.is_empty() {
        nodes.push(says(EMPTY));
    }
    nodes.extend(blocks.iter().flat_map(ui_blocks));
    nodes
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
            nodes: MAX_NODES - 2 * reserve - 2,
            // The notice is a sentence of the app, which has two pieces.
            spans: MAX_SPANS - 3 * reserve - 2,
            items: MAX_ITEMS,
            paragraphs: MAX_QUOTE_PARAGRAPHS,
            bytes: MAX_DOCUMENT_BYTES
                - reserve * (TRUNCATION_NOTICE.len() + NEXT_BUTTON_BYTES)
                - document_button_bytes(),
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
            out.push(restyled(span, text));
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
                // nodes_for supplies the grant and the resource byte cost
                // before each fit.
                if extra > MAX_TEXT_BYTES || extra > self.bytes {
                    self.cut = true;
                    return None;
                }
                self.bytes -= extra;
                UiBlock::Image(Image {
                    grant: image.grant,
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

fn nested_block(block: &Nested<'static>) -> UiBlock {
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

fn as_nested(block: UiBlock) -> Nested<'static> {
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
        Table(_) | Card(_) | StatusBadge(_) | Tabs(_) | ModalConfirm(_) | FilePickerIntent(_)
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
/// host budgets; a cut input reserves the notice's node, span and exact bytes,
/// and the same for the Next button. `rest` is what the next page starts with.
/// Shared frame-rules limits cover nodes (including nested nodes), spans,
/// items, quote paragraphs, depth, individual strings and document bytes.
/// Allowed text escapes at most double its bytes; structural overhead under
/// these caps keeps the host's encoded answer below MAX_ANSWER_BYTES as well.
/// Image grants remain owned by nodes_for: each root image has a current read
/// grant for a verified image and `extra` is its valid resource string's bytes.
/// Nested images have no resource metadata here, so they end the prefix.
fn fit(blocks: Vec<(UiBlock, usize)>) -> Vec<UiBlock> {
    if blocks.is_empty() {
        return vec![says(EMPTY)];
    }
    let (whole, cut) = prefix(&blocks, false);
    if !cut {
        return whole;
    }
    let (mut out, _) = prefix(&blocks, true);
    out.push(says(TRUNCATION_NOTICE));
    out
}

/// The spans after a shown prefix, whose last text may be a prefix itself.
fn spans_after(all: &[UiSpan], shown: &[UiSpan]) -> Vec<UiSpan> {
    let text = |span: &UiSpan| {
        let (UiSpan::Plain(t) | UiSpan::Strong(t) | UiSpan::Emphasis(t) | UiSpan::Code(t)) = span;
        t.clone()
    };
    let mut out = Vec::new();
    if let Some(last) = shown.len().checked_sub(1) {
        let left = text(&all[last]).split_off(text(&shown[last]).len());
        if !left.is_empty() {
            out.push(restyled(&all[last], left));
        }
    }
    out.extend_from_slice(&all[shown.len()..]);
    out
}

/// What is left of one block after its shown prefix. A numbered list goes on
/// with its numbers written out, because Home counts each list from 1.
fn block_after(all: &UiBlock, shown: &UiBlock) -> Vec<UiBlock> {
    let block = match (all, shown) {
        (UiBlock::Heading((level, all)), UiBlock::Heading((_, shown))) => {
            UiBlock::Heading((*level, spans_after(all, shown)))
        }
        (UiBlock::Paragraph(all), UiBlock::Paragraph(shown)) => {
            UiBlock::Paragraph(spans_after(all, shown))
        }
        (UiBlock::Quote(all), UiBlock::Quote(shown)) => UiBlock::Quote(
            all.iter()
                .enumerate()
                .skip(shown.len().saturating_sub(1))
                .map(|(at, part)| {
                    spans_after(part, shown.get(at).map(Vec::as_slice).unwrap_or_default())
                })
                .filter(|part| !part.is_empty())
                .collect(),
        ),
        (UiBlock::List((ordered, all)), UiBlock::List((_, shown))) => {
            let mut items = Vec::new();
            for (at, item) in all.iter().enumerate().skip(shown.len().saturating_sub(1)) {
                let Item::Spans(spans) = item else { break };
                let begun = match shown.get(at) {
                    Some(Item::Spans(begun)) => Some(begun),
                    _ => None,
                };
                let mut left = spans_after(spans, begun.map(Vec::as_slice).unwrap_or_default());
                if begun.is_some() && left.is_empty() {
                    continue;
                }
                if *ordered && begun.is_none() {
                    left.insert(0, UiSpan::Plain(format!("{}. ", at + 1)));
                }
                items.push(left);
            }
            if *ordered {
                return items.into_iter().map(UiBlock::Paragraph).collect();
            }
            UiBlock::List((false, items.into_iter().map(Item::Spans).collect()))
        }
        (UiBlock::CodeBlock(all), UiBlock::CodeBlock(shown)) => {
            UiBlock::CodeBlock(all[shown.len()..].to_string())
        }
        _ => return Vec::new(),
    };
    let empty = match &block {
        UiBlock::Heading((_, spans)) | UiBlock::Paragraph(spans) => spans.is_empty(),
        UiBlock::Quote(parts) => parts.is_empty(),
        UiBlock::List((_, items)) => items.is_empty(),
        UiBlock::CodeBlock(text) => text.is_empty(),
        _ => true,
    };
    if empty {
        Vec::new()
    } else {
        vec![block]
    }
}

/// What `fit` leaves out of these blocks: the next page starts with it. Empty
/// when they are shown whole, or when their first block is not one Home takes.
fn rest(blocks: &[(UiBlock, usize)]) -> Vec<(UiBlock, usize)> {
    if !prefix(blocks, false).1 {
        return Vec::new();
    }
    let (shown, _) = prefix(blocks, true);
    let Some(last) = shown.last() else {
        return Vec::new();
    };
    let mut out: Vec<_> = block_after(&blocks[shown.len() - 1].0, last)
        .into_iter()
        .map(|block| (block, 0))
        .collect();
    out.extend_from_slice(&blocks[shown.len()..]);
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

    /// The page an action names: `view.<view>` is the first page of a view and
    /// `<view>.<n>` a later one. Every page but the last has a Next button.
    fn frame(&self, action: &str) -> Result<Vec<UiBlock>, BusError> {
        let unknown = || BusError::Invalid("unknown document action".into());
        let (view, page) = match action.split_once('.').ok_or_else(unknown)? {
            ("view", view) => (view, 1),
            (view, page) => (view, page.parse::<usize>().map_err(|_| unknown())?),
        };
        let blocks = match view {
            "document" => self.blocks.clone(),
            "outline" => {
                let mut outline = vec![says(say!("documents.document_outline"))];
                outline.extend(
                    self.blocks
                        .iter()
                        .filter(|b| matches!(b, UiBlock::Heading(_)))
                        .cloned(),
                );
                outline
            }
            _ => return Err(unknown()),
        };
        let mut blocks: Vec<_> = blocks.into_iter().map(|block| (block, 0)).collect();
        for _ in 1..page {
            blocks = rest(&blocks);
            if blocks.is_empty() {
                return Err(unknown());
            }
        }
        let more = !rest(&blocks).is_empty();
        // Reserve room for the controls in a host-valid frame.
        let mut blocks = fit(blocks);
        if more {
            blocks.push(UiBlock::Button(Button {
                action: format!("{view}.{}", page + 1),
                label: vec![UiSpan::Plain(NEXT_LABEL.into())],
                grant: None,
            }));
        }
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

impl exports::elastos::core::lifecycle::Guest for Reader {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut session = Session::default();
        while let Some(event) = events.next().await {
            match event {
                Event::Message(bytes) if bytes.is_empty() && !session.opened => {
                    ui::present(nothing_open()).await?;
                }
                Event::Message(bytes) => {
                    let uri = session.accept_uri(bytes)?;
                    session.blocks = match read_document(&uri).await? {
                        Ok(bytes) => match text::check_whole(&bytes) {
                            Ok(text) => document_blocks(&uri, text),
                            Err(_) => not_shown(&uri, "cannot be shown as text. Download it from Library to open it in another app."),
                        },
                        Err(why) => not_shown(&uri, &why),
                    };
                    ui::present(session.frame("view.document")?).await?;
                }
                Event::Input(input) if session.opened && matches!(input.deed, Deed::Pressed) => {
                    ui::present(session.frame(&input.action)?).await?;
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
    fn method_examples_document_open() {
        // The single literal URI is also checked as JSON by capsule-methods.test.mjs.
        let examples = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/legacy-capsule-methods.json"
        ))
        .unwrap();
        let uri = examples
            .split_once("\"documents/document.open\"")
            .unwrap()
            .1
            .split_once("\n  }")
            .unwrap()
            .0
            .split_once("\"examples\"")
            .unwrap()
            .1
            .split('"')
            .nth(1)
            .unwrap();
        assert_eq!(
            Session::default()
                .accept_uri(uri.as_bytes().to_vec())
                .unwrap(),
            uri
        );
        let wrong = uri.replacen("localhost://", "elsewhere://", 1);
        assert!(Session::default().accept_uri(wrong.into_bytes()).is_err());
    }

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
    fn without_a_file_documents_says_how_to_open_one_and_offers_no_button() {
        let page = nothing_open();
        let text = plain_text(&page);
        for words in ["No document is open", "Library", ".md", ".txt"] {
            assert!(text.contains(words), "{text}");
        }
        assert!(!page.iter().any(|block| matches!(block, UiBlock::Button(_))));
        assert_eq!(fit(page.into_iter().map(|b| (b, 0)).collect()).len(), 3);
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
                if matches!(&spans[..], [UiSpan::Plain(s), UiSpan::Plain(end)]
                    if s == TRUNCATION_NOTICE && end.is_empty()))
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
    fn a_file_is_named_and_an_empty_one_says_that_documents_only_reads() {
        let shown = |blocks: &[UiBlock]| match blocks {
            [UiBlock::Paragraph(text)] => span_text(&text[0]).to_string(),
            _ => panic!("one paragraph"),
        };
        let uri = "localhost://Users/self/Documents/My plan.md";
        assert_eq!(
            shown(&not_shown(uri, "is not UTF-8 text")),
            "Not shown: My plan.md is not UTF-8 text"
        );
        let empty = "This document is empty. Documents shows text and cannot change it yet.";
        assert_eq!(shown(&document_blocks(uri, "")), empty);
        // A text file has its name above that.
        let titled = document_blocks("localhost://Users/self/New File.txt", "");
        assert_eq!(shown(&titled[1..]), empty);
    }

    #[test]
    fn a_read_failure_names_the_file_and_gives_a_way_back() {
        for (failure, step) in [
            (BusError::NotFound("missing object".into()), "Library"),
            (BusError::Conflict("stale_revision".into()), "again"),
            (BusError::Internal("provider_error".into()), "again"),
            (
                BusError::Invalid("object is over the read cap".into()),
                "too large",
            ),
            (
                BusError::Invalid("object is 300000 bytes, over the cap of 262144".into()),
                "too large",
            ),
        ] {
            let blocks = not_shown(
                "localhost://Users/self/Documents/plan.md",
                &reason(&failure),
            );
            let UiBlock::Paragraph(spans) = &blocks[0] else {
                panic!()
            };
            let message = span_text(&spans[0]);
            assert!(
                message.contains("plan.md") && message.contains(step),
                "{message}"
            );
            assert!(!message.contains('_') && !message.contains("object"));
        }
    }

    #[test]
    fn a_refused_read_does_not_ask_to_try_again() {
        let why = reason(&BusError::Invalid("path is not a regular file".into()));
        assert!(!why.contains("again") && !why.contains("path"), "{why}");
        assert!(why.contains("Library"), "{why}");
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

    /// Home says a paragraph that ends with an empty piece in the person's
    /// language, and shows all the rest as it is written.
    #[test]
    fn only_a_sentence_of_the_app_ends_with_an_empty_piece() {
        let own = |block: &UiBlock| {
            matches!(block, UiBlock::Paragraph(spans)
                if spans.len() > 1 && span_text(&spans[spans.len() - 1]).is_empty())
        };
        let text = "# Title\n\nDocument outline\n";
        let session = Session {
            opened: true,
            blocks: document_blocks("localhost://Users/self/a.md", text),
        };
        let outline = session.frame("view.outline").unwrap();
        assert!(own(&outline[0]));
        assert!(!outline[1..].iter().any(own));
        assert!(!session.frame("view.document").unwrap().iter().any(own));
        assert!(own(&not_shown("localhost://Users/self/a.md", "is empty")[0]));
        let style = Style::Plain;
        let texts = ["Document outline", ""].map(String::from);
        assert_eq!(ui_spans(&texts.map(|text| Span { style, text })).len(), 1);
        for block in nothing_open() {
            match block {
                UiBlock::Heading((_, spans)) => {
                    assert!(
                        spans.len() > 1 && span_text(&spans[spans.len() - 1]).is_empty(),
                        "the heading of an empty Documents is a sentence of the app"
                    );
                }
                UiBlock::Paragraph(_) => assert!(own(&block)),
                _ => {}
            }
        }
        let empty = document_blocks("localhost://Users/self/a.md", "");
        assert!(own(&empty[0]), "an empty document says so as the app");
        assert!(own(&fit(Vec::new())[0]), "an empty page says so as the app");
        let authored = document_blocks("localhost://Users/self/a.md", "Hello");
        assert!(
            !authored.iter().any(own),
            "the person's text stays as written"
        );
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
            Table(_) | Card(_) | StatusBadge(_) | Tabs(_) | ModalConfirm(_)
            | FilePickerIntent(_) | MediaSurface(_) => {
                unreachable!("Documents only adds Outline and Document buttons")
            }
        }
    }

    fn item_len(item: &Item<'static>) -> usize {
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

    fn paragraph(text: &str) -> UiBlock {
        UiBlock::Paragraph(vec![UiSpan::Plain(cut_bytes(text))])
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

    fn button(block: &UiBlock) -> Option<(&str, &str)> {
        match block {
            UiBlock::Button(button) => Some((&button.action, span_text(&button.label[0]))),
            _ => None,
        }
    }

    /// Every page of a view, reached as a person reaches it: with Next. Home
    /// takes each one.
    fn pages(session: &Session, view: &str) -> Vec<Vec<UiBlock>> {
        let mut action = format!("view.{view}");
        let mut out = Vec::new();
        loop {
            let page = session.frame(&action).unwrap();
            assert!(page.len() <= MAX_BLOCKS, "{action}: {} blocks", page.len());
            assert!(host_text_bytes(&page) <= MAX_DOCUMENT_BYTES, "{action}");
            let (mut spans, mut items) = (0, 0);
            for block in &page {
                let lists: Vec<&[UiSpan]> = match block {
                    UiBlock::Heading((_, s)) | UiBlock::Paragraph(s) => vec![s],
                    UiBlock::Quote(parts) => parts.iter().map(|s| s.as_slice()).collect(),
                    UiBlock::List((_, list)) => {
                        items += list.len();
                        let spans = list.iter().map(|item| match item {
                            Item::Spans(s) => s.as_slice(),
                            Item::Blocks(_) => unreachable!("Documents has flat lists"),
                        });
                        spans.collect()
                    }
                    UiBlock::Button(button) => vec![&button.label],
                    UiBlock::CodeBlock(text) => {
                        assert!(text.len() <= MAX_TEXT_BYTES, "{action}");
                        vec![]
                    }
                    _ => vec![],
                };
                for text in lists.concat() {
                    spans += 1;
                    assert!(span_text(&text).len() <= MAX_TEXT_BYTES, "{action}");
                    assert!(control_refusal(span_text(&text)).is_none(), "{action}");
                }
            }
            assert!(
                spans <= MAX_SPANS && items <= MAX_ITEMS,
                "{action}: {spans}, {items}"
            );
            let next = page
                .iter()
                .filter_map(button)
                .find(|(_, label)| *label == NEXT_LABEL)
                .map(|(action, _)| action.to_string());
            assert_eq!(
                next.is_some(),
                plain_text(&page).contains(TRUNCATION_NOTICE),
                "{action}: the notice names a button that is there"
            );
            out.push(page);
            assert!(out.len() < 100, "the pages do not end");
            match next {
                Some(next) => action = next,
                None => return out,
            }
        }
    }

    /// What a person reads on all pages, one line for each paragraph and item.
    fn read(uri: &str, text: &str) -> (usize, String) {
        let session = Session {
            opened: true,
            blocks: document_blocks(uri, text),
        };
        let pages = pages(&session, "document");
        let mut out = String::new();
        let line = |spans: &[UiSpan]| spans.iter().map(span_text).collect::<String>();
        for block in pages.iter().flatten() {
            match block {
                UiBlock::Heading((_, s)) | UiBlock::Paragraph(s) => out.push_str(&line(s)),
                UiBlock::Quote(parts) => parts.iter().for_each(|s| out.push_str(&line(s))),
                UiBlock::List((ordered, items)) => {
                    for (at, item) in items.iter().enumerate() {
                        let Item::Spans(spans) = item else {
                            unreachable!("Documents has flat lists")
                        };
                        if *ordered {
                            out.push_str(&format!("{}. ", at + 1));
                        }
                        out.push_str(&line(spans));
                        out.push('\n');
                    }
                }
                UiBlock::CodeBlock(text) => out.push_str(text),
                _ => continue,
            }
            out.push('\n');
        }
        (
            pages.len(),
            out.replace(&format!("{TRUNCATION_NOTICE}\n"), ""),
        )
    }

    #[test]
    fn a_list_without_blank_lines_is_shown_to_its_last_line() {
        let lines: Vec<String> = (1..=60)
            .map(|n| format!("{n:02} something to buy at the market"))
            .collect();
        let text = lines.join("\n");
        assert!(text.len() > 2 * MAX_TEXT_BYTES);
        let (pages, shown) = read("localhost://Users/self/shopping.txt", &text);
        assert_eq!(pages, 1);
        assert_eq!(shown, format!("shopping\n{text}\n"));
    }

    #[test]
    fn a_text_of_more_paragraphs_than_a_page_goes_on_with_next() {
        let lines: Vec<String> = (1..=40).map(|n| format!("Paragraph {n}.")).collect();
        let (pages, shown) = read("localhost://Users/self/letter.txt", &lines.join("\n\n"));
        assert_eq!(pages, 2);
        assert_eq!(shown, format!("letter\n{}\n", lines.join("\n")));
        let session = Session {
            opened: true,
            blocks: document_blocks("localhost://Users/self/letter.txt", &lines.join("\n\n")),
        };
        assert!(session.frame("document.2").is_ok());
        assert!(session.frame("document.3").is_err());
        assert!(session.frame("document.x").is_err());
    }

    #[test]
    fn a_full_file_of_any_shape_is_shown_whole() {
        let uri = "localhost://Users/self/a.txt";
        // No blank line, no line end and no space, in letters of two bytes.
        let letters = "\u{436}".repeat(MAX_DOCUMENT_BYTES / 2);
        assert_eq!(
            read(uri, &letters).1.replace('\n', ""),
            format!("a{letters}")
        );
        // The line ends of an old Mac.
        assert_eq!(read(uri, "one\rtwo\r\rthree").1, "a\none\ntwo\nthree\n");
        // More paragraphs than the reader lays out, so the text as it is written.
        let words: Vec<String> = (1..=1500).map(|n| format!("w{n}")).collect();
        let text = words.join("\n\n");
        assert!(text.len() <= MAX_DOCUMENT_BYTES);
        assert_eq!(read(uri, &text).1, format!("a\n{text}\n"));
    }

    #[test]
    fn long_markdown_lists_code_and_headings_are_shown_whole() {
        let uri = "localhost://Users/self/a.md";
        let list = |mark: &dyn Fn(usize) -> String, total| {
            (1..=total)
                .map(|n| format!("{}item {n}\n", mark(n)))
                .collect::<String>()
        };
        let (_, bullets) = read(uri, &list(&|_| "- ".into(), 100));
        assert_eq!(bullets.replace("\n\n", "\n"), list(&|_| String::new(), 100));
        // Home counts each list from 1, so a later page writes the numbers.
        let numbers = list(&|n| format!("{n}. "), 100);
        assert_eq!(read(uri, &numbers).1.replace("\n\n", "\n"), numbers);
        // More items than the reader lays out.
        let many = list(&|_| "- ".into(), 300);
        assert_eq!(read(uri, &many).1, format!("{many}\n"));
        let code = "let answer = 42;\n".repeat(400);
        let (_, shown) = read(uri, &format!("```\n{code}```\n"));
        assert_eq!(shown.replace("\n\n", "\n"), code);
        let quote = "word ".repeat(1500);
        let (_, shown) = read(uri, &format!("> {quote}\n"));
        assert_eq!(shown.trim_end(), quote.trim_end());
        // The outline has a Next button too.
        let heads: String = (1..=90)
            .map(|n| format!("# Part {n}\n\nText.\n\n"))
            .collect();
        let session = Session {
            opened: true,
            blocks: document_blocks(uri, &heads),
        };
        let outline = pages(&session, "outline");
        assert!(outline.len() > 1);
        let last = plain_text(outline.last().unwrap());
        assert!(last.ends_with("Part 90"), "{last}");
        assert!(read(uri, &heads).1.contains("Part 90\nText.\n"));
    }
}
