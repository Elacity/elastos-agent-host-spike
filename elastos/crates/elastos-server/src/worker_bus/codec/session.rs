use std::collections::HashMap;

use super::{
    legal_activation, CodecError, Message, Op, ACTIVATION_QUEUE, CODE_CAP, CONTROL_RESERVE,
    HOME_QUEUE, MAX_CHUNK_FRAME, REPLY_CAP,
};

/// One activation's inbound sequence and chunk totals.
#[derive(Debug)]
pub struct Session {
    pub activation: String,
    pub generation: u64,
    next_seq: u64,
    load_total: Option<u64>,
    load_got: u64,
    load_next: u64,
    reply_total: Option<usize>,
    reply: Vec<u8>,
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
            reply_total: None,
            reply: Vec::new(),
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
        let total = message.total.ok_or(CodecError::Total)? as usize;
        if total == 0 || total > REPLY_CAP {
            return Err(CodecError::Total);
        }
        self.reply = alloc(total);
        self.reply_total = Some(total);
        Ok(())
    }

    fn push_reply(&mut self, message: &Message) -> Result<(), CodecError> {
        let total = self.reply_total.ok_or(CodecError::Total)?;
        let chunk = message.chunk.as_deref().ok_or(CodecError::Field("chunk"))?;
        if self.reply.len() + chunk.len() > total {
            return Err(CodecError::Total);
        }
        self.reply.extend_from_slice(chunk);
        Ok(())
    }

    fn finish_reply(&mut self, message: &Message) -> Result<(), CodecError> {
        let total = self.reply_total.ok_or(CodecError::Total)?;
        if message.total != Some(total as u64) || self.reply.len() != total {
            return Err(CodecError::Total);
        }
        self.reply = Vec::new();
        self.reply_total = None;
        Ok(())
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
        if !self.per.contains_key(activation) && self.per.len() >= 256 {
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
        self.per.insert(activation.to_string(), next_own);
        self.home = next_home;
        Ok(())
    }
}
