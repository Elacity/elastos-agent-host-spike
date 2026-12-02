use std::future::Future;
use std::sync::atomic::Ordering;

use elastos_runtime::capability::token::TokenId;

use super::{Book, EventOutcome};

impl super::HomeGrants {
    pub async fn revoke_token<S>(
        &self,
        activation: &str,
        token_id: TokenId,
        save: S,
        event: EventOutcome,
    ) -> Result<(), String>
    where
        S: Future<Output = Result<(), String>>,
    {
        let gate = self.gate(activation);
        let _held = gate.lock().await;
        self.remember_revoke(activation, token_id);
        self.pause(&self.before_save, &self.arrived_save).await;
        let saved = save.await;
        if event == EventOutcome::Saturated {
            self.mark_ended(activation);
        }
        saved
    }

    fn remember_revoke(&self, activation: &str, token_id: TokenId) {
        let mut tombs = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let floor = self.floor.load(Ordering::Acquire).max(1);
        let book = books
            .entry(activation.to_string())
            .or_insert_with(|| Book::open(floor));
        let handles = book.by_token.get(&token_id).cloned().unwrap_or_default();
        if book.tombstones.contains(&token_id) && handles.is_empty() {
            return;
        }
        tombs.insert(token_id);
        book.tombstones.insert(token_id);
        book.generation = book.generation.wrapping_add(1);
        for handle in &handles {
            book.by_handle.remove(handle);
        }
        book.by_token.remove(&token_id);
        if book
            .frame
            .as_ref()
            .is_some_and(|frame| handles.iter().any(|handle| handle == &frame.handle))
        {
            book.frame = None;
        }
        book.streams
            .retain(|_, stream| !handles.iter().any(|handle| handle == &stream.handle));
    }

    pub async fn revoke_all(&self, activation: &str) {
        let gate = self.gate(activation);
        let _held = gate.lock().await;
        self.floor.fetch_add(1, Ordering::AcqRel);
        let floor = self.floor.load(Ordering::Acquire);
        let mut tombs = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let book = books
            .entry(activation.to_string())
            .or_insert_with(|| Book::open(floor));
        for id in book.by_token.keys().copied().collect::<Vec<_>>() {
            tombs.insert(id);
            book.tombstones.insert(id);
        }
        book.by_handle.clear();
        book.by_token.clear();
        book.frame = None;
        book.streams.clear();
        book.generation = book.generation.wrapping_add(1).max(floor);
    }

    pub async fn close(&self, activation: &str) {
        let gate = self.gate(activation);
        let _held = gate.lock().await;
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let floor = self.floor.load(Ordering::Acquire).max(1);
        let book = books
            .entry(activation.to_string())
            .or_insert_with(|| Book::open(floor));
        book.closed = true;
        book.generation = book.generation.wrapping_add(1);
        book.by_handle.clear();
        book.by_token.clear();
        book.frame = None;
        book.streams.clear();
    }

    fn mark_ended(&self, activation: &str) {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(book) = books.get_mut(activation) {
            book.ended = true;
            book.closed = true;
        }
    }
}
