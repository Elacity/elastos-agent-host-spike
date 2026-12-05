use base64::{engine::general_purpose::STANDARD as BASE64, Engine};

use super::closed_json::{reject_closed_json, root_fields_with};
use super::keys::{allowed_keys, vocabulary};
use super::{
    legal_activation, CodecError, Message, Op, MAX_CHUNK_FRAME, MAX_ENCODED_FRAME, PROTOCOL_DEPTH,
    PROTOCOL_VERSION,
};

fn map_scan(err: super::closed_json::ScanError) -> CodecError {
    use super::closed_json::ScanError;
    match err {
        ScanError::Duplicate(text) => CodecError::Duplicate(text),
        ScanError::Unknown(text) => CodecError::Unknown(text),
        ScanError::Depth(text) => CodecError::Depth(text),
        ScanError::Json(text) => CodecError::Json(text),
    }
}

/// Screens the body, then calls `build`, then reads the message.
/// Key/depth screening and closed metadata checks precede `build`.
pub fn decode_with(bytes: &[u8], mut build: impl FnMut(&[u8])) -> Result<Message, CodecError> {
    if bytes.len() > MAX_ENCODED_FRAME {
        return Err(CodecError::Oversize);
    }
    reject_closed_json(bytes, PROTOCOL_DEPTH, |_| true).map_err(map_scan)?;
    let fields = root_fields_with(bytes, PROTOCOL_DEPTH, vocabulary, |key| {
        matches!(key, "admitted" | "grant")
    })
    .map_err(map_scan)?;
    let op = fields
        .iter()
        .find(|(key, _)| key == "op")
        .and_then(|(_, text)| text.clone())
        .ok_or(CodecError::Op)?;
    let allowed = allowed_keys(&op).ok_or(CodecError::Op)?;
    for (key, _) in &fields {
        if !vocabulary(key) || !allowed.contains(&key.as_str()) {
            return Err(CodecError::Unknown(key.clone()));
        }
    }
    let op = Op::parse(&op).ok_or(CodecError::Op)?;
    if op.is_chunk() && bytes.len() > MAX_CHUNK_FRAME {
        return Err(CodecError::Oversize);
    }
    // Typed metadata checks precede build. Manifest schemas and provider maps
    // remain open JSON values, bounded by the frame, depth and duplicate checks.
    // Home owns component manifest validation before admission (N07).
    let metadata: Metadata =
        serde_json::from_slice(bytes).map_err(|err| CodecError::Json(err.to_string()))?;
    build(bytes);
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|err| CodecError::Json(err.to_string()))?;
    message_from(&value, metadata)
}

pub fn decode_body(bytes: &[u8]) -> Result<Message, CodecError> {
    decode_with(bytes, |_| {})
}

fn message_from(value: &serde_json::Value, metadata: Metadata) -> Result<Message, CodecError> {
    let op = Op::parse(required_str(value, "op")?).ok_or(CodecError::Op)?;
    let activation = required_str(value, "activation")?.to_string();
    if !legal_activation(&activation) {
        return Err(CodecError::Activation);
    }
    let version = required_u64(value, "v")?;
    if version != PROTOCOL_VERSION {
        return Err(CodecError::Field("v"));
    }
    Ok(Message {
        op,
        activation,
        generation: required_u64(value, "generation")?,
        seq: required_u64(value, "seq")?,
        call: optional_u64(value, "call")?,
        index: optional_u64(value, "index")?,
        total: optional_u64(value, "total")?,
        chunk: optional_b64(value, "chunk")?,
        stream: optional_u64(value, "stream")?,
        credit: optional_u64(value, "credit")?,
        media: optional_str(value, "media")?,
        document: optional_str(value, "document")?,
        handle: optional_str(value, "handle")?,
        resource: optional_str(value, "resource")?,
        action: optional_str(value, "action")?,
        code: optional_str(value, "code")?,
        error: optional_str(value, "error")?,
        end: optional_bool(value, "end")?,
        admitted: metadata.admitted,
        grant: metadata.grant,
    })
}

fn required_str<'a>(
    value: &'a serde_json::Value,
    key: &'static str,
) -> Result<&'a str, CodecError> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or(CodecError::Field(key))
}

fn optional_str(value: &serde_json::Value, key: &str) -> Result<Option<String>, CodecError> {
    match value.get(key) {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or(CodecError::Field("text")),
    }
}

fn required_u64(value: &serde_json::Value, key: &'static str) -> Result<u64, CodecError> {
    optional_u64(value, key)?.ok_or(CodecError::Field(key))
}

fn optional_u64(value: &serde_json::Value, key: &str) -> Result<Option<u64>, CodecError> {
    match value.get(key) {
        None => Ok(None),
        Some(item) => item.as_u64().map(Some).ok_or(CodecError::Field("number")),
    }
}

fn optional_bool(value: &serde_json::Value, key: &str) -> Result<Option<bool>, CodecError> {
    match value.get(key) {
        None => Ok(None),
        Some(item) => item.as_bool().map(Some).ok_or(CodecError::Field("end")),
    }
}

fn optional_b64(value: &serde_json::Value, key: &str) -> Result<Option<Vec<u8>>, CodecError> {
    let Some(text) = optional_str(value, key)? else {
        return Ok(None);
    };
    BASE64
        .decode(text)
        .map(Some)
        .map_err(|_| CodecError::Field("chunk"))
}

fn encode_frame(body: &[u8]) -> Result<Vec<u8>, CodecError> {
    if body.len() > MAX_ENCODED_FRAME {
        return Err(CodecError::Oversize);
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

pub fn encode_message(message: &Message) -> Result<Vec<u8>, CodecError> {
    let mut map = serde_json::Map::new();
    map.insert("v".into(), serde_json::json!(PROTOCOL_VERSION));
    map.insert("op".into(), serde_json::json!(message.op.as_str()));
    map.insert("activation".into(), serde_json::json!(message.activation));
    map.insert("generation".into(), serde_json::json!(message.generation));
    map.insert("seq".into(), serde_json::json!(message.seq));
    insert_u64(&mut map, "call", message.call);
    insert_u64(&mut map, "index", message.index);
    insert_u64(&mut map, "total", message.total);
    insert_u64(&mut map, "stream", message.stream);
    insert_u64(&mut map, "credit", message.credit);
    if let Some(chunk) = &message.chunk {
        map.insert("chunk".into(), serde_json::json!(BASE64.encode(chunk)));
    }
    insert_str(&mut map, "media", message.media.as_deref());
    insert_str(&mut map, "document", message.document.as_deref());
    insert_str(&mut map, "handle", message.handle.as_deref());
    insert_str(&mut map, "resource", message.resource.as_deref());
    insert_str(&mut map, "action", message.action.as_deref());
    insert_str(&mut map, "code", message.code.as_deref());
    insert_str(&mut map, "error", message.error.as_deref());
    if let Some(end) = message.end {
        map.insert("end".into(), serde_json::json!(end));
    }
    if let Some(admitted) = &message.admitted {
        map.insert(
            "admitted".into(),
            serde_json::to_value(admitted).map_err(|e| CodecError::Json(e.to_string()))?,
        );
    }
    if let Some(grant) = &message.grant {
        map.insert(
            "grant".into(),
            serde_json::to_value(grant).map_err(|e| CodecError::Json(e.to_string()))?,
        );
    }
    let body = serde_json::Value::Object(map).to_string().into_bytes();
    decode_body(&body)?;
    encode_frame(&body)
}

fn insert_u64(map: &mut serde_json::Map<String, serde_json::Value>, key: &str, value: Option<u64>) {
    if let Some(value) = value {
        map.insert(key.into(), serde_json::json!(value));
    }
}

fn insert_str(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: Option<&str>,
) {
    if let Some(value) = value {
        map.insert(key.into(), serde_json::json!(value));
    }
}

#[derive(serde::Deserialize)]
struct Metadata {
    admitted: Option<super::AdmittedLoad>,
    grant: Option<super::GrantReply>,
}
