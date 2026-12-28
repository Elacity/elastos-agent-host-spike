//! What was verified once is not verified again while its exact bytes are asked for.

use std::collections::{HashMap, VecDeque};

use sha2::{Digest, Sha256};

use super::{MAX_CORE_STATE_BYTES, MAX_VERIFICATION_CACHE_ENTRIES};

/// Success-only verification reuse within one immutable Core authority. Keys
/// retain exact bytes; the digest only indexes them. FIFO eviction bounds both
/// signed-byte storage and the number of entries independently of file state.
pub(super) struct SignedBytesCache<T> {
    pub(super) entries: HashMap<[u8; 32], (Vec<u8>, T)>,
    order: VecDeque<[u8; 32]>,
    pub(super) bytes: usize,
}

impl<T: Clone> SignedBytesCache<T> {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
        }
    }

    pub(super) fn get(&self, bytes: &[u8]) -> Option<T> {
        let key: [u8; 32] = Sha256::digest(bytes).into();
        self.entries
            .get(&key)
            .filter(|(exact, _)| exact == bytes)
            .map(|(_, value)| value.clone())
    }

    pub(super) fn insert(&mut self, bytes: &[u8], value: T) {
        if bytes.len() > MAX_CORE_STATE_BYTES {
            return;
        }
        let key: [u8; 32] = Sha256::digest(bytes).into();
        if self
            .entries
            .get(&key)
            .is_some_and(|(exact, _)| exact == bytes)
        {
            return;
        }
        if let Some((previous, _)) = self.entries.remove(&key) {
            self.bytes -= previous.len();
            self.order.retain(|old| *old != key);
        }
        while self.bytes.saturating_add(bytes.len()) > MAX_CORE_STATE_BYTES
            || self.entries.len() >= MAX_VERIFICATION_CACHE_ENTRIES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((previous, _)) = self.entries.remove(&oldest) {
                self.bytes -= previous.len();
            }
        }
        self.bytes += bytes.len();
        self.order.push_back(key);
        self.entries.insert(key, (bytes.to_vec(), value));
    }
}
