//! Framed JSON shared by the two ends of the admitted-load stream.
//! Callers own deadlines and stream state. Typed records own decoded chunks.

use std::collections::HashSet;
use std::fmt;
use std::io::{self, Read, Write};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use thiserror::Error;

pub const MAX_FRAME_BODY: usize = 64 * 1024;
// A workspace put plus its envelope. A 16 MiB text read can expand to
// six bytes per byte inside JSON. Binary reads use less space in base64.
pub const MAX_CALL_BYTES: usize = 9 * 1024 * 1024;
const MAX_REPLY_BYTES: usize = (16 * 6 + 1) * 1024 * 1024;
const INLINE_BYTES: usize = 8 * 1024; // fits even with sixfold escaping
pub const MAX_CHUNK_BYTES: usize = 32 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_ENCODED_CHUNK: usize = MAX_CHUNK_BYTES.div_ceil(3) * 4;
pub const MAX_METADATA_BYTES: usize = 1024;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Error)]
pub enum WireError {
    #[error("worker load frame is empty")]
    Empty,
    #[error("worker load frame exceeds the limit")]
    Oversize,
    #[error("invalid worker load JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid worker load field: {0}")]
    Field(&'static str),
    #[error("unknown worker load field")]
    UnknownField,
    #[error("worker load frame I/O: {0}")]
    Io(#[from] io::Error),
}

pub fn body_length(header: [u8; 4]) -> Result<usize, WireError> {
    let len = u32::from_be_bytes(header) as usize;
    check_length(len)?;
    Ok(len)
}

fn check_length(len: usize) -> Result<(), WireError> {
    match len {
        0 => Err(WireError::Empty),
        1..=MAX_FRAME_BODY => Ok(()),
        _ => Err(WireError::Oversize),
    }
}

/// Read one frame. EOF between frames is distinct from EOF within a frame.
/// The caller supplies a deadline-aware reader when the stream needs one.
pub fn read_frame(input: &mut impl Read) -> Result<Option<Vec<u8>>, WireError> {
    read_frame_with(input, |len| vec![0; len])
}

fn read_frame_with(
    input: &mut impl Read,
    allocate: impl FnOnce(usize) -> Vec<u8>,
) -> Result<Option<Vec<u8>>, WireError> {
    let mut header = [0; 4];
    loop {
        match input.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
    input.read_exact(&mut header[1..])?;
    let mut body = allocate(body_length(header)?);
    input.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Screen the entire outbound record before writing a byte.
pub fn write_frame(output: &mut impl Write, body: &[u8]) -> Result<(), WireError> {
    screen_body(body)?;
    output.write_all(&(body.len() as u32).to_be_bytes())?;
    output.write_all(body)?;
    Ok(())
}

/// Screen JSON before building the value. Duplicate keys are compared after
/// JSON unescaping, within each object. The root value starts at depth one.
fn screen_json(body: &[u8]) -> Result<(), WireError> {
    let mut decoder = serde_json::Deserializer::from_slice(body);
    Scan(1).deserialize(&mut decoder)?;
    decoder.end()?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Scan(usize);

impl<'de> DeserializeSeed<'de> for Scan {
    type Value = ();

    fn deserialize<D: de::Deserializer<'de>>(self, decoder: D) -> Result<(), D::Error> {
        if self.0 > MAX_DEPTH {
            return Err(de::Error::custom("worker load JSON exceeds depth 32"));
        }
        decoder.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Scan {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(de::Error::custom("duplicate worker load JSON key"));
            }
            map.next_value_seed(Scan(self.0 + 1))?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        while seq.next_element_seed(Scan(self.0 + 1))?.is_some() {}
        Ok(())
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
}

const COMMON_FIELDS: &[&str] = &["v", "op", "activation", "generation", "seq", "total"];

/// Return a screened record. Base64 decoding, stream sequencing and custody
/// belong to the caller, rather than to the framing layer.
pub fn screen_body(body: &[u8]) -> Result<Value, WireError> {
    check_length(body.len())?;
    // serde_json can skip decoding certain strings during a scan. Make the
    // UTF-8 requirement independent of that implementation detail.
    std::str::from_utf8(body).map_err(|_| WireError::Field("UTF-8"))?;
    screen_json(body)?;
    let value: Value = serde_json::from_slice(body)?;
    let fields = value.as_object().ok_or(WireError::Field("record"))?;
    let op = string(fields, "op")?;
    let specific: &[&str] = match op {
        "load" => &["index", "chunk", "admitted"],
        "loaded" | "stop" | "guest_ready" => &["digest"],
        "run" => &["digest", "bus"],
        "run_proxied" => &["digest", "bus", "principal", "cid", "device"],
        "ended" => &["digest", "outcome"],
        _ => return Err(WireError::Field("op")),
    };
    if fields
        .keys()
        .any(|key| !COMMON_FIELDS.contains(&key.as_str()) && !specific.contains(&key.as_str()))
    {
        return Err(WireError::UnknownField);
    }

    if number(fields, "v")? != 1 {
        return Err(WireError::Field("v"));
    }
    let activation = string(fields, "activation")?;
    if !(1..=128).contains(&activation.len())
        || !activation.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(WireError::Field("activation"));
    }
    number(fields, "generation")?;
    let seq = number(fields, "seq")?;
    if seq == 0 || (op == "loaded" && seq != 1) {
        return Err(WireError::Field("seq"));
    }
    let total = number(fields, "total")?;
    if !(1..=MAX_TOTAL_BYTES).contains(&total) {
        return Err(WireError::Field("total"));
    }

    match op {
        "load" => {
            let index = number(fields, "index")?;
            let chunk = string(fields, "chunk")?;
            if !(1..=MAX_ENCODED_CHUNK).contains(&chunk.len()) {
                return Err(WireError::Field("chunk"));
            }
            if body.len() - chunk.len() > MAX_METADATA_BYTES {
                return Err(WireError::Oversize);
            }
            match (index, fields.get("admitted")) {
                (0, Some(admitted)) => {
                    let admitted = admitted.as_object().ok_or(WireError::Field("admitted"))?;
                    if admitted.keys().any(|key| key != "digest") {
                        return Err(WireError::UnknownField);
                    }
                    check_digest(admitted)?;
                }
                (0, None) | (_, Some(_)) => return Err(WireError::Field("admitted")),
                (_, None) => {}
            }
        }
        _ => {
            if body.len() > MAX_METADATA_BYTES {
                return Err(WireError::Oversize);
            }
            check_digest(fields)?;
            match op {
                "run" | "run_proxied" => {
                    for key in ["principal", "cid", "device"] {
                        if fields.contains_key(key) && string(fields, key)?.is_empty() {
                            return Err(WireError::Field(key));
                        }
                    }
                    let bus = number(fields, "bus")?;
                    if !(2..=total + 1).contains(&seq)
                        || !matches!(bus, 1 | 2)
                        || (op == "run_proxied" && bus != 2)
                    {
                        return Err(WireError::Field("run"));
                    }
                }
                "stop" if !(3..=total + 2).contains(&seq) => return Err(WireError::Field("stop")),
                "guest_ready" if seq != 2 => return Err(WireError::Field("guest_ready")),
                "ended" => {
                    let outcome: Outcome =
                        serde_json::from_value(Value::from(string(fields, "outcome")?))?;
                    if !matches!(seq, 2 | 3) || (seq == 2 && outcome == Outcome::Returned) {
                        return Err(WireError::Field("ended"));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(value)
}

fn number(fields: &Map<String, Value>, key: &'static str) -> Result<u64, WireError> {
    fields
        .get(key)
        .and_then(Value::as_u64)
        .ok_or(WireError::Field(key))
}

fn string<'a>(fields: &'a Map<String, Value>, key: &'static str) -> Result<&'a str, WireError> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or(WireError::Field(key))
}

fn check_digest(fields: &Map<String, Value>) -> Result<(), WireError> {
    let digest = string(fields, "digest")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(WireError::Field("digest"));
    }
    Ok(())
}

pub type Digest = [u8; 32];

#[derive(Debug, PartialEq, Eq)]
pub struct Load {
    pub activation: String,
    pub generation: u64,
    pub seq: u64,
    pub index: u64,
    pub total: u64,
    pub chunk: Vec<u8>,
    pub admitted: Option<Admitted>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Admitted {
    pub digest: Digest,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Loaded {
    pub activation: String,
    pub generation: u64,
    pub total: u64,
    pub digest: Digest,
}

impl Load {
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        let record = record(body, "load")?;
        let chunk = STANDARD
            .decode(string(&record, "chunk")?)
            .map_err(|_| WireError::Field("chunk"))?;
        check_chunk(&chunk)?;
        let admitted = record
            .get("admitted")
            .map(|value| {
                let fields = value.as_object().ok_or(WireError::Field("admitted"))?;
                Ok::<_, WireError>(Admitted {
                    digest: parse_digest(fields)?,
                })
            })
            .transpose()?;
        Ok(Self {
            activation: string(&record, "activation")?.to_owned(),
            generation: number(&record, "generation")?,
            seq: number(&record, "seq")?,
            index: number(&record, "index")?,
            total: number(&record, "total")?,
            chunk,
            admitted,
        })
    }

    pub fn write(&self, output: &mut impl Write) -> Result<(), WireError> {
        check_chunk(&self.chunk)?;
        let mut record = serde_json::json!({
            "v": 1, "op": "load", "activation": self.activation,
            "generation": self.generation, "seq": self.seq, "index": self.index,
            "total": self.total, "chunk": STANDARD.encode(&self.chunk),
        });
        if let Some(admitted) = &self.admitted {
            record["admitted"] = serde_json::json!({"digest": hex::encode(admitted.digest)});
        }
        write_frame(output, &serde_json::to_vec(&record)?)
    }
}

pub enum Run {
    Sealed(u64),
    Proxied(u64, WorkerLaunch),
}

/// Runtime uses the activation ID for both the capsule and its session.
#[derive(serde::Deserialize)]
pub struct WorkerLaunch {
    pub activation: String,
    pub principal: Option<String>,
    pub cid: Option<String>,
    pub device: Option<String>,
}

/// Only an explicit run_proxied switches the admitted stream to v2 framing.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Proxy {
    GuestReady {},
    BridgeCall { call_id: u64, line: String },
    PresentFrame { revision: u64, frame: Value },
    Ended { outcome: Outcome },
    BridgeReply { call_id: u64, response: String },
    DeliverEvent { event: Input },
    RevokeGrant { grant: String },
    Stop {},
}

impl Proxy {
    fn payload(&mut self) -> Option<(&mut String, usize)> {
        match self {
            Self::BridgeCall { line, .. } => Some((line, MAX_CALL_BYTES)),
            Self::BridgeReply { response, .. } => Some((response, MAX_REPLY_BYTES)),
            _ => None,
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    Opened,
    Closed,
    Pressed(String),
    TextSubmitted((String, String)),
    TabSelected(String),
    Confirmed(String),
    ToggleChanged((String, bool)),
    SelectChanged((String, String)),
    UserInput(Vec<u8>),
    Message(Vec<u8>),
}

// A payload declaration alone allocates nothing. Validate each chunk header
// before growing the buffer. The caller caps the total at 9 or 97 MiB.
fn read_chunks(input: &mut impl Read, total: usize, bytes: &mut Vec<u8>) -> Result<(), WireError> {
    while bytes.len() < total {
        let mut header = [0; 4];
        input.read_exact(&mut header)?;
        let start = bytes.len();
        let size = body_length(header)?;
        if size != MAX_FRAME_BODY.min(total - start) {
            return Err(WireError::Field("chunk"));
        }
        let end = start + size;
        // Keep amortized growth without rounding a 97 MiB reply up to 128 MiB.
        if end > bytes.capacity() {
            let capacity = (bytes.capacity() * 2).clamp(end, total);
            bytes.reserve_exact(capacity - start);
        }
        bytes.resize(end, 0);
        input.read_exact(&mut bytes[start..])?;
    }
    Ok(())
}

impl Loaded {
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        let record = record(body, "loaded")?;
        Ok(Self {
            activation: string(&record, "activation")?.to_owned(),
            generation: number(&record, "generation")?,
            total: number(&record, "total")?,
            digest: parse_digest(&record)?,
        })
    }

    pub fn write(&self, output: &mut impl Write) -> Result<(), WireError> {
        write_frame(output, &serde_json::to_vec(&self.control("loaded", 1))?)
    }

    fn control(&self, op: &str, seq: u64) -> Value {
        serde_json::json!({
            "v": 1, "op": op, "activation": self.activation, "generation": self.generation,
            "seq": seq, "total": self.total, "digest": hex::encode(self.digest),
        })
    }

    fn check(&self, fields: &Map<String, Value>, seq: u64) -> Result<(), WireError> {
        if number(fields, "seq")? != seq
            || string(fields, "activation")? != self.activation
            || number(fields, "generation")? != self.generation
            || number(fields, "total")? != self.total
            || parse_digest(fields)? != self.digest
        {
            return Err(WireError::Field("lifecycle binding"));
        }
        Ok(())
    }

    pub fn run_mode(&self, body: &[u8], chunks: u64) -> Result<Run, WireError> {
        if let Ok(fields) = record(body, "run_proxied") {
            self.check(&fields, chunks.saturating_add(1))?;
            let launch = serde_json::from_value(Value::Object(fields))?;
            return Ok(Run::Proxied(chunks + 2, launch));
        }
        self.run_bus(body, chunks).map(Run::Sealed)
    }

    /// Hold the writer for the whole record. Large bridge strings follow
    /// the bound JSON header as consecutive length-prefixed UTF-8 fragments.
    pub fn write_proxy(&self, out: &mut impl Write, seq: u64, msg: Proxy) -> Result<(), WireError> {
        let mut msg = msg;
        let mut body = self.control("", seq);
        body["v"] = 2.into();
        let mut payload = String::new();
        if let Some((text, limit)) = msg.payload() {
            if text.len() > limit {
                return Err(WireError::Oversize);
            }
            if text.len() > INLINE_BYTES {
                body["payload_bytes"] = text.len().into();
                payload = std::mem::take(text);
            }
        }
        if let Value::Object(fields) = serde_json::to_value(msg)? {
            body.as_object_mut().unwrap().extend(fields);
        }
        let bytes = serde_json::to_vec(&body)?;
        check_length(bytes.len())?;
        screen_json(&bytes)?;
        out.write_all(&(bytes.len() as u32).to_be_bytes())?;
        out.write_all(&bytes)?;
        for chunk in payload.as_bytes().chunks(MAX_FRAME_BODY) {
            out.write_all(&(chunk.len() as u32).to_be_bytes())?;
            out.write_all(chunk)?;
        }
        Ok(())
    }

    pub fn read_from_host(&self, input: &mut impl Read, seq: u64) -> Result<Proxy, WireError> {
        self.read_proxy(input, seq, true)
    }

    pub fn read_from_worker(&self, input: &mut impl Read, seq: u64) -> Result<Proxy, WireError> {
        self.read_proxy(input, seq, false)
    }

    fn read_proxy(&self, input: &mut impl Read, seq: u64, host: bool) -> Result<Proxy, WireError> {
        let body =
            read_frame(input)?.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        screen_json(&body)?;
        let mut fields: Map<String, Value> = serde_json::from_slice(&body)?;
        check_digest(&fields)?;
        self.check(&fields, seq)?;
        if number(&fields, "v")? != 2 {
            return Err(WireError::Field("v"));
        }
        fields.retain(|k, _| k == "op" || (k != "digest" && !COMMON_FIELDS.contains(&k.as_str())));
        let length = fields.remove("payload_bytes");
        let mut msg: Proxy = serde_json::from_value(Value::Object(fields))?;
        let from_host = match &msg {
            Proxy::BridgeReply { .. }
            | Proxy::DeliverEvent { .. }
            | Proxy::RevokeGrant { .. }
            | Proxy::Stop {} => true,
            Proxy::GuestReady {}
            | Proxy::BridgeCall { .. }
            | Proxy::PresentFrame { .. }
            | Proxy::Ended { .. } => false,
        };
        if host != from_host {
            return Err(WireError::Field("direction"));
        }
        if let Some(length) = length {
            let bad = || WireError::Field("payload_bytes");
            let (text, limit) = msg.payload().ok_or_else(bad)?;
            let n = length.as_u64().ok_or_else(bad)?;
            if !text.is_empty() || n <= INLINE_BYTES as u64 {
                return Err(bad());
            }
            if n > limit as u64 {
                return Err(WireError::Oversize);
            }
            let mut bytes = Vec::new();
            read_chunks(input, n as usize, &mut bytes)?;
            *text = String::from_utf8(bytes).map_err(|_| WireError::Field("UTF-8"))?;
        }
        Ok(msg)
    }

    pub fn run_bus(&self, body: &[u8], chunks: u64) -> Result<u64, WireError> {
        let fields = record(body, "run")?;
        self.check(&fields, chunks.saturating_add(1))?;
        number(&fields, "bus")
    }

    /// Home consumes the checked acknowledgement once, after the last Load.
    pub fn write_run(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
    ) -> Result<HomeRun, WireError> {
        if !(1..=MAX_TOTAL_BYTES).contains(&chunks) {
            return Err(WireError::Field("chunks"));
        }
        let mut run = self.control("run", chunks + 1);
        run["bus"] = match manifest.bus_contract.as_deref() {
            Some(crate::ELASTOS_BUS_V1_CONTRACT) => 1.into(),
            Some(crate::ELASTOS_BUS_V2_CONTRACT) => 2.into(),
            _ => return Err(WireError::Field("bus")),
        };
        write_frame(output, &serde_json::to_vec(&run)?)?;
        Ok(HomeRun {
            loaded: self,
            stop_seq: Some(chunks + 2),
            next: Some(2),
        })
    }

    pub fn write_event(
        &self,
        out: &mut impl Write,
        seq: u64,
        event: Event,
    ) -> Result<(), WireError> {
        let mut body = self.control("guest_ready", seq);
        if let Event::Ended(outcome) = event {
            body["op"] = "ended".into();
            body["outcome"] = serde_json::to_value(outcome)?;
        }
        write_frame(out, &serde_json::to_vec(&body)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Returned,
    Trapped,
    Limited,
    Stopped,
    StopDeadline,
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "op", content = "outcome", rename_all = "snake_case")]
pub enum Event {
    GuestReady,
    Ended(Outcome),
}

pub struct HomeRun {
    loaded: Loaded,
    stop_seq: Option<u64>,
    next: Option<u64>,
}

impl HomeRun {
    pub fn write_stop(&mut self, output: &mut impl Write) -> Result<(), WireError> {
        let seq = self.stop_seq.ok_or(WireError::Field("stop"))?;
        // A failed write leaves the next reply in place so Home can drain it.
        if self.next.is_none() {
            return Err(WireError::Field("ended"));
        }
        let stop = self.loaded.control("stop", seq);
        write_frame(output, &serde_json::to_vec(&stop)?)?;
        self.stop_seq = None;
        Ok(())
    }

    /// A malformed reply closes the exchange just as a terminal reply does.
    pub fn receive(&mut self, body: &[u8]) -> Result<Event, WireError> {
        let seq = self.next.take().ok_or(WireError::Field("ended"))?;
        let value = screen_body(body)?;
        let fields = value.as_object().ok_or(WireError::Field("record"))?;
        self.loaded.check(fields, seq)?;
        let event = serde_json::from_value(value)?;
        match event {
            Event::GuestReady => self.next = Some(3),
            Event::Ended(Outcome::Stopped | Outcome::StopDeadline) if self.stop_seq.is_some() => {
                return Err(WireError::Field("unsolicited stop"))
            }
            Event::Ended(_) => {}
        }
        Ok(event)
    }
}

fn record(body: &[u8], expected_op: &str) -> Result<Map<String, Value>, WireError> {
    match screen_body(body)? {
        Value::Object(fields) if string(&fields, "op")? == expected_op => Ok(fields),
        _ => Err(WireError::Field("op")),
    }
}

fn parse_digest(fields: &Map<String, Value>) -> Result<Digest, WireError> {
    let mut digest = [0; 32];
    hex::decode_to_slice(string(fields, "digest")?, &mut digest)
        .map_err(|_| WireError::Field("digest"))?;
    Ok(digest)
}

fn check_chunk(chunk: &[u8]) -> Result<(), WireError> {
    if !(1..=MAX_CHUNK_BYTES).contains(&chunk.len()) {
        return Err(WireError::Field("chunk"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    use std::io::{self, Write};

    fn load() -> Value {
        json!({
            "v": 1, "op": "load", "activation": "bootstrap", "generation": 1,
            "seq": 1, "index": 0, "total": 2, "chunk": "YQ==",
            "admitted": {"digest": "01".repeat(32)},
        })
    }

    fn loaded() -> Value {
        json!({
            "v": 1, "op": "loaded", "activation": "bootstrap", "generation": 1,
            "seq": 1, "total": 2, "digest": "01".repeat(32),
        })
    }

    fn screen(value: &Value) -> Result<Value, WireError> {
        screen_body(&serde_json::to_vec(value).unwrap())
    }

    fn ack() -> Loaded {
        Loaded::decode(&serde_json::to_vec(&loaded()).unwrap()).unwrap()
    }

    fn v1_manifest() -> crate::CapsuleManifest {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap()
    }

    #[test]
    fn run_proxied_requires_bus_two() {
        let mut run = ack().control("run_proxied", 2);
        run["bus"] = json!(1);
        assert!(matches!(screen(&run), Err(WireError::Field("run"))));
        run["bus"] = json!(2);
        assert_eq!(screen(&run).unwrap(), run);
        let bytes = serde_json::to_vec(&run).unwrap();
        let Run::Proxied(3, launch) = ack().run_mode(&bytes, 1).unwrap() else {
            panic!()
        };
        assert_eq!(launch.activation, "bootstrap");
        assert!(launch.cid.is_none() && launch.principal.is_none() && launch.device.is_none());
        for key in ["cid", "device", "principal"] {
            for bad in [json!(""), json!(1), Value::Null] {
                let mut invalid = run.clone();
                invalid[key] = bad;
                assert!(matches!(screen(&invalid), Err(WireError::Field(k)) if k == key));
            }
        }
        run["op"] = json!("run");
        run["principal"] = json!("person");
        assert!(matches!(screen(&run), Err(WireError::UnknownField)));
    }

    #[test]
    fn bridge_payloads_cross_frame_boundaries() {
        let mut wire = Vec::new();
        let data = "\\\"".repeat((MAX_CALL_BYTES - 12) / 2);
        let line = format!(r#"{{"value":"{data}"}}"#);
        assert_eq!(line.len(), 9 * 1024 * 1024);
        let data = json!({"A: 🦀":[[{"b64": STANDARD.encode(vec![7u8; 65536])}]]});
        let response = json!({"id":1,"response":{"type":"ok","data":data}}).to_string();
        let call = Proxy::BridgeCall {
            call_id: 1,
            line: line.clone(),
        };
        let reply = Proxy::BridgeReply {
            call_id: 1,
            response: response.clone(),
        };
        let loaded = ack();
        loaded.write_proxy(&mut wire, 3, call).unwrap();
        loaded.write_proxy(&mut wire, 4, reply).unwrap();
        let mut input = wire.as_slice();
        let wrong = loaded.read_from_host(&mut wire.as_slice(), 3);
        assert!(matches!(wrong, Err(WireError::Field("direction"))));
        let call = loaded.read_from_worker(&mut input, 3).unwrap();
        assert!(matches!(call, Proxy::BridgeCall { line: s, call_id: 1 } if s == line));
        let mut reversed = input;
        let wrong = loaded.read_from_worker(&mut reversed, 4);
        assert!(matches!(wrong, Err(WireError::Field("direction"))));
        let reply = loaded.read_from_host(&mut input, 4).unwrap();
        assert!(matches!(reply, Proxy::BridgeReply { response: s, call_id: 1 } if s == response));
        assert!(input.is_empty());
    }

    #[test]
    fn bridge_payload_allocates_only_for_admitted_chunks() {
        let mut body = Vec::new();
        let mut input = &[][..];
        let eof = read_chunks(&mut input, MAX_CALL_BYTES, &mut body);
        assert!(matches!(eof, Err(WireError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof));
        assert_eq!(body.capacity(), 0);

        let mut wire = (MAX_FRAME_BODY as u32 + 1).to_be_bytes().to_vec();
        let over = read_chunks(&mut wire.as_slice(), MAX_REPLY_BYTES, &mut body);
        assert!(matches!(over, Err(WireError::Oversize)));
        assert_eq!(body.capacity(), 0);

        wire = (MAX_FRAME_BODY as u32).to_be_bytes().to_vec();
        wire.resize(4 + MAX_FRAME_BODY, b'x');
        let eof = read_chunks(&mut wire.as_slice(), MAX_REPLY_BYTES, &mut body);
        assert!(matches!(eof, Err(WireError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof));
        assert_eq!(body.len(), MAX_FRAME_BODY);
        assert_eq!(body.capacity(), MAX_FRAME_BODY);

        wire.extend(1_u32.to_be_bytes());
        wire.push(b'y');
        let total = 2 * MAX_FRAME_BODY + 1;
        read_chunks(&mut wire.as_slice(), total, &mut body).unwrap();
        assert_eq!(body.capacity(), total);
        assert_eq!(body.last(), Some(&b'y'));
    }

    #[test]
    fn bridge_payload_limits_and_corruption_fail_closed() {
        let mut wire = Vec::new();
        let call = |n| Proxy::BridgeCall {
            call_id: 1,
            line: "a".repeat(n),
        };
        let over = ack().write_proxy(&mut wire, 3, call(MAX_CALL_BYTES + 1));
        assert!(matches!(over, Err(WireError::Oversize)));
        assert!(wire.is_empty());
        let read = |size: Value, inline: &str| {
            let mut header = ack().control("bridge_reply", 3);
            header["v"] = json!(2);
            header["call_id"] = json!(1);
            header["response"] = json!(inline);
            header["payload_bytes"] = size;
            let body = serde_json::to_vec(&header).unwrap();
            let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
            bytes.extend(body);
            ack().read_from_host(&mut bytes.as_slice(), 3)
        };
        let over = read(json!(MAX_REPLY_BYTES + 1), "");
        assert!(matches!(over, Err(WireError::Oversize)));
        for bad in [
            read(json!("1"), ""),
            read(json!(INLINE_BYTES), ""),
            read(json!(65537), "two"),
        ] {
            assert!(matches!(bad, Err(WireError::Field("payload_bytes"))));
        }
        ack().write_proxy(&mut wire, 3, call(65537)).unwrap();
        let last = wire.len() - 1;
        let decode = |mut bytes: &[u8]| ack().read_from_worker(&mut bytes, 3);
        assert!(
            matches!(decode(&wire[..last]), Err(WireError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof)
        );
        wire[last] = 0xff;
        assert!(matches!(decode(&wire), Err(WireError::Field("UTF-8"))));
        wire[last - 1] = 2;
        assert!(matches!(decode(&wire), Err(WireError::Field("chunk"))));
    }

    #[test]
    fn screen_control_sequences_and_fields() {
        // total = 2 permits one or two chunks. Exercise both ends of each
        // interval and reject its neighbours independently of HomeRun.
        for (op, extra, first, last) in [
            ("run", json!({"bus": 1}), 2, 3),
            ("run", json!({"bus": 2}), 2, 3),
            ("stop", json!({}), 3, 4),
            ("guest_ready", json!({}), 2, 2),
            ("ended", json!({"outcome": "trapped"}), 2, 3),
            ("ended", json!({"outcome": "returned"}), 3, 3),
        ] {
            let mut frame = ack().control(op, first);
            frame
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            for seq in first - 1..=last + 1 {
                frame["seq"] = json!(seq);
                if (first..=last).contains(&seq) {
                    assert_eq!(screen(&frame).unwrap(), frame);
                } else {
                    assert!(
                        matches!(screen(&frame), Err(WireError::Field(key)) if key == op),
                        "{frame}"
                    );
                }
            }
            frame["seq"] = json!(first);
            for key in frame.as_object().unwrap().keys() {
                let mut missing = frame.clone();
                missing.as_object_mut().unwrap().remove(key);
                assert!(screen(&missing).is_err(), "{op} without {key}");
            }
            frame["chunk"] = json!("YQ==");
            assert!(matches!(screen(&frame), Err(WireError::UnknownField)));
        }

        let mut run = ack().control("run", 2);
        for bus in [json!(0), json!(3), json!("1")] {
            run["bus"] = bus;
            assert!(screen(&run).is_err(), "{run}");
        }
        let mut end = ack().control("ended", 2);
        for outcome in [json!("unknown"), json!(1)] {
            end["outcome"] = outcome;
            assert!(screen(&end).is_err(), "{end}");
        }
    }

    #[test]
    fn screen_enforces_wire_and_metadata_limits() {
        assert!(matches!(screen_body(&[]), Err(WireError::Empty)));
        assert!(matches!(
            screen_body(&[b' '; MAX_FRAME_BODY + 1]),
            Err(WireError::Oversize)
        ));
        assert!(matches!(
            screen_body(&[0xff]),
            Err(WireError::Field("UTF-8"))
        ));
        assert!(matches!(
            screen_body(b"[]"),
            Err(WireError::Field("record"))
        ));
        for (frame, chunk_len) in [(load(), 4), (ack().control("guest_ready", 2), 0)] {
            let mut body = serde_json::to_vec(&frame).unwrap();
            body.resize(MAX_METADATA_BYTES + chunk_len, b' ');
            assert_eq!(screen_body(&body).unwrap(), frame);
            body.push(b' ');
            assert!(matches!(screen_body(&body), Err(WireError::Oversize)));
        }
        let mut first = load();
        first["chunk"] = json!("A".repeat(MAX_ENCODED_CHUNK + 1));
        assert!(matches!(screen(&first), Err(WireError::Field("chunk"))));
        for digest in ["00".repeat(31), "AB".repeat(32)] {
            let mut ready = ack().control("guest_ready", 2);
            ready["digest"] = json!(digest);
            assert!(matches!(screen(&ready), Err(WireError::Field("digest"))));
        }
    }

    #[test]
    fn write_run_selects_only_the_manifest_bus() {
        let mut manifest = v1_manifest();
        for (contract, bus) in [
            (crate::ELASTOS_BUS_V1_CONTRACT, 1),
            (crate::ELASTOS_BUS_V2_CONTRACT, 2),
        ] {
            manifest.bus_contract = Some(contract.into());
            let mut frames = Vec::new();
            ack().write_run(&mut frames, 1, &manifest).unwrap();
            let run = read_frame(&mut frames.as_slice()).unwrap().unwrap();
            assert_eq!(ack().run_bus(&run, 1).unwrap(), bus);
        }
        for chunks in [0, MAX_TOTAL_BYTES + 1] {
            let mut frames = Vec::new();
            assert!(matches!(
                ack().write_run(&mut frames, chunks, &manifest),
                Err(WireError::Field("chunks"))
            ));
            assert!(frames.is_empty());
        }
        for contract in [None, Some("unknown".into())] {
            manifest.bus_contract = contract;
            let mut frames = Vec::new();
            assert!(matches!(
                ack().write_run(&mut frames, 1, &manifest),
                Err(WireError::Field("bus"))
            ));
            assert!(frames.is_empty());
        }
    }

    fn reply(seq: u64, event: Event) -> Vec<u8> {
        let mut frame = Vec::new();
        ack().write_event(&mut frame, seq, event).unwrap();
        read_frame(&mut frame.as_slice()).unwrap().unwrap()
    }

    #[test]
    fn home_accepts_return_only_after_ready_and_closes_on_error() {
        let start = || ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        let ready = reply(2, Event::GuestReady);
        let returned = reply(3, Event::Ended(Outcome::Returned));
        let mut home = start();
        assert_eq!(home.receive(&ready).unwrap(), Event::GuestReady);
        assert_eq!(
            home.receive(&returned).unwrap(),
            Event::Ended(Outcome::Returned)
        );
        assert!(home.receive(&returned).is_err());
        assert!(home.write_stop(&mut Vec::new()).is_err());

        let mut early = start();
        assert!(early.receive(&returned).is_err());
        assert!(early.receive(&ready).is_err());
        let mut replay = start();
        replay.receive(&ready).unwrap();
        assert!(replay.receive(&ready).is_err());
        assert!(replay.receive(&returned).is_err());
    }

    #[test]
    fn home_requires_a_stop_for_stop_deadline() {
        let start = || ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        let end = reply(2, Event::Ended(Outcome::StopDeadline));
        let mut home = start();
        assert!(matches!(
            home.receive(&end),
            Err(WireError::Field("unsolicited stop"))
        ));
        assert!(home.receive(&reply(2, Event::GuestReady)).is_err());
        let mut stopped = start();
        stopped.write_stop(&mut Vec::new()).unwrap();
        assert_eq!(
            stopped.receive(&end).unwrap(),
            Event::Ended(Outcome::StopDeadline)
        );
    }

    #[test]
    fn home_refuses_its_own_frames_even_at_the_expected_sequence() {
        let mut frames = Vec::new();
        let mut home = ack().write_run(&mut frames, 1, &v1_manifest()).unwrap();
        home.write_stop(&mut frames).unwrap();
        let mut input = frames.as_slice();
        let run = read_frame(&mut input).unwrap().unwrap();
        let stop = read_frame(&mut input).unwrap().unwrap();
        assert!(matches!(home.receive(&run), Err(WireError::Json(_))));
        let ready = reply(2, Event::GuestReady);
        assert!(home.receive(&ready).is_err());
        let mut other = ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        other.receive(&ready).unwrap();
        assert!(matches!(other.receive(&stop), Err(WireError::Json(_))));
        assert!(other
            .receive(&reply(3, Event::Ended(Outcome::Returned)))
            .is_err());
    }

    #[test]
    fn write_run_selects_bus_v2_and_refuses_unknown_contracts_before_writing() {
        let mut manifest = v1_manifest();
        manifest.bus_contract = Some(crate::ELASTOS_BUS_V2_CONTRACT.into());
        let mut frames = Vec::new();
        ack().write_run(&mut frames, 1, &manifest).unwrap();
        let run = read_frame(&mut frames.as_slice()).unwrap().unwrap();
        assert_eq!(ack().run_bus(&run, 1).unwrap(), 2);

        for contract in [Some("unknown".into()), None] {
            manifest.bus_contract = contract;
            frames.clear();
            assert!(matches!(
                ack().write_run(&mut frames, 1, &manifest),
                Err(WireError::Field("bus"))
            ));
            assert!(frames.is_empty());
        }
    }

    #[test]
    fn control_records_enforce_bus_and_sequence_bounds() {
        let ack = ack();
        let mut run = ack.control("run", 2);
        for bus in [0, 3] {
            run["bus"] = json!(bus);
            assert!(matches!(screen(&run), Err(WireError::Field("run"))));
        }
        // With total = 2, Home can send one or two Load chunks.
        for (op, first, last) in [
            ("run", 2, 3),
            ("stop", 3, 4),
            ("guest_ready", 2, 2),
            ("ended", 2, 3),
        ] {
            let mut record = ack.control(op, first);
            match op {
                "run" => record["bus"] = json!(1),
                "ended" => record["outcome"] = json!("trapped"),
                _ => {}
            }
            for seq in [first - 1, first, last, last + 1] {
                record["seq"] = json!(seq);
                assert_eq!(
                    screen(&record).is_ok(),
                    (first..=last).contains(&seq),
                    "{record}"
                );
            }
        }
    }

    #[test]
    fn returned_requires_guest_ready() {
        let mut home = ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        let mut end = ack().control("ended", 2);
        end["outcome"] = json!("returned");
        assert!(matches!(
            home.receive(&serde_json::to_vec(&end).unwrap()),
            Err(WireError::Field("ended"))
        ));
    }

    #[test]
    fn home_refuses_its_own_controls_at_the_expected_reply_sequence() {
        let mut frames = Vec::new();
        let mut home = ack().write_run(&mut frames, 1, &v1_manifest()).unwrap();
        home.write_stop(&mut frames).unwrap();
        let mut frames = frames.as_slice();
        let run = read_frame(&mut frames).unwrap().unwrap();
        let stop = read_frame(&mut frames).unwrap().unwrap();
        assert!(home.receive(&run).is_err());

        let mut home = ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        let ready = serde_json::to_vec(&ack().control("guest_ready", 2)).unwrap();
        assert_eq!(home.receive(&ready).unwrap(), Event::GuestReady);
        assert!(home.receive(&stop).is_err());
    }

    #[test]
    fn home_binds_run_stop_and_terminal_replies() {
        let manifest = v1_manifest();
        let mut frames = Vec::new();
        let mut home = ack().write_run(&mut frames, 2, &manifest).unwrap();
        home.write_stop(&mut frames).unwrap();
        assert!(home.write_stop(&mut frames).is_err());
        let mut input = frames.as_slice();
        let run = read_frame(&mut input).unwrap().unwrap();
        assert_eq!(ack().run_bus(&run, 2).unwrap(), 1);
        assert!(ack().run_bus(&run, 1).is_err());
        let stop = read_frame(&mut input).unwrap().unwrap();
        assert_eq!(screen_body(&stop).unwrap(), ack().control("stop", 4));
        let mut end = ack().control("ended", 2);
        end["outcome"] = json!("stopped");
        let body = serde_json::to_vec(&end).unwrap();
        assert_eq!(home.receive(&body).unwrap(), Event::Ended(Outcome::Stopped));
        assert!(home.receive(&body).is_err());
        let mut fresh = ack().write_run(&mut frames, 2, &manifest).unwrap();
        assert!(fresh.receive(&body).is_err());
    }

    struct BrokenPipe;

    impl Write for BrokenPipe {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn home_drains_ended_after_write_stop_broken_pipe() {
        let start = || ack().write_run(&mut Vec::new(), 1, &v1_manifest()).unwrap();
        let ready = reply(2, Event::GuestReady);
        let returned = reply(3, Event::Ended(Outcome::Returned));

        let mut home = start();
        home.receive(&ready).unwrap();
        assert!(matches!(
            home.write_stop(&mut BrokenPipe),
            Err(WireError::Io(err)) if err.kind() == io::ErrorKind::BrokenPipe
        ));
        assert_eq!(
            home.receive(&returned).unwrap(),
            Event::Ended(Outcome::Returned)
        );
        assert!(matches!(
            home.write_stop(&mut Vec::new()),
            Err(WireError::Field("ended"))
        ));

        let mut before_ready = start();
        assert!(matches!(
            before_ready.write_stop(&mut BrokenPipe),
            Err(WireError::Io(err)) if err.kind() == io::ErrorKind::BrokenPipe
        ));
        assert_eq!(before_ready.receive(&ready).unwrap(), Event::GuestReady);
        assert_eq!(
            before_ready.receive(&returned).unwrap(),
            Event::Ended(Outcome::Returned)
        );
    }

    #[test]
    fn stop_write_error_keeps_the_next_reply() {
        let mut home = ack().write_run(&mut Vec::new(), 2, &v1_manifest()).unwrap();
        let error = home.write_stop(&mut BrokenWrite).unwrap_err();
        assert!(
            matches!(error, WireError::Io(ref io) if io.kind() == io::ErrorKind::BrokenPipe),
            "stop write must report the I/O error, got {error:?}"
        );
        let ready = serde_json::to_vec(&ack().control("guest_ready", 2)).unwrap();
        assert_eq!(home.receive(&ready).unwrap(), Event::GuestReady);
        let mut end = ack().control("ended", 3);
        end["outcome"] = json!("returned");
        assert_eq!(
            home.receive(&serde_json::to_vec(&end).unwrap()).unwrap(),
            Event::Ended(Outcome::Returned)
        );
        let mut output = Vec::new();
        assert!(matches!(
            home.write_stop(&mut output),
            Err(WireError::Field("ended"))
        ));
        assert!(output.is_empty());
    }

    struct BrokenWrite;

    impl Write for BrokenWrite {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "worker exited"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn oversize_header_is_refused_before_allocation() {
        let observed = Cell::new(None);
        let result = read_frame_with(&mut (65_537_u32.to_be_bytes()).as_slice(), |len| {
            observed.set(Some(len));
            vec![0; len]
        });
        assert_eq!(observed.get(), None, "oversize header reached allocation");
        assert!(matches!(result, Err(WireError::Oversize)));
    }

    #[test]
    fn length_boundaries_and_truncated_frames() {
        assert_eq!(body_length(1_u32.to_be_bytes()).unwrap(), 1);
        assert_eq!(body_length(65_536_u32.to_be_bytes()).unwrap(), 65_536);
        let fail_allocate = |_| panic!("invalid header allocated");
        assert!(matches!(
            read_frame_with(&mut [0; 4].as_slice(), fail_allocate),
            Err(WireError::Empty)
        ));
        assert!(matches!(
            read_frame_with(&mut [255; 4].as_slice(), fail_allocate),
            Err(WireError::Oversize)
        ));
        assert!(read_frame(&mut &[][..]).unwrap().is_none());
        for mut bytes in [&b"L"[..], &[0, 0, 0, 2, b'a'][..]] {
            assert!(matches!(
                read_frame(&mut bytes),
                Err(WireError::Io(err)) if err.kind() == io::ErrorKind::UnexpectedEof
            ));
        }
    }

    #[test]
    fn encoder_checks_before_writing_and_keeps_frame_boundaries() {
        let mut output = Vec::new();
        let mut invalid = loaded();
        invalid["digest"] = json!("00");
        assert!(write_frame(&mut output, &serde_json::to_vec(&invalid).unwrap()).is_err());
        assert!(output.is_empty());
        let bodies = [load(), loaded()].map(|value| serde_json::to_vec(&value).unwrap());
        for body in &bodies {
            write_frame(&mut output, body).unwrap();
        }
        let mut input = output.as_slice();
        for body in bodies {
            assert_eq!(read_frame(&mut input).unwrap(), Some(body));
        }
        assert!(read_frame(&mut input).unwrap().is_none());
    }

    #[test]
    fn closed_records_reject_unknown_missing_and_wrong_type_fields() {
        for (key, item) in [
            ("v", json!(2)),
            ("op", json!("ready")),
            ("activation", json!("has space")),
            ("activation", json!("")),
            ("activation", json!("a".repeat(129))),
            ("generation", json!("1")),
            ("seq", json!(0)),
            ("index", json!(-1)),
            ("total", json!(8 * 1024 * 1024 + 1)),
            ("total", json!(0)),
            ("chunk", json!(["YQ=="])),
            ("chunk", json!("")),
            ("admitted", Value::Null),
            ("admitted", json!({"digest": 1})),
            ("admitted", json!({"digest": "AB".repeat(32)})),
            (
                "admitted",
                json!({"digest": "01".repeat(32), "extra": true}),
            ),
            ("digest", json!("01".repeat(32))),
        ] {
            let mut value = load();
            value[key] = item;
            assert!(screen(&value).is_err(), "{key}: {value}");
        }
        for key in load().as_object().unwrap().keys() {
            let mut value = load();
            value.as_object_mut().unwrap().remove(key);
            assert!(screen(&value).is_err(), "{key}: {value}");
        }
        let mut next = load();
        next["index"] = json!(1);
        next["seq"] = json!(2);
        assert!(screen(&next).is_err());
        next.as_object_mut().unwrap().remove("admitted");
        assert_eq!(screen(&next).unwrap(), next);
        assert_eq!(screen(&loaded()).unwrap(), loaded());
        let mut wrong_ack = loaded();
        wrong_ack["seq"] = json!(2);
        assert!(screen(&wrong_ack).is_err());
        wrong_ack = loaded();
        wrong_ack["chunk"] = json!("YQ==");
        assert!(screen(&wrong_ack).is_err());
    }

    #[test]
    fn screening_refuses_duplicates_depth_and_invalid_json() {
        for bytes in [
            br#"{"v":1,"\u0076":1}"#.as_slice(),
            br#"{"admitted":{"digest":"a","\u0064igest":"b"}}"#.as_slice(),
        ] {
            let error = screen_body(bytes).unwrap_err();
            assert!(error.to_string().contains("duplicate"), "{error}");
        }
        let nesting = |arrays| format!("{}0{}", "[".repeat(arrays), "]".repeat(arrays));
        assert!(screen_json(nesting(31).as_bytes()).is_ok());
        let error = screen_json(nesting(32).as_bytes()).unwrap_err();
        assert!(error.to_string().contains("depth 32"), "{error}");
        for bytes in [
            b"{\"v\":1,}".as_slice(),
            b"{}{}".as_slice(),
            b"{\"v\":\"\xff\"}",
        ] {
            assert!(screen_body(bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn typed_load_round_trips_at_the_chunk_limit() {
        let record = Load {
            activation: "\\\"".repeat(64),
            generation: u64::MAX,
            seq: 1,
            index: 0,
            total: MAX_TOTAL_BYTES,
            chunk: vec![0xff; MAX_CHUNK_BYTES],
            admitted: Some(Admitted { digest: [0xab; 32] }),
        };
        let mut output = Vec::new();
        record.write(&mut output).unwrap();
        let body = read_frame(&mut output.as_slice()).unwrap().unwrap();
        assert_eq!(Load::decode(&body).unwrap(), record);
        assert!(Loaded::decode(&body).is_err());
    }

    #[test]
    fn typed_load_checks_canonical_base64_and_decoded_size() {
        for chunk in [
            "YQ".to_owned(),               // missing padding
            "YR==".to_owned(),             // nonzero trailing bits
            "_A==".to_owned(),             // nonstandard alphabet
            "A".repeat(MAX_ENCODED_CHUNK), // 32 KiB + 1 decoded bytes
        ] {
            let mut value = load();
            value["chunk"] = json!(chunk);
            let body = serde_json::to_vec(&value).unwrap();
            assert!(screen_body(&body).is_ok());
            assert!(matches!(
                Load::decode(&body),
                Err(WireError::Field("chunk"))
            ));
        }

        let body = serde_json::to_vec(&loaded()).unwrap();
        let ack = Loaded::decode(&body).unwrap();
        assert!(Load::decode(&body).is_err());
        let mut output = Vec::new();
        ack.write(&mut output).unwrap();
        let body = read_frame(&mut output.as_slice()).unwrap().unwrap();
        assert_eq!(Loaded::decode(&body).unwrap(), ack);
    }

    #[test]
    fn maximum_index_zero_fits_with_escaped_activation() {
        let mut record = load();
        record["activation"] = json!("\\\"".repeat(64));
        record["generation"] = json!(u64::MAX);
        record["total"] = json!(MAX_TOTAL_BYTES);
        record["chunk"] = json!(format!("{}AAA=", "A".repeat(43_688)));
        let body = serde_json::to_vec(&record).unwrap();
        assert_eq!(MAX_ENCODED_CHUNK, 43_692);
        assert!(body.len() - MAX_ENCODED_CHUNK <= MAX_METADATA_BYTES);
        let mut frame = Vec::new();
        write_frame(&mut frame, &body).unwrap();
        assert_eq!(
            screen_body(&read_frame(&mut frame.as_slice()).unwrap().unwrap()).unwrap(),
            record
        );
        let mut padded = body;
        padded.extend(std::iter::repeat_n(b' ', MAX_METADATA_BYTES));
        assert!(matches!(screen_body(&padded), Err(WireError::Oversize)));
    }
}
