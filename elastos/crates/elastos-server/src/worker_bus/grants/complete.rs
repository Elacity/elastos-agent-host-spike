use std::sync::atomic::Ordering;

use elastos_runtime::capability::CapabilityManager;
use rand::RngCore;

use super::super::codec::{encode_message, Message, Op};
use super::{record_ok, Book, CompleteGrant, GrantDeny, HiddenGrant, Record};

impl super::HomeGrants {
    pub async fn complete(
        &self,
        req: CompleteGrant,
        manager: &CapabilityManager,
    ) -> Result<HiddenGrant, GrantDeny> {
        self.pause(&self.after_mint, &self.arrived_mint).await;
        let gate = self.gate(&req.activation);
        let _held = gate.lock().await;
        let still = manager.can_still_validate(&req.token).await;
        self.pause(&self.between, &self.arrived_between).await;
        let token_id = *req.token.id();
        let global_tomb = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains(&token_id);
        let handle = {
            let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
            let floor = self.floor.load(Ordering::Acquire).max(1);
            let book = books
                .entry(req.activation.clone())
                .or_insert_with(|| Book::open(floor));
            let tombstone = global_tomb || book.tombstones.contains(&token_id);
            if book.closed || book.ended {
                return Err(GrantDeny::Closed);
            }
            if !still
                || book.generation != req.generation
                || tombstone
                || req.cancelled.load(Ordering::Acquire)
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
            if !record_ok(&record, 0) {
                return Err(GrantDeny::Refused);
            }
            book.by_token
                .entry(token_id)
                .or_default()
                .push(handle.clone());
            book.by_handle.insert(handle.clone(), record);
            handle
        };
        let seq = self.seq.fetch_add(1, Ordering::AcqRel);
        let pipe = encode_message(&Message {
            op: Op::Event,
            activation: req.activation,
            generation: req.generation,
            seq,
            call: None,
            index: None,
            total: None,
            chunk: None,
            stream: None,
            credit: None,
            media: None,
            document: None,
            handle: Some(handle.clone()),
            resource: Some(req.resource),
            action: Some(req.action),
            code: None,
            error: None,
            end: None,
        })
        .map_err(|_| GrantDeny::Refused)?;
        Ok(HiddenGrant { handle, pipe })
    }
}

fn fresh_handle() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}
