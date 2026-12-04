//! Length-prefixed worker frames. Home screens every body before it builds a JSON value.

pub(super) mod closed_json;
mod decode;
mod frame;
mod keys;
mod session;

pub use decode::{decode_body, decode_with, encode_message};
pub use frame::FrameDecoder;
pub use session::{PipeBudget, Session};

use std::time::Duration;

use elastos_compute::providers::{COMPONENT_MAX_BYTES, HOST_MAX_READ_BYTES};

pub const PROTOCOL_VERSION: u64 = 1;
pub const PROTOCOL_DEPTH: usize = 32;
pub const MAX_ENCODED_FRAME: usize = 256 * 1024;
pub const MAX_CHUNK_FRAME: usize = 64 * 1024;
pub const MAX_CALLS: usize = 16;
pub const ACTIVATION_QUEUE: usize = 1024 * 1024;
pub const HOME_QUEUE: usize = HOST_MAX_READ_BYTES;
pub const CONTROL_RESERVE: usize = 64 * 1024;
pub const PARTIAL_DEADLINE: Duration = Duration::from_secs(5);
pub const CODE_CAP: usize = COMPONENT_MAX_BYTES;
pub const REPLY_CAP: usize = 1024 * 1024;
pub const MAX_ACTIVATION_ID: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Load,
    Ready,
    Loaded,
    Run,
    Started,
    Call,
    ReplyBegin,
    ReplyChunk,
    ReplyEnd,
    StreamOpen,
    StreamPull,
    StreamChunk,
    StreamEnd,
    UiPresent,
    UiResult,
    Cancel,
    Revoke,
    Event,
    Stop,
    Ended,
}

impl Op {
    fn is_control(self) -> bool {
        matches!(
            self,
            Op::Cancel | Op::Revoke | Op::Event | Op::Stop | Op::Ended
        )
    }

    fn is_chunk(self) -> bool {
        matches!(self, Op::Load | Op::ReplyChunk | Op::StreamChunk)
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "load" => Op::Load,
            "ready" => Op::Ready,
            "loaded" => Op::Loaded,
            "run" => Op::Run,
            "started" => Op::Started,
            "call" => Op::Call,
            "reply-begin" => Op::ReplyBegin,
            "reply-chunk" => Op::ReplyChunk,
            "reply-end" => Op::ReplyEnd,
            "stream-open" => Op::StreamOpen,
            "stream-pull" => Op::StreamPull,
            "stream-chunk" => Op::StreamChunk,
            "stream-end" => Op::StreamEnd,
            "ui-present" => Op::UiPresent,
            "ui-result" => Op::UiResult,
            "cancel" => Op::Cancel,
            "revoke" => Op::Revoke,
            "event" => Op::Event,
            "stop" => Op::Stop,
            "ended" => Op::Ended,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Op::Load => "load",
            Op::Ready => "ready",
            Op::Loaded => "loaded",
            Op::Run => "run",
            Op::Started => "started",
            Op::Call => "call",
            Op::ReplyBegin => "reply-begin",
            Op::ReplyChunk => "reply-chunk",
            Op::ReplyEnd => "reply-end",
            Op::StreamOpen => "stream-open",
            Op::StreamPull => "stream-pull",
            Op::StreamChunk => "stream-chunk",
            Op::StreamEnd => "stream-end",
            Op::UiPresent => "ui-present",
            Op::UiResult => "ui-result",
            Op::Cancel => "cancel",
            Op::Revoke => "revoke",
            Op::Event => "event",
            Op::Stop => "stop",
            Op::Ended => "ended",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub op: Op,
    pub activation: String,
    pub generation: u64,
    pub seq: u64,
    pub call: Option<u64>,
    pub index: Option<u64>,
    pub total: Option<u64>,
    pub chunk: Option<Vec<u8>>,
    pub stream: Option<u64>,
    pub credit: Option<u64>,
    pub media: Option<String>,
    pub document: Option<String>,
    pub handle: Option<String>,
    pub resource: Option<String>,
    pub action: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
    pub end: Option<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodecError {
    Oversize,
    Partial,
    BadLength,
    Json(String),
    Unknown(String),
    Duplicate(String),
    Depth(String),
    Op,
    Field(&'static str),
    Activation,
    Generation,
    Sequence,
    Total,
    Full,
    Saturated,
}

pub fn legal_activation(id: &str) -> bool {
    (1..=MAX_ACTIVATION_ID).contains(&id.len())
        && id.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}
