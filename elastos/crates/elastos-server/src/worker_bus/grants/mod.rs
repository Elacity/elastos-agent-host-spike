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

use std::collections::{HashMap, HashSet};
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
            next_seq: 1,
            closed: false,
            ended: false,
            by_handle: HashMap::new(),
            by_token: HashMap::new(),
            frame: None,
            streams: HashMap::new(),
        }
    }
}

pub(super) const MAX_BOOKS: usize = 256;
pub(super) const MAX_HANDLES: usize = 256;
#[cfg(not(test))]
pub(super) const MAX_TOMBS: usize = 4096;
#[cfg(test)]
pub(super) const MAX_TOMBS: usize = 4;

pub struct HomeGrants {
    books: Mutex<HashMap<String, Book>>,
    gate: tokio::sync::Mutex<()>,
    full: AtomicBool,
    global_tombs: Mutex<HashSet<TokenId>>,
    workers: Mutex<HashSet<String>>,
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
}

impl HomeGrants {
    pub fn new() -> Self {
        Self {
            books: Mutex::new(HashMap::new()),
            gate: tokio::sync::Mutex::new(()),
            full: AtomicBool::new(false),
            global_tombs: Mutex::new(HashSet::new()),
            workers: Mutex::new(HashSet::new()),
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
        }
    }

    pub fn bind_worker(&self, activation: &str) -> Result<(), GrantDeny> {
        let mut workers = self.workers.lock().unwrap_or_else(|err| err.into_inner());
        if workers.len() >= MAX_BOOKS && !workers.contains(activation) {
            return Err(GrantDeny::Full);
        }
        if self.capture(activation) == 0 {
            return Err(GrantDeny::Full);
        }
        workers.insert(activation.to_string());
        Ok(())
    }

    pub fn worker_bound(&self, activation: &str) -> bool {
        self.workers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains(activation)
    }

    pub fn capture(&self, activation: &str) -> u64 {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        if self.full.load(Ordering::Acquire)
            || (books.len() >= MAX_BOOKS && !books.contains_key(activation))
        {
            return 0;
        }
        let floor = self.floor.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        books
            .entry(activation.to_string())
            .or_insert_with(|| Book::open(floor))
            .generation
    }
}

impl Default for HomeGrants {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl HomeGrants {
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
