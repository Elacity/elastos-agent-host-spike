//! Structural Bus records. The session owns direction, version and sequence.
use super::*;
use serde::{Deserialize, Serialize};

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
        let pending = self.pending.take();
        let part = Part::decode(self.loaded, seq, body)?;
        let mut whole = match pending {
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
            self.pending = Some(whole);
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
