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
    path: "../../../../../elastos/wit-bus-v2",
    world: "product-capsule-v2",
});

use archive_viewer::{
    check_object_uri, list_archive, Bus, BusFailure, Entry, InvokeReply, Listing, Refusal, Status,
    USERS_PREFIX,
};
use capsule_kit_guest::v2::{self, read_bounded_with_failure, resident, ReadFailure};
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block as UiBlock, Item, Span as UiSpan};
use elastos::bus::{capabilities, providers, ui};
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

fn refusal_to_bus_error(refusal: Refusal) -> BusError {
    match refusal.to_bus_failure(&archive_viewer::APP) {
        BusFailure::Denied(why) => BusError::Denied(why),
        BusFailure::NotFound(why) => BusError::NotFound(why),
        BusFailure::Invalid(why) => BusError::Invalid(why),
        BusFailure::Unavailable(why) => BusError::Unavailable(why),
        BusFailure::Timeout(why) => BusError::Timeout(why),
        BusFailure::Internal(why) => BusError::Internal(why),
    }
}

/// Reads the archive by grant under `MAX_ARCHIVE_READ_BYTES`. An authority
/// denial returns `Err(BusError::Denied)` to stop the run; other read errors
/// return `Ok(Err(reason))` so the frame explains why and the guest continues.
async fn read_archive(uri: &str) -> Result<Result<(String, Vec<u8>), String>, BusError> {
    let grant = capabilities::request(
        uri.to_string(),
        vec!["read".to_string()],
        "list this archive".to_string(),
    )
    .await?;
    let grant_id = grant.id.clone();
    let request = InvokeRequest {
        resource: uri.to_string(),
        operation: "read".to_string(),
        grant: Some(grant.id),
        params: format!(r#"{{"max_bytes":{MAX_ARCHIVE_READ_BYTES}}}"#).into_bytes(),
    };
    let (_status, stream, trailer) = match providers::invoke(request, None).await {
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
        Ok(bytes) => Ok(Ok((grant_id, bytes))),
        Err(ReadFailure::OverLimit) => Ok(Err(format!(
            "sent more than the {MAX_ARCHIVE_READ_BYTES} bytes asked for; none are used"
        ))),
        Err(ReadFailure::Cancelled) => Ok(Err("could not be read whole".into())),
        Err(ReadFailure::Trailer(v2::BusError::Denied(why))) => Err(BusError::Denied(why)),
        Err(ReadFailure::Trailer(other)) => Ok(Err(reason(&other.into()))),
    }
}

/// Offset/length read-window adapter over the granted, trailer-verified archive
/// bytes so the shared `archive-viewer` ZIP and ustar parsers run unmodified.
struct WindowBus<'a> {
    uri: &'a str,
    grant: &'a str,
    bytes: &'a [u8],
}

impl<'a> WindowBus<'a> {
    fn new(uri: &'a str, grant: &'a str, bytes: &'a [u8]) -> Self {
        Self { uri, grant, bytes }
    }
}

fn encode_read_reply(slice: &[u8]) -> InvokeReply {
    let mut body = String::with_capacity(slice.len() * 4 + 32);
    body.push_str(r#"{"status":"ok","data":{"content":["#);
    for (index, byte) in slice.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        if *byte >= 100 {
            body.push(char::from(b'0' + byte / 100));
        }
        if *byte >= 10 {
            body.push(char::from(b'0' + byte / 10 % 10));
        }
        body.push(char::from(b'0' + byte % 10));
    }
    body.push_str("]}}");
    InvokeReply {
        status: "ok".to_string(),
        body: body.into_bytes(),
    }
}

impl Bus for WindowBus<'_> {
    fn request(
        &mut self,
        resource: &str,
        _action: &str,
        _reason: &str,
    ) -> Result<String, BusFailure> {
        Err(BusFailure::Denied(format!(
            "unexpected capability request for {resource}"
        )))
    }

    fn invoke(
        &mut self,
        resource: &str,
        operation: &str,
        body: &[u8],
        grant: &str,
    ) -> Result<InvokeReply, BusFailure> {
        if resource != self.uri || grant != self.grant {
            return Err(BusFailure::Denied(format!(
                "grant does not cover the requested resource {resource}"
            )));
        }
        if operation != "read" {
            return Err(BusFailure::Invalid(format!(
                "unsupported archive operation {operation}"
            )));
        }
        let params: serde_json::Value = serde_json::from_slice(body)
            .map_err(|err| BusFailure::Invalid(format!("window params are not JSON: {err}")))?;
        if params.get("path").and_then(serde_json::Value::as_str) != Some(self.uri) {
            return Err(BusFailure::Invalid("archive URI mismatch".into()));
        }
        let offset = params
            .get("offset")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| BusFailure::Invalid("window read missing offset".into()))?;
        let length = params
            .get("length")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| BusFailure::Invalid("window read missing length".into()))?;
        let start = usize::try_from(offset).unwrap_or(self.bytes.len());
        let len = usize::try_from(length).unwrap_or(usize::MAX);
        let slice = if start >= self.bytes.len() {
            &[]
        } else {
            let end = start.saturating_add(len).min(self.bytes.len());
            &self.bytes[start..end]
        };
        Ok(encode_read_reply(slice))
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
    let (grant_id, bytes) = match read_archive(uri).await? {
        Ok(read) => read,
        Err(why) => return Ok(not_shown(uri, &why)),
    };
    let mut window = WindowBus::new(uri, &grant_id, &bytes);
    let listing = list_archive(&mut window, uri, &grant_id).map_err(refusal_to_bus_error)?;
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
    use archive_viewer::{Kind, Refused};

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

        let uri = "localhost://Users/self/Documents/trip.tar";
        let bytes = build_tar(&[("readme.txt", b"hello")]);
        let mut bus = WindowBus::new(uri, "grant:1", &bytes);
        let listing = list_archive(&mut bus, uri, "grant:1").unwrap();
        assert_eq!(listing.entries.len(), 1);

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
        let mut state = HostState::default();
        state.grants.push(TestGrant {
            id: "grant:1".into(),
            resource: "localhost://Users/self/Documents/trip.zip".into(),
            actions: vec!["read".into()],
            expires_at_ms: None,
        });
        state
    }

    fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in entries {
            let mut block = vec![0u8; 512];
            block[..name.len()].copy_from_slice(name.as_bytes());
            block[100..108].copy_from_slice(b"0000644\0");
            block[108..116].copy_from_slice(b"0000000\0");
            block[116..124].copy_from_slice(b"0000000\0");
            block[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
            block[136..148].copy_from_slice(b"00000000000\0");
            block[148..156].copy_from_slice(b"        ");
            block[156] = b'0';
            block[257..263].copy_from_slice(b"ustar\0");
            block[263..265].copy_from_slice(b"00");
            let sum: u64 = block.iter().map(|&byte| u64::from(byte)).sum();
            block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            out.extend_from_slice(&block);
            out.extend_from_slice(data);
            out.resize(out.len() + (512 - data.len() % 512) % 512, 0);
        }
        out.extend([0u8; 1024]);
        out
    }

    #[test]
    fn window_bus_lists_tar_through_the_shared_archive_viewer_core() {
        let uri = "localhost://Users/self/Documents/trip.tar";
        let bytes = build_tar(&[("readme.txt", b"hello"), ("notes.md", b"# hi")]);
        let mut bus = WindowBus::new(uri, "grant:1", &bytes);
        let listing = list_archive(&mut bus, uri, "grant:1").unwrap();
        assert!(listing.refused.is_none());
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].path, "readme.txt");
        assert_eq!(listing.entries[1].path, "notes.md");

        let blocks = render_listing(uri, &listing);
        host_validator::check_document(&test_host_state(), &blocks).unwrap();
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
        let names: Vec<String> = (0..40).map(|n| format!("file-{n:02}.txt")).collect();
        let specs: Vec<(&str, &[u8])> = names
            .iter()
            .map(|n| (n.as_str(), b"a".as_slice()))
            .collect();
        let bytes = build_tar(&specs);
        let mut bus = WindowBus::new(uri, "grant:1", &bytes);
        let listing = list_archive(&mut bus, uri, "grant:1").unwrap();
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
        let bytes = b"not an archive".to_vec();
        let mut bus = WindowBus::new(uri, "grant:1", &bytes);
        let mut listing = list_archive(&mut bus, uri, "grant:1").unwrap();
        assert!(listing.refused.is_some());
        listing.refused = None;
        listing.size = 10;
        let blocks = render_listing(uri, &listing);
        host_validator::check_document(&test_host_state(), &blocks).unwrap();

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
