//! Home's grant book. The signed token stays here. The worker sees an opaque handle.

mod complete;
#[cfg(test)]
mod pause;
mod publish;
mod query;
mod revoke;

#[cfg(test)]
pub(crate) use publish::test_authority_guard;
pub use publish::{authority, session_holds_token, worker_capability_line};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::CapabilityToken;

#[derive(Debug, PartialEq, Eq)]
pub enum GrantDeny {
    Refused,
    Closed,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventOutcome {
    Sent,
    Failed,
    Saturated,
}

pub struct HiddenGrant {
    pub handle: String,
    pub pipe: Vec<u8>,
}

pub struct CompleteGrant {
    pub activation: String,
    pub session: String,
    pub actor: String,
    pub generation: u64,
    pub token: CapabilityToken,
    pub resource: String,
    pub action: String,
    pub cancelled: std::sync::Arc<AtomicBool>,
    pub stop: Option<std::sync::Arc<crate::resource_bridge::ActivationStopFlag>>,
}

struct Record {
    token: CapabilityToken,
    handle: String,
    actor: String,
    session: String,
    generation: u64,
    resource: String,
    action: String,
    expiry_ms: Option<u64>,
    uses_left: Option<u32>,
}

fn record_ok(record: &Record) -> bool {
    let Ok(elapsed) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    let now_ms = elapsed.as_millis();
    let named = !record.actor.is_empty()
        && !record.session.is_empty()
        && !record.resource.is_empty()
        && !record.action.is_empty()
        && record.handle.len() == 64
        && record.generation > 0;
    let live = record.expiry_ms.is_none_or(|ms| now_ms < u128::from(ms));
    named && live && record.token.id().as_bytes().len() == 16
}

struct FrameMark {
    principal: String,
    handle: String,
}

struct StreamMark {
    handle: String,
}

struct Book {
    generation: u64,
    /// Generation of the worker lifetime. Revocation bumps `generation` and
    /// leaves this value in place, so a late remove of this lifetime cannot
    /// match a newer bind.
    worker_generation: u64,
    worker: bool,
    ending: bool,
    next_seq: u64,
    closed: bool,
    ended: bool,
    by_handle: HashMap<String, Record>,
    by_token: HashMap<TokenId, Vec<String>>,
    frame: Option<FrameMark>,
    streams: HashMap<u64, StreamMark>,
}

impl Book {
    fn open(generation: u64) -> Self {
        Self {
            generation,
            worker_generation: 0,
            worker: false,
            ending: false,
            next_seq: 1,
            closed: false,
            ended: false,
            by_handle: HashMap::new(),
            by_token: HashMap::new(),
            frame: None,
            streams: HashMap::new(),
        }
    }

    fn clear_records(&mut self) {
        self.by_handle.clear();
        self.by_token.clear();
        self.frame = None;
        self.streams.clear();
    }

    fn generation_matches(&self, generation: u64) -> bool {
        generation > 0 && (self.generation == generation || self.worker_generation == generation)
    }

    fn live_worker(&self) -> bool {
        self.worker
            && !self.ending
            && !self.ended
            && !self.closed
            && self.generation > 0
            && self.worker_generation > 0
    }
}

/// What a capability request may receive for this activation.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkerPosture {
    /// Not a worker. The guest may receive the signed token.
    Open,
    /// Bound worker. The guest receives an opaque handle for this generation.
    Live(u64),
    /// This worker lifetime has ended. No signed token is returned.
    Ended,
}

pub(super) const MAX_BOOKS: usize = 256;
pub(super) const MAX_HANDLES: usize = 256;
/// Ended worker lifetimes remembered after their book is released.
pub(super) const ENDED_CAP: usize = 4096;
#[cfg(not(test))]
pub(super) const MAX_TOMBS: usize = 4096;
#[cfg(test)]
pub(super) const MAX_TOMBS: usize = 4;

pub struct HomeGrants {
    books: Mutex<HashMap<String, Book>>,
    /// Recently joined worker activations, oldest first. Retained IDs remain
    /// closed; the pipe owner uses a fresh ID for each new activation.
    ended_workers: Mutex<VecDeque<String>>,
    gate: tokio::sync::Mutex<()>,
    full: AtomicBool,
    global_tombs: Mutex<HashSet<TokenId>>,
    floor: AtomicU64,
    #[cfg(test)]
    after_mint: AtomicBool,
    #[cfg(test)]
    between: AtomicBool,
    #[cfg(test)]
    before_save: AtomicBool,
    #[cfg(test)]
    arrived_mint: AtomicBool,
    #[cfg(test)]
    arrived_between: AtomicBool,
    #[cfg(test)]
    arrived_save: AtomicBool,
    #[cfg(test)]
    during_unbind: AtomicBool,
    #[cfg(test)]
    arrived_unbind: AtomicBool,
}

impl HomeGrants {
    pub fn new() -> Self {
        Self {
            books: Mutex::new(HashMap::new()),
            ended_workers: Mutex::new(VecDeque::new()),
            gate: tokio::sync::Mutex::new(()),
            full: AtomicBool::new(false),
            global_tombs: Mutex::new(HashSet::new()),
            floor: AtomicU64::new(1),
            #[cfg(test)]
            after_mint: AtomicBool::new(false),
            #[cfg(test)]
            between: AtomicBool::new(false),
            #[cfg(test)]
            before_save: AtomicBool::new(false),
            #[cfg(test)]
            arrived_mint: AtomicBool::new(false),
            #[cfg(test)]
            arrived_between: AtomicBool::new(false),
            #[cfg(test)]
            arrived_save: AtomicBool::new(false),
            #[cfg(test)]
            during_unbind: AtomicBool::new(false),
            #[cfg(test)]
            arrived_unbind: AtomicBool::new(false),
        }
    }

    /// Bind this activation as a worker. The decision shares the grant gate
    /// with removal: an ending or ended lifetime is not bound again, and a
    /// second bind of a live worker starts a new lifetime the old remove
    /// cannot clear.
    pub async fn bind_worker(&self, activation: &str) -> Result<(), GrantDeny> {
        let _held = self.gate.lock().await;
        if self.full.load(Ordering::Acquire) {
            return Err(GrantDeny::Full);
        }
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let ended = self
            .ended_workers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if ended.iter().any(|id| id == activation) {
            return Err(GrantDeny::Closed);
        }
        if let Some(book) = books.get_mut(activation) {
            if book.ending || book.ended || book.closed {
                return Err(GrantDeny::Closed);
            }
            if book.worker {
                let next = self.next_generation();
                book.clear_records();
                book.generation = next;
                book.worker_generation = next;
                book.worker = true;
                book.ending = false;
                book.ended = false;
                book.closed = false;
                book.next_seq = 1;
            } else {
                book.worker = true;
                if book.worker_generation == 0 {
                    book.worker_generation = book.generation;
                }
            }
            return Ok(());
        }
        if books.len() >= MAX_BOOKS {
            return Err(GrantDeny::Full);
        }
        let generation = self.next_generation();
        let mut book = Book::open(generation);
        book.worker = true;
        book.worker_generation = generation;
        books.insert(activation.to_string(), book);
        Ok(())
    }

    pub fn worker_bound(&self, activation: &str) -> bool {
        matches!(self.worker_posture(activation), WorkerPosture::Live(_))
    }

    /// One read of the worker decision. Live, ended, and ordinary guests do
    /// not tear across the book and the ended-worker record.
    pub fn worker_posture(&self, activation: &str) -> WorkerPosture {
        let books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let ended = self
            .ended_workers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(book) = books.get(activation) {
            if book.live_worker() {
                return WorkerPosture::Live(book.generation);
            }
            if book.worker_generation > 0 && (book.ending || book.ended || book.closed) {
                return WorkerPosture::Ended;
            }
        }
        if ended.iter().any(|id| id == activation) {
            WorkerPosture::Ended
        } else {
            WorkerPosture::Open
        }
    }

    /// Capture the current grant generation. Zero refuses a closed lifetime
    /// or a full book; retained ended worker IDs stay closed after removal.
    pub fn capture(&self, activation: &str) -> u64 {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let ended = self
            .ended_workers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if ended.iter().any(|id| id == activation)
            || books
                .get(activation)
                .is_some_and(|book| book.ending || book.ended || book.closed)
        {
            return 0;
        }
        if self.full.load(Ordering::Acquire)
            || (books.len() >= MAX_BOOKS && !books.contains_key(activation))
        {
            return 0;
        }
        let generation = self.next_generation();
        books
            .entry(activation.to_string())
            .or_insert_with(|| Book::open(generation))
            .generation
    }

    fn next_generation(&self) -> u64 {
        self.floor.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }
}

impl Default for HomeGrants {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl HomeGrants {
    pub(super) fn ended_count_for_test(&self) -> usize {
        self.ended_workers.lock().unwrap().len()
    }
    pub(super) fn book_count_for_test(&self) -> usize {
        self.books.lock().unwrap().len()
    }
    pub(super) fn expire_for_test(&self, activation: &str, handle: &str) {
        self.books
            .lock()
            .unwrap()
            .get_mut(activation)
            .unwrap()
            .by_handle
            .get_mut(handle)
            .unwrap()
            .expiry_ms = Some(1);
    }
}
