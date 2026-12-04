use std::time::Instant;

use super::{CodecError, MAX_ENCODED_FRAME, PARTIAL_DEADLINE};

pub struct FrameDecoder {
    header: [u8; 4],
    header_len: usize,
    body: Vec<u8>,
    need: usize,
    started: Option<Instant>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self {
            header: [0; 4],
            header_len: 0,
            body: Vec::new(),
            need: 0,
            started: None,
        }
    }

    pub fn body_capacity(&self) -> usize {
        self.body.capacity()
    }

    pub fn push(
        &mut self,
        input: &[u8],
        now: Instant,
    ) -> Result<(Option<Vec<u8>>, usize), CodecError> {
        self.push_with(input, now, Vec::with_capacity)
    }

    /// Returns the frame and input bytes consumed. The caller retains the remainder.
    /// `alloc` runs only after the length is a legal frame size.
    pub fn push_with(
        &mut self,
        input: &[u8],
        now: Instant,
        mut alloc: impl FnMut(usize) -> Vec<u8>,
    ) -> Result<(Option<Vec<u8>>, usize), CodecError> {
        if self.started.is_some() && self.incomplete(now) {
            self.reset();
            return Err(CodecError::Partial);
        }
        let mut offset = 0;
        if self.header_len < 4 {
            if self.started.is_none() && !input.is_empty() {
                self.started = Some(now);
            }
            let take = (4 - self.header_len).min(input.len());
            self.header[self.header_len..self.header_len + take].copy_from_slice(&input[..take]);
            self.header_len += take;
            offset = take;
            if self.header_len < 4 {
                return Ok((None, input.len()));
            }
            let len = u32::from_be_bytes(self.header) as usize;
            if len == 0 {
                self.reset();
                return Err(CodecError::BadLength);
            }
            if len > MAX_ENCODED_FRAME {
                self.reset();
                return Err(CodecError::Oversize);
            }
            self.body = alloc(len);
            self.need = len;
        }
        let rest = &input[offset..];
        let room = self.need - self.body.len();
        let take = room.min(rest.len());
        self.body.extend_from_slice(&rest[..take]);
        if self.body.len() < self.need {
            return Ok((None, input.len()));
        }
        let body = std::mem::take(&mut self.body);
        self.reset();
        Ok((Some(body), offset + take))
    }

    fn incomplete(&self, now: Instant) -> bool {
        self.started
            .is_some_and(|started| now.saturating_duration_since(started) > PARTIAL_DEADLINE)
            && (self.header_len < 4 || self.body.len() < self.need)
    }

    fn reset(&mut self) {
        self.header_len = 0;
        self.body.clear();
        self.need = 0;
        self.started = None;
    }
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}
