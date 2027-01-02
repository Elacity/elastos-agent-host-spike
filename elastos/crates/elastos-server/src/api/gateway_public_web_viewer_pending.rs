use super::{
    CustodySessionScope, PendingLimits, PoolViewerHandle, PublicWebViewerError,
    MAX_PUBLIC_VIEWER_SESSIONS,
};
use std::collections::{HashMap, VecDeque};

/// Prepared-but-unopened custody viewers. Live entries are never evicted to
/// make room: a full store, or a wallet at its own cap, refuses the newcomer.
/// Opening checks the caller's scope and takes the entry under one lock, so a
/// caller outside the scope leaves the buyer's prepare untouched.
pub(super) struct PendingStore<T> {
    pub(super) entries: HashMap<String, T>,
    order: VecDeque<String>,
}

impl<T> Default for PendingStore<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

pub(super) trait PendingEntry {
    fn wallet(&self) -> &str;
    fn mint_id_hex(&self) -> &str;
    fn expires_at(&self) -> u64;
    fn handle(&self) -> PoolViewerHandle;
}

impl<T: PendingEntry> PendingStore<T> {
    /// Drops expired entries and returns their handles for closing.
    pub(super) fn purge_expired(&mut self, now: u64) -> Vec<PoolViewerHandle> {
        let mut expired = Vec::new();
        let previous = self.order.drain(..).collect::<Vec<_>>();
        for id in previous {
            match self.entries.get(&id) {
                Some(entry) if entry.expires_at() > now => self.order.push_back(id),
                Some(_) => {
                    if let Some(entry) = self.entries.remove(&id) {
                        expired.push(entry.handle());
                    }
                }
                None => {}
            }
        }
        expired
    }

    pub(super) fn has_room(&self, wallet: &str, limits: PendingLimits) -> bool {
        let total = limits.total.clamp(1, MAX_PUBLIC_VIEWER_SESSIONS);
        let per_wallet = limits.per_wallet.clamp(1, total);
        self.entries.len() < total
            && self
                .entries
                .values()
                .filter(|entry| entry.wallet() == wallet)
                .count()
                < per_wallet
    }

    pub(super) fn insert(
        &mut self,
        prepare_id: String,
        entry: T,
        limits: PendingLimits,
        now: u64,
    ) -> (Result<(), T>, Vec<PoolViewerHandle>) {
        let expired = self.purge_expired(now);
        if !self.has_room(entry.wallet(), limits) {
            return (Err(entry), expired);
        }
        self.order.push_back(prepare_id.clone());
        self.entries.insert(prepare_id, entry);
        (Ok(()), expired)
    }

    /// Takes the entry only when `session` covers its wallet and mint; any
    /// refusal leaves it in place.
    pub(super) fn take(
        &mut self,
        prepare_id: &str,
        session: CustodySessionScope<'_>,
        now: u64,
    ) -> (
        Result<Option<T>, PublicWebViewerError>,
        Vec<PoolViewerHandle>,
    ) {
        let expired = self.purge_expired(now);
        let Some(entry) = self.entries.get(prepare_id) else {
            return (Ok(None), expired);
        };
        if !session.covers(entry.wallet(), entry.mint_id_hex()) {
            return (Err(PublicWebViewerError::Forbidden), expired);
        }
        self.order.retain(|id| id != prepare_id);
        (Ok(self.entries.remove(prepare_id)), expired)
    }
}
