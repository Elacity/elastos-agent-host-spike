//! The documents model, shared by the Bus v1 core and the Bus v2 guest.
//!
//! Pure logic, no I/O: it checks that bytes are text ([`text`]) and turns a
//! document into typed blocks ([`markdown`]). A block holds text only. There
//! is no HTML, no link target the surface could follow, and no image source:
//! a link keeps its label and shows its target as text, and an image becomes
//! the text `[image: alt]`. The surface draws blocks with `textContent`, so
//! nothing in a document can become markup or a request.

#[path = "../../../../elastos/crates/elastos-common/src/document_model/mod.rs"]
mod shared;
pub use shared::{
    block_json, cut, title, write_block, write_str, Block, Kind, ModelError, Span, Style,
    MAX_BLOCKS, MAX_LIST_ITEMS, MAX_SPANS, MAX_TITLE_CHARS,
};

// The viewer's falsifiers edit the parser inside this crate. Keep its source
// identical to the Runtime parser and run the same tests at the crate root.
pub mod markdown;

/// Parse Markdown in the viewer and use the shared plain-text reader.
pub fn blocks(kind: Kind, text: &str) -> Result<Vec<Block>, ModelError> {
    match kind {
        Kind::Markdown => markdown::parse(text),
        Kind::Text => shared::blocks(kind, text),
    }
}

fn push(blocks: &mut Vec<Block>, block: Block) -> Result<(), ModelError> {
    if blocks.len() >= MAX_BLOCKS {
        return Err(ModelError::TooLong);
    }
    blocks.push(block);
    Ok(())
}

/// Is this text: the capsule kit's check, shared with every guest.
pub use capsule_kit_guest::text;

#[cfg(test)]
mod tests {
    include!("../../../../elastos/crates/elastos-common/src/document_model/tests.rs");

    #[test]
    fn markdown_matches_the_shared_parser() {
        assert_eq!(
            include_str!("markdown.rs"),
            include_str!(
                "../../../../elastos/crates/elastos-common/src/document_model/markdown.rs"
            )
        );
    }
}
