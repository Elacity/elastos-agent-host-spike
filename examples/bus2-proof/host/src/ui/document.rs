//! `ui.present`: one typed document draws one frame.
//!
//! A string is text. An image is a grant this guest holds, with `read`,
//! after a read of an image. Refusal words match the Runtime. There is no
//! media type and no document JSON. A new `present` replaces the frame.
//!
//! Bounds match the Runtime: 32 blocks, 64 spans, 32 list items, 32 quote
//! paragraphs, depth 2, 1000 text bytes in one string, 16 KiB of text in one
//! document, and a drawn frame that fits the 48 KiB answer.

use crate::elastos::bus::ui::{Block, Button, Item, Nested, Span};
use crate::{BusError, HostState};
use std::collections::HashSet;

pub use elastos_frame_rules::{
    ANSWER_DOES_NOT_FIT, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DEPTH, MAX_DOCUMENT_BYTES, MAX_ITEMS,
    MAX_QUOTE_PARAGRAPHS, MAX_SPANS, MAX_TEXT_BYTES,
};

/// A drawn frame. Images name a grant and a resource, never the bytes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Frame {
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Piece {
    pub style: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum ListItem {
    Spans(Vec<Piece>),
    Blocks(Vec<Node>),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Node {
    Heading {
        level: u8,
        spans: Vec<Piece>,
    },
    Paragraph {
        spans: Vec<Piece>,
    },
    Code {
        text: String,
    },
    Quote {
        paragraphs: Vec<Vec<Piece>>,
    },
    List {
        ordered: bool,
        items: Vec<ListItem>,
    },
    Rule,
    Button {
        action: String,
        spans: Vec<Piece>,
        disabled: bool,
    },
    Image {
        grant: String,
        resource: String,
        alt: String,
    },
}

struct Counts {
    blocks: usize,
    spans: usize,
    items: usize,
    paragraphs: usize,
    text: usize,
    actions: HashSet<String>,
}

/// Checks a document and returns the frame it draws.
pub fn check_document(state: &HostState, document: &[Block]) -> Result<Frame, BusError> {
    if document.is_empty() || document.len() > MAX_BLOCKS {
        return Err(BusError::Invalid(format!(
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
    };
    let mut nodes = Vec::with_capacity(document.len());
    for block in document {
        nodes.push(check_block(state, block, 1, &mut counts)?);
    }
    let frame = Frame { nodes };
    // The Runtime answers Home in its own wire shape: `kind` tags, no grant
    // id. That is the byte count the 48 KiB bound rules, so measure it.
    let answer = wire_answer(&frame);
    if answer.is_empty() || answer.len() > MAX_ANSWER_BYTES {
        return Err(BusError::Invalid(ANSWER_DOES_NOT_FIT.into()));
    }
    Ok(frame)
}

/// The frame as the Runtime's `encode_frame` sends it: `kind` on every node,
/// `style` and `text` on every span, and an image with no grant id.
fn wire_answer(frame: &Frame) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "revision": u64::MAX,
        "nodes": frame.nodes.iter().map(wire_node).collect::<Vec<_>>()
    }))
    .unwrap_or_default()
}

fn wire_node(node: &Node) -> serde_json::Value {
    match node {
        Node::Heading { level, spans } => serde_json::json!({
            "kind": "heading",
            "level": level,
            "spans": wire_spans(spans),
        }),
        Node::Paragraph { spans } => {
            serde_json::json!({ "kind": "paragraph", "spans": wire_spans(spans) })
        }
        Node::Code { text } => serde_json::json!({ "kind": "code", "text": text }),
        Node::Quote { paragraphs } => serde_json::json!({
            "kind": "quote",
            "paragraphs": paragraphs.iter().map(|spans| wire_spans(spans)).collect::<Vec<_>>(),
        }),
        Node::List { ordered, items } => serde_json::json!({
            "kind": "list",
            "ordered": ordered,
            "items": items.iter().map(wire_item).collect::<Vec<_>>(),
        }),
        Node::Button {
            action,
            spans,
            disabled,
        } => {
            serde_json::json!({ "kind": "button", "action": action, "spans": wire_spans(spans), "disabled": disabled })
        }
        Node::Rule => serde_json::json!({ "kind": "rule" }),
        Node::Image { resource, alt, .. } => serde_json::json!({
            "kind": "image",
            "resource": resource,
            "alt": alt,
            "empty": false,
        }),
    }
}

fn wire_spans(spans: &[Piece]) -> Vec<serde_json::Value> {
    spans
        .iter()
        .map(|piece| serde_json::json!({ "style": piece.style, "text": piece.text }))
        .collect()
}

fn wire_item(item: &ListItem) -> serde_json::Value {
    match item {
        ListItem::Spans(spans) => serde_json::json!({ "spans": wire_spans(spans) }),
        ListItem::Blocks(blocks) => {
            serde_json::json!({ "blocks": blocks.iter().map(wire_node).collect::<Vec<_>>() })
        }
    }
}

fn check_block(
    state: &HostState,
    block: &Block,
    depth: usize,
    counts: &mut Counts,
) -> Result<Node, BusError> {
    if depth > MAX_DEPTH {
        return Err(BusError::Invalid(format!("depth cap {MAX_DEPTH}")));
    }
    counts.blocks += 1;
    if counts.blocks > MAX_BLOCKS {
        return Err(BusError::Invalid(format!(
            "a document has at most {MAX_BLOCKS} blocks"
        )));
    }
    let unsupported =
        |kind: &str| BusError::Invalid(format!("the proof renderer cannot display {kind}"));
    match block {
        Block::Heading((level, spans)) => {
            if !(1..=6).contains(level) {
                return Err(BusError::Invalid("a heading level is 1 to 6".into()));
            }
            Ok(Node::Heading {
                level: *level,
                spans: pieces(spans, counts)?,
            })
        }
        Block::Paragraph(spans) => Ok(Node::Paragraph {
            spans: pieces(spans, counts)?,
        }),
        Block::CodeBlock(text) => {
            count_text(text, counts)?;
            Ok(Node::Code { text: text.clone() })
        }
        Block::Quote(paragraphs) => {
            let mut out = Vec::new();
            for paragraph in paragraphs {
                counts.paragraphs += 1;
                if counts.paragraphs > MAX_QUOTE_PARAGRAPHS {
                    return Err(BusError::Invalid(format!(
                        "a document has at most {MAX_QUOTE_PARAGRAPHS} quote paragraphs"
                    )));
                }
                out.push(pieces(paragraph, counts)?);
            }
            Ok(Node::Quote { paragraphs: out })
        }
        Block::List((ordered, items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                counts.items += 1;
                if counts.items > MAX_ITEMS {
                    return Err(BusError::Invalid(format!(
                        "a document has at most {MAX_ITEMS} list items"
                    )));
                }
                out.push(match item {
                    Item::Spans(spans) => ListItem::Spans(pieces(spans, counts)?),
                    Item::Blocks(blocks) => {
                        if depth == MAX_DEPTH {
                            return Err(BusError::Invalid(format!("depth cap {MAX_DEPTH}")));
                        }
                        let mut nested = Vec::with_capacity(blocks.len());
                        for block in blocks {
                            nested.push(check_nested(state, block, counts)?);
                        }
                        ListItem::Blocks(nested)
                    }
                });
            }
            Ok(Node::List {
                ordered: *ordered,
                items: out,
            })
        }
        Block::Button(button) => check_button(state, button, counts),
        Block::Table(_) => Err(unsupported("tables")),
        Block::Card(_) => Err(unsupported("cards")),
        Block::StatusBadge(_) => Err(unsupported("status badges")),
        Block::Choice(_) => Err(BusError::Invalid(
            "the proof renderer has no toggle or select".into(),
        )),
        Block::Composer(_) => Err(BusError::Invalid(
            "the proof renderer has no composer".into(),
        )),
        Block::Tabs(_) | Block::ModalConfirm(_) => Err(BusError::Invalid(
            "the proof renderer does not render tabs or confirmation".into(),
        )),
        Block::FilePickerIntent(_) => Err(BusError::Invalid(
            "the proof renderer has no Home file picker".into(),
        )),
        Block::MediaSurface(_) => Err(BusError::Invalid(
            "the proof renderer does not render media surfaces".into(),
        )),
        Block::Rule => Ok(Node::Rule),
        Block::Image(image) => {
            count_text(&image.alt, counts)?;
            let resource = image_grant(state, &image.grant)?;
            count_text(&resource, counts)?;
            Ok(Node::Image {
                grant: image.grant.clone(),
                resource,
                alt: image.alt.clone(),
            })
        }
    }
}

/// A block inside a list. Its own lists hold spans only.
fn check_nested(state: &HostState, block: &Nested, counts: &mut Counts) -> Result<Node, BusError> {
    counts.blocks += 1;
    if counts.blocks > MAX_BLOCKS {
        return Err(BusError::Invalid(format!(
            "a document has at most {MAX_BLOCKS} blocks"
        )));
    }
    match block {
        Nested::Heading((level, spans)) => {
            if !(1..=6).contains(level) {
                return Err(BusError::Invalid("a heading level is 1 to 6".into()));
            }
            Ok(Node::Heading {
                level: *level,
                spans: pieces(spans, counts)?,
            })
        }
        Nested::Paragraph(spans) => Ok(Node::Paragraph {
            spans: pieces(spans, counts)?,
        }),
        Nested::CodeBlock(text) => {
            count_text(text, counts)?;
            Ok(Node::Code { text: text.clone() })
        }
        Nested::Quote(paragraphs) => {
            let mut out = Vec::new();
            for paragraph in paragraphs {
                counts.paragraphs += 1;
                if counts.paragraphs > MAX_QUOTE_PARAGRAPHS {
                    return Err(BusError::Invalid(format!(
                        "a document has at most {MAX_QUOTE_PARAGRAPHS} quote paragraphs"
                    )));
                }
                out.push(pieces(paragraph, counts)?);
            }
            Ok(Node::Quote { paragraphs: out })
        }
        Nested::List((ordered, items)) => {
            let mut out = Vec::with_capacity(items.len());
            for spans in items {
                counts.items += 1;
                if counts.items > MAX_ITEMS {
                    return Err(BusError::Invalid(format!(
                        "a document has at most {MAX_ITEMS} list items"
                    )));
                }
                out.push(ListItem::Spans(pieces(spans, counts)?));
            }
            Ok(Node::List {
                ordered: *ordered,
                items: out,
            })
        }
        Nested::Button(button) => check_button(state, button, counts),
        Nested::Choice(_) => Err(BusError::Invalid(
            "the proof renderer has no toggle or select".into(),
        )),
        Nested::Composer(_) => Err(BusError::Invalid(
            "the proof renderer has no composer".into(),
        )),
        Nested::Rule => Ok(Node::Rule),
        Nested::Image(image) => {
            count_text(&image.alt, counts)?;
            let resource = image_grant(state, &image.grant)?;
            count_text(&resource, counts)?;
            Ok(Node::Image {
                grant: image.grant.clone(),
                resource,
                alt: image.alt.clone(),
            })
        }
    }
}

fn check_button(state: &HostState, button: &Button, counts: &mut Counts) -> Result<Node, BusError> {
    if let Some(why) = elastos_frame_rules::action_refusal(&button.action) {
        return Err(BusError::Invalid(why.into()));
    }
    if !counts.actions.insert(button.action.clone()) {
        return Err(BusError::Invalid(
            "actions are unique within a frame".into(),
        ));
    }
    if counts.actions.len() > elastos_frame_rules::MAX_BUTTONS {
        return Err(BusError::Invalid("a document has at most 8 buttons".into()));
    }
    count_text(&button.action, counts)?;
    if let Some(id) = &button.grant {
        let held =
            state
                .grants
                .iter()
                .find(|g| g.id == *id)
                .map(|g| elastos_frame_rules::ImageGrant {
                    resource: &g.resource,
                    read: false,
                    image: false,
                    expires_at_ms: g.expires_at_ms,
                });
        if let Some(why) = elastos_frame_rules::grant_refusal(
            id,
            &state.revoked,
            &state.dropped,
            held,
            state.now_ms,
        ) {
            return Err(match why {
                elastos_frame_rules::Refusal::Invalid(why) => BusError::Invalid(why.into()),
                elastos_frame_rules::Refusal::Denied(why) => BusError::Denied(why),
            });
        }
    }
    Ok(Node::Button {
        action: button.action.clone(),
        spans: pieces(&button.label, counts)?,
        disabled: false,
    })
}

fn pieces(spans: &[Span], counts: &mut Counts) -> Result<Vec<Piece>, BusError> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        counts.spans += 1;
        if counts.spans > MAX_SPANS {
            return Err(BusError::Invalid(format!(
                "a document has at most {MAX_SPANS} spans"
            )));
        }
        let (style, text) = match span {
            Span::Plain(text) => ("plain", text),
            Span::Strong(text) => ("strong", text),
            Span::Emphasis(text) => ("emphasis", text),
            Span::Code(text) => ("code", text),
        };
        count_text(text, counts)?;
        out.push(Piece {
            style: style.to_string(),
            text: text.clone(),
        });
    }
    Ok(out)
}

fn count_text(text: &str, counts: &mut Counts) -> Result<(), BusError> {
    if let Some(why) = elastos_frame_rules::control_refusal(text) {
        return Err(BusError::Invalid(why.into()));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(BusError::Invalid(format!(
            "a text has at most {MAX_TEXT_BYTES} bytes"
        )));
    }
    counts.text += text.len();
    if counts.text > MAX_DOCUMENT_BYTES {
        return Err(BusError::Invalid(format!("size cap {MAX_DOCUMENT_BYTES}")));
    }
    Ok(())
}

fn image_grant(state: &HostState, id: &str) -> Result<String, BusError> {
    let found = state.grants.iter().find(|grant| grant.id == id);
    let held = found.map(|grant| elastos_frame_rules::ImageGrant {
        resource: grant.resource.as_str(),
        read: grant.actions.iter().any(|action| action == "read"),
        image: state.seen_image.get(id).copied().unwrap_or(false),
        expires_at_ms: grant.expires_at_ms,
    });
    if let Some(refusal) =
        elastos_frame_rules::image_refusal(id, &state.revoked, &state.dropped, held, state.now_ms)
    {
        return Err(match refusal {
            elastos_frame_rules::Refusal::Invalid(text) => BusError::Invalid(text.into()),
            elastos_frame_rules::Refusal::Denied(text) => BusError::Denied(text),
        });
    }
    Ok(found.expect("a grant that passed").resource.clone())
}
