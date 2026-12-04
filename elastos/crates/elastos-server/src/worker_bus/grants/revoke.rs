use std::future::Future;
use std::sync::atomic::Ordering;

use elastos_runtime::capability::token::TokenId;

use super::EventOutcome;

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
        let _held = self.gate.lock().await;
        self.remember_revoke(activation, token_id);
        if event == EventOutcome::Saturated {
            self.mark_ended(activation);
        }
        #[cfg(test)]
        self.pause(&self.before_save, &self.arrived_save).await;
        let saved = save.await;
        if saved.is_ok() {
            // The gate excludes publication until the store owns the refusal.
            // Failed or cancelled saves keep their Home tombstone.
            self.global_tombs
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&token_id);
        }
        saved
    }

    fn remember_revoke(&self, activation: &str, token_id: TokenId) {
        let mut tombs = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        // Ordinary sessions have no worker book to retain.
        let Some(book) = books.get_mut(activation) else {
            return;
        };
        let handles = book.by_token.get(&token_id).cloned().unwrap_or_default();
        if tombs.contains(&token_id) && handles.is_empty() {
            return;
        }
        if tombs.len() >= super::MAX_TOMBS {
            self.full.store(true, Ordering::Release);
            for book in books.values_mut() {
                end_book(book);
            }
            return;
        }
        tombs.insert(token_id);
        book.generation = self.floor.fetch_add(1, Ordering::AcqRel) + 1;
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
        let _held = self.gate.lock().await;
        self.clear_books(Some(activation));
    }

    pub async fn revoke_all_books(&self, manager: &elastos_runtime::capability::CapabilityManager) {
        let _held = self.gate.lock().await;
        let epoch = manager.current_epoch();
        let settled = self
            .books
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .flat_map(|book| book.by_handle.values())
            .filter(|record| record.token.constraints().epoch() < epoch)
            .map(|record| *record.token.id())
            .collect();
        self.clear_books_except(None, &settled);
    }

    fn clear_books(&self, activation: Option<&str>) {
        self.clear_books_except(activation, &std::collections::HashSet::new());
    }

    fn clear_books_except(
        &self,
        activation: Option<&str>,
        settled: &std::collections::HashSet<TokenId>,
    ) {
        let mut tombs = self
            .global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        for (name, book) in books.iter_mut() {
            if activation.is_some_and(|activation| activation != name) {
                continue;
            }
            for id in book.by_token.keys() {
                if settled.contains(id) {
                    tombs.remove(id);
                    continue;
                }
                if tombs.len() >= super::MAX_TOMBS && !tombs.contains(id) {
                    self.full.store(true, Ordering::Release);
                    break;
                }
                tombs.insert(*id);
            }
            clear_book(book);
            book.generation = self.floor.fetch_add(1, Ordering::AcqRel) + 1;
        }
        if self.full.load(Ordering::Acquire) {
            for book in books.values_mut() {
                end_book(book);
            }
        }
    }

    pub async fn close(&self, activation: &str) {
        let _held = self.gate.lock().await;
        self.mark_ended(activation);
    }

    /// The pipe owner calls this after joining all activation tasks. The
    /// remove and any bind are one decision under the grant gate. Only the
    /// lifetime named by `generation` is removed, and that lifetime cannot be
    /// bound again.
    pub async fn remove_activation(&self, activation: &str, generation: u64) {
        let _held = self.gate.lock().await;
        self.unbind_matching(activation, generation);
        #[cfg(test)]
        self.pause(&self.during_unbind, &self.arrived_unbind).await;
    }

    fn unbind_matching(&self, activation: &str, generation: u64) {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let mut ended = self
            .ended_workers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(book) = books.get_mut(activation) else {
            return;
        };
        if !book.generation_matches(generation) {
            return;
        }
        let was_worker = book.worker || book.worker_generation > 0;
        book.ending = true;
        book.ended = true;
        book.closed = true;
        book.worker = false;
        book.clear_records();
        if !was_worker {
            books.remove(activation);
            return;
        }
        // Removal follows the pipe owner's task joins. Old entries can now
        // leave the bounded history without retaining dead books forever.
        if ended.len() == super::ENDED_CAP {
            ended.pop_front();
        }
        books.remove(activation);
        ended.push_back(activation.to_string());
    }

    fn mark_ended(&self, activation: &str) {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(book) = books.get_mut(activation) {
            end_book(book);
        }
    }
}

fn clear_book(book: &mut super::Book) {
    book.clear_records();
}

fn end_book(book: &mut super::Book) {
    book.ended = true;
    book.closed = true;
    clear_book(book);
}
