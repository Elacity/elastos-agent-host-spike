//! Archive Manager on Bus v2: a resident read-only guest that lists one ZIP or
//! ustar tar archive per `message` event, until its events stream closes.
//!
//! For each archive URI received as a `message` event, the guest:
//! - refuses control characters, `.AppData/` URIs, and malformed object URIs
//!   before asking for a grant;
//! - requests a read grant on exactly that URI and streams the archive through
//!   `providers.invoke` under `MAX_ARCHIVE_READ_BYTES`, dropping every byte
//!   and using the handoff only after the trailing future says `ok`;
//! - requests an execute grant on `elastos://archive-parser/<capsule>` with
//!   that handoff and no body, then renders the codec the parser returns;
//! - renders the listing as typed Bus v2 UI blocks (`Heading`, `Paragraph`,
//!   `List`; no HTML), cut to `elastos-frame-rules` bounds.
//!
//! An authority failure (a refused grant or a denied read/present) ends the run
//! with its `bus-error` and draws nothing. A corrupt archive or other content
//! failure draws a frame showing the reason with no entries and continues. It
//! clears the current listing when the surface or its events stream closes.

wit_bindgen::generate!({
    path: "../../../../../elastos/wit-bus-v2",
    world: "product-capsule-v2",
});

use archive_viewer::{
    check_object_uri, decode_listing, Entry, Listing, Status, MAX_CODEC_BYTES, USERS_PREFIX,
};
use capsule_kit_guest::v2::{self, read_bounded_with_failure, resident, ReadFailure};
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block as UiBlock, Item, Span as UiSpan};
use elastos::bus::{capabilities, identity, providers, ui};
use wit_bindgen::{StreamReader, StreamResult};

pub use elastos_frame_rules::{
    control_refusal, ANSWER_DOES_NOT_FIT, MAX_ANSWER_BYTES, MAX_BLOCKS, MAX_DOCUMENT_BYTES,
    MAX_ITEMS, MAX_SPANS, MAX_TEXT_BYTES,
};

/// Maximum archive bytes one Bus v2 read will accept.
pub const MAX_ARCHIVE_READ_BYTES: usize = 1024 * 1024;
/// Bytes asked for per chunk of the Bus v2 read stream.
const READ_BUFFER: usize = 16 * 1024;
/// A name that cannot be shown. The name itself stays out of the line.
const PLAIN_NOT_SHOWN: &str = "Not shown: the name has a control character";
/// A present the host refused for a reason that is not a limit.
const NOT_DISPLAYED: &str = "Not shown: this archive could not be displayed";
/// Execute failed for a reason other than `Denied`. The host's text stays out.
const PARSER_NOT_SHOWN: &str = "Not shown: archive-parser did not return a listing";
/// Single truncation notice appended when a listing exceeds host frame bounds.
const TRUNCATION_NOTICE: &str = "… more content is not shown";
/// Case-insensitive `.AppData` segment under `localhost://Users/self/`.
const APP_DATA_SEGMENT: &str = ".appdata";

const _: () = assert!(TRUNCATION_NOTICE.len() <= MAX_TEXT_BYTES);
const _: () = assert!(
    2 * MAX_DOCUMENT_BYTES + 128 * MAX_BLOCKS + 64 * MAX_SPANS + 32 * MAX_ITEMS + 32
        <= MAX_ANSWER_BYTES
);

#[derive(Default)]
struct ArchiveReader {
    // The current listing only. Source bytes and the grant stay in the read.
    open_archive: Option<Listing>,
}

capsule_kit_guest::v2_error_conversions!(BusError);
capsule_kit_guest::v2_byte_stream!(Stream, StreamReader<u8>, StreamResult);
capsule_kit_guest::v2_event_stream!(Events, StreamReader<Event>, Event);

/// Why an archive is not shown. Authority failures are not here: they end the
/// run without presenting a frame.
fn not_shown(uri: &str, why: &str) -> Vec<UiBlock> {
    vec![paragraph(&display_text(&format!("Not shown: {uri} {why}")))]
}

fn is_app_data(uri: &str) -> bool {
    let Some(relative) = uri.strip_prefix(USERS_PREFIX) else {
        return false;
    };
    relative
        .split('/')
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(APP_DATA_SEGMENT))
}

fn reason(error: &BusError) -> String {
    match error {
        BusError::Conflict(why) => format!("in conflict: {why}"),
        BusError::Denied(why)
        | BusError::NotFound(why)
        | BusError::Invalid(why)
        | BusError::Unavailable(why)
        | BusError::Timeout(why)
        | BusError::Internal(why) => format!("could not be read: {why}"),
    }
}

/// The 32 lowercase hex digits in `ok;handoff=` or `ok;revision=...;handoff=`.
fn handoff_from_status(status: &str) -> Option<String> {
    let rest = status.strip_prefix("ok;")?;
    let id = if let Some(id) = rest.strip_prefix("handoff=") {
        if id.contains(';') {
            return None;
        }
        id
    } else {
        let (revision, id) = rest.split_once(";handoff=")?;
        let revision = revision.strip_prefix("revision=")?;
        if revision.is_empty() || id.contains(';') {
            return None;
        }
        id
    };
    if id.len() == 32
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Some(id.to_string())
    } else {
        None
    }
}

/// Reads the archive by grant under `MAX_ARCHIVE_READ_BYTES`. The bytes are
/// counted and dropped. An authority denial returns `Err(BusError::Denied)`
/// to stop the run; other read errors return `Ok(Err(reason))`.
async fn read_archive(uri: &str) -> Result<Result<String, String>, BusError> {
    let grant = capabilities::request(
        uri.to_string(),
        vec!["read".to_string()],
        "list this archive".to_string(),
    )
    .await?;
    let request = InvokeRequest {
        resource: uri.to_string(),
        operation: "read".to_string(),
        grant: Some(grant.id),
        params: format!(r#"{{"max_bytes":{MAX_ARCHIVE_READ_BYTES}}}"#).into_bytes(),
    };
    let (opened, stream, trailer) = match providers::invoke(request, None).await {
        Ok(read) => read,
        Err(BusError::Denied(why)) => return Err(BusError::Denied(why)),
        Err(other) => return Ok(Err(reason(&other))),
    };
    match read_bounded_with_failure(
        Stream(stream),
        async { trailer.await.map_err(Into::into) },
        MAX_ARCHIVE_READ_BYTES,
        READ_BUFFER,
    )
    .await
    {
        Ok(_) => match handoff_from_status(&opened.status) {
            Some(id) => Ok(Ok(id)),
            None => Ok(Err("the read did not name a handoff".to_string())),
        },
        Err(ReadFailure::OverLimit) => Ok(Err(format!(
            "sent more than the {MAX_ARCHIVE_READ_BYTES} bytes asked for; none are used"
        ))),
        Err(ReadFailure::Cancelled) => Ok(Err("could not be read whole".into())),
        Err(ReadFailure::Trailer(v2::BusError::Denied(why))) => Err(BusError::Denied(why)),
        Err(ReadFailure::Trailer(other)) => Ok(Err(reason(&other.into()))),
    }
}

fn parser_not_shown() -> Vec<UiBlock> {
    vec![paragraph(PARSER_NOT_SHOWN)]
}

/// Asks archive-parser to list the handoff. `Denied` ends the run. Any other
/// failure is a frame that names archive-parser and lists nothing.
async fn parser_listing(
    uri: &str,
    handoff: &str,
) -> Result<Result<Listing, Vec<UiBlock>>, BusError> {
    let resource = format!("elastos://archive-parser/{}", identity::context().capsule);
    let grant = match capabilities::request(
        resource.clone(),
        vec!["execute".to_string()],
        "list this archive".to_string(),
    )
    .await
    {
        Ok(grant) => grant,
        Err(BusError::Denied(why)) => return Err(BusError::Denied(why)),
        Err(_) => return Ok(Err(parser_not_shown())),
    };
    let params = serde_json::json!({"handoff": handoff, "uri": uri}).to_string();
    if params.is_empty() || params.len() > 256 {
        return Ok(Err(parser_not_shown()));
    }
    let request = InvokeRequest {
        resource,
        operation: "execute".to_string(),
        grant: Some(grant.id),
        params: params.into_bytes(),
    };
    let (_opened, stream, trailer) = match providers::invoke(request, None).await {
        Ok(read) => read,
        Err(BusError::Denied(why)) => return Err(BusError::Denied(why)),
        Err(_) => return Ok(Err(parser_not_shown())),
    };
    match read_bounded_with_failure(
        Stream(stream),
        async { trailer.await.map_err(Into::into) },
        MAX_CODEC_BYTES,
        READ_BUFFER,
    )
    .await
    {
        Ok(bytes) => Ok(Ok(decode_listing(&bytes))),
        Err(ReadFailure::Trailer(v2::BusError::Denied(why))) => Err(BusError::Denied(why)),
        Err(_) => Ok(Err(parser_not_shown())),
    }
}

/// Replaces ASCII control characters forbidden by `elastos-frame-rules` so a
/// blocked archive entry path containing them renders safely as text.
fn display_text(text: &str) -> String {
    if control_refusal(text).is_none() {
        return text.to_string();
    }
    text.chars()
        .map(|ch| {
            if (ch as u32) < 0x20 && ch != '\n' && ch != '\t' {
                '\u{FFFD}'
            } else {
                ch
            }
        })
        .collect()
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

fn format_entry(entry: &Entry) -> String {
    let path = display_text(&entry.path);
    let kind = entry.kind.code();
    let size = entry.uncompressed_size;
    match entry.status {
        Status::Listed => format!("{path} — {kind} ({size} bytes)"),
        Status::Blocked(reason) => format!("{path} — {kind} ({size} bytes, blocked: {reason})"),
        Status::Unsupported => {
            let method = entry.method;
            format!("{path} — {kind} ({size} bytes, unsupported method {method})")
        }
        Status::Encrypted => format!("{path} — {kind} ({size} bytes, encrypted)"),
    }
}

/// Renders one `Listing` into typed Bus v2 UI blocks within host frame caps.
fn render_listing(uri: &str, listing: &Listing) -> Vec<UiBlock> {
    let title = display_text(&format!("Archive: {uri}"));
    let heading = UiBlock::Heading((1, vec![UiSpan::Plain(title)]));
    if let Some(refused) = &listing.refused {
        let message = display_text(&format!("Refused ({}): {}", refused.code, refused.message));
        return fit(vec![heading, paragraph(&message)]);
    }
    if listing.entries.is_empty() {
        let summary = match &listing.stopped {
            Some(stopped) => display_text(&format!(
                "Stopped ({}): {} (0 entries listed)",
                stopped.code, stopped.message
            )),
            None => format!("Empty archive ({} bytes)", listing.size),
        };
        return fit(vec![heading, paragraph(&summary)]);
    }
    let noun = if listing.entries.len() == 1 {
        "entry"
    } else {
        "entries"
    };
    let summary = match &listing.stopped {
        Some(stopped) => display_text(&format!(
            "{} {noun}, {} bytes — stopped ({}): {}",
            listing.entries.len(),
            listing.size,
            stopped.code,
            stopped.message
        )),
        None => format!("{} {noun}, {} bytes", listing.entries.len(), listing.size),
    };
    let items: Vec<Item> = listing
        .entries
        .iter()
        .map(|entry| Item::Spans(vec![UiSpan::Plain(format_entry(entry))]))
        .collect();
    fit(vec![
        heading,
        paragraph(&summary),
        UiBlock::List((false, items)),
    ])
}

/// Remaining host budgets for one rendered frame.
struct Room {
    nodes: usize,
    spans: usize,
    items: usize,
    bytes: usize,
    cut: bool,
}

impl Room {
    fn new(notice: bool) -> Self {
        let reserve = usize::from(notice);
        Self {
            nodes: MAX_BLOCKS - reserve,
            spans: MAX_SPANS - reserve,
            items: MAX_ITEMS,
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

    fn block(&mut self, block: &UiBlock) -> Option<UiBlock> {
        if !self.take(|r| &mut r.nodes) {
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
            UiBlock::List((ordered, items)) => {
                let mut out = Vec::new();
                for item in items {
                    if !self.take(|r| &mut r.items) {
                        break;
                    }
                    let Item::Spans(spans) = item else {
                        self.cut = true;
                        break;
                    };
                    let kept = self.pieces(spans);
                    if kept.is_empty() && !spans.is_empty() {
                        break;
                    }
                    out.push(Item::Spans(kept));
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
            _ => {
                self.cut = true;
                return None;
            }
        };
        let empty_cut = self.cut
            && match &node {
                UiBlock::Paragraph(s) | UiBlock::Heading((_, s)) => s.is_empty(),
                _ => false,
            };
        (!empty_cut).then_some(node)
    }
}

fn prefix(blocks: &[UiBlock], notice: bool) -> (Vec<UiBlock>, bool) {
    let mut room = Room::new(notice);
    let mut out = Vec::new();
    for block in blocks {
        if let Some(block) = room.block(block) {
            out.push(block);
        }
        if room.cut {
            break;
        }
    }
    (out, room.cut)
}

fn fit(blocks: Vec<UiBlock>) -> Vec<UiBlock> {
    if blocks.is_empty() {
        return vec![paragraph("(this archive is empty)")];
    }
    let (whole, cut) = prefix(&blocks, false);
    if !cut {
        return whole;
    }
    let (mut out, _) = prefix(&blocks, true);
    out.push(paragraph(TRUNCATION_NOTICE));
    out
}

async fn nodes_for(
    open_archive: &mut Option<Listing>,
    uri: &str,
) -> Result<Vec<UiBlock>, BusError> {
    if control_refusal(uri).is_some() {
        return Ok(vec![paragraph(PLAIN_NOT_SHOWN)]);
    }
    if is_app_data(uri) {
        return Ok(not_shown(uri, "is under .AppData and cannot be opened"));
    }
    if let Err(why) = check_object_uri(uri, USERS_PREFIX) {
        let why = format!("is not a valid archive URI: {why}");
        return Ok(not_shown(uri, &why));
    }
    let handoff = match read_archive(uri).await? {
        Ok(handoff) => handoff,
        Err(why) => return Ok(not_shown(uri, &why)),
    };
    let listing = match parser_listing(uri, &handoff).await? {
        Ok(listing) => listing,
        Err(blocks) => return Ok(blocks),
    };
    if listing.refused.is_some() {
        return Ok(render_listing(uri, &listing));
    }
    Ok(render_listing(uri, open_archive.insert(listing)))
}

impl resident::Resident for ArchiveReader {
    type Event = Event;

    async fn handle(&mut self, event: Event) -> Result<resident::Flow, v2::BusError> {
        if let Event::Closed = event {
            self.open_archive = None;
        }
        if let Event::Message(uri) = event {
            self.open_archive = None;
            let uri = String::from_utf8(uri)
                .map_err(|_| BusError::Invalid("an archive URI is UTF-8".to_string()))?;
            let nodes = nodes_for(&mut self.open_archive, &uri).await?;
            if let Err(error) = ui::present(nodes).await {
                self.open_archive = None;
                if matches!(error, BusError::Denied(_)) {
                    return Err(error.into());
                }
                let line = match &error {
                    BusError::Invalid(why) if why == ANSWER_DOES_NOT_FIT => "… more is not shown",
                    _ => NOT_DISPLAYED,
                };
                ui::present(vec![paragraph(line)]).await?;
            }
        }
        Ok(resident::Flow::Continue)
    }

    fn cleanup(&mut self) {
        self.open_archive = None;
    }
}

impl exports::elastos::bus::lifecycle::Guest for ArchiveReader {
    async fn run(events: StreamReader<Event>) -> Result<(), BusError> {
        resident::run(Events(events), &mut Self::default()).await?;
        Ok(())
    }
}

export!(ArchiveReader);

// Compile the host's actual validator against the guest's identical WIT types.
#[cfg(any(test, feature = "host-render-check"))]
#[derive(Default)]
struct HostState {
    grants: Vec<TestGrant>,
    seen_image: std::collections::HashMap<String, bool>,
    revoked: Vec<String>,
    dropped: Vec<String>,
    now_ms: u64,
}
#[cfg(any(test, feature = "host-render-check"))]
struct TestGrant {
    id: String,
    resource: String,
    actions: Vec<String>,
    expires_at_ms: Option<u64>,
}
#[cfg(any(test, feature = "host-render-check"))]
#[path = "../../../../../bus2-proof/host/src/ui/document.rs"]
mod host_validator;

/// Runs `render_listing` and `host_validator::check_document` on one listing.
#[cfg(any(test, feature = "host-render-check"))]
pub fn check_rendered_listing(uri: &str, listing: &Listing) -> Result<(), String> {
    let blocks = render_listing(uri, listing);
    host_validator::check_document(&render_check_state(), &blocks)
        .map(|_| ())
        .map_err(|err| format!("{err:?}"))
}

#[cfg(any(test, feature = "host-render-check"))]
fn render_check_state() -> HostState {
    let mut state = HostState::default();
    state.grants.push(TestGrant {
        id: "grant:1".into(),
        resource: "localhost://Users/self/Documents/trip.zip".into(),
        actions: vec!["read".into()],
        expires_at_ms: None,
    });
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use archive_viewer::{Kind, Refused};

    fn listed(index: usize, path: &str) -> Entry {
        Entry::frame(index, path, Kind::File, 1, Status::Listed)
    }

    #[test]
    fn the_guest_uses_the_kit_reader_and_resident_loop() {
        let source = include_str!("lib.rs")
            .split("// Compile the host")
            .next()
            .unwrap();
        assert!(source.contains("read_bounded_with_failure("));
        assert!(source.contains("resident::run("));
        for local_loop in [".read(", "events.next(", "StreamResult::", "loop {"] {
            assert!(
                !source.contains(local_loop),
                "local stream loop: {local_loop}"
            );
        }
    }

    #[test]
    fn closing_the_app_clears_the_open_archive() {
        fn ready<T>(future: impl std::future::Future<Output = T>) -> T {
            let mut future = std::pin::pin!(future);
            match future
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                std::task::Poll::Ready(value) => value,
                std::task::Poll::Pending => panic!("close must not wait"),
            }
        }

        struct EndOfEvents;
        impl resident::Events for EndOfEvents {
            type Event = Event;
            async fn next(&mut self) -> Option<Event> {
                None
            }
        }

        // A version-1 parser reply with one listed file, readme.txt.
        let listing = decode_listing(
            b"\x01\x00\x08\0\0\0\0\0\0\xff\xff\xff\xff\x01\0\
              \0\0\x0areadme.txt\0\0\0\x05\0\0\0\0\0\0\0\0\xff\xff",
        );
        assert!(listing.refused.is_none());
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].path, "readme.txt");

        let mut reader = ArchiveReader {
            open_archive: Some(listing.clone()),
        };
        assert_eq!(
            ready(resident::Resident::handle(&mut reader, Event::Closed)),
            Ok(resident::Flow::Continue)
        );
        assert!(
            reader.open_archive.is_none(),
            "surface close must clear the listing"
        );

        reader.open_archive = Some(listing);
        assert_eq!(
            ready(resident::run(EndOfEvents, &mut reader)),
            Ok(resident::Ended::Closed)
        );
        assert!(
            reader.open_archive.is_none(),
            "stream close must clear the listing"
        );
    }

    fn test_host_state() -> HostState {
        super::render_check_state()
    }

    #[test]
    fn handoff_status_keeps_a_revision_prefix() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            handoff_from_status(&format!("ok;handoff={id}")).as_deref(),
            Some(id)
        );
        let revision = "ab".repeat(32);
        assert_eq!(
            handoff_from_status(&format!("ok;revision={revision};handoff={id}")).as_deref(),
            Some(id)
        );
        assert!(handoff_from_status(&format!("ok;revision={revision}")).is_none());
        assert!(handoff_from_status("ok").is_none());
    }

    #[test]
    fn corrupt_listing_renders_reason_and_no_list() {
        let uri = "localhost://Users/self/Documents/bad.zip";
        let listing = Listing {
            size: 0,
            entries: Vec::new(),
            refused: Some(Refused {
                code: "end_record_missing",
                message: "the object is too short".into(),
            }),
            stopped: None,
        };
        let blocks = render_listing(uri, &listing);
        host_validator::check_document(&test_host_state(), &blocks).unwrap();
        assert!(!blocks.iter().any(|block| matches!(block, UiBlock::List(_))));
    }

    #[test]
    fn over_cap_listing_is_truncated_within_host_bounds() {
        let uri = "localhost://Users/self/Documents/many.tar";
        let listing = Listing {
            size: 40,
            entries: (0..40)
                .map(|index| listed(index, &format!("file-{index:02}.txt")))
                .collect(),
            refused: None,
            stopped: None,
        };
        assert_eq!(listing.entries.len(), 40);

        let blocks = render_listing(uri, &listing);
        host_validator::check_document(&test_host_state(), &blocks).unwrap();
        let Some(UiBlock::Paragraph(spans)) = blocks.last() else {
            panic!("expected trailing truncation notice, got {blocks:?}");
        };
        assert_eq!(spans.len(), 1);
        assert!(matches!(&spans[0], UiSpan::Plain(text) if text == TRUNCATION_NOTICE));
    }

    #[test]
    fn control_characters_in_blocked_paths_are_sanitized_before_present() {
        let uri = "localhost://Users/self/Documents/tricky.zip";
        let listing = Listing {
            size: 10,
            entries: vec![Entry::frame(
                0,
                "a\u{0001}b.txt",
                Kind::File,
                4,
                Status::Blocked("control_character"),
            )],
            refused: None,
            stopped: None,
        };
        let blocks = render_listing(uri, &listing);
        host_validator::check_document(&test_host_state(), &blocks).unwrap();
        let Some(UiBlock::List((_, items))) = blocks.last() else {
            panic!("expected the blocked entry, got {blocks:?}");
        };
        let Item::Spans(spans) = &items[0] else {
            panic!("expected spans, got {items:?}");
        };
        let UiSpan::Plain(text) = &spans[0] else {
            panic!("expected plain text, got {spans:?}");
        };
        assert!(!text.contains('\u{0001}'), "{text}");
        assert!(text.contains("blocked: control_character"), "{text}");

        let sanitized = display_text("a\u{0001}b\tc\nd");
        assert!(control_refusal(&sanitized).is_none());
        assert_eq!(sanitized, "a\u{FFFD}b\tc\nd");
        assert_eq!(Kind::File.code(), "file");
    }

    #[test]
    fn appdata_uris_are_matched_case_insensitively() {
        assert!(is_app_data(
            "localhost://Users/self/.AppData/App/archive-viewer/view.json"
        ));
        assert!(is_app_data("localhost://Users/self/.appdata/other.zip"));
        assert!(!is_app_data("localhost://Users/self/Documents/trip.zip"));
    }

    #[test]
    fn malformed_archive_uris_are_refused() {
        let good = "localhost://Users/self/Documents/trip.zip";
        assert!(check_object_uri(good, USERS_PREFIX).is_ok());
        for bad in [
            "localhost://Users/other/Documents/trip.zip",
            "localhost://Users/self/",
            "localhost://Users/self/Documents/",
            "localhost://Users/self/Documents/../trip.zip",
            "localhost://Users/self/./trip.zip",
            "localhost://Users/self//trip.zip",
            "localhost://Users/self/Documents/trip.zip?x=1",
            "localhost://Users/self/Documents/trip.zip#frag",
            "localhost://Users/self/Documents\\trip.zip",
        ] {
            assert!(check_object_uri(bad, USERS_PREFIX).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn conflict_bus_error_is_named_distinctly() {
        assert_eq!(
            reason(&BusError::Conflict("changed".into())),
            "in conflict: changed"
        );
        assert_eq!(
            reason(&BusError::NotFound("missing".into())),
            "could not be read: missing"
        );
    }
}
