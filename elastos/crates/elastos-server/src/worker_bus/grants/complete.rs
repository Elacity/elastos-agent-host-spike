use std::sync::atomic::Ordering;

use elastos_runtime::capability::CapabilityManager;
use rand::RngCore;

use super::super::codec::{encode_message, Message, Op};
use super::{record_ok, CompleteGrant, GrantDeny, HiddenGrant, Record};

impl super::HomeGrants {
    pub async fn complete(
        &self,
        req: CompleteGrant,
        manager: &CapabilityManager,
    ) -> Result<HiddenGrant, GrantDeny> {
        #[cfg(test)]
        self.pause(&self.after_mint, &self.arrived_mint).await;
        let _held = self.gate.lock().await;
        let still = manager.can_still_validate(&req.token).await;
        #[cfg(test)]
        self.pause(&self.between, &self.arrived_between).await;
        let token_id = *req.token.id();
        let global_tomb = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains(&token_id);
        let (handle, pipe) = {
            let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
            let ended = self
                .ended_workers
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if ended.iter().any(|id| id == &req.activation) {
                return Err(GrantDeny::Closed);
            }
            if self.full.load(Ordering::Acquire) {
                return Err(GrantDeny::Full);
            }
            let Some(book) = books.get_mut(&req.activation) else {
                return Err(GrantDeny::Refused);
            };
            let tombstone = global_tomb;
            if book.by_handle.len() >= super::MAX_HANDLES {
                return Err(GrantDeny::Full);
            }
            if book.ending || book.closed || book.ended {
                return Err(GrantDeny::Closed);
            }
            if !still
                || req.generation == 0
                || book.generation != req.generation
                || tombstone
                || req.cancelled.load(Ordering::Acquire)
                || req
                    .stop
                    .as_ref()
                    .is_some_and(|stop| stop.requested.load(Ordering::Acquire))
            {
                return Err(GrantDeny::Refused);
            }
            let handle = fresh_handle();
            let record = Record {
                token: req.token.clone(),
                handle: handle.clone(),
                actor: req.actor.clone(),
                session: req.session.clone(),
                generation: req.generation,
                resource: req.resource.clone(),
                action: req.action.clone(),
                expiry_ms: req
                    .token
                    .expiry()
                    .map(|expiry| expiry.unix_secs.saturating_mul(1000)),
                uses_left: req.token.constraints().max_uses(),
            };
            if !record_ok(&record) {
                return Err(GrantDeny::Refused);
            }
            let pipe = encode_message(&Message {
                op: Op::Event,
                activation: req.activation.clone(),
                generation: req.generation,
                seq: book.next_seq,
                call: None,
                index: None,
                total: None,
                chunk: None,
                stream: None,
                credit: None,
                media: None,
                document: None,
                handle: Some(handle.clone()),
                resource: Some(req.resource.clone()),
                action: Some(req.action.clone()),
                code: None,
                error: None,
                end: None,
            })
            .map_err(|_| GrantDeny::Refused)?;
            book.by_token
                .entry(token_id)
                .or_default()
                .push(handle.clone());
            book.by_handle.insert(handle.clone(), record);
            book.next_seq += 1;
            (handle, pipe)
        };
        Ok(HiddenGrant { handle, pipe })
    }
}

fn fresh_handle() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}
