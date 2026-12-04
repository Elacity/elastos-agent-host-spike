//! Length-prefixed worker frames. Home screens every body before it builds a JSON value.

pub mod closed_json;
mod decode;
mod frame;
mod keys;
mod session;

pub use decode::{decode_body, decode_with, encode_message};
pub use frame::FrameDecoder;
pub use session::{Phase, PhaseGuard, PipeBudget, Session};

use std::time::Duration;

use elastos_common::{AskAction, CapsuleManifest};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u64 = 1;
pub const PROTOCOL_DEPTH: usize = 32;
pub const MAX_ENCODED_FRAME: usize = 256 * 1024;
pub const MAX_CHUNK_FRAME: usize = 64 * 1024;
pub const MAX_CALLS: usize = 16;
pub const ACTIVATION_QUEUE: usize = 1024 * 1024;
pub const HOME_QUEUE: usize = 16 * 1024 * 1024;
pub const CONTROL_RESERVE: usize = 64 * 1024;
pub const PARTIAL_DEADLINE: Duration = Duration::from_secs(5);
pub const CODE_CAP: usize = 8 * 1024 * 1024;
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

#[derive(Clone, Debug)]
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
    pub admitted: Option<AdmittedLoad>,
    pub grant: Option<GrantReply>,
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
    Phase { phase: Phase, op: Op },
}

pub fn legal_activation(id: &str) -> bool {
    (1..=MAX_ACTIVATION_ID).contains(&id.len())
        && id.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

/// Home's admitted public inputs, sent on the first Load chunk only.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedLoad {
    pub manifest: CapsuleManifest,
    pub digest: [u8; 32],
    pub limits: ExecutionLimits,
    pub context: PublicContext,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionLimits {
    pub fuel: u64,
    pub memory_bytes: u64,
    pub run_deadline_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicContext {
    pub cid: Option<String>,
    pub session: String,
    pub device: Option<String>,
}

/// Public grant data; Home retains the authority behind the opaque handle.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantReply {
    pub handle: String,
    pub resource: String,
    pub actions: Vec<AskAction>,
    pub max_uses: Option<u32>,
    pub expires_at_ms: Option<u64>,
}
