use elastos_runtime::capability::token::TokenId;

use super::{record_ok, FrameMark, StreamMark};

impl super::HomeGrants {
    pub fn lists(&self, activation: &str, token_id: &TokenId) -> bool {
        let books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        books.get(activation).is_some_and(|book| {
            book.by_token.get(token_id).is_some_and(|handles| {
                handles.iter().any(|handle| {
                    book.by_handle
                        .get(handle)
                        .is_some_and(|record| record.session == activation && record_ok(record, 0))
                })
            })
        })
    }

    pub fn handle_count(&self, activation: &str) -> usize {
        self.books
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(activation)
            .map(|book| book.by_handle.len())
            .unwrap_or(0)
    }

    pub fn generation(&self, activation: &str) -> u64 {
        self.books
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(activation)
            .map(|book| book.generation)
            .unwrap_or(0)
    }

    pub fn tombstoned(&self, token_id: &TokenId) -> bool {
        self.global_tombs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains(token_id)
    }

    pub fn spend(&self, activation: &str, handle: &str) {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let Some(book) = books.get_mut(activation) else {
            return;
        };
        if let Some(record) = book.by_handle.get_mut(handle) {
            if let Some(left) = record.uses_left.as_mut() {
                *left = left.saturating_sub(1);
            }
        }
    }

    pub fn commit_frame(
        &self,
        activation: &str,
        generation: u64,
        principal: &str,
        handle: &str,
    ) -> bool {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let Some(book) = books.get_mut(activation) else {
            return false;
        };
        let intact = book
            .by_handle
            .get(handle)
            .is_some_and(|record| record_ok(record, 0));
        if book.closed || book.generation != generation || !intact {
            return false;
        }
        book.frame = Some(FrameMark {
            principal: principal.to_string(),
            handle: handle.to_string(),
            generation,
        });
        true
    }

    pub fn commit_stream(
        &self,
        activation: &str,
        generation: u64,
        stream: u64,
        handle: &str,
    ) -> bool {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let Some(book) = books.get_mut(activation) else {
            return false;
        };
        let intact = book
            .by_handle
            .get(handle)
            .is_some_and(|record| record_ok(record, 0));
        if book.closed || book.generation != generation || !intact {
            return false;
        }
        book.streams.insert(
            stream,
            StreamMark {
                handle: handle.to_string(),
                generation,
            },
        );
        true
    }

    pub fn frame_live(&self, activation: &str, principal: &str) -> bool {
        let books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        books.get(activation).is_some_and(|book| {
            book.frame.as_ref().is_some_and(|frame| {
                frame.principal == principal
                    && frame.generation == book.generation
                    && book.by_handle.contains_key(&frame.handle)
            })
        })
    }

    pub fn stream_live(&self, activation: &str, stream: u64) -> bool {
        let books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        books.get(activation).is_some_and(|book| {
            book.streams.get(&stream).is_some_and(|mark| {
                book.by_handle.contains_key(&mark.handle) && mark.generation == book.generation
            })
        })
    }
}
