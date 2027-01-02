//! The documents reader on Bus v2: a resident guest that shows each
//! document it is pointed at, until its events close.
//!
//! The host sends a document's URI as a `message` event. The guest:
//! - names the kind from the name (`.md`, `.markdown`, `.txt`);
//! - asks for a read grant on exactly that URI, and reads it through
//!   `providers.invoke`, asking for at most 16 KiB and refusing more even if
//!   more arrives;
//! - uses the bytes only once the read's trailing future says `ok`;
//! - checks they are text and parses them into blocks (`docs-model`, the same
//!   model as the shelf parser);
//! - draws one frame with `ui.present`, cut to the host caps. Each limit it
//!   exceeds gets one final "more" line, and a list is never drawn empty.
//!
//! A refused grant or a denied read ends the run with its reason (pattern 1:
//! authority stops). A document that is not shown (the wrong kind, not text,
//! too long, a read that fails another way) gets a frame that says so, and
//! the reader goes on (content is skipped). It stops when its events close;
//! it does not look at `stop-requested`.

wit_bindgen::generate!({
    path: ["../../../../../elastos/wit/packages-earlier/core-0.1", "../../../../../elastos/wit/packages-earlier/ui-0.2"],
    inline: "package elastos:docs-example; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:docs-example/app",
    generate_all,
});

include!("docs/src/lib.rs");

#[cfg(test)]
#[path = "../../../bus2-proof/host/src/ui/document.rs"]
mod host_validator;
