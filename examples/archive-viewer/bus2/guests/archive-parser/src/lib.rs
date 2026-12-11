//! Archive parser guest. The host writes one archive at `in_ptr` and reads a
//! version-1 codec from `out_ptr`. The two regions are disjoint. `-1` means
//! the output is too small, the pointers are out of range, or the regions
//! overlap. There is no import and no start section.

#[cfg(target_arch = "wasm32")]
mod alloc;

use archive_viewer::{encode_listing, list_archive, Bus, BusFailure, InvokeReply, MAX_CODEC_BYTES};

/// Fixed stand-in. The caller keeps the real archive URI; the codec does not.
const WINDOW_URI: &str = "localhost://Users/self/Documents/archive";
const WINDOW_GRANT: &str = "grant";

/// Lists `bytes` and writes the codec. A bus refusal becomes a codec the
/// decoder rejects, so this function does not return the host's error.
pub fn codec_of(bytes: &[u8]) -> Vec<u8> {
    let mut bus = WindowBus::new(WINDOW_URI, WINDOW_GRANT, bytes);
    match list_archive(&mut bus, WINDOW_URI, WINDOW_GRANT) {
        Ok(listing) => encode_listing(&listing),
        Err(_) => vec![0],
    }
}

/// Writes the codec into `output` and returns its length, or `-1` when it
/// does not fit. `output` is left unchanged on `-1`.
pub fn parse_into(input: &[u8], output: &mut [u8]) -> i32 {
    let codec = codec_of(input);
    let Ok(len) = i32::try_from(codec.len()) else {
        return -1;
    };
    if codec.len() > output.len() || codec.len() > MAX_CODEC_BYTES {
        return -1;
    }
    output[..codec.len()].copy_from_slice(&codec);
    len
}

/// [`parse_into`] when the caller's regions do not overlap. Overlap returns
/// `-1` and writes nothing, including when `output` is large enough for the codec.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn parse_into_disjoint(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    input: &[u8],
    output: &mut [u8],
) -> i32 {
    if !regions_disjoint(in_ptr, in_len, out_ptr, out_cap) {
        return -1;
    }
    let Ok(cap) = usize::try_from(out_cap) else {
        return -1;
    };
    if output.len() != cap {
        return -1;
    }
    parse_into(input, output)
}

/// `true` when both spans fit in `i32` and do not overlap. A zero length is
/// an empty span and is disjoint from a neighbour.
pub fn regions_disjoint(in_ptr: i32, in_len: i32, out_ptr: i32, out_cap: i32) -> bool {
    match (span(in_ptr, in_len), span(out_ptr, out_cap)) {
        (Some((start, end)), Some((out_start, out_end))) => end <= out_start || out_end <= start,
        _ => false,
    }
}

fn span(ptr: i32, len: i32) -> Option<(usize, usize)> {
    let ptr = usize::try_from(u32::try_from(ptr).ok()?).ok()?;
    let len = usize::try_from(u32::try_from(len).ok()?).ok()?;
    Some((ptr, ptr.checked_add(len)?))
}

#[cfg(target_arch = "wasm32")]
fn wasm_bytes(ptr: i32, len: i32) -> Option<&'static [u8]> {
    let (start, end) = span(ptr, len)?;
    let memory = core::arch::wasm32::memory_size(0).saturating_mul(65_536);
    if end > memory {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(start as *const u8, end - start) })
}

#[cfg(target_arch = "wasm32")]
fn wasm_bytes_mut(ptr: i32, len: i32) -> Option<&'static mut [u8]> {
    let (start, end) = span(ptr, len)?;
    let memory = core::arch::wasm32::memory_size(0).saturating_mul(65_536);
    if end > memory {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(start as *mut u8, end - start) })
}

/// `parse(in_ptr, in_len, out_ptr, out_cap) -> i32`.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn parse(in_ptr: i32, in_len: i32, out_ptr: i32, out_cap: i32) -> i32 {
    let owned = match wasm_bytes(in_ptr, in_len) {
        Some(input) => input.to_vec(),
        None => return -1,
    };
    let Some(output) = wasm_bytes_mut(out_ptr, out_cap) else {
        return -1;
    };
    parse_into_disjoint(in_ptr, in_len, out_ptr, out_cap, &owned, output)
}

/// Offset/length read window over the archive bytes the host placed.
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

#[cfg(test)]
mod tests {
    use super::*;
    use archive_viewer::{decode_listing, Kind};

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
        let listing = decode_listing(&codec_of(&bytes));
        assert!(listing.refused.is_none());
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].path, "readme.txt");
        assert_eq!(listing.entries[0].kind, Kind::File);
        assert_eq!(listing.entries[1].path, "notes.md");
        archive_bus2_guest::check_rendered_listing(uri, &listing).unwrap();
    }

    #[test]
    fn a_short_output_returns_minus_one_and_writes_nothing() {
        let bytes = build_tar(&[("readme.txt", b"hello")]);
        let mut output = [0xA5u8; 4];
        assert_eq!(parse_into(&bytes, &mut output), -1);
        assert_eq!(output, [0xA5u8; 4]);
    }

    #[test]
    fn regions_must_be_disjoint_and_in_range() {
        assert!(regions_disjoint(0, 4, 4, 4));
        assert!(regions_disjoint(8, 0, 8, 4));
        assert!(!regions_disjoint(0, 5, 4, 4));
        assert!(!regions_disjoint(-1, 4, 8, 4));
        assert!(!regions_disjoint(0, -1, 8, 4));
    }

    #[test]
    fn overlapping_regions_with_room_for_the_codec_are_refused() {
        let bytes = build_tar(&[("readme.txt", b"hello")]);
        let codec = codec_of(&bytes);
        let cap = i32::try_from(codec.len()).unwrap();
        assert!(
            codec.len() > 8,
            "a short buffer must not be what refuses the overlap"
        );
        let in_len = i32::try_from(bytes.len()).unwrap();
        let mut overlapped = vec![0xA5u8; codec.len()];
        assert_eq!(
            parse_into_disjoint(0, in_len, 0, cap, &bytes, &mut overlapped),
            -1
        );
        assert_eq!(overlapped, vec![0xA5u8; codec.len()]);

        let mut apart = vec![0u8; codec.len()];
        let written = parse_into_disjoint(0, in_len, in_len, cap, &bytes, &mut apart);
        assert_eq!(written, cap);
        assert_eq!(apart, codec);
    }
}
