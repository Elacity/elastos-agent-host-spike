//! Archive Manager on Bus v2: a resident read-only guest that lists one ZIP or
//! ustar tar archive per `message` event, until its events stream closes.
//!
//! For each archive URI received as a `message` event, the guest:
//! - refuses control characters, `.AppData/` URIs, and malformed object URIs
//!   before asking for a grant;
//! - requests a read grant on exactly that URI and streams the archive through
//!   `providers.invoke` under `MAX_ARCHIVE_READ_BYTES`, refusing more even if
//!   more arrives and using no byte until the trailing future says `ok`;
//! - feeds the granted bytes through a bounded offset/length read-window
//!   adapter into the shared `archive-viewer` ZIP/ustar core (no parser copy);
//! - renders the listing as typed Bus v2 UI blocks (`Heading`, `Paragraph`,
//!   `List`; no HTML), cut to `elastos-frame-rules` bounds.
//!
//! An authority failure (a refused grant or a denied read/present) ends the run
//! with its `bus-error` and draws nothing. A corrupt archive or other content
//! failure draws a frame showing the reason with no entries and continues. It
//! clears the current listing when the surface or its events stream closes.

wit_bindgen::generate!({
    path: ["../../../../../elastos/wit/packages-earlier/core-0.1", "../../../../../elastos/wit/packages-earlier/ui-0.2"],
    inline: "package elastos:archive-example; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:archive-example/app",
    generate_all,
});

include!("archive/src/lib.rs");

#[cfg(test)]
#[path = "../../../bus2-proof/host/src/ui/document.rs"]
mod host_validator;
