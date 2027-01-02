//! Framed JSON shared by the two ends of the admitted-load stream.
//! Callers own deadlines and stream state. Typed records own decoded chunks.

use std::collections::HashSet;
use std::fmt;
use std::io::{self, Read, Write};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use thiserror::Error;

pub mod app;

pub const MAX_FRAME_BODY: usize = 64 * 1024;
pub const MAX_CHUNK_BYTES: usize = 32 * 1024;
/// The largest app.
pub const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
/// The largest load: a compiled program, or an app with all its parts.
pub const MAX_LOAD_BYTES: u64 = app::MAX_MESSAGE as u64;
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
        "load" => &["index", "chunk", "admitted", "large"],
        "loaded" | "stop" | "guest_ready" => &["digest"],
        "answer" => &["digest", "part"],
        "compile" => &["digest", "bus"],
        "run" => &["digest", "bus", "calls", "app", "engine"],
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
    // A load beyond the limit of one app says so.
    let large = op != "load" || fields.get("large") == Some(&Value::Bool(true));
    let limit = if large {
        MAX_LOAD_BYTES
    } else {
        MAX_TOTAL_BYTES
    };
    if !(1..=limit).contains(&total) {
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
                "run" => {
                    let bus = number(fields, "bus")?;
                    // `calls` is present only when Home answers this app's calls.
                    let calls = matches!(fields.get("calls"), None | Some(Value::Bool(true)));
                    if !(2..=total + 1).contains(&seq) || !matches!(bus, 1 | 2) || !calls {
                        return Err(WireError::Field("run"));
                    }
                    // Both or neither, and only for an app that has calls.
                    let app = fields.contains_key("app");
                    if app != fields.contains_key("engine")
                        || (app && !fields.contains_key("calls"))
                    {
                        return Err(WireError::Field("run"));
                    }
                }
                "compile" => {
                    let bus = number(fields, "bus")?;
                    if !(2..=total + 1).contains(&seq) || !matches!(bus, 1 | 2) {
                        return Err(WireError::Field("compile"));
                    }
                }
                "answer" => {
                    let part = matches!(fields.get("part"), None | Some(Value::Bool(true)));
                    if !(2..=total + 1).contains(&seq) || !part {
                        return Err(WireError::Field("answer"));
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
        if self.total > MAX_TOTAL_BYTES {
            record["large"] = true.into();
        }
        write_frame(output, &serde_json::to_vec(&record)?)
    }
}

/// Which app a compiled program was made from, and by which engine with which
/// settings. It goes with the program, and Home says it again in Run.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MadeFor {
    /// The SHA-256 of the app's own bytes.
    pub app: String,
    pub engine: String,
}

/// What Home asks of a worker that holds a load.
#[derive(Debug, PartialEq, Eq)]
pub enum Order {
    /// Compile the loaded app, answer with the program and end.
    Compile { bus: u64 },
    /// Run what was loaded. With calls it is a compiled program, made for this.
    Run { bus: u64, app: Option<MadeFor> },
    /// Compile the loaded program and answer questions with it until Home closes
    /// the pipe. It is the program of a WebSpace, which imports nothing, or with
    /// `part` one that describes itself and may ask Home back. See
    /// [`app::FromAnswerer`].
    Answer { part: bool },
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

    /// The bus of a Run, and whether Home answers this app's calls.
    pub fn run_mode(&self, body: &[u8], chunks: u64) -> Result<(u64, bool), WireError> {
        let fields = record(body, "run")?;
        self.check(&fields, chunks.saturating_add(1))?;
        Ok((number(&fields, "bus")?, fields.contains_key("calls")))
    }

    /// Home's one order for this load.
    pub fn order(&self, body: &[u8], chunks: u64) -> Result<Order, WireError> {
        let order = self.read_order(body, chunks)?;
        // What runs uncompiled is one app and nothing beside it.
        let bare = matches!(order, Order::Run { app: None, .. } | Order::Answer { .. });
        if self.total > MAX_TOTAL_BYTES && bare {
            return Err(WireError::Field("total"));
        }
        Ok(order)
    }

    fn read_order(&self, body: &[u8], chunks: u64) -> Result<Order, WireError> {
        if let Ok(fields) = record(body, "compile") {
            self.check(&fields, chunks.saturating_add(1))?;
            let bus = number(&fields, "bus")?;
            return Ok(Order::Compile { bus });
        }
        if let Ok(fields) = record(body, "answer") {
            self.check(&fields, chunks.saturating_add(1))?;
            let part = fields.contains_key("part");
            return Ok(Order::Answer { part });
        }
        let (bus, calls) = self.run_mode(body, chunks)?;
        let fields = record(body, "run")?;
        let app = match (fields.get("app"), calls) {
            (Some(_), _) => Some(MadeFor {
                app: string(&fields, "app")?.to_owned(),
                engine: string(&fields, "engine")?.to_owned(),
            }),
            // An app's own worker does not compile.
            (None, true) => return Err(WireError::Field("app")),
            (None, false) => None,
        };
        Ok(Order::Run { bus, app })
    }

    /// The worker's answer that no compiler takes this app.
    pub fn check_rejected(&self, body: &[u8]) -> Result<(), WireError> {
        let fields = record(body, "ended")?;
        self.check(&fields, 2)?;
        if string(&fields, "outcome")? != "trapped" {
            return Err(WireError::Field("outcome"));
        }
        Ok(())
    }

    pub fn check_stop(&self, body: &[u8], chunks: u64) -> Result<(), WireError> {
        self.check(&record(body, "stop")?, chunks.saturating_add(2))
    }

    /// Home consumes the checked acknowledgement once, after the last Load.
    pub fn write_run(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
    ) -> Result<HomeRun, WireError> {
        self.write_run_mode(output, chunks, manifest, false)
    }

    /// Home's order to compile the app it loaded.
    pub fn write_compile(
        &self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
    ) -> Result<(), WireError> {
        let mut order = self.control("compile", chunks + 1);
        order["bus"] = run_bus_of(manifest)?.into();
        write_frame(output, &serde_json::to_vec(&order)?)
    }

    /// Home's order to answer questions with the program it loaded.
    pub fn write_answer(
        &self,
        output: &mut impl Write,
        chunks: u64,
        part: bool,
    ) -> Result<(), WireError> {
        let mut order = self.control("answer", chunks + 1);
        if part {
            order["part"] = true.into();
        }
        write_frame(output, &serde_json::to_vec(&order)?)
    }

    /// The worker's word that it answers questions with this program now.
    pub fn check_answers(&self, body: &[u8]) -> Result<(), WireError> {
        self.check(&record(body, "guest_ready")?, 2)
    }

    /// Runs the compiled program that was loaded, for the app it was made for.
    pub fn write_app_run(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
        made: &MadeFor,
    ) -> Result<HomeRun, WireError> {
        self.write_order(output, chunks, manifest, true, Some(made))
    }

    /// `calls` tells the worker to link the whole bus and send its calls here.
    pub fn write_run_mode(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
        calls: bool,
    ) -> Result<HomeRun, WireError> {
        self.write_order(output, chunks, manifest, calls, None)
    }

    fn write_order(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
        calls: bool,
        made: Option<&MadeFor>,
    ) -> Result<HomeRun, WireError> {
        if !(1..=MAX_TOTAL_BYTES).contains(&chunks) {
            return Err(WireError::Field("chunks"));
        }
        let mut run = self.control("run", chunks + 1);
        run["bus"] = run_bus_of(manifest)?.into();
        if calls {
            run["calls"] = true.into();
        }
        if let Some(made) = made {
            run["app"] = made.app.as_str().into();
            run["engine"] = made.engine.as_str().into();
        }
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

/// 1 is Bus v1, for apps of ElastOS 2.0.2. 2 is an app that names its
/// interface packages.
fn run_bus_of(manifest: &crate::CapsuleManifest) -> Result<u64, WireError> {
    match manifest.bus_contract.as_deref() {
        Some(crate::ELASTOS_BUS_V1_CONTRACT) => Ok(1),
        None if manifest.uses_bounded_bus() => Ok(2),
        _ => Err(WireError::Field("bus")),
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

/// A buffered Stop authorizes a stop reply only after the pipe write succeeds.
pub struct PendingStop<'a>(&'a mut HomeRun);

impl PendingStop<'_> {
    pub fn sent(self) {
        self.0.stop_seq = None;
    }
}

impl HomeRun {
    pub fn write_stop(&mut self, output: &mut impl Write) -> Result<(), WireError> {
        self.prepare_stop(output)?.sent();
        Ok(())
    }

    pub fn prepare_stop(&mut self, output: &mut impl Write) -> Result<PendingStop<'_>, WireError> {
        let seq = self.stop_seq.ok_or(WireError::Field("stop"))?;
        // A failed write leaves the next reply in place so Home can drain it.
        if self.next.is_none() {
            return Err(WireError::Field("ended"));
        }
        let stop = self.loaded.control("stop", seq);
        write_frame(output, &serde_json::to_vec(&stop)?)?;
        Ok(PendingStop(self))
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
    fn screen_control_sequences_and_fields() {
        // total = 2 permits one or two chunks. Exercise both ends of each
        // interval and reject its neighbours independently of HomeRun.
        for (op, extra, first, last) in [
            ("run", json!({"bus": 1}), 2, 3),
            ("run", json!({"bus": 2}), 2, 3),
            ("answer", json!({}), 2, 3),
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

    /// The order names the load it is for, and only a bare program answers.
    #[test]
    fn an_order_to_answer_is_for_this_load_only() {
        let order = |loaded: &Loaded, chunks| {
            let mut frame = Vec::new();
            loaded.write_answer(&mut frame, chunks, false).unwrap();
            frame.split_off(4)
        };
        let space = Order::Answer { part: false };
        assert_eq!(ack().order(&order(&ack(), 1), 1).unwrap(), space);
        let mut part = Vec::new();
        ack().write_answer(&mut part, 1, true).unwrap();
        let asked = ack().order(&part[4..], 1).unwrap();
        assert_eq!(asked, Order::Answer { part: true });
        let mut odd: Value = serde_json::from_slice(&part[4..]).unwrap();
        odd["part"] = json!(false);
        assert!(screen(&odd).is_err(), "a part is said in one way");
        assert!(ack().order(&order(&ack(), 1), 2).is_err(), "another number");
        let other = Loaded {
            digest: [2; 32],
            ..ack()
        };
        assert!(
            ack().order(&order(&other, 1), 1).is_err(),
            "another program"
        );
        let large = Loaded {
            total: MAX_TOTAL_BYTES + 1,
            ..ack()
        };
        assert!(large.order(&order(&large, 1), 1).is_err(), "too large");

        let mut said = Vec::new();
        ack().write_event(&mut said, 2, Event::GuestReady).unwrap();
        ack().check_answers(&said[4..]).unwrap();
        assert!(other.check_answers(&said[4..]).is_err());
        let mut ended = Vec::new();
        let end = Event::Ended(Outcome::Trapped);
        ack().write_event(&mut ended, 2, end).unwrap();
        assert!(ack().check_answers(&ended[4..]).is_err());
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
        for (each, bus) in [(manifest.clone(), 1), (v2_manifest_for_orders(), 2)] {
            manifest = each;
            let mut frames = Vec::new();
            ack().write_run(&mut frames, 1, &manifest).unwrap();
            let run = read_frame(&mut frames.as_slice()).unwrap().unwrap();
            assert_eq!(ack().run_mode(&run, 1).unwrap().0, bus);
        }
        for chunks in [0, MAX_TOTAL_BYTES + 1] {
            let mut frames = Vec::new();
            assert!(matches!(
                ack().write_run(&mut frames, chunks, &manifest),
                Err(WireError::Field("chunks"))
            ));
            assert!(frames.is_empty());
        }
        manifest.wit_interfaces.clear();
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
        let mut manifest = v2_manifest_for_orders();
        let mut frames = Vec::new();
        for calls in [true, false] {
            frames.clear();
            ack()
                .write_run_mode(&mut frames, 1, &manifest, calls)
                .unwrap();
            let run = read_frame(&mut frames.as_slice()).unwrap().unwrap();
            assert_eq!(ack().run_mode(&run, 1).unwrap().0, 2);
        }

        manifest.wit_interfaces.clear();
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
        assert_eq!(ack().run_mode(&run, 2).unwrap().0, 1);
        assert!(ack().run_mode(&run, 1).is_err());
        let stop = read_frame(&mut input).unwrap().unwrap();
        assert_eq!(screen_body(&stop).unwrap(), ack().control("stop", 4));
        ack().check_stop(&stop, 2).unwrap();
        assert!(ack().check_stop(&run, 2).is_err());
        assert!(ack().check_stop(&stop, 1).is_err());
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

    #[test]
    fn an_app_runs_only_from_a_program_that_names_its_app() {
        let manifest = v2_manifest_for_orders();
        let made = MadeFor {
            app: "a".repeat(64),
            engine: "0123456789abcdef".into(),
        };
        let order = |write: &dyn Fn(&mut Vec<u8>)| {
            let mut frames = Vec::new();
            write(&mut frames);
            let body = read_frame(&mut frames.as_slice()).unwrap().unwrap();
            (ack().order(&body, 1), body)
        };
        let (compile, _) = order(&|out| ack().write_compile(out, 1, &manifest).unwrap());
        assert_eq!(compile.unwrap(), Order::Compile { bus: 2 });
        let (run, body) = order(&|out| {
            ack().write_app_run(out, 1, &manifest, &made).unwrap();
        });
        let app = Some(made);
        assert_eq!(run.unwrap(), Order::Run { bus: 2, app });
        for gone in [&["app"][..], &["engine"], &["app", "engine"], &["calls"]] {
            let mut record: Value = serde_json::from_slice(&body).unwrap();
            for key in gone {
                record.as_object_mut().unwrap().remove(*key);
            }
            let body = serde_json::to_vec(&record).unwrap();
            assert!(ack().order(&body, 1).is_err(), "without {gone:?}");
        }
        // A program may be larger than the largest app. A bare app may not.
        let large = || Loaded {
            total: MAX_TOTAL_BYTES + 1,
            ..ack()
        };
        let mut frames = Vec::new();
        large().write_run(&mut frames, 1, &manifest).unwrap();
        let body = read_frame(&mut frames.as_slice()).unwrap().unwrap();
        assert!(large().order(&body, 1).is_err());
    }

    fn v2_manifest_for_orders() -> crate::CapsuleManifest {
        let mut manifest = v1_manifest();
        crate::name_app_interfaces(&mut manifest);
        manifest
    }
}
