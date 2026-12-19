//! Grants, `read`, and the archive-parser `execute`.
//!
//! A read stays a read. `execute` accepts only
//! `elastos://archive-parser/bus2-proof-guest`, an execute grant, no body,
//! and params `handoff` plus `uri`. The handoff is minted after a successful
//! read when that policy line is present; `start_read` does not mint it.
//!
//! A read is capped by the smaller of the guest's own cap (in `params`) and
//! the host's hard cap. An object over the cap is refused before any byte is
//! sent. An object that grows past the cap while it is read ends with an error
//! on the trailing future; the stream is never ended short with `ok`.
//!
//! A handoff id may appear in the read status as soon as the read opens.
//! The bytes are stored only when that read's trailer is ok, and only one
//! handoff is kept. Execute removes it, so the same id works once. When the
//! read has a revision, the status keeps it: `ok;revision=...;handoff=...`.

use sha2::Digest;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::sync::oneshot;
use wasmtime::component::{Destination, StreamProducer, StreamResult, VecBuffer};
use wasmtime::{Result, StoreContextMut};

use crate::elastos::bus::types::InvokeRequest;
use crate::{BusError, Grant, HostState};

/// Bytes per chunk the stub provider writes.
pub const READ_CHUNK: usize = 64 * 1024;
/// The host's own cap on one read, whatever the guest asks for.
pub const HOST_MAX_READ_BYTES: usize = 16 * 1024 * 1024;
/// The only resource `execute` accepts.
pub const PARSER_RESOURCE: &str = "elastos://archive-parser/bus2-proof-guest";
/// Largest codec `execute` streams.
const PARSER_RESULT_MAX: usize = 256 * 1024;

/// Held grants per guest, matching Runtime GrantBook.
pub const MAX_HELD_GRANTS: usize = 32;

/// An object in the stub's store.
#[derive(Clone, Debug, Default)]
pub struct StubObject {
    pub bytes: Vec<u8>,
    /// Bytes that appear while the object is being read (a file still being
    /// written), so the provider only finds out its real size as it reads.
    pub grows_by: usize,
}

impl StubObject {
    pub fn new(bytes: Vec<u8>) -> StubObject {
        StubObject { bytes, grows_by: 0 }
    }
}

/// What the provider sent for one read, as the host saw it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadRecord {
    pub resource: String,
    pub chunks: usize,
    pub bytes: usize,
    pub result: Result<(), BusError>,
}

/// `capabilities.request`: a grant only if the test policy allows every
/// requested action on exactly this resource.
pub fn request_grant(
    state: &mut HostState,
    resource: String,
    actions: Vec<String>,
) -> Result<Grant, BusError> {
    let allowed = state
        .policy
        .iter()
        .any(|(allowed_resource, allowed_actions)| {
            *allowed_resource == resource
                && actions
                    .iter()
                    .all(|action| allowed_actions.contains(action))
        });
    if !allowed || actions.is_empty() {
        return Err(BusError::Denied(format!(
            "no policy allows {actions:?} on {resource}"
        )));
    }
    state.next_id += 1;
    let grant = Grant {
        id: format!("grant:{}", state.next_id),
        resource,
        actions,
        expires_at_ms: None,
    };
    if state.grants.len() == MAX_HELD_GRANTS {
        let old = state.grants.remove(0);
        state.seen_image.remove(&old.id);
        if state.dropped.len() == crate::ui::MAX_REVOKED {
            state.dropped.remove(0);
        }
        state.dropped.push(old.id);
    }
    state.grants.push(grant.clone());
    Ok(grant)
}

/// Reads retain the legacy cap or select a revision-checked window.
fn guest_cap(params: &[u8]) -> Result<(usize, u64, bool, Option<String>), BusError> {
    #[derive(Default)]
    struct Params {
        max_bytes: Option<u64>,
        offset: Option<u64>,
        length: Option<u64>,
        if_revision: Option<String>,
    }
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = Params;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("exact read parameter keys with non-null values")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Params, M::Error> {
            use serde::de::Error;
            let mut fields = Params::default();
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "max_bytes" if fields.max_bytes.is_none() => {
                        fields.max_bytes = Some(map.next_value::<u64>()?)
                    }
                    "offset" if fields.offset.is_none() => {
                        fields.offset = Some(map.next_value::<u64>()?)
                    }
                    "length" if fields.length.is_none() => {
                        fields.length = Some(map.next_value::<u64>()?)
                    }
                    "if_revision" if fields.if_revision.is_none() => {
                        fields.if_revision = Some(map.next_value::<String>()?)
                    }
                    _ => return Err(M::Error::custom("duplicate or unknown read parameter")),
                }
            }
            Ok(fields)
        }
    }
    let bad = |why: &str| BusError::Invalid(format!("read params {why}"));
    if params.len() > 256 {
        return Err(bad("exceed 256 bytes"));
    }
    use serde::Deserializer;
    let mut decoder = serde_json::Deserializer::from_slice(params);
    let fields = decoder
        .deserialize_map(Fields)
        .map_err(|_| bad("have invalid fields"))?;
    decoder.end().map_err(|_| bad("are not JSON"))?;
    let ranged = fields.offset.is_some();
    let (offset, cap) = match (fields.max_bytes, fields.offset, fields.length) {
        (Some(cap), None, None) if fields.if_revision.is_none() => (0, cap),
        (None, Some(offset), Some(length)) => (offset, length),
        _ => return Err(bad("have invalid fields")),
    };
    let revision = fields.if_revision;
    if cap == 0 || (ranged && cap > HOST_MAX_READ_BYTES as u64) {
        return Err(bad("length is outside the cap"));
    }
    offset
        .checked_add(cap)
        .ok_or_else(|| bad("offset + length overflow"))?;
    if revision.as_ref().is_some_and(|s| {
        s.is_empty() || s.len() > 128 || !s.bytes().all(|b| (0x20..=0x7e).contains(&b))
    }) {
        return Err(bad("invalid if_revision"));
    }
    let cap = cap.try_into().unwrap_or(usize::MAX);
    Ok((cap, offset, ranged, revision))
}

/// A read that passed every check, ready to stream.
pub struct Read {
    pub resource: String,
    pub grant_id: String,
    pub object: StubObject,
    pub cap: usize,
    pub audit: String,
    pub revision: Option<String>,
    /// A completed read with no revision is marked as an image. Execute is not.
    pub note_image: bool,
    /// Present when an ok trailer may store this read. The map does not hold
    /// it until that trailer.
    pub handoff_id: Option<String>,
}

/// Checks a `read` and returns what to stream, or the refusal.
pub fn start_read(
    state: &mut HostState,
    request: InvokeRequest,
    has_body: bool,
) -> Result<Read, BusError> {
    if request.operation != "read" {
        return Err(BusError::Invalid(format!(
            "operation {:?}; this provider only reads",
            request.operation
        )));
    }
    if has_body {
        return Err(BusError::Invalid("a read takes no body".into()));
    }
    let grant_id = request
        .grant
        .ok_or_else(|| BusError::Denied(format!("reading {} needs a grant", request.resource)))?;
    // A revoke takes the grant out of `grants`. The refusal runs first, so a
    // revoked or dropped id still says so.
    let expires_at_ms = state
        .grants
        .iter()
        .find(|grant| grant.id == grant_id)
        .and_then(|grant| grant.expires_at_ms);
    if let Some(why) = elastos_frame_rules::read_refusal(
        &grant_id,
        &state.revoked,
        &state.dropped,
        expires_at_ms,
        state.now_ms,
    ) {
        return Err(BusError::Denied(why));
    }
    let grant = state
        .grants
        .iter()
        .find(|grant| grant.id == grant_id)
        .ok_or_else(|| BusError::Denied(format!("{grant_id} is not a grant this guest holds")))?;
    if grant.resource != request.resource {
        return Err(BusError::Denied(format!(
            "{grant_id} is for {}, not {}",
            grant.resource, request.resource
        )));
    }
    if !grant.actions.iter().any(|action| action == "read") {
        return Err(BusError::Denied(format!("{grant_id} does not allow read")));
    }
    let (guest_cap, offset, ranged, if_revision) = guest_cap(&request.params)?;
    if ranged && guest_cap > state.max_read_bytes {
        return Err(BusError::Invalid("read length exceeds host cap".into()));
    }
    let cap = if state.ignore_guest_cap {
        state.max_read_bytes
    } else {
        guest_cap.min(state.max_read_bytes)
    };
    let object = state
        .objects
        .get(&request.resource)
        .ok_or_else(|| BusError::NotFound(format!("no object {}", request.resource)))?;
    let revision = ranged.then(|| format!("{:x}", sha2::Sha256::digest(&object.bytes)));
    if if_revision
        .as_ref()
        .is_some_and(|rev| Some(rev) != revision.as_ref())
    {
        return Err(BusError::Conflict("stale_revision".into()));
    }
    let object = if ranged {
        if object.grows_by > 0 {
            return Err(BusError::Conflict("revision_conflict".into()));
        }
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(object.bytes.len());
        StubObject::new(
            object.bytes[start..start.saturating_add(cap).min(object.bytes.len())].to_vec(),
        )
    } else {
        if object.bytes.len() > cap {
            return Err(BusError::Invalid(format!(
                "object is {} bytes, over the cap of {cap}",
                object.bytes.len()
            )));
        }
        object.clone()
    };
    state.next_id += 1;
    let audit_id = state.next_id;
    let handoff_id = reserve_handoff(state);
    Ok(Read {
        resource: request.resource,
        grant_id,
        object,
        revision,
        cap,
        audit: format!("read:{audit_id}"),
        note_image: true,
        handoff_id,
    })
}

/// `true` when policy allows exactly `execute` on [`PARSER_RESOURCE`].
pub fn parser_policy(state: &HostState) -> bool {
    state
        .policy
        .iter()
        .any(|(resource, actions)| resource == PARSER_RESOURCE && actions.as_slice() == ["execute"])
}

/// Allocates an id when [`parser_policy`] is set. Does not store the bytes.
fn reserve_handoff(state: &mut HostState) -> Option<String> {
    if !parser_policy(state) {
        return None;
    }
    state.next_id += 1;
    Some(format!("{:032x}", state.next_id))
}

/// The status a read returns. A handoff does not drop a revision.
pub fn read_status(read: &Read) -> String {
    match (read.revision.as_deref(), read.handoff_id.as_deref()) {
        (Some(revision), Some(id)) => format!("ok;revision={revision};handoff={id}"),
        (None, Some(id)) => format!("ok;handoff={id}"),
        (Some(revision), None) => format!("ok;revision={revision}"),
        (None, None) => "ok".to_string(),
    }
}

/// Stores one handoff. A later ok read replaces it.
fn store_handoff(state: &mut HostState, id: String, uri: String, bytes: Vec<u8>) {
    state.handoffs.clear();
    state.handoffs.insert(id, (uri, bytes));
}

/// `handoff` and `uri`, both strings, with no other key.
fn execute_params(params: &[u8]) -> Result<(String, String), BusError> {
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = (Option<String>, Option<String>);
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("handoff and uri strings")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<(Option<String>, Option<String>), M::Error> {
            use serde::de::Error;
            let mut handoff = None;
            let mut uri = None;
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "handoff" if handoff.is_none() => handoff = Some(map.next_value::<String>()?),
                    "uri" if uri.is_none() => uri = Some(map.next_value::<String>()?),
                    _ => return Err(M::Error::custom("duplicate or unknown execute parameter")),
                }
            }
            Ok((handoff, uri))
        }
    }
    let bad = |why: &str| BusError::Invalid(format!("execute params {why}"));
    if params.len() > 256 {
        return Err(bad("exceed 256 bytes"));
    }
    use serde::Deserializer;
    let mut decoder = serde_json::Deserializer::from_slice(params);
    let (handoff, uri) = decoder
        .deserialize_map(Fields)
        .map_err(|_| bad("have invalid fields"))?;
    decoder.end().map_err(|_| bad("are not JSON"))?;
    let (Some(handoff), Some(uri)) = (handoff, uri) else {
        return Err(bad("have invalid fields"));
    };
    let hex = handoff.len() == 32
        && handoff
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !hex {
        return Err(bad("handoff is not 32 lowercase hex"));
    }
    if uri.is_empty() {
        return Err(bad("uri is empty"));
    }
    Ok((handoff, uri))
}

/// Checks an `execute` and returns the codec to stream, or the refusal.
pub fn start_execute(
    state: &mut HostState,
    request: InvokeRequest,
    has_body: bool,
) -> Result<Read, BusError> {
    if request.operation != "execute" {
        return Err(BusError::Invalid(format!(
            "operation {:?}; this provider only executes the archive parser",
            request.operation
        )));
    }
    if has_body {
        return Err(BusError::Invalid("an execute takes no body".into()));
    }
    if request.resource != PARSER_RESOURCE {
        return Err(BusError::Denied(format!(
            "execute is only for {PARSER_RESOURCE}"
        )));
    }
    let grant_id = request
        .grant
        .ok_or_else(|| BusError::Denied(format!("executing {} needs a grant", request.resource)))?;
    let expires_at_ms = state
        .grants
        .iter()
        .find(|grant| grant.id == grant_id)
        .and_then(|grant| grant.expires_at_ms);
    if let Some(why) = elastos_frame_rules::read_refusal(
        &grant_id,
        &state.revoked,
        &state.dropped,
        expires_at_ms,
        state.now_ms,
    ) {
        return Err(BusError::Denied(why));
    }
    let grant = state
        .grants
        .iter()
        .find(|grant| grant.id == grant_id)
        .ok_or_else(|| BusError::Denied(format!("{grant_id} is not a grant this guest holds")))?;
    if grant.resource != request.resource {
        return Err(BusError::Denied(format!(
            "{grant_id} is for {}, not {}",
            grant.resource, request.resource
        )));
    }
    if !grant.actions.iter().any(|action| action == "execute") {
        return Err(BusError::Denied(format!(
            "{grant_id} does not allow execute"
        )));
    }
    let (handoff, uri) = execute_params(&request.params)?;
    let Some((stored_uri, bytes)) = state.handoffs.get(&handoff) else {
        return Err(BusError::Invalid(format!("no handoff {handoff}")));
    };
    if stored_uri != &uri {
        return Err(BusError::Invalid("handoff uri does not match".into()));
    }
    let bytes = bytes.clone();
    // The id was accepted. A second execute does not see it.
    state.handoffs.remove(&handoff);
    let parser = state
        .parser
        .ok_or_else(|| BusError::Unavailable("archive-parser is not available".into()))?;
    let codec = parser(&bytes)?;
    if codec.len() > PARSER_RESULT_MAX {
        return Err(BusError::Invalid(format!(
            "parser result is {} bytes, over {PARSER_RESULT_MAX}",
            codec.len()
        )));
    }
    let cap = codec.len();
    state.next_id += 1;
    Ok(Read {
        resource: request.resource,
        grant_id,
        object: StubObject::new(codec),
        cap,
        audit: format!("execute:{}", state.next_id),
        revision: None,
        note_image: false,
        handoff_id: None,
    })
}

/// Streams a read in chunks, then resolves the trailing future.
pub struct ObjectStream {
    read: Read,
    sent: usize,
    chunks: usize,
    done: Option<oneshot::Sender<Result<(), BusError>>>,
}

impl ObjectStream {
    pub fn new(read: Read, done: oneshot::Sender<Result<(), BusError>>) -> ObjectStream {
        ObjectStream {
            read,
            sent: 0,
            chunks: 0,
            done: Some(done),
        }
    }

    /// Applies the trailer, then [`Self::finish`]. An ok trailer stores one handoff.
    fn settle(&mut self, state: &mut HostState) {
        let result = match state.deny_next_read_trailer.take() {
            Some(why) => Err(BusError::Denied(why)),
            None => Ok(()),
        };
        self.finish(state, result);
    }

    fn finish(&mut self, state: &mut HostState, result: Result<(), BusError>) {
        if result.is_ok() {
            if let Some(id) = self.read.handoff_id.clone() {
                store_handoff(
                    state,
                    id,
                    self.read.resource.clone(),
                    self.read.object.bytes.clone(),
                );
            }
            if self.read.note_image && self.read.revision.is_none() {
                crate::ui::note_read(state, &self.read.grant_id, &self.read.object.bytes);
            }
        }
        state.reads.push(ReadRecord {
            resource: self.read.resource.clone(),
            chunks: self.chunks,
            bytes: self.sent,
            result: result.clone(),
        });
        if let Some(done) = self.done.take() {
            let _ = done.send(result);
        }
    }
}

impl StreamProducer<HostState> for ObjectStream {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, HostState>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        _finish: bool,
    ) -> Poll<Result<StreamResult>> {
        let this = &mut *self;
        let total = this.read.object.bytes.len() + this.read.object.grows_by;
        if this.sent >= total {
            this.settle(store.data_mut());
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        let want = READ_CHUNK.min(total - this.sent).min(
            destination
                .remaining(&mut store)
                .unwrap_or(READ_CHUNK)
                .max(1),
        );
        if this.sent + want > this.read.cap {
            // Never end short with ok: stop here, and say why.
            let cap = this.read.cap;
            this.finish(
                store.data_mut(),
                Err(BusError::Invalid(format!(
                    "object grew past the cap of {cap} bytes while it was read"
                ))),
            );
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        let bytes = this.read.object.bytes.as_slice();
        let chunk: Vec<u8> = (this.sent..this.sent + want)
            .map(|at| bytes.get(at).copied().unwrap_or(0xA5))
            .collect();
        this.sent += want;
        this.chunks += 1;
        destination.set_buffer(VecBuffer::from(chunk));
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

impl Drop for ObjectStream {
    fn drop(&mut self) {
        // The guest dropped the stream before the end: the read did not
        // complete, and the trailing future says so.
        if let Some(done) = self.done.take() {
            let _ = done.send(Err(BusError::Unavailable(
                "the read was not completed".into(),
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostState;

    #[test]
    fn ranged_params_are_exact_and_bounded() {
        for params in [
            r#"{"max_bytes":null,"offset":4,"length":3}"#,
            r#"{"max_bytes":8,"offset":null}"#,
            r#"{"offset":0,"offset":4,"length":3}"#,
            r#"{"offset":0,"length":3,"if_revision":null}"#,
            r#"{"offset":0,"length":3,"extra":1}"#,
        ] {
            assert!(
                matches!(guest_cap(params.as_bytes()), Err(BusError::Invalid(_))),
                "{params}"
            );
        }
        let oversized = format!("{}{}", " ".repeat(257), r#"{"max_bytes":8}"#);
        assert!(matches!(
            guest_cap(oversized.as_bytes()),
            Err(BusError::Invalid(_))
        ));
        let mut state = HostState {
            max_read_bytes: 2,
            ..HostState::default()
        };
        let uri = "localhost://Users/self/range.bin";
        state.policy.push((uri.into(), vec!["read".into()]));
        state
            .objects
            .insert(uri.into(), StubObject::new(b"012345".to_vec()));
        let grant = request_grant(&mut state, uri.into(), vec!["read".into()]).unwrap();
        let request = InvokeRequest {
            resource: uri.into(),
            operation: "read".into(),
            grant: Some(grant.id),
            params: br#"{"offset":0,"length":3}"#.to_vec(),
        };
        assert!(matches!(
            start_read(&mut state, request, false),
            Err(BusError::Invalid(_))
        ));
    }

    #[test]
    fn ranged_window_revision_acceptance() {
        let mut state = HostState::default();
        let uri = "localhost://Users/self/range.bin";
        state.policy.push((uri.into(), vec!["read".into()]));
        state
            .objects
            .insert(uri.into(), StubObject::new(b"0123456789abcdef".to_vec()));
        let grant = request_grant(&mut state, uri.into(), vec!["read".into()]).unwrap();
        let request = |params: &[u8]| InvokeRequest {
            resource: uri.into(),
            operation: "read".into(),
            grant: Some(grant.id.clone()),
            params: params.to_vec(),
        };
        let read = start_read(&mut state, request(br#"{"offset":4,"length":3}"#), false)
            .expect("bounded window");
        assert_eq!(read.object.bytes, b"456");
        let revision = read.revision.clone().expect("current revision");
        assert_eq!(
            revision,
            format!("{:x}", sha2::Sha256::digest(b"0123456789abcdef"))
        );
        for (offset, expected) in [(14, &b"ef"[..]), (16, b"")] {
            let params =
                serde_json::json!({"offset":offset,"length":3,"if_revision":revision}).to_string();
            let next = start_read(&mut state, request(params.as_bytes()), false).unwrap();
            assert_eq!(next.object.bytes, expected);
            assert_eq!(next.revision.as_deref(), Some(revision.as_str()));
        }
        state.objects.insert(
            uri.into(),
            StubObject::new(b"junk\x89PNG\r\n\x1a\n".to_vec()),
        );
        let image = start_read(&mut state, request(br#"{"offset":4,"length":8}"#), false).unwrap();
        let (tx, _rx) = oneshot::channel();
        ObjectStream::new(image, tx).finish(&mut state, Ok(()));
        assert!(!state.seen_image.contains_key(&grant.id));
        for params in [
            br#"{"offset":0,"length":0}"#.as_slice(),
            br#"{"offset":0,"length":16777217}"#,
            br#"{"offset":1,"length":1,"max_bytes":1}"#,
        ] {
            assert!(matches!(
                start_read(&mut state, request(params), false),
                Err(BusError::Invalid(_))
            ));
        }
        assert!(
            matches!(start_read(&mut state, request(br#"{"offset":18446744073709551615,"length":1}"#), false), Err(BusError::Invalid(message)) if message.contains("offset + length overflow"))
        );

        assert!(
            matches!(start_read(&mut state, request(br#"{"offset":4,"length":3,"if_revision":"old"}"#), false), Err(BusError::Conflict(message)) if message.contains("stale_revision"))
        );
    }

    #[test]
    fn image_ness_is_marked_when_the_read_completes() {
        let mut state = HostState::default();
        let uri = "localhost://Users/self/Pictures/a.png";
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&[0xA5; 8]);
        state
            .objects
            .insert(uri.to_string(), StubObject::new(bytes));
        let grant = request_grant(&mut state, uri.to_string(), vec!["read".to_string()]).unwrap();
        let request = || InvokeRequest {
            resource: uri.to_string(),
            operation: "read".to_string(),
            grant: Some(grant.id.clone()),
            params: br#"{"max_bytes":64}"#.to_vec(),
        };
        let started = start_read(&mut state, request(), false).unwrap();
        assert!(
            !state.seen_image.contains_key(&grant.id),
            "a read that has not finished is not an image yet"
        );
        let (done, _waiting) = oneshot::channel();
        drop(ObjectStream::new(started, done));
        assert!(
            !state.seen_image.contains_key(&grant.id),
            "dropping the stream is not a completed read"
        );
        let started = start_read(&mut state, request(), false).unwrap();
        let (done, _waiting) = oneshot::channel();
        let mut stream = ObjectStream::new(started, done);
        stream.finish(&mut state, Err(BusError::Invalid("stopped".into())));
        assert!(
            !state.seen_image.contains_key(&grant.id),
            "a read that ends in an error is not marked"
        );
        let started = start_read(
            &mut state,
            InvokeRequest {
                resource: uri.to_string(),
                operation: "read".to_string(),
                grant: Some(grant.id.clone()),
                params: br#"{"max_bytes":64}"#.to_vec(),
            },
            false,
        )
        .unwrap();
        let (done, _waiting) = oneshot::channel();
        let mut stream = ObjectStream::new(started, done);
        stream.finish(&mut state, Ok(()));
        assert_eq!(state.seen_image.get(&grant.id), Some(&true));
    }

    /// A revoked, dropped, or expired grant is refused before any byte is streamed.
    /// A grant with no expiry still reads.
    #[test]
    fn a_closed_grant_is_not_streamed() {
        let mut state = HostState::default();
        let uri = "localhost://Users/self/Documents/note.txt";
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        state
            .objects
            .insert(uri.to_string(), StubObject::new(b"hello".to_vec()));
        let grant = request_grant(&mut state, uri.to_string(), vec!["read".to_string()]).unwrap();
        let request = || InvokeRequest {
            resource: uri.to_string(),
            operation: "read".to_string(),
            grant: Some(grant.id.clone()),
            params: br#"{"max_bytes":64}"#.to_vec(),
        };
        state.now_ms = 10;
        let open = start_read(&mut state, request(), false).unwrap();
        assert_eq!(open.resource, uri);
        state.grants[0].expires_at_ms = Some(10);
        let Err(BusError::Denied(why)) = start_read(&mut state, request(), false) else {
            panic!("an expired grant was streamed");
        };
        assert!(why.contains("expired"), "{why}");
        state.grants[0].expires_at_ms = None;
        // A revoke and an eviction both take the grant out of `grants`.
        state.grants.retain(|held| held.id != grant.id);
        state.revoked.push(grant.id.clone());
        let Err(BusError::Denied(why)) = start_read(&mut state, request(), false) else {
            panic!("a revoked grant was streamed");
        };
        assert!(why.contains("revoked"), "{why}");
        state.revoked.clear();
        state.dropped.push(grant.id.clone());
        let Err(BusError::Denied(why)) = start_read(&mut state, request(), false) else {
            panic!("a dropped grant was streamed");
        };
        assert!(why.contains("not among"), "{why}");
    }

    fn copy_parser(bytes: &[u8]) -> Result<Vec<u8>, BusError> {
        Ok(bytes.to_vec())
    }

    fn oversized_parser(_bytes: &[u8]) -> Result<Vec<u8>, BusError> {
        Ok(vec![0; PARSER_RESULT_MAX + 1])
    }

    const HANDOFF_ID: &str = "0123456789abcdef0123456789abcdef";
    const ARCHIVE_URI: &str = "localhost://Users/self/Documents/a.zip";

    fn execute_ready(parser: Option<crate::ArchiveParser>) -> (HostState, String) {
        let mut state = HostState::default();
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["execute".to_string()]));
        state.handoffs.insert(
            HANDOFF_ID.to_string(),
            (ARCHIVE_URI.to_string(), b"zip".to_vec()),
        );
        state.parser = parser;
        let grant = request_grant(
            &mut state,
            PARSER_RESOURCE.to_string(),
            vec!["execute".to_string()],
        )
        .unwrap();
        (state, grant.id)
    }

    fn execute_on(resource: &str, grant_id: &str, params: &str) -> InvokeRequest {
        InvokeRequest {
            resource: resource.to_string(),
            operation: "execute".to_string(),
            grant: Some(grant_id.to_string()),
            params: params.as_bytes().to_vec(),
        }
    }

    fn parser_params(handoff: &str, uri: &str) -> String {
        serde_json::json!({"handoff": handoff, "uri": uri}).to_string()
    }

    #[test]
    fn start_read_stays_read_only_and_does_not_mint_a_handoff() {
        let mut state = HostState::default();
        let uri = ARCHIVE_URI;
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["execute".to_string()]));
        state
            .objects
            .insert(uri.to_string(), StubObject::new(b"abc".to_vec()));
        let grant = request_grant(&mut state, uri.to_string(), vec!["read".to_string()]).unwrap();
        let request = InvokeRequest {
            resource: uri.to_string(),
            operation: "execute".to_string(),
            grant: Some(grant.id.clone()),
            params: br#"{"max_bytes":8}"#.to_vec(),
        };
        assert!(matches!(
            start_read(&mut state, request, false),
            Err(BusError::Invalid(why)) if why.contains("only reads")
        ));
        let read = start_read(
            &mut state,
            InvokeRequest {
                resource: uri.to_string(),
                operation: "read".to_string(),
                grant: Some(grant.id.clone()),
                params: br#"{"max_bytes":8}"#.to_vec(),
            },
            false,
        )
        .unwrap();
        assert!(read.note_image);
        assert!(
            state.handoffs.is_empty(),
            "opening a read does not store a handoff"
        );
        let id = read.handoff_id.clone().expect("policy reserves an id");
        assert_eq!(read_status(&read), format!("ok;handoff={id}"));
        assert_eq!(id.len(), 32);
        assert!(id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        let (done, _waiting) = oneshot::channel();
        let mut stream = ObjectStream::new(read, done);
        stream.settle(&mut state);
        assert_eq!(
            state.handoffs.get(&id).map(|saved| saved.0.as_str()),
            Some(uri)
        );
        assert_eq!(state.handoffs.len(), 1);
        state.policy.clear();
        state.policy.push((
            PARSER_RESOURCE.to_string(),
            vec!["read".to_string(), "execute".to_string()],
        ));
        let again = start_read(
            &mut state,
            InvokeRequest {
                resource: uri.to_string(),
                operation: "read".to_string(),
                grant: Some(grant.id),
                params: br#"{"max_bytes":8}"#.to_vec(),
            },
            false,
        )
        .unwrap();
        assert!(again.handoff_id.is_none());
    }

    fn open_read(state: &mut HostState, uri: &str, grant_id: &str) -> Read {
        let read = start_read(
            state,
            InvokeRequest {
                resource: uri.to_string(),
                operation: "read".to_string(),
                grant: Some(grant_id.to_string()),
                params: br#"{"max_bytes":64}"#.to_vec(),
            },
            false,
        )
        .unwrap();
        if let Some(id) = &read.handoff_id {
            assert!(
                !state.handoffs.contains_key(id),
                "opening a read does not store {id}"
            );
        }
        read
    }

    #[test]
    fn a_denied_trailer_leaves_no_handoff_execute_can_use() {
        let mut state = HostState::default();
        state
            .policy
            .push((ARCHIVE_URI.to_string(), vec!["read".to_string()]));
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["execute".to_string()]));
        state
            .objects
            .insert(ARCHIVE_URI.to_string(), StubObject::new(b"zip".to_vec()));
        state.parser = Some(copy_parser);
        let read_grant = request_grant(
            &mut state,
            ARCHIVE_URI.to_string(),
            vec!["read".to_string()],
        )
        .unwrap();
        let execute_grant = request_grant(
            &mut state,
            PARSER_RESOURCE.to_string(),
            vec!["execute".to_string()],
        )
        .unwrap();
        let read = open_read(&mut state, ARCHIVE_URI, &read_grant.id);
        let id = read.handoff_id.clone().unwrap();
        assert!(state.handoffs.is_empty());
        state.deny_next_read_trailer = Some("grant:1 was revoked during read".to_string());
        let (done, _waiting) = oneshot::channel();
        let mut stream = ObjectStream::new(read, done);
        stream.settle(&mut state);
        assert!(state.handoffs.is_empty());
        assert!(matches!(
            &state.reads.last().unwrap().result,
            Err(BusError::Denied(why)) if why.contains("revoked")
        ));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(
                    PARSER_RESOURCE,
                    &execute_grant.id,
                    &parser_params(&id, ARCHIVE_URI)
                ),
                false
            ),
            Err(BusError::Invalid(_))
        ));
    }

    #[test]
    fn one_handoff_is_stored_and_execute_uses_it_once() {
        let mut state = HostState::default();
        state
            .policy
            .push((ARCHIVE_URI.to_string(), vec!["read".to_string()]));
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["execute".to_string()]));
        state
            .objects
            .insert(ARCHIVE_URI.to_string(), StubObject::new(b"one".to_vec()));
        state.parser = Some(copy_parser);
        let read_grant = request_grant(
            &mut state,
            ARCHIVE_URI.to_string(),
            vec!["read".to_string()],
        )
        .unwrap();
        let execute_grant = request_grant(
            &mut state,
            PARSER_RESOURCE.to_string(),
            vec!["execute".to_string()],
        )
        .unwrap();
        let first = open_read(&mut state, ARCHIVE_URI, &read_grant.id);
        let first_id = first.handoff_id.clone().unwrap();
        let (done, _waiting) = oneshot::channel();
        ObjectStream::new(first, done).settle(&mut state);
        assert_eq!(state.handoffs.len(), 1);

        state
            .objects
            .insert(ARCHIVE_URI.to_string(), StubObject::new(b"two".to_vec()));
        let second = open_read(&mut state, ARCHIVE_URI, &read_grant.id);
        let second_id = second.handoff_id.clone().unwrap();
        assert_ne!(first_id, second_id);
        assert!(
            state.handoffs.contains_key(&first_id),
            "the first handoff stays until the next read finishes ok"
        );
        let (done, _waiting) = oneshot::channel();
        ObjectStream::new(second, done).settle(&mut state);
        assert_eq!(state.handoffs.len(), 1);
        assert!(!state.handoffs.contains_key(&first_id));
        assert_eq!(state.handoffs[&second_id].1, b"two");

        let params = parser_params(&second_id, ARCHIVE_URI);
        let read = start_execute(
            &mut state,
            execute_on(PARSER_RESOURCE, &execute_grant.id, &params),
            false,
        )
        .unwrap();
        assert_eq!(read.object.bytes, b"two");
        assert!(state.handoffs.is_empty());
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &execute_grant.id, &params),
                false
            ),
            Err(BusError::Invalid(_))
        ));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(
                    PARSER_RESOURCE,
                    &execute_grant.id,
                    &parser_params(&first_id, ARCHIVE_URI)
                ),
                false
            ),
            Err(BusError::Invalid(_))
        ));
    }

    #[test]
    fn a_ranged_read_keeps_its_revision_beside_the_handoff() {
        let mut state = HostState::default();
        let uri = ARCHIVE_URI;
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["execute".to_string()]));
        state.objects.insert(
            uri.to_string(),
            StubObject::new(b"0123456789abcdef".to_vec()),
        );
        let grant = request_grant(&mut state, uri.to_string(), vec!["read".to_string()]).unwrap();
        let read = start_read(
            &mut state,
            InvokeRequest {
                resource: uri.to_string(),
                operation: "read".to_string(),
                grant: Some(grant.id),
                params: br#"{"offset":4,"length":3}"#.to_vec(),
            },
            false,
        )
        .unwrap();
        let revision = read.revision.clone().unwrap();
        let id = read.handoff_id.clone().unwrap();
        assert_eq!(
            read_status(&read),
            format!("ok;revision={revision};handoff={id}")
        );
        assert!(state.handoffs.is_empty());
    }

    #[test]
    fn execute_on_another_resource_is_denied() {
        let mut state = HostState::default();
        let other = "elastos://archive-parser/other";
        state
            .policy
            .push((other.to_string(), vec!["execute".to_string()]));
        state.handoffs.insert(
            HANDOFF_ID.to_string(),
            (ARCHIVE_URI.to_string(), b"zip".to_vec()),
        );
        state.parser = Some(copy_parser);
        let grant =
            request_grant(&mut state, other.to_string(), vec!["execute".to_string()]).unwrap();
        let request = execute_on(other, &grant.id, &parser_params(HANDOFF_ID, ARCHIVE_URI));
        assert!(matches!(
            start_execute(&mut state, request, false),
            Err(BusError::Denied(_))
        ));
    }

    #[test]
    fn execute_accepts_only_the_parser_grant_and_exact_params() {
        let (mut state, grant_id) = execute_ready(Some(copy_parser));
        let good = parser_params(HANDOFF_ID, ARCHIVE_URI);
        let read = start_execute(
            &mut state,
            execute_on(PARSER_RESOURCE, &grant_id, &good),
            false,
        )
        .unwrap();
        assert_eq!(read.object.bytes, b"zip");
        assert!(!read.note_image);
        let (done, _waiting) = oneshot::channel();
        ObjectStream::new(read, done).finish(&mut state, Ok(()));
        assert!(
            state.seen_image.is_empty(),
            "execute does not mark the grant as an image"
        );

        let (mut state, grant_id) = execute_ready(None);
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &good),
                false
            ),
            Err(BusError::Unavailable(_))
        ));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on("elastos://archive-parser/other", &grant_id, &good),
                false
            ),
            Err(BusError::Denied(_))
        ));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &good),
                true
            ),
            Err(BusError::Invalid(_))
        ));

        let (mut state, grant_id) = execute_ready(Some(copy_parser));
        for params in [
            format!(
                r#"{{"handoff":"{HANDOFF_ID}","handoff":"{HANDOFF_ID}","uri":"{ARCHIVE_URI}"}}"#
            ),
            format!(r#"{{"handoff":"{HANDOFF_ID}","uri":"{ARCHIVE_URI}","extra":1}}"#),
            format!(
                r#"{{"handoff":"{}","uri":"{ARCHIVE_URI}"}}"#,
                "A".repeat(32)
            ),
            format!(r#"{{"handoff":"{HANDOFF_ID}","uri":""}}"#),
            format!(r#"{{"uri":"{ARCHIVE_URI}"}}"#),
        ] {
            assert!(
                matches!(
                    start_execute(
                        &mut state,
                        execute_on(PARSER_RESOURCE, &grant_id, &params),
                        false
                    ),
                    Err(BusError::Invalid(_))
                ),
                "{params}"
            );
        }
        let wide = format!("{}{good}", " ".repeat(257));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &wide),
                false
            ),
            Err(BusError::Invalid(_))
        ));
        let missing = parser_params(&"ab".repeat(16), ARCHIVE_URI);
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &missing),
                false
            ),
            Err(BusError::Invalid(_))
        ));
        let other_uri = parser_params(HANDOFF_ID, "localhost://Users/self/Documents/b.zip");
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &other_uri),
                false
            ),
            Err(BusError::Invalid(_))
        ));

        let (mut state, grant_id) = execute_ready(Some(oversized_parser));
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &grant_id, &good),
                false
            ),
            Err(BusError::Invalid(_))
        ));

        let (mut state, _grant_id) = execute_ready(Some(copy_parser));
        let read_only = request_grant(
            &mut state,
            PARSER_RESOURCE.to_string(),
            vec!["read".to_string()],
        );
        let Err(BusError::Denied(_)) = read_only else {
            panic!("policy does not allow read on the parser");
        };
        state
            .policy
            .push((PARSER_RESOURCE.to_string(), vec!["read".to_string()]));
        let read_grant = request_grant(
            &mut state,
            PARSER_RESOURCE.to_string(),
            vec!["read".to_string()],
        )
        .unwrap();
        assert!(matches!(
            start_execute(
                &mut state,
                execute_on(PARSER_RESOURCE, &read_grant.id, &good),
                false
            ),
            Err(BusError::Denied(why)) if why.contains("does not allow execute")
        ));
    }
}
