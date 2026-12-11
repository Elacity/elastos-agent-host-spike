//! Codec version 1 for one [`Listing`].
//!
//! A code is a `u16` index into [`CODES`], the refusal and reason literals the
//! parser can emit. `0xFFFF` means none. Any other code, a short buffer, or a
//! version other than 1 is `bad_codec` and no list. Names are at most 255
//! bytes, messages at most 256, and the whole codec at most 256 KiB.

use crate::{Entry, Kind, Listing, Refused, Status, MAX_ENTRIES, MAX_NAME_BYTES, MAX_SEGMENTS};

/// Codec version this module writes and accepts.
pub const CODEC_VERSION: u8 = 1;
/// No refusal, no stop, or no entry reason.
pub const CODE_NONE: u16 = 0xFFFF;
/// Largest codec. One byte more is not a listing.
pub const MAX_CODEC_BYTES: usize = 256 * 1024;
/// Largest refusal or stop message, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 256;
/// The refusal a codec that is not version 1 produces. It is not a [`CODES`] index.
pub const BAD_CODEC: &str = "bad_codec";

/// Refusal codes and entry reasons from the ZIP, tar, and listing rules, plus
/// `unknown_format` from format detection. Sorted, so an index is stable.
pub const CODES: &[&str] = &[
    "absolute_name",
    "ambiguous_end",
    "backslash",
    "control_character",
    "count_mismatch",
    "directory_not_at_end_record",
    "directory_outside_object",
    "directory_too_large",
    "directory_truncated",
    "directory_with_data",
    "dot_segment",
    "duplicate",
    "end_marker",
    "end_record_missing",
    "end_record_truncated",
    "entry_outside_directory",
    "entry_outside_object",
    "extension_header",
    "header_checksum",
    "header_magic",
    "header_truncated",
    "local_header_outside_object",
    "local_header_signature",
    "multi_disk",
    "name_too_long",
    "not_ascii",
    "not_utf8",
    "object_too_large",
    "other_type_size",
    "overlapping_entries",
    "read_budget",
    "record_signature",
    "record_too_long",
    "size_base256",
    "size_not_octal",
    "too_many_entries",
    "unknown_format",
    "unsupported_kind",
    "unsupported_type",
    "zip64",
];

/// The listing a codec that fails these rules becomes.
pub fn bad_codec_listing() -> Listing {
    Listing {
        size: 0,
        entries: Vec::new(),
        refused: Some(Refused {
            code: BAD_CODEC,
            message: "the codec is not a listing".to_string(),
        }),
        stopped: None,
    }
}

/// One listing, or [`bad_codec_listing`] when the bytes are not version 1.
pub fn decode_listing(bytes: &[u8]) -> Listing {
    decode(bytes).unwrap_or_else(bad_codec_listing)
}

fn decode(bytes: &[u8]) -> Option<Listing> {
    if bytes.len() > MAX_CODEC_BYTES {
        return None;
    }
    let mut cursor = Cursor { bytes, at: 0 };
    if cursor.u8()? != CODEC_VERSION {
        return None;
    }
    let size = cursor.u64()?;
    let refused = cursor.reason()?;
    let stopped = cursor.reason()?;
    let count = usize::from(cursor.u16()?);
    if count > MAX_ENTRIES {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(cursor.entry()?);
    }
    if cursor.at != cursor.bytes.len() {
        return None;
    }
    Some(Listing {
        size,
        entries,
        refused,
        stopped,
    })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(len)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.take(2)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes = self.take(8)?;
        let mut wide = [0u8; 8];
        wide.copy_from_slice(bytes);
        Some(u64::from_le_bytes(wide))
    }

    fn reason(&mut self) -> Option<Option<Refused>> {
        let index = self.u16()?;
        if index == CODE_NONE {
            return Some(None);
        }
        let code = CODES.get(usize::from(index)).copied()?;
        let len = usize::from(self.u16()?);
        if len > MAX_MESSAGE_BYTES {
            return None;
        }
        let message = std::str::from_utf8(self.take(len)?).ok()?.to_string();
        Some(Some(Refused { code, message }))
    }

    fn entry(&mut self) -> Option<Entry> {
        let index = usize::from(self.u16()?);
        let path_len = usize::from(self.u8()?);
        if path_len > MAX_NAME_BYTES {
            return None;
        }
        let path = std::str::from_utf8(self.take(path_len)?).ok()?.to_string();
        if segment_count(&path) > MAX_SEGMENTS {
            return None;
        }
        let kind = kind_of(self.u8()?)?;
        let method = self.u16()?;
        let uncompressed_size = self.u64()?;
        let status = status_of(self.u8()?, self.u16()?)?;
        Some(Entry {
            index,
            path,
            kind,
            method,
            compressed_size: uncompressed_size,
            uncompressed_size,
            status,
            local_offset: 0,
            data_start: 0,
            local_end: 0,
            name_len: 0,
            extra_len: 0,
            flags: 0,
            crc: None,
            name: Vec::new(),
        })
    }
}

/// A directory's trailing slash is not another segment, matching the lister.
fn segment_count(path: &str) -> usize {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    trimmed.split('/').count()
}

fn kind_of(code: u8) -> Option<Kind> {
    Some(match code {
        0 => Kind::File,
        1 => Kind::Directory,
        2 => Kind::Archive,
        3 => Kind::Other,
        _ => return None,
    })
}

fn status_of(code: u8, reason: u16) -> Option<Status> {
    let reason = if reason == CODE_NONE {
        None
    } else {
        Some(CODES.get(usize::from(reason)).copied()?)
    };
    match (code, reason) {
        (0, None) => Some(Status::Listed),
        (1, Some(reason)) => Some(Status::Blocked(reason)),
        (2, None) => Some(Status::Unsupported),
        (3, None) => Some(Status::Encrypted),
        _ => None,
    }
}

/// Writes version 1, or one version byte of 0 when the listing does not fit.
#[cfg(feature = "parser")]
pub fn encode_listing(listing: &Listing) -> Vec<u8> {
    encode(listing).unwrap_or_else(|| vec![0])
}

#[cfg(feature = "parser")]
fn encode(listing: &Listing) -> Option<Vec<u8>> {
    if listing.entries.len() > MAX_ENTRIES {
        return None;
    }
    let mut out = Vec::new();
    out.push(CODEC_VERSION);
    out.extend(listing.size.to_le_bytes());
    write_reason(&mut out, listing.refused.as_ref())?;
    write_reason(&mut out, listing.stopped.as_ref())?;
    let count = u16::try_from(listing.entries.len()).ok()?;
    out.extend(count.to_le_bytes());
    for entry in &listing.entries {
        write_entry(&mut out, entry)?;
    }
    if out.len() > MAX_CODEC_BYTES {
        return None;
    }
    Some(out)
}

#[cfg(feature = "parser")]
fn write_reason(out: &mut Vec<u8>, reason: Option<&Refused>) -> Option<()> {
    let Some(reason) = reason else {
        out.extend(CODE_NONE.to_le_bytes());
        return Some(());
    };
    let index = code_index(reason.code)?;
    out.extend(index.to_le_bytes());
    let message = truncate(&reason.message, MAX_MESSAGE_BYTES);
    let len = u16::try_from(message.len()).ok()?;
    out.extend(len.to_le_bytes());
    out.extend_from_slice(message);
    Some(())
}

#[cfg(feature = "parser")]
fn write_entry(out: &mut Vec<u8>, entry: &Entry) -> Option<()> {
    let index = u16::try_from(entry.index).ok()?;
    out.extend(index.to_le_bytes());
    let path = truncate(&entry.path, MAX_NAME_BYTES);
    let path_len = u8::try_from(path.len()).ok()?;
    out.push(path_len);
    out.extend_from_slice(path);
    out.push(kind_code(entry.kind));
    out.extend(entry.method.to_le_bytes());
    out.extend(entry.uncompressed_size.to_le_bytes());
    let (status, reason) = status_parts(entry.status)?;
    out.push(status);
    let index = match reason {
        Some(reason) => code_index(reason)?,
        None => CODE_NONE,
    };
    out.extend(index.to_le_bytes());
    Some(())
}

#[cfg(feature = "parser")]
fn code_index(code: &str) -> Option<u16> {
    let index = CODES.iter().position(|item| *item == code)?;
    u16::try_from(index).ok()
}

#[cfg(feature = "parser")]
fn kind_code(kind: Kind) -> u8 {
    match kind {
        Kind::File => 0,
        Kind::Directory => 1,
        Kind::Archive => 2,
        Kind::Other => 3,
    }
}

#[cfg(feature = "parser")]
fn status_parts(status: Status) -> Option<(u8, Option<&'static str>)> {
    Some(match status {
        Status::Listed => (0, None),
        Status::Blocked(reason) => (1, Some(reason)),
        Status::Unsupported => (2, None),
        Status::Encrypted => (3, None),
    })
}

#[cfg(feature = "parser")]
fn truncate(text: &str, max: usize) -> &[u8] {
    if text.len() <= max {
        return text.as_bytes();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text.as_bytes()[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused_code() -> &'static str {
        decode_listing(&[]).refused.unwrap().code
    }

    #[test]
    fn the_code_table_is_sorted_unique_and_names_unknown_format() {
        assert!(CODES.len() < usize::from(CODE_NONE));
        assert!(CODES.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(CODES.contains(&"unknown_format"));
        assert!(!CODES.contains(&BAD_CODEC));
        assert_eq!(MAX_CODEC_BYTES, 256 * 1024);
        assert_eq!(MAX_MESSAGE_BYTES, 256);
        assert_eq!(MAX_NAME_BYTES, 255);
        assert_eq!(MAX_ENTRIES, 256);
        assert_eq!(refused_code(), BAD_CODEC);
        assert!(decode_listing(&[0]).entries.is_empty());
    }

    #[test]
    #[cfg(feature = "parser")]
    fn a_listing_round_trips_and_none_means_no_refusal() {
        let mut unsupported = Entry::frame(1, "blob.bin", Kind::File, 9, Status::Unsupported);
        unsupported.method = 12;
        let listing = Listing {
            size: 40,
            entries: vec![
                Entry::frame(0, "readme.txt", Kind::File, 4, Status::Listed),
                Entry::frame(
                    2,
                    "docs/",
                    Kind::Directory,
                    0,
                    Status::Blocked("dot_segment"),
                ),
                unsupported,
                Entry::frame(3, "secret.bin", Kind::File, 2, Status::Encrypted),
            ],
            refused: None,
            stopped: Some(Refused {
                code: "read_budget",
                message: "stopped".to_string(),
            }),
        };
        let decoded = decode_listing(&encode_listing(&listing));
        assert!(decoded.refused.is_none());
        assert_eq!(decoded.stopped.unwrap().code, "read_budget");
        assert_eq!(decoded.entries.len(), 4);
        assert_eq!(decoded.entries[0].path, "readme.txt");
        assert_eq!(decoded.entries[0].status, Status::Listed);
        assert_eq!(decoded.entries[1].status, Status::Blocked("dot_segment"));
        assert_eq!(decoded.entries[2].method, 12);
        assert_eq!(decoded.entries[2].status, Status::Unsupported);
        assert_eq!(decoded.entries[3].status, Status::Encrypted);
        assert_eq!(decoded.size, 40);
    }

    fn listing_bytes(refused: u16, message: &[u8], extra: &[u8]) -> Vec<u8> {
        let mut bytes = vec![CODEC_VERSION];
        bytes.extend(3u64.to_le_bytes());
        bytes.extend(refused.to_le_bytes());
        if refused != CODE_NONE {
            let len = u16::try_from(message.len()).unwrap();
            bytes.extend(len.to_le_bytes());
            bytes.extend(message);
        }
        bytes.extend(CODE_NONE.to_le_bytes());
        bytes.extend(0u16.to_le_bytes());
        bytes.extend(extra);
        bytes
    }

    #[test]
    fn an_out_of_range_code_long_message_or_tail_is_bad_codec_and_no_list() {
        let named = decode_listing(&listing_bytes(0, b"hi", &[]));
        assert_eq!(named.refused.unwrap().code, CODES[0]);
        assert!(named.entries.is_empty());

        for bytes in [
            listing_bytes(0xFFFE, b"", &[]),
            listing_bytes(0, &[b'a'; 257], &[]),
            listing_bytes(CODE_NONE, &[], &[1]),
        ] {
            let listing = decode_listing(&bytes);
            assert_eq!(listing.refused.unwrap().code, BAD_CODEC);
            assert!(listing.entries.is_empty(), "{bytes:?}");
        }
    }

    #[test]
    fn a_valid_body_whose_version_is_2_is_bad_codec() {
        let mut bytes = listing_bytes(CODE_NONE, &[], &[]);
        let listed = decode_listing(&bytes);
        assert!(listed.refused.is_none());
        assert!(listed.entries.is_empty());
        bytes[0] = 2;
        let listing = decode_listing(&bytes);
        assert_eq!(listing.refused.unwrap().code, BAD_CODEC);
        assert!(listing.entries.is_empty());
    }

    fn one_entry(path: &str) -> Vec<u8> {
        let mut bytes = vec![CODEC_VERSION];
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(CODE_NONE.to_le_bytes());
        bytes.extend(CODE_NONE.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(0u16.to_le_bytes());
        bytes.push(u8::try_from(path.len()).unwrap());
        bytes.extend(path.as_bytes());
        bytes.push(0);
        bytes.extend(0u16.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.push(0);
        bytes.extend(CODE_NONE.to_le_bytes());
        bytes
    }

    #[test]
    fn more_than_32_path_segments_is_bad_codec() {
        let thirty_two = ["d"; 32].join("/");
        let listed = decode_listing(&one_entry(&thirty_two));
        assert!(listed.refused.is_none(), "{listed:?}");
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].path, thirty_two);

        let directory = format!("{thirty_two}/");
        let dir = decode_listing(&one_entry(&directory));
        assert!(dir.refused.is_none(), "{dir:?}");
        assert_eq!(dir.entries[0].path, directory);

        let thirty_three = ["d"; 33].join("/");
        let listing = decode_listing(&one_entry(&thirty_three));
        assert_eq!(listing.refused.unwrap().code, BAD_CODEC);
        assert!(listing.entries.is_empty());
    }
}
