//! Guest-visible streaming of one bounded read.
//!
//! The sync bridge returns bytes it has already buffered. This module asks
//! for that object once, up to the host cap, and can show the bytes to a
//! guest as a stream. The trailer is the only success. An object over the
//! cap never opens a chunk.

use std::collections::HashSet;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};

use wasmtime::component::{Destination, StreamProducer, StreamResult, VecBuffer};
use wasmtime::StoreContextMut;

/// Bytes one guest chunk may hold. The bridge call itself asks once.
pub(crate) const READ_CHUNK: usize = 64 * 1024;
/// The host cap on one read, and on every read one app holds together.
pub(crate) const HOST_MAX_READ_BYTES: usize = 16 * 1024 * 1024;
/// How many reads one app may hold open. Each hold is its own allocation,
/// so a count is capped as well as the bytes.
const MAX_OPEN_HOLDS: usize = 256;

#[derive(Debug)]
struct Slot {
    bytes: AtomicUsize,
    released: AtomicBool,
}

#[derive(Debug)]
struct Ledger {
    held: usize,
    open: Vec<Weak<Slot>>,
}

/// One running app's read budget. Every start of an app has its own, so no app
/// and no person can take the reading room of another.
#[derive(Debug)]
pub(crate) struct ReadBudget {
    inner: Mutex<Ledger>,
}

impl ReadBudget {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Ledger {
                held: 0,
                open: Vec::new(),
            }),
        })
    }
}

fn release(ledger: &mut Ledger, slot: &Slot) {
    if slot.released.swap(true, Ordering::Relaxed) {
        return;
    }
    let bytes = slot.bytes.swap(0, Ordering::Relaxed);
    ledger.held = ledger.held.saturating_sub(bytes);
}

/// Bytes Home is keeping for reads of this app that are still open.
#[derive(Debug)]
pub(crate) struct ReadHold {
    slot: Arc<Slot>,
    budget: Arc<ReadBudget>,
}

impl ReadHold {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            slot: Arc::new(Slot {
                bytes: AtomicUsize::new(0),
                released: AtomicBool::new(true),
            }),
            budget: ReadBudget::new(),
        }
    }

    /// Reserves `bytes` against this app's cap. `None` means that cap is
    /// already in use, so the caller makes no bridge call. The bytes stay
    /// counted until this hold is dropped.
    pub(crate) fn try_reserve(budget: &Arc<ReadBudget>, bytes: usize) -> Option<Self> {
        let mut ledger = budget.inner.lock().expect("read ledger");
        ledger.open.retain(|weak| weak.strong_count() > 0);
        if ledger.open.len() >= MAX_OPEN_HOLDS {
            return None;
        }
        let next = ledger.held.checked_add(bytes)?;
        if next > HOST_MAX_READ_BYTES {
            return None;
        }
        ledger.held = next;
        let slot = Arc::new(Slot {
            bytes: AtomicUsize::new(bytes),
            released: AtomicBool::new(false),
        });
        ledger.open.push(Arc::downgrade(&slot));
        Some(Self {
            slot,
            budget: budget.clone(),
        })
    }

    /// Keeps `bytes` and releases the rest, so a short object leaves room.
    pub(crate) fn shrink(&mut self, bytes: usize) {
        let mut ledger = self.budget.inner.lock().expect("read ledger");
        if self.slot.released.load(Ordering::Relaxed) {
            return;
        }
        let current = self.slot.bytes.load(Ordering::Relaxed);
        if bytes >= current {
            return;
        }
        self.slot.bytes.store(bytes, Ordering::Relaxed);
        ledger.held = ledger.held.saturating_sub(current - bytes);
    }

    /// Moves this hold to `bytes` under the ledger lock. A smaller size
    /// releases the spare. A larger size takes only the extra, and leaves
    /// this hold unchanged when the app's cap cannot hold the new size.
    /// `false` means this hold was already released, or the growth does not fit.
    pub(crate) fn resize(&mut self, bytes: usize) -> bool {
        let mut ledger = self.budget.inner.lock().expect("read ledger");
        if self.slot.released.load(Ordering::Relaxed) {
            return false;
        }
        let current = self.slot.bytes.load(Ordering::Relaxed);
        if bytes <= current {
            self.slot.bytes.store(bytes, Ordering::Relaxed);
            ledger.held = ledger.held.saturating_sub(current - bytes);
            return true;
        }
        let extra = bytes - current;
        let Some(next) = ledger.held.checked_add(extra) else {
            return false;
        };
        if next > HOST_MAX_READ_BYTES {
            return false;
        }
        ledger.held = next;
        self.slot.bytes.store(bytes, Ordering::Relaxed);
        true
    }
}

impl Drop for ReadHold {
    fn drop(&mut self) {
        let mut ledger = self.budget.inner.lock().expect("read ledger");
        release(&mut ledger, &self.slot);
    }
}

#[derive(Debug)]
pub(crate) struct PreparedRead {
    pub bytes: Vec<u8>,
    pub audit: Option<String>,
    pub revision: Option<String>,
    pub hold: ReadHold,
}

/// Read params select a legacy whole-object cap or a bounded, revision-checked range.
/// Params are a few bytes. A larger document is refused before the scan.
pub(crate) const READ_PARAMS_MAX: usize = 256;

/// (cap, offset, ranged, if_revision).
pub(crate) type ReadParams = (usize, u64, bool, Option<String>);

#[cfg(test)]
pub(crate) fn read_cap(params: &[u8]) -> Result<usize, String> {
    parse_read_params(params).map(|p| p.0)
}

pub(crate) fn parse_read_params(params: &[u8]) -> Result<ReadParams, String> {
    let bad = |why: &str| {
        format!(
            "read params {why}; expected {{\"offset\": O, \"length\": L}} or {{\"max_bytes\": N}}"
        )
    };
    if params.len() > READ_PARAMS_MAX {
        return Err(bad("are over 256 bytes"));
    }
    // A depth cap before serde_json parses.
    // Every scan error is a refusal, including a duplicate or a broken key.
    if let Err(err) = reject_guest_json(params) {
        return Err(format!("read params {err}"));
    }
    let value: serde_json::Value =
        serde_json::from_slice(params).map_err(|_| bad("are not JSON"))?;
    let object = value.as_object().ok_or_else(|| bad("are not an object"))?;
    let bad_range = |why: &str| format!("read params {why}");
    if object.contains_key("offset") || object.contains_key("length") {
        if object.get("if_revision").is_some_and(|v| {
            !v.as_str().is_some_and(|s| {
                !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| (0x20..=0x7e).contains(&b))
            })
        }) {
            return Err(bad_range("invalid if_revision"));
        }
        if object.len() != 2 + usize::from(object.contains_key("if_revision")) {
            return Err(bad_range("invalid range fields"));
        }
        let number = |key| {
            object
                .get(key)
                .and_then(|v| v.as_u64())
                .ok_or_else(|| bad_range("invalid range fields"))
        };
        let offset = number("offset")?;
        let length = number("length")?;
        if length == 0 || length > HOST_MAX_READ_BYTES as u64 {
            return Err(bad_range("length is outside 1..=16 MiB"));
        }
        offset
            .checked_add(length)
            .ok_or_else(|| bad_range("offset + length overflow"))?;
        let if_revision = object
            .get("if_revision")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        return Ok((length as usize, offset, true, if_revision));
    }
    if object.len() != 1 {
        return Err(bad("have other keys"));
    }
    let cap = object
        .get("max_bytes")
        .and_then(|value| value.as_u64())
        .ok_or_else(|| bad("have no whole max_bytes"))?;
    if cap == 0 {
        return Err(bad("ask for 0 bytes"));
    }
    let cap = cap
        .try_into()
        .unwrap_or(usize::MAX)
        .min(HOST_MAX_READ_BYTES);
    Ok((cap, 0, false, None))
}

/// The read-params scan nests at most this deep.
pub(crate) const JSON_DEPTH: usize = 8;

/// A provider invoke body may nest a model or object payload past the read-param
/// cap. Thirty-two stays on one host stack frame.
pub(crate) const PROVIDER_JSON_DEPTH: usize = 32;

struct JsonScan {
    max_depth: usize,
    surrogate_pairs: bool,
}

/// serde_json keeps the last copy of a repeated key. This walk refuses that
/// before the value is built. Keys are compared after string escapes.
/// Guest JSON, bounded before any recursive walk. `read` params use this:
/// depth 8, and a UTF-16 surrogate is not a character.
pub(crate) fn reject_guest_json(bytes: &[u8]) -> Result<(), String> {
    reject_guest_json_with(bytes, JSON_DEPTH, false)
}

/// `surrogate_pairs` accepts one high/low `\u` pair as one character.
/// A lone surrogate is still refused, and the error names that cause.
pub(crate) fn reject_guest_json_with(
    bytes: &[u8],
    max_depth: usize,
    surrogate_pairs: bool,
) -> Result<(), String> {
    let mut i = 0;
    let scan = JsonScan {
        max_depth,
        surrogate_pairs,
    };
    scan_value(bytes, &mut i, 1, &scan)?;
    skip_ws(bytes, &mut i);
    if i != bytes.len() {
        return Err("document is not JSON".to_string());
    }
    Ok(())
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while bytes.get(*i).is_some_and(|byte| byte.is_ascii_whitespace()) {
        *i += 1;
    }
}

fn scan_value(bytes: &[u8], i: &mut usize, depth: usize, scan: &JsonScan) -> Result<(), String> {
    // Checked before any further call. The caller chooses the cap.
    if depth > scan.max_depth {
        return Err(format!("depth cap {}", scan.max_depth));
    }
    skip_ws(bytes, i);
    match bytes.get(*i).copied() {
        Some(b'{') => scan_object(bytes, i, depth, scan),
        Some(b'[') => scan_array(bytes, i, depth, scan),
        Some(b'"') => {
            scan_string(bytes, i, scan)?;
            Ok(())
        }
        Some(b't') => scan_lit(bytes, i, b"true"),
        Some(b'f') => scan_lit(bytes, i, b"false"),
        Some(b'n') => scan_lit(bytes, i, b"null"),
        Some(b'-') | Some(b'0'..=b'9') => scan_number(bytes, i),
        _ => Err("document is not JSON".to_string()),
    }
}

fn scan_object(bytes: &[u8], i: &mut usize, depth: usize, scan: &JsonScan) -> Result<(), String> {
    *i += 1;
    let mut keys = HashSet::new();
    loop {
        skip_ws(bytes, i);
        if bytes.get(*i) == Some(&b'}') {
            *i += 1;
            return Ok(());
        }
        if !keys.is_empty() {
            if bytes.get(*i) != Some(&b',') {
                return Err("document is not JSON".to_string());
            }
            *i += 1;
            skip_ws(bytes, i);
        }
        let key = scan_string(bytes, i, scan)?;
        if !keys.insert(key.clone()) {
            return Err(format!("duplicate key {key:?}"));
        }
        skip_ws(bytes, i);
        if bytes.get(*i) != Some(&b':') {
            return Err("document is not JSON".to_string());
        }
        *i += 1;
        scan_value(bytes, i, depth + 1, scan)?;
    }
}

fn scan_array(bytes: &[u8], i: &mut usize, depth: usize, scan: &JsonScan) -> Result<(), String> {
    *i += 1;
    let mut seen = false;
    loop {
        skip_ws(bytes, i);
        if bytes.get(*i) == Some(&b']') {
            *i += 1;
            return Ok(());
        }
        if seen {
            if bytes.get(*i) != Some(&b',') {
                return Err("document is not JSON".to_string());
            }
            *i += 1;
        }
        scan_value(bytes, i, depth + 1, scan)?;
        seen = true;
    }
}

fn scan_string(bytes: &[u8], i: &mut usize, scan: &JsonScan) -> Result<String, String> {
    if bytes.get(*i) != Some(&b'"') {
        return Err("document is not JSON".to_string());
    }
    *i += 1;
    let mut raw = Vec::new();
    while let Some(byte) = bytes.get(*i).copied() {
        *i += 1;
        match byte {
            b'"' => {
                return String::from_utf8(raw).map_err(|_| "document is not JSON".to_string());
            }
            b'\\' => {
                let esc = bytes.get(*i).copied().ok_or("document is not JSON")?;
                *i += 1;
                let ch = match esc {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{0008}',
                    b'f' => '\u{000c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => decode_u_escape(bytes, i, scan.surrogate_pairs)?,
                    _ => return Err("document is not JSON".to_string()),
                };
                raw.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
            }
            byte if byte < 0x20 => return Err("document is not JSON".to_string()),
            byte => raw.push(byte),
        }
    }
    Err("document is not JSON".to_string())
}

fn decode_u_escape(bytes: &[u8], i: &mut usize, surrogate_pairs: bool) -> Result<char, String> {
    let code = read_hex4(bytes, i)?;
    if !surrogate_pairs {
        return char::from_u32(code).ok_or_else(|| "document is not JSON".to_string());
    }
    if (0xD800..=0xDBFF).contains(&code) {
        if bytes.get(*i) != Some(&b'\\') || bytes.get(*i + 1) != Some(&b'u') {
            return Err("a utf-16 surrogate is not a pair".to_string());
        }
        *i += 2;
        let low = read_hex4(bytes, i)?;
        if !(0xDC00..=0xDFFF).contains(&low) {
            return Err("a utf-16 surrogate is not a pair".to_string());
        }
        let unified = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
        return char::from_u32(unified).ok_or_else(|| "document is not JSON".to_string());
    }
    if (0xDC00..=0xDFFF).contains(&code) {
        return Err("a utf-16 surrogate is not a pair".to_string());
    }
    char::from_u32(code).ok_or_else(|| "document is not JSON".to_string())
}

fn read_hex4(bytes: &[u8], i: &mut usize) -> Result<u32, String> {
    let hex = bytes.get(*i..*i + 4).ok_or("document is not JSON")?;
    *i += 4;
    let text = std::str::from_utf8(hex).map_err(|_| "document is not JSON".to_string())?;
    u32::from_str_radix(text, 16).map_err(|_| "document is not JSON".to_string())
}

fn scan_lit(bytes: &[u8], i: &mut usize, lit: &[u8]) -> Result<(), String> {
    if bytes.get(*i..).is_some_and(|rest| rest.starts_with(lit)) {
        *i += lit.len();
        Ok(())
    } else {
        Err("document is not JSON".to_string())
    }
}

fn scan_number(bytes: &[u8], i: &mut usize) -> Result<(), String> {
    if bytes.get(*i) == Some(&b'-') {
        *i += 1;
    }
    if !take_digits(bytes, i) {
        return Err("document is not JSON".to_string());
    }
    if bytes.get(*i) == Some(&b'.') {
        *i += 1;
        if !take_digits(bytes, i) {
            return Err("document is not JSON".to_string());
        }
    }
    if matches!(bytes.get(*i), Some(b'e' | b'E')) {
        *i += 1;
        if matches!(bytes.get(*i), Some(b'+' | b'-')) {
            *i += 1;
        }
        if !take_digits(bytes, i) {
            return Err("document is not JSON".to_string());
        }
    }
    Ok(())
}

fn take_digits(bytes: &[u8], i: &mut usize) -> bool {
    let start = *i;
    while bytes.get(*i).is_some_and(|byte| byte.is_ascii_digit()) {
        *i += 1;
    }
    *i > start
}

pub(crate) struct WindowRead {
    bytes: Vec<u8>,
    sent: usize,
    done: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    _hold: ReadHold,
    /// Checked before each further chunk. A revoke or a stop ends the stream
    /// and the trailer is an error, because the guest did not receive `bytes`.
    stop: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl WindowRead {
    pub(crate) fn new(
        bytes: Vec<u8>,
        done: tokio::sync::oneshot::Sender<Result<(), String>>,
        hold: ReadHold,
    ) -> Self {
        Self {
            bytes,
            sent: 0,
            done: Some(done),
            _hold: hold,
            stop: None,
        }
    }

    pub(crate) fn stop_when(mut self, stop: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        self.stop = Some(stop);
        self
    }

    fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| stop())
    }

    /// The next guest-visible chunk. `None` ends the stream and resolves the trailer.
    pub(crate) fn pull(&mut self, limit: usize) -> Option<Vec<u8>> {
        if self.sent >= self.bytes.len() {
            self.end_trailer();
            return None;
        }
        if self.stopped() {
            self.end_trailer();
            return None;
        }
        let want = chunk_len(self.bytes.len() - self.sent, limit);
        let end = self.sent + want;
        let chunk = self.bytes[self.sent..end].to_vec();
        self.sent = end;
        Some(chunk)
    }

    fn end_trailer(&mut self) {
        let result = if self.sent != self.bytes.len() {
            Err(format!(
                "read ended after {} of {} bytes; the trailer is not ok",
                self.sent,
                self.bytes.len()
            ))
        } else {
            Ok(())
        };
        if let Some(done) = self.done.take() {
            let _ = done.send(result);
        }
    }
}

/// How many buffered bytes the next guest-visible chunk may carry.
fn chunk_len(left: usize, limit: usize) -> usize {
    left.min(limit.max(1)).min(READ_CHUNK)
}

impl Drop for WindowRead {
    fn drop(&mut self) {
        if self.done.is_some() {
            self.end_trailer();
        }
    }
}

impl<D> StreamProducer<D> for WindowRead {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        _: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let limit = destination.remaining(&mut store).unwrap_or(usize::MAX);
        match self.get_mut().pull(limit) {
            Some(chunk) => {
                destination.set_buffer(VecBuffer::from(chunk));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            None => Poll::Ready(Ok(StreamResult::Dropped)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_params_keep_depth_eight_and_refuse_a_surrogate_pair() {
        let mut nested = br#""leaf""#.to_vec();
        for _ in 0..8 {
            let mut wrapped = br#"{"n":"#.to_vec();
            wrapped.extend_from_slice(&nested);
            wrapped.push(b'}');
            nested = wrapped;
        }
        let err = reject_guest_json(&nested).expect_err("depth");
        assert!(err.contains("depth cap 8"), "{err}");
        let err = reject_guest_json(br#"{"a":"\uD83D\uDE00"}"#).expect_err("pair");
        assert!(err.contains("not JSON"), "{err}");
        assert!(reject_guest_json(br#"{"a":"ok"}"#).is_ok());
    }

    #[test]
    fn the_two_hundred_fifty_seventh_one_byte_hold_is_refused() {
        let budget = Arc::new(ReadBudget::new());
        let mut holds = Vec::new();
        for _ in 0..MAX_OPEN_HOLDS {
            holds.push(ReadHold::try_reserve(&budget, 1).expect("a hold inside the cap"));
        }
        assert!(
            ReadHold::try_reserve(&budget, 1).is_none(),
            "one more hold was accepted"
        );
        holds.pop();
        assert!(ReadHold::try_reserve(&budget, 1).is_some());
    }

    #[test]
    fn a_revoked_grant_stops_the_next_chunk_of_a_16mib_read() {
        let budget = Arc::new(ReadBudget::new());
        let hold = ReadHold::try_reserve(&budget, HOST_MAX_READ_BYTES).expect("the 16 MiB hold");
        let grants = Arc::new(Mutex::new(super::super::bus2_ui::GrantBook::default()));
        assert!(grants
            .lock()
            .expect("grant book")
            .hold("g", "localhost://note", "read"));
        let grants_for_stop = grants.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream = WindowRead::new(vec![7u8; HOST_MAX_READ_BYTES], tx, hold).stop_when(
            Arc::new(move || grants_for_stop.lock().expect("grant book").blocks_read("g")),
        );
        let first = stream.pull(READ_CHUNK).expect("the first chunk");
        assert_eq!(first.len(), READ_CHUNK);
        grants.lock().expect("grant book").revoke("g");
        assert!(
            stream.pull(READ_CHUNK).is_none(),
            "a revoked grant gives no more bytes"
        );
        let trailer = rx.blocking_recv().expect("trailer");
        assert!(trailer.is_err(), "the trailer is not ok: {trailer:?}");
        drop(stream);

        let hold = ReadHold::try_reserve(&budget, 8).expect("a small hold");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut stream = WindowRead::new(vec![1u8; 8], tx, hold)
            .stop_when(Arc::new(move || flag.load(Ordering::Acquire)));
        assert!(stream.pull(4).is_some());
        stop.store(true, Ordering::Release);
        assert!(stream.pull(4).is_none(), "a stop gives no more bytes");
        assert!(rx.blocking_recv().expect("trailer").is_err());
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;

    #[test]
    fn ranged_parameter_shape_hint_names_both_forms() {
        let long = serde_json::json!({"offset": 0, "length": 1, "if_revision": "x".repeat(256)});
        for params in [long.to_string(), "[]".to_string()] {
            let error = parse_read_params(params.as_bytes()).unwrap_err();
            for field in ["offset", "length", "max_bytes"] {
                assert!(error.contains(field), "{error}");
            }
        }
    }

    #[test]
    fn ranged_params_and_named_bounds() {
        let p = parse_read_params(br#"{"offset":4,"length":3,"if_revision":"abc"}"#).unwrap();
        assert_eq!((p.0, p.1, p.2), (3, 4, true));
        assert_eq!(p.3.as_deref(), Some("abc"));
        for (params, name) in [
            (
                r#"{"offset":18446744073709551615,"length":1}"#,
                "offset + length overflow",
            ),
            (r#"{"offset":0,"length":0}"#, "length"),
            (r#"{"offset":0,"length":16777217}"#, "length"),
            (r#"{"offset":0,"length":1,"max_bytes":1}"#, "range fields"),
            (r#"{"offset":0,"length":1,"if_revision":""}"#, "if_revision"),
            (
                r#"{"offset":0,"length":1,"if_revision":"a\nb"}"#,
                "if_revision",
            ),
            (
                r#"{"offset":0,"length":1,"if_revision":null}"#,
                "if_revision",
            ),
            (r#"{"offset":0,"length":1,"offset":1}"#, "duplicate"),
        ] {
            let error = parse_read_params(params.as_bytes()).expect_err("refused");
            assert!(error.contains(name), "{params}: {error}");
            assert!(!error.contains("max_bytes"), "{error}");
        }
        let long = serde_json::json!({"offset":0,"length":1,"if_revision":"x".repeat(129)});
        assert!(parse_read_params(long.to_string().as_bytes()).is_err());
        assert_eq!(
            parse_read_params(br#"{"max_bytes":999999999}"#).unwrap().0,
            HOST_MAX_READ_BYTES
        );
    }
}
