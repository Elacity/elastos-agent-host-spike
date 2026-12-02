//! Home's grant book. The signed token stays here. The worker sees an opaque handle.

mod complete;
mod pause;
mod publish;
mod query;
mod revoke;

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

fn record_ok(record: &Record, now_ms: u64) -> bool {
    let named = !record.actor.is_empty()
        && !record.session.is_empty()
        && !record.resource.is_empty()
        && !record.action.is_empty()
        && record.handle.len() == 64
        && record.generation > 0;
    let live = record.expiry_ms.is_none_or(|ms| now_ms < ms);
    named && live && record.token.id().as_bytes().len() == 16
}

struct FrameMark {
    principal: String,
    handle: String,
    generation: u64,
}

struct StreamMark {
    handle: String,
    generation: u64,
}

struct Book {
    generation: u64,
    closed: bool,
    ended: bool,
    by_handle: HashMap<String, Record>,
    by_token: HashMap<TokenId, Vec<String>>,
    tombstones: HashSet<TokenId>,
    frame: Option<FrameMark>,
    streams: HashMap<u64, StreamMark>,
}

impl Book {
    fn open(generation: u64) -> Self {
        Self {
            generation,
            closed: false,
            ended: false,
            by_handle: HashMap::new(),
            by_token: HashMap::new(),
            tombstones: HashSet::new(),
            frame: None,
            streams: HashMap::new(),
        }
    }
}

pub struct HomeGrants {
    books: Mutex<HashMap<String, Book>>,
    gates: Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    global_tombs: Mutex<HashSet<TokenId>>,
    workers: Mutex<HashSet<String>>,
    floor: AtomicU64,
    after_mint: AtomicBool,
    between: AtomicBool,
    before_save: AtomicBool,
    arrived_mint: AtomicBool,
    arrived_between: AtomicBool,
    arrived_save: AtomicBool,
    seq: AtomicU64,
}

impl HomeGrants {
    pub fn new() -> Self {
        Self {
            books: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            global_tombs: Mutex::new(HashSet::new()),
            workers: Mutex::new(HashSet::new()),
            floor: AtomicU64::new(1),
            after_mint: AtomicBool::new(false),
            between: AtomicBool::new(false),
            before_save: AtomicBool::new(false),
            arrived_mint: AtomicBool::new(false),
            arrived_between: AtomicBool::new(false),
            arrived_save: AtomicBool::new(false),
            seq: AtomicU64::new(1),
        }
    }

    pub fn bind_worker(&self, activation: &str) {
        self.workers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(activation.to_string());
    }

    pub fn worker_bound(&self, activation: &str) -> bool {
        self.workers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains(activation)
    }

    pub fn capture(&self, activation: &str) -> u64 {
        let mut books = self.books.lock().unwrap_or_else(|err| err.into_inner());
        let floor = self.floor.load(Ordering::Acquire).max(1);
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
