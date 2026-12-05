use std::collections::HashMap;

use super::{
    legal_activation, CodecError, Message, Op, ACTIVATION_QUEUE, CODE_CAP, CONTROL_RESERVE,
    HOME_QUEUE, MAX_CALLS, MAX_CHUNK_FRAME, REPLY_CAP,
};

#[derive(Debug)]
struct OpenReply {
    total: usize,
    body: Vec<u8>,
}

/// One activation's inbound sequence and chunk totals.
/// Replies are keyed by call so concurrent v2 calls do not share one buffer.
#[derive(Debug)]
pub struct Session {
    pub activation: String,
    pub generation: u64,
    next_seq: u64,
    load_total: Option<u64>,
    load_got: u64,
    load_next: u64,
    replies: HashMap<u64, OpenReply>,
}

impl Session {
    pub fn new(activation: impl Into<String>, generation: u64) -> Self {
        Self {
            activation: activation.into(),
            generation,
            next_seq: 1,
            load_total: None,
            load_got: 0,
            load_next: 0,
            replies: HashMap::new(),
        }
    }

    pub fn bind(&mut self, message: &Message) -> Result<(), CodecError> {
        self.bind_with(message, Vec::with_capacity)
    }

    pub fn bind_with(
        &mut self,
        message: &Message,
        alloc: impl FnOnce(usize) -> Vec<u8>,
    ) -> Result<(), CodecError> {
        if message.activation != self.activation || !legal_activation(&message.activation) {
            return Err(CodecError::Activation);
        }
        if message.generation == 0 || message.generation != self.generation {
            return Err(CodecError::Generation);
        }
        if message.seq == 0 || message.seq != self.next_seq {
            return Err(CodecError::Sequence);
        }
        if matches!(message.op, Op::Call | Op::Cancel) && message.call == Some(0) {
            return Err(CodecError::Field("call"));
        }
        if matches!(message.op, Op::Call | Op::Cancel) && message.call.is_none() {
            return Err(CodecError::Field("call"));
        }
        self.bind_totals(message, alloc)?;
        self.next_seq += 1;
        Ok(())
    }

    fn bind_totals(
        &mut self,
        message: &Message,
        alloc: impl FnOnce(usize) -> Vec<u8>,
    ) -> Result<(), CodecError> {
        match message.op {
            Op::Load => self.bind_load(message)?,
            Op::ReplyBegin => self.begin_reply(message, alloc)?,
            Op::ReplyChunk => self.push_reply(message)?,
            Op::ReplyEnd => self.finish_reply(message)?,
            _ => {}
        }
        Ok(())
    }

    fn bind_load(&mut self, message: &Message) -> Result<(), CodecError> {
        let total = message.total.ok_or(CodecError::Total)?;
        let index = message.index.ok_or(CodecError::Field("index"))?;
        if total == 0 || total as usize > CODE_CAP || index != self.load_next {
            return Err(CodecError::Total);
        }
        if self.load_total.is_some_and(|seen| seen != total) {
            return Err(CodecError::Total);
        }
        let chunk = message.chunk.as_deref().ok_or(CodecError::Field("chunk"))?;
        let got = self.load_got.saturating_add(chunk.len() as u64);
        if chunk.is_empty() || got > total {
            return Err(CodecError::Total);
        }
        self.load_total = Some(total);
        self.load_got = got;
        self.load_next += 1;
        Ok(())
    }

    fn begin_reply(
        &mut self,
        message: &Message,
        alloc: impl FnOnce(usize) -> Vec<u8>,
    ) -> Result<(), CodecError> {
        let call = reply_call(message)?;
        if self.replies.contains_key(&call) {
            return Err(CodecError::Duplicate("call".to_string()));
        }
        if self.replies.len() >= MAX_CALLS {
            return Err(CodecError::Full);
        }
        let total = message.total.ok_or(CodecError::Total)? as usize;
        if total == 0 || total > REPLY_CAP {
            return Err(CodecError::Total);
        }
        self.replies.insert(
            call,
            OpenReply {
                total,
                body: alloc(total),
            },
        );
        Ok(())
    }

    fn push_reply(&mut self, message: &Message) -> Result<(), CodecError> {
        let call = reply_call(message)?;
        let reply = self.replies.get_mut(&call).ok_or(CodecError::Total)?;
        let chunk = message.chunk.as_deref().ok_or(CodecError::Field("chunk"))?;
        if reply.body.len() + chunk.len() > reply.total {
            return Err(CodecError::Total);
        }
        reply.body.extend_from_slice(chunk);
        Ok(())
    }

    fn finish_reply(&mut self, message: &Message) -> Result<(), CodecError> {
        let call = reply_call(message)?;
        let reply = self.replies.get(&call).ok_or(CodecError::Total)?;
        if message.total != Some(reply.total as u64) || reply.body.len() != reply.total {
            return Err(CodecError::Total);
        }
        self.replies.remove(&call);
        Ok(())
    }
}

fn reply_call(message: &Message) -> Result<u64, CodecError> {
    match message.call {
        Some(call) if call > 0 => Ok(call),
        _ => Err(CodecError::Field("call")),
    }
}

/// Queued encoded bytes. Bulk traffic stops at the control reserve.
/// A control frame that does not fit ends the activation.
#[derive(Debug, Default)]
pub struct PipeBudget {
    per: HashMap<String, usize>,
    home: usize,
}

impl PipeBudget {
    pub fn release(&mut self, activation: &str, len: usize) {
        if let Some(own) = self.per.get_mut(activation) {
            let released = len.min(*own);
            *own -= released;
            self.home = self.home.saturating_sub(released);
            if *own == 0 {
                self.per.remove(activation);
            }
        }
    }

    pub fn remove_activation(&mut self, activation: &str) {
        if let Some(own) = self.per.remove(activation) {
            self.home = self.home.saturating_sub(own);
        }
    }

    pub fn admit(&mut self, activation: &str, op: Op, len: usize) -> Result<(), CodecError> {
        if op.is_chunk() && len > MAX_CHUNK_FRAME {
            return Err(CodecError::Oversize);
        }
        let new_key = !self.per.contains_key(activation);
        if new_key && self.per.len() >= 256 && !op.is_control() {
            return Err(CodecError::Full);
        }
        let own = self.per.get(activation).copied().unwrap_or(0);
        let next_own = own.saturating_add(len);
        let next_home = self.home.saturating_add(len);
        if !op.is_control()
            && (next_own > ACTIVATION_QUEUE
                || next_home.saturating_add(CONTROL_RESERVE) > HOME_QUEUE)
        {
            return Err(CodecError::Full);
        }
        if next_home > HOME_QUEUE {
            return Err(CodecError::Saturated);
        }
        if next_own == 0 {
            return Ok(());
        }
        self.per.insert(activation.to_string(), next_own);
        self.home = next_home;
        Ok(())
    }
}

/// Lifecycle order is separate from each direction's sequence accounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Fresh,
    Loading,
    Loaded,
    Running,
    Stopping,
    Ended,
}

/// Stop marks the post-drain boundary. The caller completes in-flight replies
/// and revocations before admitting Stop; only Ended follows it. N07/N08 own
/// that drain when they connect this guard to the worker pipe.
#[derive(Debug, Default)]
pub struct PhaseGuard {
    phase: Phase,
    total: u64,
    got: u64,
    next: u64,
}

impl PhaseGuard {
    pub fn admit(&mut self, message: &Message) -> Result<(), CodecError> {
        let refuse = || CodecError::Phase {
            phase: self.phase,
            op: message.op,
        };
        match (self.phase, message.op) {
            (Phase::Fresh | Phase::Loading, Op::Load) => {
                if (self.phase == Phase::Fresh) != message.admitted.is_some() {
                    return Err(CodecError::Field("admitted"));
                }
                let total = message.total.ok_or(CodecError::Total)?;
                let chunk = message.chunk.as_deref().ok_or(CodecError::Field("chunk"))?;
                let got = self.got.saturating_add(chunk.len() as u64);
                if total == 0
                    || total > CODE_CAP as u64
                    || chunk.is_empty()
                    || got > total
                    || message.index != Some(self.next)
                    || (self.phase == Phase::Loading && total != self.total)
                {
                    return Err(CodecError::Total);
                }
                self.total = total;
                self.got = got;
                self.next += 1;
                self.phase = if got == total {
                    Phase::Loaded
                } else {
                    Phase::Loading
                };
            }
            (Phase::Loaded, Op::Run) => self.phase = Phase::Running,
            (Phase::Ended, _) | (_, Op::Load | Op::Run) => return Err(refuse()),
            (_, Op::Ended) => self.phase = Phase::Ended,
            (Phase::Stopping, _) => return Err(refuse()),
            (_, Op::Stop) => self.phase = Phase::Stopping,
            (Phase::Fresh, Op::Ready) | (Phase::Loaded, Op::Loaded) => {}
            (Phase::Running, op) if !matches!(op, Op::Ready | Op::Loaded) => {}
            _ => return Err(refuse()),
        }
        Ok(())
    }
}
