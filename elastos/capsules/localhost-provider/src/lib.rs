//! JSON envelope for localhost files at rest.
//!
//! Home and this provider share these functions so a migrated file is the
//! same compact JSON `encrypt_bytes` writes today: `version`, `nonce`, and
//! `ciphertext`, AES-256-GCM, a 12-byte nonce, and no additional data.

use aes_gcm::aead::{Aead, AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::path::Path;

/// A sealed file larger than this is a migration concern, not a read refusal
/// for a file this key already opens.
pub const ENVELOPE_BYTE_LIMIT: u64 = 32 * 1024 * 1024;
/// Largest envelope [`read_sealed_localhost_file`] loads.
///
/// Ciphertext is decoded in the file `Vec` and decryption stays in that `Vec`.
pub const SEALED_READ_HARD_LIMIT: u64 = 1024 * 1024 * 1024;
const ENVELOPE_HEADER: usize = 64;
const FILE_KEY_ENVELOPE_VERSION: u8 = 2;

/// On-disk encrypted envelope (same format as the identity crate's fields).
#[derive(Serialize, Deserialize)]
struct EncryptedEnvelope {
    version: u8,
    nonce: String,
    ciphertext: String,
}

/// A header rules an envelope out only when it cannot be the start of one.
/// All whitespace, or `{`, can still be an envelope. Any other first byte cannot.
pub fn header_rules_out_envelope(header: &[u8]) -> bool {
    let start = header
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(header.len());
    match header.get(start) {
        None | Some(b'{') => false,
        Some(_) => true,
    }
}

fn over_cap_refusal(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{name} is larger than 32 MiB. Move it out of the folder."),
    )
}

fn hard_limit_refusal(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("{name} is larger than this process can read. Move it out of the folder."),
    )
}

pub const FILE_KEY_ENVELOPE_PREFIX: &[u8] = br#"{"version":2,"nonce":""#;

pub const FILE_KEY_ENVELOPE_MARK: &[u8] =
    br#"{"version":2,"nonce":"00112233445566778899aabb","ciphertext":"0"#;

pub fn header_is_file_key_envelope(header: &[u8]) -> bool {
    const H: &[u8] = br#"{"version":2,"nonce":""#;
    const M: &[u8] = br#"","ciphertext":""#;
    let (mid, d) = (H.len() + 24, H.len() + 24 + M.len());
    header.len() > d
        && header.starts_with(H)
        && header[H.len()..mid]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && header[mid..].starts_with(M)
        && matches!(header[d], b'0'..=b'9' | b'a'..=b'f')
}

/// `encrypt_bytes` has written this since the first localhost provider.
/// Lowercase hex, no spaces: `{"version":1,"nonce":"<24 hex>","ciphertext":"<hex>`.
pub fn header_is_device_key_envelope(header: &[u8]) -> bool {
    const HEAD: &[u8] = br#"{"version":1,"nonce":""#;
    const MID: &[u8] = br#"","ciphertext":""#;
    const NONCE: usize = 24;
    let mid_at = HEAD.len() + NONCE;
    let digit_at = mid_at + MID.len();
    header.len() > digit_at
        && header.starts_with(HEAD)
        && header[HEAD.len()..mid_at]
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && header[mid_at..].starts_with(MID)
        && matches!(header[digit_at], b'0'..=b'9' | b'a'..=b'f')
}

/// Cut-off or damaged old header. `{`, `{"`, and a non-hex nonce stay plain.
pub fn header_looks_like_device_key_envelope(header: &[u8]) -> bool {
    header_looks_like_device_key_envelope_at(header, header.len() as u64)
}

pub fn header_looks_like_device_key_envelope_at(header: &[u8], len: u64) -> bool {
    const H: &[u8] = br#"{"version":1,"nonce":""#;
    const M: &[u8] = br#"","ciphertext":""#;
    let (mid, digit) = (H.len() + 24, H.len() + 24 + M.len());
    if header.len() <= 2 || header_is_device_key_envelope(header) {
        return false;
    }
    let whole = header.len() as u64 >= len;
    if !header.starts_with(H) {
        return whole && H.starts_with(header);
    }
    let end = header.len().min(mid);
    if header[H.len()..end]
        .iter()
        .any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return false;
    }
    if header.len() <= digit {
        return whole && (header.len() <= mid || M.starts_with(&header[mid..]));
    }
    header[mid..].starts_with(M) && (len > 64 || whole)
}

fn open_new_format(key: &[u8; 32], bytes: Vec<u8>, name: &str) -> io::Result<Vec<u8>> {
    let Some((mut body, nonce, version)) = ciphertext_in_place(bytes) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is cut off. Move it aside, or remove it."),
        ));
    };
    let why = if version == FILE_KEY_ENVELOPE_VERSION {
        format!("{name} does not decrypt. Move it aside, or remove it.")
    } else if cfg!(unix) {
        format!("{name} does not decrypt. Move the file aside, then restart.")
    } else {
        format!("{name} does not decrypt. Restore identity/device.key, or move the file aside, then restart.")
    };
    Aes256Gcm::new_from_slice(key)
        .map_err(|e| io::Error::other(format!("AES key init: {e}")))?
        .decrypt_in_place(&Nonce::from(nonce), b"", &mut body)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, why))?;
    Ok(body)
}

thread_local! {
    static SEALED_BYTES_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn note_sealed_bytes(n: u64) {
    SEALED_BYTES_READ.with(|slot| slot.set(slot.get().saturating_add(n)));
}

/// Bytes `read_sealed_localhost_file` took from the file since the last take.
pub fn take_sealed_read_bytes() -> u64 {
    SEALED_BYTES_READ.with(|slot| slot.replace(0))
}

fn read_body_within_hard_limit(
    file: &mut std::fs::File,
    header: &[u8],
    len: u64,
    name: &str,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    if len > max_bytes {
        return Err(hard_limit_refusal(name));
    }
    let Ok(n) = usize::try_from(len) else {
        return Err(hard_limit_refusal(name));
    };
    if header.len() > n {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is cut off. Move it aside, or remove it."),
        ));
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(n).is_err() {
        return Err(hard_limit_refusal(name));
    }
    bytes.resize(n, 0);
    bytes[..header.len()].copy_from_slice(header);
    file.read_exact(&mut bytes[header.len()..]).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is cut off. Move it aside, or remove it."),
        )
    })?;
    note_sealed_bytes((n - header.len()) as u64);
    // Probe with a stack buffer: an unchanged file needs no extra allocation.
    let mut remaining = max_bytes
        .saturating_add(1)
        .saturating_sub(bytes.len() as u64);
    let mut extra = [0u8; 8192];
    while remaining > 0 {
        let room = remaining.min(extra.len() as u64) as usize;
        let n = file.read(&mut extra[..room])?;
        note_sealed_bytes(n as u64);
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&extra[..n]);
        remaining -= n as u64;
    }
    if bytes.len() as u64 > max_bytes {
        return Err(hard_limit_refusal(name));
    }
    Ok(bytes)
}

/// Envelope keys are `version`, `nonce`, and `ciphertext`. A backslash in a
/// key is one JSON escape, decoded before the name is matched. Over 32 MiB
/// the stream stops at any other key and keeps no value.
mod scan {
    use super::{header_rules_out_envelope, ENVELOPE_BYTE_LIMIT};
    use std::io::{self, Read};
    pub fn reads_as_plain_bytes(
        header: &[u8],
        len: u64,
        rest: &mut dyn Read,
    ) -> io::Result<(bool, u64)> {
        envelope_version(header, len, rest).map(|(version, n)| (version.is_none(), n))
    }
    /// `None` is plain. `Some(0)` is an envelope at or under 32 MiB whose version was not read.
    pub fn envelope_version(
        header: &[u8],
        len: u64,
        rest: &mut dyn Read,
    ) -> io::Result<(Option<u8>, u64)> {
        // A header this Home writes, new or old, is an envelope at every size. Do not scan the body.
        if super::header_is_file_key_envelope(header) {
            return Ok((Some(2), 0));
        }
        if super::header_is_device_key_envelope(header) {
            return Ok((Some(1), 0));
        }
        if super::header_looks_like_device_key_envelope_at(header, len) {
            return Ok((Some(1), 0));
        }
        if header_rules_out_envelope(header) || len <= ENVELOPE_BYTE_LIMIT {
            return Ok(((!header_rules_out_envelope(header)).then_some(0), 0));
        }
        let mut s = Src {
            rest,
            n: 0,
            b: [0; 8192],
            i: 0,
            j: header.len().min(8192),
            v: 0,
        };
        s.b[..s.j].copy_from_slice(&header[..s.j]);
        Ok((s.open()?.then_some(s.v), s.n))
    }
    struct Src<'a> {
        rest: &'a mut dyn Read,
        n: u64,
        b: [u8; 8192],
        i: usize,
        j: usize,
        v: u8,
    }
    impl Src<'_> {
        fn fill(&mut self) -> io::Result<bool> {
            self.i = 0;
            self.j = self.rest.read(&mut self.b)?;
            self.n += self.j as u64;
            Ok(self.j != 0)
        }
        fn byte(&mut self) -> io::Result<Option<u8>> {
            if self.i == self.j && !self.fill()? {
                return Ok(None);
            }
            self.i += 1;
            Ok(Some(self.b[self.i - 1]))
        }
        fn ws(&mut self) -> io::Result<Option<u8>> {
            loop {
                let Some(b) = self.byte()? else {
                    return Ok(None);
                };
                if !matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    return Ok(Some(b));
                }
            }
        }
        fn escaped_ascii(&mut self) -> io::Result<Option<u8>> {
            let Some(mark) = self.byte()? else {
                return Ok(None);
            };
            if mark != b'u' {
                return Ok(match mark {
                    b'"' | b'\\' | b'/' => Some(mark),
                    b'b' => Some(8),
                    b'f' => Some(12),
                    b'n' => Some(b'\n'),
                    b'r' => Some(b'\r'),
                    b't' => Some(b'\t'),
                    _ => None,
                });
            }
            let mut unit = 0u16;
            for _ in 0..4 {
                let Some(digit) = self.byte()? else {
                    return Ok(None);
                };
                let Some(nibble) = super::hex_nibble(digit) else {
                    return Ok(None);
                };
                unit = (unit << 4) | u16::from(nibble);
            }
            Ok(u8::try_from(unit).ok().filter(|byte| byte.is_ascii()))
        }
        fn key(&mut self) -> io::Result<Option<u8>> {
            let (mut name, mut k) = ([0u8; 10], 0);
            while let Some(mut b) = self.byte()? {
                if b == b'"' {
                    return Ok([b"version".as_slice(), b"nonce", b"ciphertext"]
                        .iter()
                        .position(|x| *x == &name[..k])
                        .map(|id| id as u8));
                }
                if b == b'\\' {
                    let Some(decoded) = self.escaped_ascii()? else {
                        return Ok(None);
                    };
                    b = decoded;
                }
                if k == 10 {
                    return Ok(None);
                }
                name[k] = b;
                k += 1;
            }
            Ok(None)
        }
        fn hex(&mut self) -> io::Result<Option<u64>> {
            let mut count = 0u64;
            loop {
                if self.i == self.j && !self.fill()? {
                    return Ok(None);
                }
                let start = self.i;
                while self.i < self.j && self.b[self.i].is_ascii_hexdigit() {
                    self.i += 1;
                }
                count += (self.i - start) as u64;
                if self.i < self.j {
                    if self.b[self.i] != b'"' {
                        return Ok(None);
                    }
                    self.i += 1;
                    return Ok(Some(count));
                }
            }
        }
        fn open(&mut self) -> io::Result<bool> {
            if self.ws()? != Some(b'{') {
                return Ok(false);
            }
            let mut seen = 0u8;
            loop {
                if self.ws()? != Some(b'"') {
                    return Ok(false);
                }
                let Some(id) = self.key()? else {
                    return Ok(false);
                };
                if (seen & (1 << id)) != 0 || self.ws()? != Some(b':') {
                    return Ok(false);
                }
                let lead = self.ws()?;
                let ok = if id == 0 {
                    self.ver(lead)?
                } else {
                    let n = if lead == Some(b'"') {
                        self.hex()?
                    } else {
                        None
                    };
                    n == Some(24) && id == 1
                        || n.is_some_and(|n| id == 2 && n >= 32 && n.is_multiple_of(2))
                };
                if !ok {
                    return Ok(false);
                }
                seen |= 1 << id;
                match self.ws()? {
                    Some(b',') => {}
                    Some(b'}') => return Ok(seen == 7 && self.ws()?.is_none()),
                    _ => return Ok(false),
                }
            }
        }
        fn ver(&mut self, lead: Option<u8>) -> io::Result<bool> {
            let good = matches!(lead, Some(b'1' | b'2'));
            self.v = lead.map_or(0, |digit| digit.wrapping_sub(b'0'));
            let next = if good { self.byte()? } else { None };
            let bad = matches!(next, Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'));
            if good && next.is_some() && !bad {
                self.i -= 1;
            }
            Ok(good && next.is_some() && !bad)
        }
    }
}
pub use scan::{envelope_version, reads_as_plain_bytes};

pub fn is_plain_localhost_file(path: &Path) -> io::Result<bool> {
    is_plain_open_file(&mut std::fs::File::open(path)?)
}

/// The same question for a file that is open already. It moves the file's place.
pub fn is_plain_open_file(mut file: &mut std::fs::File) -> io::Result<bool> {
    let len = file.metadata()?.len();
    let mut header = [0u8; ENVELOPE_HEADER];
    let n = file.read(&mut header)?;
    note_sealed_bytes(n as u64);
    let (plain, extra) = reads_as_plain_bytes(&header[..n], len, &mut file)?;
    note_sealed_bytes(extra);
    Ok(plain)
}

/// Probe the open file without treating a scan cut short by the cap as plain.
/// An exhausted probe leaves the file's format undetermined.
pub fn is_plain_localhost_file_bounded(
    file: &mut std::fs::File,
    len: u64,
    max_scan: u64,
) -> io::Result<Option<bool>> {
    let mut header = [0u8; ENVELOPE_HEADER];
    let n = file.read(&mut header)?;
    note_sealed_bytes(n as u64);
    let mut rest = file.take(max_scan);
    let (plain, extra) = reads_as_plain_bytes(&header[..n], len, &mut rest)?;
    note_sealed_bytes(extra);
    Ok((rest.limit() != 0).then_some(plain))
}

pub fn read_plain_localhost_range(
    path: &Path,
    name: &str,
    offset: u64,
    length: Option<u64>,
) -> io::Result<Vec<u8>> {
    read_plain_open_range(std::fs::File::open(path)?, name, offset, length)
}

pub fn read_plain_open_range(
    mut file: std::fs::File,
    name: &str,
    offset: u64,
    length: Option<u64>,
) -> io::Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let len = file.metadata()?.len();
    if offset >= len {
        return Ok(Vec::new());
    }
    let available = len - offset;
    let asked = length.unwrap_or(available).min(available);
    // No length on a file past the hard limit is the whole tail. Refuse it
    // even when the tail from this offset would fit: the file is past the limit.
    if asked > SEALED_READ_HARD_LIMIT || (length.is_none() && len > SEALED_READ_HARD_LIMIT) {
        return Err(hard_limit_refusal(name));
    }
    let want = usize::try_from(asked).unwrap_or(usize::MAX);
    file.seek(SeekFrom::Start(offset))?;
    let mut buffer = Vec::new();
    if buffer.try_reserve_exact(want).is_err() {
        return Err(hard_limit_refusal(name));
    }
    buffer.resize(want, 0);
    let mut filled = 0;
    while filled < want {
        let n = file.read(&mut buffer[filled..])?;
        if n == 0 {
            break;
        }
        note_sealed_bytes(n as u64);
        filled += n;
    }
    buffer.truncate(filled);
    Ok(buffer)
}

pub fn stream_plain_localhost_file(
    path: &Path,
    chunk: usize,
    mut each: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; chunk.max(1)];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(total);
        }
        note_sealed_bytes(n as u64);
        each(&buffer[..n])?;
        total += n as u64;
    }
}

pub fn read_sealed_localhost_file(key: &[u8; 32], path: &Path, name: &str) -> io::Result<Vec<u8>> {
    read_sealed_localhost_file_bounded(key, path, name, SEALED_READ_HARD_LIMIT)
}

/// Bound the opened descriptor, including growth after its metadata check.
pub fn read_sealed_localhost_file_bounded(
    key: &[u8; 32],
    path: &Path,
    name: &str,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    read_sealed_open_file(key, std::fs::File::open(path)?, name, max_bytes)
}

/// The same for a file that is open already and stands at its start.
pub fn read_sealed_open_file(
    key: &[u8; 32],
    mut file: std::fs::File,
    name: &str,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    let max_bytes = max_bytes.min(SEALED_READ_HARD_LIMIT);
    let len = file.metadata()?.len();
    if len > max_bytes {
        return Err(hard_limit_refusal(name));
    }
    let mut header_buf = [0u8; ENVELOPE_HEADER];
    let header_room = max_bytes.saturating_add(1).min(header_buf.len() as u64) as usize;
    let read = file.read(&mut header_buf[..header_room])?;
    note_sealed_bytes(read as u64);
    let header = &header_buf[..read];
    let (plain, extra) = reads_as_plain_bytes(
        header,
        len,
        &mut file
            .by_ref()
            .take(max_bytes.saturating_add(1).saturating_sub(read as u64)),
    )?;
    note_sealed_bytes(extra);
    if (read as u64).saturating_add(extra) > max_bytes {
        return Err(hard_limit_refusal(name));
    }
    if plain {
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(read as u64))?;
        return read_body_within_hard_limit(&mut file, header, len, name, max_bytes);
    }
    if extra > 0 {
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(read as u64))?;
    }
    if len <= ENVELOPE_BYTE_LIMIT {
        let mut raw = header.to_vec();
        let room = (max_bytes.min(ENVELOPE_BYTE_LIMIT) + 1).saturating_sub(read as u64);
        file.by_ref().take(room).read_to_end(&mut raw)?;
        note_sealed_bytes(raw.len() as u64 - read as u64);
        if raw.len() as u64 > max_bytes {
            return Err(hard_limit_refusal(name));
        }
        if raw.len() as u64 > ENVELOPE_BYTE_LIMIT {
            return Err(over_cap_refusal(name));
        }
        if header_is_file_key_envelope(&raw) || header_is_device_key_envelope(&raw) {
            return open_new_format(key, raw, name);
        }
        return decrypt_bytes(key, &raw).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("{name} is not an encrypted envelope this key opens. Move it aside, or remove it.")));
    }
    if header_is_file_key_envelope(header) || header_is_device_key_envelope(header) {
        if len > SEALED_READ_HARD_LIMIT {
            return Err(hard_limit_refusal(name));
        }
        return open_new_format(
            key,
            read_body_within_hard_limit(&mut file, header, len, name, max_bytes)?,
            name,
        );
    }
    open_new_format(
        key,
        read_body_within_hard_limit(&mut file, header, len, name, max_bytes)?,
        name,
    )
}

/// Version 1, a 12-byte hex nonce, and hex ciphertext of at least 16 bytes.
///
/// Field names alone are not the envelope. `encrypt_bytes` writes hex.
pub fn is_encrypted_envelope(data: &[u8]) -> bool {
    let Ok(object) = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(data)
    else {
        return false;
    };
    if object.len() != 3
        || !matches!(
            object.get("version").and_then(|value| value.as_u64()),
            Some(1 | 2)
        )
    {
        return false;
    }
    let decode = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .and_then(|text| hex::decode(text).ok())
    };
    matches!(
        (decode("nonce"), decode("ciphertext")),
        (Some(nonce), Some(ciphertext)) if nonce.len() == 12 && ciphertext.len() >= 16
    )
}

/// Encrypt raw bytes with AES-256-GCM, returning a version-1 JSON envelope.
pub fn encrypt_bytes(key: &[u8; 32], plaintext: &[u8]) -> io::Result<Vec<u8>> {
    encrypt_version(key, plaintext, 1)
}

/// The envelope the file key writes. Its header is [`header_is_file_key_envelope`].
pub fn encrypt_file_key_bytes(key: &[u8; 32], plaintext: &[u8]) -> io::Result<Vec<u8>> {
    encrypt_version(key, plaintext, FILE_KEY_ENVELOPE_VERSION)
}

fn encrypt_version(key: &[u8; 32], plaintext: &[u8], version: u8) -> io::Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| io::Error::other(format!("AES key init: {e}")))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from(nonce_bytes);

    let ciphertext = cipher
        .encrypt(&nonce, plaintext)
        .map_err(|e| io::Error::other(format!("encryption: {e}")))?;

    let envelope = EncryptedEnvelope {
        version,
        nonce: hex::encode(nonce_bytes),
        ciphertext: hex::encode(ciphertext),
    };
    serde_json::to_vec(&envelope).map_err(|e| io::Error::other(format!("envelope serialize: {e}")))
}

/// What a device-key envelope became. The file bytes are dropped before the caller writes.
pub enum RekeyOutcome {
    /// Sealed with the file key.
    Rewritten(Vec<u8>),
    /// The device key opens it. `seal` was false, so nothing was re-encrypted.
    Opens,
    /// The file key already opens it.
    AlreadyFileKey,
    /// Not an envelope. The caller leaves the bytes alone.
    NotEnvelope,
}

/// Open one device-key envelope, and seal it when `seal` is true. Both steps
/// work in the file's own buffer, so peak memory is the file.
pub fn rekey_device_envelope(
    device_key: &[u8; 32],
    file_key: &[u8; 32],
    data: Vec<u8>,
    seal: bool,
) -> io::Result<RekeyOutcome> {
    let Some((mut buffer, nonce, _)) = ciphertext_in_place(data) else {
        return Ok(RekeyOutcome::NotEnvelope);
    };
    let mut opens = |key: &[u8; 32]| {
        Aes256Gcm::new_from_slice(key).is_ok_and(|c| {
            c.decrypt_in_place(&Nonce::from(nonce), b"", &mut buffer)
                .is_ok()
        })
    };
    if !opens(device_key) {
        if !opens(file_key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "does not decrypt",
            ));
        }
        buffer.fill(0);
        return Ok(RekeyOutcome::AlreadyFileKey);
    }
    if !seal {
        buffer.fill(0);
        return Ok(RekeyOutcome::Opens);
    }
    seal_into(&mut buffer, file_key, FILE_KEY_ENVELOPE_VERSION)?;
    Ok(RekeyOutcome::Rewritten(buffer))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BorrowedEnvelope<'a> {
    version: u8,
    #[serde(borrow)]
    nonce: &'a str,
    #[serde(borrow)]
    ciphertext: &'a str,
}

/// Decode the ciphertext into the front of `data` and keep its allocation.
fn ciphertext_in_place(mut data: Vec<u8>) -> Option<(Vec<u8>, [u8; 12], u8)> {
    let (start, hex_len, nonce, version) = {
        let envelope = serde_json::from_slice::<BorrowedEnvelope>(&data).ok()?;
        if envelope.version != 1 && envelope.version != 2 {
            return None;
        }
        let nonce_bytes = hex::decode(envelope.nonce).ok()?;
        let nonce: [u8; 12] = nonce_bytes.try_into().ok()?;
        let base = data.as_ptr() as usize;
        let ptr = envelope.ciphertext.as_ptr() as usize;
        if ptr < base || ptr + envelope.ciphertext.len() > base + data.len() {
            return None;
        }
        (
            ptr - base,
            envelope.ciphertext.len(),
            nonce,
            envelope.version,
        )
    };
    if hex_len < 32 || hex_len % 2 != 0 || start + hex_len > data.len() {
        return None;
    }
    let n = hex_len / 2;
    for i in 0..n {
        let hi = hex_nibble(data[start + 2 * i])?;
        let lo = hex_nibble(data[start + 2 * i + 1])?;
        data[start + i] = (hi << 4) | lo;
    }
    data.copy_within(start..start + n, 0);
    data.truncate(n);
    Some((data, nonce, version))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `buffer` holds plaintext. The new envelope is written into that same allocation.
fn seal_into(buffer: &mut Vec<u8>, key: &[u8; 32], version: u8) -> io::Result<()> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| io::Error::other(format!("AES key init: {e}")))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    cipher
        .encrypt_in_place(&Nonce::from(nonce_bytes), b"", buffer)
        .map_err(|e| io::Error::other(format!("encryption: {e}")))?;
    let n = buffer.len();
    let prefix = format!(
        "{{\"version\":{version},\"nonce\":\"{}\",\"ciphertext\":\"",
        hex::encode(nonce_bytes)
    );
    let start = prefix.len();
    buffer.resize(start + n * 2, 0);
    buffer.copy_within(0..n, start);
    buffer[..start].copy_from_slice(prefix.as_bytes());
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    for i in (0..n).rev() {
        let byte = buffer[start + i];
        buffer[start + 2 * i] = HEX_DIGITS[(byte >> 4) as usize];
        buffer[start + 2 * i + 1] = HEX_DIGITS[(byte & 0x0f) as usize];
    }
    buffer.truncate(start + n * 2);
    buffer.extend_from_slice(br#""}"#);
    Ok(())
}

fn decrypt_parts(key: &[u8; 32], nonce: &[u8], ciphertext: &[u8]) -> io::Result<Vec<u8>> {
    if nonce.len() != 12 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid nonce length {}", nonce.len()),
        ));
    }
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| io::Error::other(format!("AES key init: {e}")))?;
    let nonce_array: [u8; 12] = nonce
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid nonce length"))?;
    cipher
        .decrypt(&Nonce::from(nonce_array), ciphertext)
        .map_err(|e| io::Error::other(format!("decryption: {e}")))
}

/// Decrypt bytes from an `EncryptedEnvelope`.
pub fn decrypt_bytes(key: &[u8; 32], data: &[u8]) -> io::Result<Vec<u8>> {
    let envelope: EncryptedEnvelope = serde_json::from_slice(data).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("not an encrypted envelope: {e}"),
        )
    })?;

    let nonce_bytes = hex::decode(&envelope.nonce)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad nonce hex: {e}")))?;
    let ct = hex::decode(&envelope.ciphertext).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad ciphertext hex: {e}"),
        )
    })?;

    decrypt_parts(key, &nonce_bytes, &ct)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_bytes(bytes: &[u8], len: u64) -> bool {
        let n = bytes.len().min(ENVELOPE_HEADER);
        reads_as_plain_bytes(&bytes[..n], len, &mut &bytes[n..])
            .unwrap()
            .0
    }

    struct Boom;

    impl Read for Boom {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            panic!("a file-key header was scanned");
        }
    }

    #[test]
    fn a_file_key_header_is_an_envelope_without_a_scan() {
        assert!(header_is_file_key_envelope(FILE_KEY_ENVELOPE_MARK));
        assert_eq!(
            &FILE_KEY_ENVELOPE_MARK[..FILE_KEY_ENVELOPE_PREFIX.len()],
            FILE_KEY_ENVELOPE_PREFIX
        );
        assert!(!header_is_file_key_envelope(FILE_KEY_ENVELOPE_PREFIX));
        assert!(!header_is_file_key_envelope(
            br#"{"version":2,"nonce":"g0112233445566778899aabb","ciphertext":"0"#
        ));
        assert!(!header_is_file_key_envelope(
            br#"{"version":2,"nonce":"00112233445566778899aabb","ciphertext":"g"#
        ));
        let (plain, extra) =
            reads_as_plain_bytes(FILE_KEY_ENVELOPE_MARK, ENVELOPE_BYTE_LIMIT + 1, &mut Boom)
                .unwrap();
        assert!(!plain);
        assert_eq!(extra, 0);
        let (plain, extra) = reads_as_plain_bytes(
            FILE_KEY_ENVELOPE_MARK,
            SEALED_READ_HARD_LIMIT + 1,
            &mut Boom,
        )
        .unwrap();
        assert!(!plain);
        assert_eq!(extra, 0);
    }

    #[test]
    fn cut_off_old_header_lengths_and_a_plain_brace() {
        const HEAD: &[u8] = br#"{"version":1,"nonce":""#;
        let nonce = b"00112233445566778899aabb";
        let mid = br#"","ciphertext":""#;
        let full = [HEAD, nonce.as_slice(), mid.as_slice()].concat();
        assert_eq!(full.len(), 62);
        for (bytes, cut) in [
            (&full[..1], false), // "{"
            (&full[..2], false), // "{"
            (&full[..21], true),
            (&full[..28], true),
            (&full[..62], true),
        ] {
            assert_eq!(
                header_looks_like_device_key_envelope_at(bytes, bytes.len() as u64),
                cut,
                "{bytes:?}"
            );
            assert!(!header_is_device_key_envelope(bytes));
        }
        let mut bad = full.clone();
        bad.push(b'z');
        assert!(!header_is_device_key_envelope(&bad));
        assert!(header_looks_like_device_key_envelope_at(
            &bad,
            bad.len() as u64
        ));
        // A compact prefix of a larger file is not cut off yet; the body still streams.
        assert!(!header_looks_like_device_key_envelope_at(
            &full,
            ENVELOPE_BYTE_LIMIT + 1
        ));
        assert!(!header_looks_like_device_key_envelope(b"{"));
        assert!(!header_looks_like_device_key_envelope(br#"{"#));
        let (plain, _) =
            reads_as_plain_bytes(b"{", ENVELOPE_BYTE_LIMIT + 1, &mut &b""[..]).unwrap();
        assert!(plain);
        let (plain, _) =
            reads_as_plain_bytes(br#"{"#, ENVELOPE_BYTE_LIMIT + 1, &mut &b""[..]).unwrap();
        assert!(plain, "a 2-byte brace was refused");
    }

    #[test]
    fn every_prefix_of_a_real_old_header_and_damage_in_bytes_46_to_62() {
        let sealed = encrypt_bytes(&[9; 32], b"old-header").unwrap();
        assert!(sealed.len() > 64, "{}", sealed.len());
        for len in 0..=sealed.len() {
            let prefix = &sealed[..len];
            let looks = header_looks_like_device_key_envelope_at(prefix, len as u64);
            let old = header_is_device_key_envelope(prefix);
            assert_eq!(looks, (3..=62).contains(&len), "prefix {len}");
            assert_eq!(old, len > 62, "prefix {len}");
            if len < 64 {
                assert!(
                    !header_looks_like_device_key_envelope_at(prefix, sealed.len() as u64),
                    "prefix {len} of a longer file"
                );
            }
        }
        for at in 46..=62 {
            let mut bad = sealed.clone();
            bad[at] = b'Z';
            assert!(
                !header_is_device_key_envelope(&bad[..64]),
                "byte {at} still looked whole"
            );
            assert_eq!(
                header_looks_like_device_key_envelope_at(&bad[..64], bad.len() as u64),
                at == 62,
                "byte {at} on a {}-byte file",
                bad.len()
            );
        }
        let plain = br#"{"version":1,"nonce":"session-uuid","name":"ada","pad":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}"#;
        assert!(plain.len() > 64);
        assert!(!header_looks_like_device_key_envelope_at(
            plain,
            plain.len() as u64
        ));
        assert!(!header_looks_like_device_key_envelope_at(
            &plain[..64],
            40 * 1024 * 1024
        ));
        assert!(!header_looks_like_device_key_envelope_at(br#"{"#, 2));
        assert!(!header_looks_like_device_key_envelope_at(
            br#"{"#,
            ENVELOPE_BYTE_LIMIT + 1
        ));
        let note = r#"{"version":1,"nonce":"00112233445566778899aabb","note":"plain json stays readable past the header"}"#;
        assert!(note.len() > 64, "{}", note.len());
        assert!(!header_looks_like_device_key_envelope_at(
            note.as_bytes(),
            note.len() as u64
        ));
        assert!(
            plain_bytes(note.as_bytes(), ENVELOPE_BYTE_LIMIT + 1),
            "a note past the cap was an old envelope"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        std::fs::write(&path, note.as_bytes()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(ENVELOPE_BYTE_LIMIT + 1)
            .unwrap();
        assert!(is_plain_localhost_file(&path).unwrap());
        assert_eq!(
            read_plain_localhost_range(&path, "Users/note.json", 0, Some(note.len() as u64))
                .unwrap(),
            note.as_bytes()
        );
    }

    #[test]
    fn a_spaced_or_uppercase_old_envelope_is_version_one() {
        let key = [8u8; 32];
        let over = ENVELOPE_BYTE_LIMIT + 1;
        let version_of = |bytes: &[u8]| {
            let n = bytes.len().min(ENVELOPE_HEADER);
            envelope_version(&bytes[..n], over, &mut &bytes[n..])
                .unwrap()
                .0
        };
        let sealed = encrypt_bytes(&key, b"spaced").unwrap();
        let needle = br#","ciphertext""#;
        let at = sealed
            .windows(needle.len())
            .position(|window| window == needle)
            .unwrap();
        let mut spaced = sealed;
        spaced.insert(at + 1, b' ');
        assert_eq!(decrypt_bytes(&key, &spaced).unwrap(), b"spaced");
        assert!(!header_is_device_key_envelope(&spaced));
        assert!(!header_looks_like_device_key_envelope_at(
            &spaced[..ENVELOPE_HEADER],
            spaced.len() as u64
        ));
        assert_eq!(version_of(&spaced), Some(1));
        let mut upper = None;
        for _ in 0..64 {
            let sealed = encrypt_bytes(&key, b"upper").unwrap();
            let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
            let text = value["ciphertext"].as_str().unwrap();
            if !text.as_bytes()[0].is_ascii_alphabetic() {
                continue;
            }
            let nonce = value["nonce"].as_str().unwrap();
            let body = format!(
                r#"{{"version":1,"nonce":"{nonce}","ciphertext":"{}"}}"#,
                text.to_ascii_uppercase()
            );
            upper = Some(body.into_bytes());
            break;
        }
        let upper = upper.expect("a ciphertext that starts with a letter");
        assert_eq!(decrypt_bytes(&key, &upper).unwrap(), b"upper");
        assert!(!header_is_device_key_envelope(&upper));
        assert!(header_looks_like_device_key_envelope_at(
            &upper[..ENVELOPE_HEADER],
            upper.len() as u64
        ));
        assert_eq!(version_of(&upper), Some(1));
    }

    #[test]
    fn an_escaped_envelope_key_reads_as_its_version() {
        let device = [8u8; 32];
        let file = [9u8; 32];
        let text = String::from_utf8(encrypt_bytes(&device, b"escaped-key").unwrap()).unwrap();
        let escaped = text.replacen("\"version\"", "\"\\u0076ersion\"", 1);
        assert_ne!(escaped, text);
        assert_eq!(
            decrypt_bytes(&device, escaped.as_bytes()).unwrap(),
            b"escaped-key"
        );
        let over = ENVELOPE_BYTE_LIMIT + 1;
        let version_of = |bytes: &[u8]| {
            let n = bytes.len().min(ENVELOPE_HEADER);
            envelope_version(&bytes[..n], over, &mut &bytes[n..])
                .unwrap()
                .0
        };
        assert_eq!(version_of(escaped.as_bytes()), Some(1));
        match rekey_device_envelope(&device, &file, escaped.into_bytes(), true).unwrap() {
            RekeyOutcome::Rewritten(next) => {
                assert_eq!(decrypt_bytes(&file, &next).unwrap(), b"escaped-key");
            }
            RekeyOutcome::Opens | RekeyOutcome::AlreadyFileKey | RekeyOutcome::NotEnvelope => {
                panic!("an escaped version key was not rewritten")
            }
        }
        let nonce = "00112233445566778899aabb";
        let body = "00".repeat(16);
        for text in [
            format!(r#"{{"\u006eonce":"{nonce}","version":1,"ciphertext":"{body}"}}"#),
            format!(r#"{{"ciphertex\u0074":"{body}","nonce":"{nonce}","version":1}}"#),
            format!(r#"{{"ver\u0073ion":1,"nonce":"{nonce}","ciphertext":"{body}"}}"#),
        ] {
            assert_eq!(version_of(text.as_bytes()), Some(1), "{text}");
        }
        let note = br#"{"\u006eote":"plain text stays plain when the key is not an envelope key"}"#;
        assert_eq!(version_of(note), None);
    }

    #[test]
    fn an_old_header_is_an_envelope_without_a_scan() {
        let sealed = encrypt_bytes(&[4; 32], b"x").unwrap();
        assert!(header_is_device_key_envelope(&sealed));
        assert!(!header_is_file_key_envelope(&sealed));
        let (plain, extra) = reads_as_plain_bytes(
            &sealed[..ENVELOPE_HEADER],
            ENVELOPE_BYTE_LIMIT + 1,
            &mut Boom,
        )
        .unwrap();
        assert!(!plain);
        assert_eq!(extra, 0);
        let (plain, extra) = reads_as_plain_bytes(
            &sealed[..ENVELOPE_HEADER],
            SEALED_READ_HARD_LIMIT + 1,
            &mut Boom,
        )
        .unwrap();
        assert!(!plain);
        assert_eq!(extra, 0);
        assert!(!header_is_device_key_envelope(
            br#"{"version":1,"nonce":"00112233445566778899aabb","ciphertext":"g"#
        ));
        assert!(plain_bytes(
            br#"{"version":1,"name":"ada""#,
            ENVELOPE_BYTE_LIMIT + 1
        ));
        assert!(!header_is_device_key_envelope(FILE_KEY_ENVELOPE_PREFIX));
    }

    #[test]
    fn a_cut_or_reordered_new_format_file_is_refused_by_name_with_a_remedy() {
        let dir = tempfile::tempdir().unwrap();
        let key = [5u8; 32];
        let sealed = encrypt_file_key_bytes(&key, b"secret").unwrap();
        let value: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
        let (nonce, mut body) = (
            value["nonce"].as_str().unwrap().to_string(),
            value["ciphertext"].as_str().unwrap().to_string(),
        );
        let reordered =
            |body: &str| format!(r#"{{"ciphertext":"{body}","nonce":"{nonce}","version":2}}"#);
        let good = dir.path().join("good.bin");
        std::fs::write(&good, reordered(&body)).unwrap();
        assert_eq!(
            read_sealed_localhost_file(&key, &good, "Users/good.bin").unwrap(),
            b"secret"
        );
        let flipped = if body.starts_with('0') { "1" } else { "0" };
        body.replace_range(..1, flipped);
        for (name, bytes) in [
            (
                "Users/short.bin",
                br#"{"version":2,"nonce":"0011223344"#.to_vec(),
            ),
            ("Users/reordered.bin", reordered(&body).into_bytes()),
        ] {
            let path = dir.path().join(name.trim_start_matches("Users/"));
            std::fs::write(&path, bytes).unwrap();
            let err = read_sealed_localhost_file(&key, &path, name)
                .unwrap_err()
                .to_string();
            assert!(err.starts_with(name), "{err}");
            assert!(err.contains("Move it aside"), "{err}");
            assert!(
                !err.contains("device.key") && !err.contains("aead"),
                "{err}"
            );
        }
    }

    #[test]
    fn a_new_format_header_in_any_order_or_spacing_reads_as_version_two() {
        let over = ENVELOPE_BYTE_LIMIT + 1;
        let nonce = "00112233445566778899aabb";
        let body = "00".repeat(16);
        for (text, want) in [
            (
                format!(r#"{{"version":2,"nonce":"{nonce}","ciphertext":"{body}"}}"#),
                Some(2),
            ),
            (
                format!(r#"{{"ciphertext":"{body}","nonce":"{nonce}","version":2}}"#),
                Some(2),
            ),
            (
                format!(r#"{{ "nonce" : "{nonce}" , "version" : 2 , "ciphertext" : "{body}" }}"#),
                Some(2),
            ),
            (
                format!(r#"{{"ciphertext":"{body}","version":1,"nonce":"{nonce}"}}"#),
                Some(1),
            ),
            (r#"{"version":2,"records":[]}"#.to_string(), None),
        ] {
            let bytes = text.as_bytes();
            let head = &bytes[..bytes.len().min(ENVELOPE_HEADER)];
            let mut rest = &bytes[head.len()..];
            let (got, _) = envelope_version(head, over, &mut rest).unwrap();
            assert_eq!(got, want, "{text}");
        }
    }

    #[test]
    fn a_device_envelope_is_rewritten_in_its_own_buffer() {
        let device = [1u8; 32];
        let file = [2u8; 32];
        let sealed = encrypt_bytes(&device, b"hello").unwrap();
        match rekey_device_envelope(&device, &file, sealed, true).unwrap() {
            RekeyOutcome::Rewritten(next) => {
                assert!(header_is_file_key_envelope(&next));
                assert_eq!(decrypt_bytes(&file, &next).unwrap(), b"hello");
                assert!(decrypt_bytes(&device, &next).is_err());
            }
            RekeyOutcome::Opens | RekeyOutcome::AlreadyFileKey | RekeyOutcome::NotEnvelope => {
                panic!("a device envelope was not rewritten")
            }
        }
        let checked = encrypt_bytes(&device, b"hello").unwrap();
        assert!(matches!(
            rekey_device_envelope(&device, &file, checked, false).unwrap(),
            RekeyOutcome::Opens
        ));
        let foreign = encrypt_bytes(&[9u8; 32], b"hello").unwrap();
        assert!(rekey_device_envelope(&device, &file, foreign, false).is_err());
        let again = encrypt_file_key_bytes(&file, b"hello").unwrap();
        assert!(matches!(
            rekey_device_envelope(&device, &file, again, true).unwrap(),
            RekeyOutcome::AlreadyFileKey
        ));
        assert!(matches!(
            rekey_device_envelope(&device, &file, b"plain".to_vec(), true).unwrap(),
            RekeyOutcome::NotEnvelope
        ));
    }

    #[test]
    fn envelope_recognition_uses_the_full_hex_form() {
        let key = [7u8; 32];
        let bytes = encrypt_bytes(&key, b"secret").unwrap();
        assert!(is_encrypted_envelope(&bytes));
        assert_eq!(decrypt_bytes(&key, &bytes).unwrap(), b"secret");
        assert!(!is_encrypted_envelope(
            br#"{"version":1,"nonce":"abcd","ciphertext":"deadbeef"}"#
        ));
        assert!(!is_encrypted_envelope(
            br#"{"ciphertext":"00112233445566778899aabbccddeeff","nonce":"00112233445566778899aabb","version":1,"extra":1}"#
        ));
        assert!(!is_encrypted_envelope(br#"{"version":1,"note":"plain"}"#));
    }

    #[test]
    fn an_over_cap_file_is_refused_by_name_unless_the_key_opens_it() {
        let dir = tempfile::tempdir().unwrap();
        let key = [9u8; 32];
        let plain = dir.path().join("video.bin");
        std::fs::write(&plain, b"ftyp").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&plain)
            .unwrap()
            .set_len(ENVELOPE_BYTE_LIMIT + 1)
            .unwrap();
        let _ = take_sealed_read_bytes();
        let opened = read_sealed_localhost_file(&key, &plain, "Users/video.bin").unwrap();
        assert!(opened.starts_with(b"ftyp"), "{:?}", &opened[..4]);
        assert_eq!(opened.len() as u64, ENVELOPE_BYTE_LIMIT + 1);
        assert!(
            opened.capacity() <= opened.len() + 8,
            "capacity {}",
            opened.capacity()
        );
        let slice = read_plain_localhost_range(&plain, "Users/video.bin", 0, Some(4)).unwrap();
        assert_eq!(slice, b"ftyp");
        assert!(slice.capacity() <= 8);

        let brace = dir.path().join("brace.bin");
        std::fs::write(&brace, b"{not-an-envelope").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&brace)
            .unwrap()
            .set_len(ENVELOPE_BYTE_LIMIT + 1)
            .unwrap();
        let opened = read_sealed_localhost_file(&key, &brace, "Users/brace.bin").unwrap();
        assert!(
            opened.starts_with(b"{not-an-envelope"),
            "{:?}",
            &opened[..16]
        );
        assert_eq!(opened.len() as u64, ENVELOPE_BYTE_LIMIT + 1);

        let small = dir.path().join("small.bin");
        let sealed = encrypt_bytes(&key, b"small").unwrap();
        std::fs::write(&small, &sealed).unwrap();
        assert_eq!(
            read_sealed_localhost_file(&key, &small, "Users/small.bin").unwrap(),
            b"small"
        );
    }

    #[test]
    fn a_file_over_the_hard_limit_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.bin");
        std::fs::write(&path, b"{not-loaded").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(SEALED_READ_HARD_LIMIT + 1)
            .unwrap();
        let _ = take_sealed_read_bytes();
        let err = read_sealed_localhost_file(&[3u8; 32], &path, "Users/huge.bin").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
        let text = err.to_string();
        assert!(text.contains("Users/huge.bin"), "{text}");
        assert!(text.contains("larger than this process can read"), "{text}");
        assert!(text.contains("Move it out of the folder."), "{text}");
        assert!(!text.contains("then restart"), "{text}");
        assert!(take_sealed_read_bytes() <= ENVELOPE_HEADER as u64);
        assert!(header_is_file_key_envelope(
            &encrypt_file_key_bytes(&[3u8; 32], b"mark").unwrap()
        ));
    }

    #[test]
    fn a_40_mib_plain_file_is_one_buffer_a_slice_and_a_stream() {
        const SIZE: u64 = 40 * 1024 * 1024;
        assert!(plain_bytes(b"ftyp", SIZE));
        assert!(plain_bytes(br#"{"note":"plain"#, SIZE));
        assert!(plain_bytes(b"{\n  \"records\":[", SIZE));
        assert!(plain_bytes(b"{ \"records\":[", SIZE));
        assert!(!plain_bytes(
            br#"{"version":1,"nonce":"00112233445566778899aabb","ciphertext":"00112233445566778899aabbccddeeff"}"#,
            SIZE
        ));
        assert!(!plain_bytes(
            br#"{"version":2,"nonce":"00112233445566778899aabb","ciphertext":"00112233445566778899aabbccddeeff"}"#,
            SIZE
        ));
        assert!(!plain_bytes(
            b"{\n\"version\": 2,\"nonce\":\"00112233445566778899aabb\",\"ciphertext\":\"00112233445566778899aabbccddeeff\"}",
            SIZE
        ));
        assert!(!plain_bytes(br#"{"note":"plain"#, 32));
        let mut spaced = vec![b'{'];
        spaced.extend(std::iter::repeat_n(b' ', 80));
        spaced.extend(br#""records":["#);
        assert!(
            plain_bytes(&spaced, SIZE),
            "a records key past the 64-byte look stayed sealed"
        );

        let dir = tempfile::tempdir().unwrap();
        let key = [9u8; 32];
        let video = dir.path().join("video.bin");
        std::fs::write(&video, b"ftyp").unwrap();
        let marker_at = 20 * 1024 * 1024;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&video)
            .unwrap();
        use std::io::{Seek, Write};
        file.seek(std::io::SeekFrom::Start(marker_at)).unwrap();
        file.write_all(b"MARK").unwrap();
        file.set_len(SIZE).unwrap();
        drop(file);

        let _ = take_sealed_read_bytes();
        assert!(is_plain_localhost_file(&video).unwrap());
        let slice =
            read_plain_localhost_range(&video, "Users/video.bin", marker_at, Some(4)).unwrap();
        assert_eq!(slice, b"MARK");
        assert!(slice.capacity() <= 8);
        let peeked = take_sealed_read_bytes();
        assert!(peeked <= 4 + 64, "a slice read the body: {peeked}");

        let _ = take_sealed_read_bytes();
        let mut digest = 0u64;
        let mut widest = 0usize;
        let streamed = stream_plain_localhost_file(&video, 64 * 1024, |chunk| {
            widest = widest.max(chunk.len());
            for byte in chunk {
                digest = digest.wrapping_add(*byte as u64);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(streamed, SIZE);
        assert_eq!(digest, 750);
        assert!(widest <= 64 * 1024);
        assert!(take_sealed_read_bytes() <= SIZE + 64);

        let _ = take_sealed_read_bytes();
        let whole = read_sealed_localhost_file(&key, &video, "Users/video.bin").unwrap();
        assert_eq!(whole.len() as u64, SIZE);
        assert!(whole.starts_with(b"ftyp"));
        assert_eq!(&whole[marker_at as usize..marker_at as usize + 4], b"MARK");
        assert!(whole.capacity() <= SIZE as usize + 8);
        assert!(take_sealed_read_bytes() <= SIZE + 64);
        drop(whole);

        let json_path = dir.path().join("note.json");
        std::fs::write(&json_path, br#"{"note":"plain"#).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&json_path)
            .unwrap()
            .set_len(SIZE)
            .unwrap();
        let _ = take_sealed_read_bytes();
        assert!(is_plain_localhost_file(&json_path).unwrap());
        let json_slice =
            read_plain_localhost_range(&json_path, "Users/note.json", 0, Some(7)).unwrap();
        assert_eq!(json_slice, br#"{"note""#);
        assert!(take_sealed_read_bytes() <= 7 + 64);
        let json_whole = read_sealed_localhost_file(&key, &json_path, "Users/note.json").unwrap();
        assert_eq!(json_whole.len() as u64, SIZE);
        assert!(json_whole.starts_with(br#"{"note":"plain"#));
        assert!(json_whole.capacity() <= SIZE as usize + 8);

        let small = dir.path().join("small.json");
        std::fs::write(&small, br#"{"note":"plain"}"#).unwrap();
        let err = read_sealed_localhost_file(&key, &small, "Users/small.json").unwrap_err();
        assert!(
            err.to_string().contains("not an encrypted envelope"),
            "{err}"
        );

        let sealed_compact = encrypt_file_key_bytes(&key, b"secret-envelope").unwrap();
        let compact_path = dir.path().join("compact.bin");
        std::fs::write(&compact_path, &sealed_compact).unwrap();
        assert_eq!(
            read_sealed_localhost_file(&key, &compact_path, "Users/compact.bin").unwrap(),
            b"secret-envelope"
        );
        let mut sealed = sealed_compact;
        sealed.insert(1, b'\n');
        assert!(
            !plain_bytes(&sealed, SIZE),
            "a version envelope with white space was plain"
        );
        assert_eq!(decrypt_bytes(&key, &sealed).unwrap(), b"secret-envelope");
        let spaced_path = dir.path().join("spaced.bin");
        std::fs::write(&spaced_path, &sealed).unwrap();
        assert_eq!(
            read_sealed_localhost_file(&key, &spaced_path, "Users/spaced.bin").unwrap(),
            b"secret-envelope"
        );
    }

    struct Fill<'a> {
        pre: &'a [u8],
        pre_at: usize,
        left: u64,
        post: &'a [u8],
        post_at: usize,
    }

    impl Read for Fill<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pre_at < self.pre.len() {
                let n = (self.pre.len() - self.pre_at).min(buf.len());
                buf[..n].copy_from_slice(&self.pre[self.pre_at..self.pre_at + n]);
                self.pre_at += n;
                return Ok(n);
            }
            if self.left > 0 {
                let n = (self.left as usize).min(buf.len());
                buf[..n].fill(b'a');
                self.left -= n as u64;
                return Ok(n);
            }
            if self.post_at < self.post.len() {
                let n = (self.post.len() - self.post_at).min(buf.len());
                buf[..n].copy_from_slice(&self.post[self.post_at..self.post_at + n]);
                self.post_at += n;
                return Ok(n);
            }
            Ok(0)
        }
    }

    fn envelope_parts(order: [&str; 3], version: &str, nonce: &str) -> (Vec<u8>, Vec<u8>) {
        let mut pre = vec![b'{'];
        let mut post = Vec::new();
        let mut after = false;
        for (i, key) in order.iter().enumerate() {
            let dest = if after { &mut post } else { &mut pre };
            if i > 0 {
                dest.push(b',');
            }
            dest.extend(format!("\"{key}\":").bytes());
            match *key {
                "version" => dest.extend(version.bytes()),
                "nonce" => {
                    dest.push(b'"');
                    dest.extend(nonce.bytes());
                    dest.push(b'"');
                }
                "ciphertext" => dest.push(b'"'),
                _ => panic!("{key}"),
            }
            if *key == "ciphertext" {
                after = true;
                post.push(b'"');
            }
        }
        post.push(b'}');
        (pre, post)
    }

    fn decide(mut body: impl Read, len: u64) -> (bool, u64) {
        let mut header = [0u8; ENVELOPE_HEADER];
        let n = body.read(&mut header).unwrap();
        let (plain, extra) = reads_as_plain_bytes(&header[..n], len, &mut body).unwrap();
        (plain, n as u64 + extra)
    }

    #[test]
    fn an_envelope_is_what_the_openers_could_open() {
        const MID: u64 = 40 * 1024 * 1024;
        const BIG: u64 = SEALED_READ_HARD_LIMIT + 1;
        let nonce = "00112233445566778899aabb";
        let orders = [
            ["version", "nonce", "ciphertext"],
            ["version", "ciphertext", "nonce"],
            ["nonce", "version", "ciphertext"],
            ["nonce", "ciphertext", "version"],
            ["ciphertext", "version", "nonce"],
            ["ciphertext", "nonce", "version"],
        ];
        for order in orders {
            for len in [MID, BIG] {
                let (pre, mut post) = envelope_parts(order, "1", nonce);
                let mut span = pre.len() + post.len();
                if (len - span as u64) % 2 == 1 {
                    let end = post.len() - 1;
                    post.insert(end, b' ');
                    span += 1;
                }
                let fill = len - span as u64;
                assert!(fill >= 32 && fill.is_multiple_of(2), "{fill}");
                let started = std::time::Instant::now();
                let (plain, read) = decide(
                    Fill {
                        pre: &pre,
                        pre_at: 0,
                        left: fill,
                        post: &post,
                        post_at: 0,
                    },
                    len,
                );
                let elapsed = started.elapsed();
                assert!(!plain, "{order:?} at {len} was plain");
                assert_eq!(read, len, "{order:?} stopped at {read}");
                if len == BIG && order[0] == "ciphertext" {
                    eprintln!("1 GiB envelope scan: {elapsed:?} order {order:?}");
                }
            }
        }
        let shapes = [
            r#"{"version":10,"records":["#,
            r#"{"version":2026,"records":["#,
            r#"{"version":"1","records":["#,
            r#"{"version":1.0,"records":["#,
            r#"{"version":{"version":1},"records":["#,
            r#"{"version":1,"version":1,"nonce":"aa""#,
        ];
        for shape in shapes {
            for len in [MID, BIG] {
                let (plain, read) = decide(
                    Fill {
                        pre: shape.as_bytes(),
                        pre_at: 0,
                        left: len.saturating_sub(shape.len() as u64),
                        post: b"",
                        post_at: 0,
                    },
                    len,
                );
                assert!(plain, "{shape} at {len} was an envelope");
                assert!(read <= ENVELOPE_HEADER as u64, "{shape} read {read}");
            }
        }
        let mut past = vec![b'{'];
        past.extend(std::iter::repeat_n(b' ', 80));
        past.extend(br#""records":["#);
        for len in [MID, BIG] {
            let (plain, read) = decide(
                Fill {
                    pre: &past,
                    pre_at: 0,
                    left: len.saturating_sub(past.len() as u64),
                    post: b"",
                    post_at: 0,
                },
                len,
            );
            assert!(plain, "records past the look at {len}");
            assert!(
                read <= ENVELOPE_HEADER as u64 + 8192,
                "records past the look read {read}"
            );
        }

        let key = [9u8; 32];
        let sealed = encrypt_bytes(&key, b"secret").unwrap();
        let v10 = String::from_utf8(sealed.clone()).unwrap().replacen(
            "\"version\":1",
            "\"version\":10",
            1,
        );
        assert_eq!(decrypt_bytes(&key, v10.as_bytes()).unwrap(), b"secret");
        assert!(plain_bytes(v10.as_bytes(), MID));
        assert!(matches!(
            rekey_device_envelope(&key, &[3u8; 32], v10.into_bytes(), true).unwrap(),
            RekeyOutcome::NotEnvelope
        ));
        let dup = format!(
            r#"{{"version":1,"version":1,"nonce":"{nonce}","ciphertext":"00112233445566778899aabbccddeeff"}}"#
        );
        assert!(decrypt_bytes(&key, dup.as_bytes()).is_err());
        assert!(plain_bytes(dup.as_bytes(), MID));

        let plain_text = vec![0u8; 20 * 1024 * 1024];
        let real = encrypt_bytes(&key, &plain_text).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&real).unwrap();
        let object = value.as_object().unwrap();
        let mut map = serde_json::Map::new();
        for name in ["ciphertext", "nonce", "version"] {
            map.insert(name.to_string(), object[name].clone());
        }
        let reordered = serde_json::to_vec(&serde_json::Value::Object(map)).unwrap();
        assert!(reordered.starts_with(br#"{"ciphertext":"#));
        assert!(!plain_bytes(&reordered, reordered.len() as u64));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reordered.bin");
        std::fs::write(&path, &reordered).unwrap();
        assert_eq!(
            read_sealed_localhost_file(&key, &path, "Users/reordered.bin").unwrap(),
            plain_text
        );
    }
}
