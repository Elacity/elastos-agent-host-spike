//! Structural Bus records. The session owns direction, version and sequence.
use super::*;
use serde::{Deserialize, Serialize};

mod session;
pub use session::{BusSession, Message, Outbound};

pub const MAX_PAYLOAD: usize = 1024 * 1024;
const MAX_ERROR_TEXT: usize = 1024;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Call {
    Context {},
    Request {
        resource: String,
        action: String,
        reason: String,
    },
    Invoke {
        resource: String,
        operation: String,
        grant: String,
        body: std::collections::BTreeMap<String, Value>,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Denied,
    NotFound,
    Invalid,
    Unavailable,
    Timeout,
    Conflict,
    Internal,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Context {
        #[serde(deserialize_with = "Option::deserialize")]
        principal: Option<String>,
        capsule: String,
        session: String,
        #[serde(deserialize_with = "Option::deserialize")]
        device: Option<String>,
        #[serde(deserialize_with = "Option::deserialize")]
        cid: Option<String>,
    },
    Grant {
        handle: String,
        #[serde(deserialize_with = "Option::deserialize")]
        expires_at_ms: Option<u64>,
    },
    Result {
        status: String,
        body: std::collections::BTreeMap<String, Value>,
        #[serde(deserialize_with = "Option::deserialize")]
        audit: Option<String>,
    },
    Error {
        #[serde(deserialize_with = "code_string")]
        code: Code,
        message: String,
    },
}

fn code_string<'de, D: de::Deserializer<'de>>(d: D) -> Result<Code, D::Error> {
    use serde::de::IntoDeserializer;
    Code::deserialize(String::deserialize(d)?.into_deserializer())
}

#[derive(Debug, PartialEq)]
pub enum Payload {
    Call(Call),
    Reply(Reply),
    Event(Vec<u8>),
}

struct Bounded(Vec<u8>);

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PAYLOAD - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(value: impl Serialize) -> Result<Vec<u8>, WireError> {
    let mut out = Bounded(Vec::new());
    serde_json::to_writer(&mut out, &value)?;
    screen_json(&out.0)?;
    Ok(out.0)
}

impl Call {
    /// Check the complete wire payload before committing a call to a session.
    pub fn validate(&self) -> Result<(), WireError> {
        encode(self).map(drop)
    }
}

impl Payload {
    fn check(&self) -> Result<(), WireError> {
        match self {
            Self::Reply(Reply::Error { message, .. }) if message.len() > MAX_ERROR_TEXT => {
                Err(WireError::Oversize)
            }
            Self::Event(bytes) if bytes.len() > MAX_CHUNK_BYTES => Err(WireError::Oversize),
            _ => Ok(()),
        }
    }

    /// Finish screening the logical record before offering its first part.
    pub fn parts(&self, id: u64) -> Result<impl Iterator<Item = Part>, WireError> {
        if id == 0 {
            return Err(WireError::Field("id"));
        }
        self.check()?;
        let (op, bytes) = match self {
            Self::Call(call) => ("call", encode(call)?),
            Self::Reply(reply) => ("reply", encode(reply)?),
            Self::Event(bytes) => ("event", bytes.clone()),
        };
        let size = bytes.len();
        let count = size.div_ceil(MAX_CHUNK_BYTES).max(1);
        Ok((0..count).map(move |index| {
            let start = index * MAX_CHUNK_BYTES;
            Part {
                op,
                id,
                index,
                size,
                chunk: bytes[start..size.min(start + MAX_CHUNK_BYTES)].to_vec(),
            }
        }))
    }
}

#[derive(Debug, PartialEq)]
pub struct Part {
    op: &'static str,
    id: u64,
    index: usize,
    size: usize,
    chunk: Vec<u8>,
}

pub(super) fn screen(fields: &Map<String, Value>, len: usize) -> Result<Part, WireError> {
    let chunk = string(fields, "chunk")?;
    if len - chunk.len() > MAX_METADATA_BYTES || chunk.len() > MAX_ENCODED_CHUNK {
        return Err(WireError::Oversize);
    }
    let op = match string(fields, "op")? {
        "call" => "call",
        "reply" => "reply",
        "event" => "event",
        _ => return Err(WireError::Field("op")),
    };
    let event = op == "event";
    let id = number(fields, "id")?;
    let size = number(fields, "size")?;
    let limit = if event { MAX_CHUNK_BYTES } else { MAX_PAYLOAD };
    if size > limit as u64 || (size == 0 && !event) {
        return Err(WireError::Field("size"));
    }
    let index = number(fields, "index")?;
    if index >= size.div_ceil(MAX_CHUNK_BYTES as u64).max(1) || id == 0 {
        return Err(WireError::Field("part"));
    }
    let expected = (size as usize - index as usize * MAX_CHUNK_BYTES).min(MAX_CHUNK_BYTES);
    if chunk.len() != expected.div_ceil(3) * 4 {
        return Err(WireError::Field("chunk"));
    }
    let chunk = STANDARD
        .decode(chunk)
        .map_err(|_| WireError::Field("chunk"))?;
    if chunk.len() != expected {
        return Err(WireError::Field("chunk"));
    }
    Ok(Part {
        op,
        id,
        index: index as usize,
        size: size as usize,
        chunk,
    })
}

impl Part {
    pub fn decode(loaded: &Loaded, seq: u64, body: &[u8]) -> Result<Self, WireError> {
        let (value, part) = screen_record(body)?;
        loaded.check(value.as_object().ok_or(WireError::Field("record"))?, seq)?;
        part.ok_or(WireError::Field("op"))
    }

    pub fn write(&self, loaded: &Loaded, seq: u64, out: &mut impl Write) -> Result<(), WireError> {
        if loaded.activation.len() > 128 {
            return Err(WireError::Field("activation"));
        }
        let mut record = loaded.control(self.op, seq);
        record["id"] = self.id.into();
        record["index"] = self.index.into();
        record["size"] = self.size.into();
        record["chunk"] = STANDARD.encode(&self.chunk).into();
        write_frame(out, &serde_json::to_vec(&record)?)
    }
}

/// One direction of one Loaded stream. Taking the partial record first
/// releases its entire reservation on any error, including a malformed frame.
pub struct Assembly<'a> {
    loaded: &'a Loaded,
    pending: Option<Part>,
}

impl<'a> Assembly<'a> {
    pub fn new(loaded: &'a Loaded) -> Self {
        Self {
            loaded,
            pending: None,
        }
    }

    pub fn push(&mut self, seq: u64, body: &[u8]) -> Result<Option<(u64, Payload)>, WireError> {
        let part = Part::decode(self.loaded, seq, body).inspect_err(|_| self.pending = None)?;
        Self::assemble(&mut self.pending, part)
    }

    fn assemble(
        pending: &mut Option<Part>,
        part: Part,
    ) -> Result<Option<(u64, Payload)>, WireError> {
        let mut whole = match pending.take() {
            None if part.index == 0 => part,
            Some(mut prev)
                if (prev.op, prev.id, prev.size, prev.index + 1)
                    == (part.op, part.id, part.size, part.index) =>
            {
                prev.chunk.extend_from_slice(&part.chunk);
                prev.index = part.index;
                prev
            }
            _ => return Err(WireError::Field("assembly")),
        };
        if whole.chunk.len() < whole.size {
            if whole.index == 0 {
                whole
                    .chunk
                    .try_reserve_exact(whole.size - whole.chunk.len())
                    .map_err(|_| WireError::Oversize)?;
            }
            *pending = Some(whole);
            return Ok(None);
        }
        let bytes = whole.chunk;
        let payload = if whole.op == "event" {
            Payload::Event(bytes)
        } else {
            screen_json(&bytes)?;
            match whole.op {
                "call" => Payload::Call(serde_json::from_slice(&bytes)?),
                _ => Payload::Reply(serde_json::from_slice(&bytes)?),
            }
        };
        payload.check()?;
        Ok(Some((whole.id, payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn binding() -> Loaded {
        Loaded {
            activation: "\\\"".repeat(64),
            generation: u64::MAX,
            total: 1,
            digest: [1; 32],
        }
    }

    fn raw(op: &str, bytes: &[u8]) -> Value {
        let mut record = binding().control(op, 3);
        record["id"] = json!(1);
        record["size"] = json!(bytes.len());
        record["index"] = json!(0);
        record["chunk"] = json!(STANDARD.encode(bytes));
        record
    }

    fn pair(bus: u64) -> (BusSession, BusSession) {
        let mut manifest: crate::CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap();
        if bus == 2 {
            manifest.bus_contract = Some(crate::ELASTOS_BUS_V2_CONTRACT.into());
        }
        let mut wire = Vec::new();
        let home = binding().write_bus_run(&mut wire, 1, &manifest).unwrap();
        let mut run = binding().control("run", 2);
        run["bus"] = json!(bus);
        run["calls"] = json!(true);
        let body = run.to_string();
        let actual = read_frame(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(screen_body(&actual).unwrap(), run);
        assert!(binding().run_bus(body.as_bytes(), 1).is_err());
        for invalid in [json!(false), json!(null), json!(1), json!("true")] {
            run["calls"] = invalid;
            assert!(screen_body(run.to_string().as_bytes()).is_err());
        }
        let worker = binding().read_bus_run(body.as_bytes(), 1).unwrap();
        assert_eq!(worker.version().unwrap(), bus);
        (home, worker)
    }

    fn send(from: &mut BusSession, msg: Outbound, seq: u64) -> Vec<u8> {
        let mut wire = Vec::new();
        from.send(&mut wire, msg).unwrap();
        let mut input = wire.as_slice();
        let body = read_frame(&mut input).unwrap().unwrap();
        assert!(input.is_empty());
        assert_eq!(screen_body(&body).unwrap()["seq"], seq);
        body
    }

    fn ready(bus: u64) -> (BusSession, BusSession) {
        let (mut h, mut w) = pair(bus);
        let frame = send(&mut w, Outbound::Control(Event::GuestReady), 2);
        let ready = Message::Control(Event::GuestReady);
        assert_eq!(h.receive(&frame).unwrap(), Some(ready));
        (h, w)
    }

    fn ask(n: usize) -> Outbound {
        Outbound::Call(Call::Request {
            resource: "r".into(),
            action: "read".into(),
            reason: "x".repeat(n),
        })
    }

    fn grant() -> Reply {
        Reply::Grant {
            handle: "h".into(),
            expires_at_ms: None,
        }
    }

    #[test]
    fn paired_v1_ask_invoke_and_stop() {
        use Outbound::*;
        let (mut h, mut w) = ready(1);
        let invoke = Call(super::Call::Invoke {
            resource: "r".into(),
            operation: "read".into(),
            grant: "h".into(),
            body: Default::default(),
        });
        let result = super::Reply::Result {
            status: "ok".into(),
            body: Default::default(),
            audit: None,
        };
        for (id, call, answer) in [(1, ask(1), grant()), (2, invoke, result)] {
            let got = h.receive(&send(&mut w, call, id + 2)).unwrap();
            assert!(matches!(got, Some(Message::Data(i, Payload::Call(_))) if i == id));
            let got = w.receive(&send(&mut h, Reply(id, answer), id + 2)).unwrap();
            assert!(matches!(got, Some(Message::Data(i, Payload::Reply(_))) if i == id));
        }
        let stop = send(&mut h, Stop, 5);
        assert_eq!(w.receive(&stop).unwrap(), Some(Message::Stop));
        let end = send(&mut w, Control(super::Event::Ended(Outcome::Returned)), 5);
        assert!(h.receive(&end).unwrap().is_some());
        assert!(h.receive(&end).is_err());
    }

    fn resequence(body: &[u8], seq: u64) -> Vec<u8> {
        let mut frame = screen_body(body).unwrap();
        frame["seq"] = json!(seq);
        serde_json::to_vec(&frame).unwrap()
    }

    #[test]
    fn v2_completes_by_id_once() {
        let (mut h, mut w) = ready(2);
        let event = send(&mut h, Outbound::Event(vec![]), 3);
        let empty = Message::Data(1, Payload::Event(vec![]));
        assert_eq!(w.receive(&event).unwrap(), Some(empty));
        let first = send(&mut w, ask(1), 3);
        h.receive(&first).unwrap();
        h.receive(&send(&mut w, Outbound::Call(Call::Context {}), 4))
            .unwrap();
        let error = Reply::Error {
            code: Code::Denied,
            message: "denied".into(),
        };
        let second = send(&mut h, Outbound::Reply(2, error), 4);
        let got = w.receive(&second).unwrap();
        assert!(matches!(
            got,
            Some(Message::Data(2, Payload::Reply(Reply::Error { .. })))
        ));
        let answer = send(&mut h, Outbound::Reply(1, grant()), 5);
        let expected = Message::Data(1, Payload::Reply(grant()));
        assert_eq!(w.receive(&answer).unwrap(), Some(expected));
        assert!(w.receive(&resequence(&answer, 6)).is_err());
        assert!(h.receive(&resequence(&first, 5)).is_err());
    }

    #[test]
    fn invalid_phase_or_binding_consumes_session() {
        let (mut h, mut w) = ready(2);
        let mut wire = Vec::new();
        w.send(&mut wire, ask(MAX_CHUNK_BYTES)).unwrap();
        let mut input = wire.as_slice();
        let first = read_frame(&mut input).unwrap().unwrap();
        let last = read_frame(&mut input).unwrap().unwrap();
        assert_eq!(h.receive(&first).unwrap(), None);
        let (mut drain, _) = ready(2);
        assert_eq!(drain.receive(&first).unwrap(), None);
        send(&mut drain, Outbound::Stop, 3);
        assert_eq!(drain.receive(&last).unwrap(), None);
        let mut bad = screen_body(&last).unwrap();
        bad["activation"] = json!("other");
        assert!(h.receive(bad.to_string().as_bytes()).is_err());
        assert!(h.receive(&last).is_err());
        let mut stopped = binding().control("ended", 2);
        stopped["outcome"] = json!("stopped");
        assert!(pair(1).0.receive(stopped.to_string().as_bytes()).is_err());
        assert!(pair(1).0.receive(&resequence(&first, 2)).is_err());
    }

    #[test]
    fn closed_payloads_require_one_screened_value() {
        let ack = binding();
        let mut a = Assembly::new(&ack);
        let mut reject = |op, bytes: &[u8]| {
            let frame = raw(op, bytes).to_string();
            assert!(a.push(3, frame.as_bytes()).is_err(), "{frame}");
        };
        for text in [
            r#"{"kind":"context","\u006bind":"context"}"#,
            r#"{"kind":"context","principal":"p"}"#,
            r#"{"kind":"request","resource":"r","action":"a","reason":"why","principal":"p"}"#,
            r#"{"kind":"invoke","resource":"r","operation":"read","grant":"h","body":null}"#,
            r#"{"kind":"context"}{}"#,
        ] {
            reject("call", text.as_bytes());
        }
        for text in [
            r#"{"kind":"grant","handle":"h","expires_at_ms":null,"token":"t"}"#,
            r#"{"kind":"grant","handle":"h"}"#,
            r#"{"kind":"grant","handle":"h","expires_at_ms":-1}"#,
            r#"{"kind":"error","code":{"timeout":null},"message":"x"}"#,
            r#"{"kind":"error","code":"other","message":"x"}"#,
        ] {
            reject("reply", text.as_bytes());
        }
        let nested = format!(
            r#"{{"kind":"result","status":"ok","body":{{"x":{}0{}}},"audit":null}}"#,
            "[".repeat(30),
            "]".repeat(30)
        );
        reject("reply", nested.as_bytes());
        reject("call", b"{\"kind\":\"context\xff\"}");
    }

    #[test]
    fn typed_parts_round_trip() {
        let ack = binding();
        let request = |n| Call::Request {
            resource: "r".into(),
            action: "a".into(),
            reason: "x".repeat(n),
        };
        let overhead = serde_json::to_vec(&request(0)).unwrap().len();
        let limit = MAX_PAYLOAD - overhead;
        assert!(Payload::Call(request(limit + 1)).parts(1).is_err());
        assert!(Payload::Event(vec![0; MAX_CHUNK_BYTES + 1])
            .parts(1)
            .is_err());
        for payload in [
            Payload::Call(request(limit)),
            Payload::Reply(Reply::Grant {
                handle: "h".into(),
                expires_at_ms: None,
            }),
            Payload::Event(vec![]),
            Payload::Event(vec![255; MAX_CHUNK_BYTES]),
        ] {
            let mut a = Assembly::new(&ack);
            let mut completed = None;
            for part in payload.parts(u64::MAX).unwrap() {
                assert!(completed.is_none());
                let seq = 3 + part.index as u64;
                let mut wire = Vec::new();
                part.write(&ack, seq, &mut wire).unwrap();
                let body = read_frame(&mut wire.as_slice()).unwrap().unwrap();
                assert_eq!(Part::decode(&ack, seq, &body).unwrap(), part);
                completed = a.push(seq, &body).unwrap();
            }
            assert_eq!(completed, Some((u64::MAX, payload)));
            assert!(a.pending.is_none());
        }
    }

    #[test]
    fn failed_continuation_releases_the_buffer() {
        let ack = binding();
        let mut a = Assembly::new(&ack);
        let mut prefix = br#"{"kind":"context"}"#.to_vec();
        prefix.resize(MAX_CHUNK_BYTES, b' ');
        let mut first = raw("call", &prefix);
        first["size"] = json!(2 * MAX_CHUNK_BYTES + 1);
        let mut next = first.clone();
        next["seq"] = json!(4);
        next["index"] = json!(1);
        let short = STANDARD.encode(&prefix[1..]);
        for (key, bad) in [
            ("chunk", json!(short)),
            ("chunk", json!("A".repeat(MAX_ENCODED_CHUNK))),
            ("op", json!("reply")),
            ("id", json!(2)),
            ("index", json!(0)),
            ("size", json!(MAX_PAYLOAD)),
            ("activation", json!("other")),
        ] {
            assert_eq!(a.push(3, first.to_string().as_bytes()).unwrap(), None);
            assert!(a.pending.is_some());
            let mut frame = next.clone();
            frame[key] = bad;
            assert!(a.push(4, frame.to_string().as_bytes()).is_err());
            assert!(a.pending.is_none());
        }
        // One byte remains. Two bytes have the same encoded length.
        first["size"] = json!(MAX_CHUNK_BYTES + 1);
        next["size"] = first["size"].clone();
        for chunk in ["ICA=", "IB==", "_A==", "IA"] {
            assert_eq!(a.push(3, first.to_string().as_bytes()).unwrap(), None);
            next["chunk"] = json!(chunk);
            assert!(a.push(4, next.to_string().as_bytes()).is_err());
            assert!(a.pending.is_none());
        }
    }
}
