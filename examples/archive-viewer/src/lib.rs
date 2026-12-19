//! Archive viewer core, read-only: one ZIP or ustar tar archive, listed
//! but not extracted.
//!
//! Runtime calls `lifecycle.run`. The guest reads a request object naming one
//! archive, asks for a read grant on that one object, and reaches every byte
//! through the offset/length read window. One decision reads the first bytes
//! and picks the listing: ZIP reads the end record, the central directory and
//! one 30-byte local-header prefix per entry; tar walks a 512-byte ustar
//! header per entry. Both check their records and write one view the
//! render-only page draws. It never reads the whole archive and never writes
//! anything but its view.
//!
//! An authority failure (no grant, a refused or failed call, a request that
//! cannot be read or parsed) stops the run before anything is written, and
//! `run` returns a `bus-error` that names the resource and the reason. A
//! content failure of the whole archive (no end record, a directory that
//! lies, overlapping records, too many entries) writes the view with the
//! reason and no entries.
//!
//! For each entry the request names to show, it checks the local header (L5),
//! then inflates at most one entry into a fixed window under the zip-bomb caps
//! (B1 to B3), checks the output against the declared sizes and CRC (L6 to L8)
//! and the capsule kit's text checks, and writes the text. A nested archive or
//! a directory is listed only. The Bus calls, the refusals, the counted reads,
//! the URI and text checks and the WIT glue are the capsule kit's guest crate
//! (`examples/capsule-kit/guest`).

mod codec;
mod listing;
#[cfg(feature = "preview")]
mod preview;
#[cfg(feature = "preview")]
mod request;
#[cfg(feature = "parser")]
mod tar;
#[cfg(feature = "parser")]
mod zip;

#[cfg(all(test, feature = "preview"))]
mod tests;

use capsule_kit_guest::App;
#[cfg(feature = "preview")]
use capsule_kit_guest::{bus, grant, read_bounded};

pub use capsule_kit_guest::uri::check_object_uri;
pub use capsule_kit_guest::{Bus, BusFailure, CallError, InvokeReply, Refusal};
#[cfg(feature = "parser")]
pub use codec::encode_listing;
pub use codec::{decode_listing, BAD_CODEC, MAX_CODEC_BYTES};
pub use listing::{Entry, Kind, Listing, Reason, Refused, Status};
#[cfg(feature = "preview")]
pub use request::{Request, REQUEST_SCHEMA};
#[cfg(feature = "parser")]
pub use zip::check_local_header;

/// The request object: one archive to open, and the entries to show.
pub const REQUEST_URI: &str = "localhost://Users/self/.AppData/App/archive-viewer/open.json";
/// Where the listing is written for the render-only page.
pub const VIEW_URI: &str = "localhost://Users/self/.AppData/App/archive-viewer/view.json";
pub const VIEW_SCHEMA: &str = "elastos.archive-viewer.view/v1";
/// A request names one object under the person's folders; `.AppData/` is
/// refused in `request`, so the app can never list its own view or another
/// app's data.
pub const USERS_PREFIX: &str = "localhost://Users/self/";

/// The request is read whole, so it keeps a small cap.
pub const MAX_REQUEST_BYTES: u64 = 4 * 1024;
/// Entry indexes one request may name to show.
pub const MAX_REQUEST_SHOW: usize = 8;

/// No zip64: offsets and sizes are 32-bit, so this is the largest archive the
/// format can address. The size is found with one-byte probes, never by
/// reading the object.
pub const MAX_ARCHIVE_BYTES: u64 = u32::MAX as u64;
/// The end record is searched for only in the last 22 + 1,024 bytes.
pub const MAX_COMMENT_BYTES: u64 = 1024;
/// The directory cap keeps the listing and its fuel bounded (B4a's prefix
/// reads and the names come out of it).
pub const MAX_DIRECTORY_BYTES: u64 = 16 * 1024;
/// P8: more entries than this refuse the archive.
pub const MAX_ENTRIES: usize = 256;
/// P8: a name longer than this, or with more segments, is blocked.
pub const MAX_NAME_BYTES: usize = 255;
pub const MAX_SEGMENTS: usize = 32;
/// L5 reads a local header of at most 30 + 255 bytes.
pub const MAX_LOCAL_HEADER_BYTES: u64 = 350;
/// All archive bytes one run reads: the probes, the tail, the directory, the
/// 30-byte prefix of every entry and the named entries' local headers. Each
/// read is counted the moment it returns, before anything else happens to it.
pub const MAX_READ_BYTES: u64 = 64 * 1024;
/// The whole view, written once: the archive, every entry, the skipped list
/// and the frame around them.
pub const MAX_VIEW_BYTES: u64 = 64 * 1024;

/// What the archive viewer's refusals say about it.
pub const APP: App = App {
    name: "archive-viewer",
    input: "request",
    max_input_bytes: MAX_REQUEST_BYTES,
};

/// One shown entry's checked text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub index: usize,
    /// The typed blocks of the entry's text, already rendered as one JSON
    /// array (the documents viewer's block kinds).
    pub blocks: Vec<u8>,
}

/// A requested entry that could not be shown, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub index: usize,
    pub reason: &'static str,
    pub message: String,
}

/// The two formats this viewer lists. `detect` picks one once from content;
/// the matching listing then reads the same object through the same budget.
#[cfg(feature = "parser")]
pub(crate) enum Format {
    Zip,
    Tar,
}

/// The object's format, from its first block: a ustar header names tar; a
/// ZIP end record that ends at the object's last byte names ZIP. Anything
/// else is refused with its own reason before a listing runs.
#[cfg(feature = "parser")]
fn detect(reader: &mut zip::Reader<'_>) -> Result<Format, zip::ParseError> {
    // A ZIP's local-header signature is at offset 0; a ustar magic is later
    // in the first block. Read no more than each probe needs, so a listing
    // never touches an entry's data to choose the format.
    let start = zip::read(reader, 0, 4)?;
    if start.starts_with(b"PK\x03\x04") || start.starts_with(b"PK\x05\x06") {
        return Ok(Format::Zip);
    }
    let head = zip::read(reader, 0, tar::PROBE_BYTES)?;
    if tar::is_header(&head) {
        return Ok(Format::Tar);
    }
    if zip::is_archive(reader)? {
        return Ok(Format::Zip);
    }
    Err(Refused::new(
        "unknown_format",
        "the object is not a ZIP archive or a ustar tar archive; this reader lists ZIP and ustar only",
    )
    .into())
}

/// Detects ZIP or ustar tar and lists its entries through the counted
/// offset/length read window.
#[cfg(feature = "parser")]
fn list_with_format(
    bus: &mut dyn Bus,
    uri: &str,
    archive_grant: &str,
    left: &mut u64,
) -> Result<(Format, Listing), Refusal> {
    // The format `detect` chose also picks the per-entry check the preview
    // pass runs. A refused archive lists no entry, so the fallback is never
    // asked to show one.
    let mut format = Format::Zip;
    let listing = {
        let mut reader = zip::Reader::new(bus, uri, archive_grant, left);
        match detect(&mut reader) {
            Ok(Format::Zip) => zip::listing(&mut reader)?,
            Ok(Format::Tar) => {
                format = Format::Tar;
                tar::listing(&mut reader)?
            }
            Err(zip::ParseError::Refused(refused)) => Listing {
                size: 0,
                entries: Vec::new(),
                refused: Some(refused),
                stopped: None,
            },
            Err(zip::ParseError::Refusal(refusal)) => return Err(refusal),
        }
    };
    Ok((format, listing))
}

/// Detects ZIP or ustar tar and lists its entries through the counted
/// offset/length read window, within [`MAX_READ_BYTES`].
#[cfg(feature = "parser")]
pub fn list_archive(bus: &mut dyn Bus, uri: &str, archive_grant: &str) -> Result<Listing, Refusal> {
    let mut left = MAX_READ_BYTES;
    let (_, listing) = list_with_format(bus, uri, archive_grant, &mut left)?;
    Ok(listing)
}

/// Reads the request and the archive, checks a local header for each entry the
/// request names, inflates the listed files within the caps, and writes the
/// view. Returns the view text.
#[cfg(feature = "preview")]
pub fn run(bus: &mut dyn Bus) -> Result<String, Refusal> {
    let request_grant = grant(bus, REQUEST_URI, "read", "read which archive to show")?;
    let request_bytes = read_bounded(
        bus,
        REQUEST_URI,
        &request_grant,
        Vec::new(),
        MAX_REQUEST_BYTES,
    )?
    .ok_or(Refusal::InputTooLarge)?;
    let request = request::parse(&request_bytes).map_err(Refusal::Input)?;

    let archive_grant = grant(bus, &request.uri, "read", "read the archive to list")?;
    let mut left = MAX_READ_BYTES;
    let (format, listing) = list_with_format(bus, &request.uri, &archive_grant, &mut left)?;

    let (previews, skipped, _) = previews_for(
        bus,
        &request.uri,
        &archive_grant,
        &mut left,
        format,
        &listing,
        &request.show,
    )?;

    let mut text = view_json(&request.uri, &listing, &previews, &skipped);
    let over = text.len() as u64;
    if over > MAX_VIEW_BYTES {
        // The view is capped as a whole (PATTERNS 1). Never serialize past
        // the cap: write a small refusal that says why, with no entries.
        text = view_json(
            &request.uri,
            &Listing {
                size: 0,
                entries: Vec::new(),
                refused: Some(Refused {
                    code: "view_too_large",
                    message: format!("the listing is {over} bytes, the limit is {MAX_VIEW_BYTES}"),
                }),
                stopped: None,
            },
            &[],
            &[],
        );
    }
    let write_grant = grant(bus, VIEW_URI, "write", "write the checked listing")?;
    bus::write_bytes(bus, VIEW_URI, &write_grant, text.as_bytes()).map_err(|error| {
        Refusal::Call {
            resource: VIEW_URI.to_string(),
            error,
        }
    })?;
    Ok(text)
}

/// The previews and skips of the entries a request names, and the budget they
/// used. `run` writes the view; the tests read the budget to prove the total.
#[cfg(feature = "preview")]
pub(crate) fn previews_for(
    bus: &mut dyn Bus,
    uri: &str,
    grant: &str,
    left: &mut u64,
    format: Format,
    listing: &Listing,
    show: &[usize],
) -> Result<(Vec<Preview>, Vec<Skipped>, preview::Budget), Refusal> {
    let mut previews = Vec::new();
    let mut budget = preview::Budget::new();
    let mut skipped = Vec::new();
    for index in show {
        match listing.entries.get(*index) {
            None => skipped.push(Skipped {
                index: *index,
                reason: "no_such_entry",
                message: format!("the archive has no entry {index}"),
            }),
            Some(entry) => {
                let mut reader = zip::Reader::new(bus, uri, grant, left);
                // ZIP compares the entry's local header with its record (L5);
                // a tar header was checked when its entry was listed, so its
                // status alone decides. Both read the shared status map.
                let shown = match format {
                    Format::Zip => zip::check_shown(&mut reader, entry)?,
                    Format::Tar => listing::shown_status(entry.status),
                };
                match shown {
                    Ok(()) => {
                        // N1: a directory, a nested archive or another kind is
                        // listed only, and its bytes stay unread.
                        if entry.kind != Kind::File {
                            continue;
                        }
                        let outcome = preview::preview(&mut reader, entry, &budget)?;
                        budget.take(&outcome);
                        let (produced, consumed) = (outcome.produced, outcome.consumed);
                        match outcome.blocks {
                            Ok(blocks) => previews.push(Preview {
                                index: *index,
                                blocks,
                            }),
                            Err(reason) => skipped.push(Skipped {
                                index: *index,
                                reason,
                                message: preview::message(entry, reason, produced, consumed),
                            }),
                        }
                    }
                    Err(reason) => skipped.push(Skipped {
                        index: *index,
                        reason,
                        message: format!("entry {} is not shown: {reason}", entry.path),
                    }),
                }
            }
        }
    }
    Ok((previews, skipped, budget))
}

/// The view, keys in sorted order so the text is deterministic.
#[cfg(feature = "preview")]
pub fn view_json(
    uri: &str,
    listing: &Listing,
    previews: &[Preview],
    skipped: &[Skipped],
) -> String {
    let mut out = String::new();
    out.push_str(r#"{"archive":{"size":"#);
    out.push_str(&listing.size.to_string());
    out.push_str(r#","uri":"#);
    push_str(&mut out, uri);
    out.push_str(r#"},"entries":["#);
    for (position, entry) in listing.entries.iter().enumerate() {
        if position > 0 {
            out.push(',');
        }
        push_entry(&mut out, entry);
    }
    out.push_str(r#"],"previews":["#);
    for (position, preview) in previews.iter().enumerate() {
        if position > 0 {
            out.push(',');
        }
        out.push_str(r#"{"blocks":"#);
        out.push_str(std::str::from_utf8(&preview.blocks).expect("the blocks are JSON"));
        out.push_str(r#","index":"#);
        out.push_str(&preview.index.to_string());
        out.push('}');
    }
    out.push(']');
    if let Some(refused) = &listing.refused {
        out.push_str(r#","refused":{"code":"#);
        push_str(&mut out, refused.code);
        out.push_str(r#","message":"#);
        push_str(&mut out, &refused.message);
        out.push('}');
    }
    out.push_str(r#","schema":"#);
    push_str(&mut out, VIEW_SCHEMA);
    if let Some(stopped) = &listing.stopped {
        out.push_str(r#","stopped":{"code":"#);
        push_str(&mut out, stopped.code);
        out.push_str(r#","message":"#);
        push_str(&mut out, &stopped.message);
        out.push('}');
    }
    out.push_str(r#","skipped":["#);
    for (position, skip) in skipped.iter().enumerate() {
        if position > 0 {
            out.push(',');
        }
        out.push_str(r#"{"index":"#);
        out.push_str(&skip.index.to_string());
        out.push_str(r#","message":"#);
        push_str(&mut out, &skip.message);
        out.push_str(r#","reason":"#);
        push_str(&mut out, skip.reason);
        out.push('}');
    }
    out.push_str("]}");
    out
}

#[cfg(feature = "preview")]
fn push_entry(out: &mut String, entry: &Entry) {
    out.push_str(r#"{"compressed_size":"#);
    out.push_str(&entry.compressed_size.to_string());
    out.push_str(r#","index":"#);
    out.push_str(&entry.index.to_string());
    out.push_str(r#","kind":"#);
    push_str(out, entry.kind.code());
    out.push_str(r#","method":"#);
    out.push_str(&entry.method.to_string());
    out.push_str(r#","path":"#);
    push_str(out, &entry.path);
    if let Some(reason) = entry.status.reason() {
        out.push_str(r#","reason":"#);
        push_str(out, reason);
    }
    out.push_str(r#","status":"#);
    push_str(out, entry.status.code());
    out.push_str(r#","uncompressed_size":"#);
    out.push_str(&entry.uncompressed_size.to_string());
    out.push('}');
}

/// One JSON string, escaped. Names come from the archive, so nothing here
/// trusts them beyond being text.
#[cfg(feature = "preview")]
fn push_str(out: &mut String, text: &str) {
    out.push_str(&serde_json::to_string(text).expect("a string always serializes"));
}

#[cfg(all(feature = "wit", target_arch = "wasm32"))]
struct ArchiveViewer;

#[cfg(all(feature = "wit", target_arch = "wasm32"))]
impl capsule_kit_guest::wit::exports::elastos::bus::lifecycle::Guest for ArchiveViewer {
    fn run() -> Result<(), capsule_kit_guest::wit::elastos::bus::types::BusError> {
        capsule_kit_guest::component::lifecycle_run(&APP, |bus| run(bus).map(|_| ()))
    }
}

#[cfg(all(feature = "wit", target_arch = "wasm32"))]
capsule_kit_guest::wit::export_lifecycle!(ArchiveViewer with_types_in capsule_kit_guest::wit);
