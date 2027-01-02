//! What the checks of a stored message proved.
//!
//! Every read of the store checks every message and receipt in it again, and
//! one message that comes in reads the store several times. With a thousand
//! messages that took seconds. A check of the same bytes for the same network
//! and Profile always ends the same way, whatever the time or the contacts are,
//! so a success is kept under the SHA-256 of exactly those bytes. One changed
//! byte has another name and is checked in full, and nothing is kept of a check
//! that failed. What depends on now, on contacts or on this Home's own
//! settings is never answered from here.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex};

use super::MAX_DIRECT_MESSAGES;
use crate::running_executable::Sha256Stream;

pub(super) type Name = [u8; 32];

/// The name of some bytes in their setting. Each part is preceded by its
/// length, so that no two lists of parts read the same.
pub(super) fn name_of(parts: &[&[u8]]) -> Name {
    let mut hash = Sha256Stream::new();
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finish()
}

/// The facts about a message that the store compares with its other messages.
pub(super) struct CheckedMessage {
    pub(super) message_id: String,
    pub(super) nonce: String,
    pub(super) envelope_sha256: String,
}

/// The newest successes, up to a number of them.
struct Newest<K, V> {
    most: usize,
    known: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Copy, V: Clone> Newest<K, V> {
    fn new(most: usize) -> Self {
        Self {
            most,
            known: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn keep(&mut self, name: K, value: V) {
        if self.known.insert(name, value).is_some() {
            return;
        }
        self.order.push_back(name);
        while self.order.len() > self.most {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
    }
}

struct Checked {
    messages: Newest<Name, Arc<CheckedMessage>>,
    receipts: Newest<Name, ()>,
    stores: Newest<Name, ()>,
}

/// Room for the full stores of two people, about two megabytes at the most.
/// With more than that, the oldest are checked again.
static CHECKED: Mutex<Option<Checked>> = Mutex::new(None);

fn with<R>(run: impl FnOnce(&mut Checked) -> R) -> R {
    let mut checked = CHECKED.lock().unwrap_or_else(|error| error.into_inner());
    run(checked.get_or_insert_with(|| Checked {
        messages: Newest::new(2 * MAX_DIRECT_MESSAGES),
        receipts: Newest::new(2 * MAX_DIRECT_MESSAGES),
        stores: Newest::new(16),
    }))
}

#[cfg(test)]
thread_local! {
    /// How many messages and receipts this thread checked in full.
    pub(super) static FULL_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn note_full_check() {
    #[cfg(test)]
    FULL_CHECKS.set(FULL_CHECKS.get() + 1);
}

/// A message whose bytes passed `check` now or before.
pub(super) fn message<E>(
    name: Name,
    check: impl FnOnce() -> Result<CheckedMessage, E>,
) -> Result<Arc<CheckedMessage>, E> {
    if let Some(known) = with(|checked| checked.messages.known.get(&name).cloned()) {
        return Ok(known);
    }
    note_full_check();
    let message = Arc::new(check()?);
    with(|checked| checked.messages.keep(name, message.clone()));
    Ok(message)
}

/// The same for a receipt together with the message it is for.
pub(super) fn receipt<E>(name: Name, check: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    if with(|checked| checked.receipts.known.contains_key(&name)) {
        return Ok(());
    }
    note_full_check();
    check()?;
    with(|checked| checked.receipts.keep(name, ()));
    Ok(())
}

/// Whether a store of exactly these bytes passed all of its checks.
pub(super) fn is_checked_store(name: &Name) -> bool {
    with(|checked| checked.stores.known.contains_key(name))
}

/// As after a restart, for these stores, messages and receipts alone.
#[cfg(test)]
pub(super) fn forget(names: &[Name]) {
    with(|checked| {
        for name in names {
            checked.stores.known.remove(name);
            checked.messages.known.remove(name);
            checked.receipts.known.remove(name);
        }
    });
}

pub(super) fn keep_checked_store(name: Name) {
    with(|checked| checked.stores.keep(name, ()));
}

/// Two messages of one store may not share an identity.
#[derive(Default)]
pub(super) struct Identities {
    ids: HashSet<String>,
    nonces: HashSet<String>,
}

impl Identities {
    pub(super) fn is_new(&mut self, message: &CheckedMessage) -> bool {
        self.ids.insert(message.message_id.clone()) && self.nonces.insert(message.nonce.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_says_where_each_part_ends() {
        assert_eq!(name_of(&[b"ab", b"c"]), name_of(&[b"ab", b"c"]));
        assert_ne!(name_of(&[b"ab", b"c"]), name_of(&[b"a", b"bc"]));
        assert_ne!(name_of(&[b"ab"]), name_of(&[b"ab", b""]));
    }

    #[test]
    fn a_failed_check_is_made_again_and_a_good_one_is_not() {
        let name = name_of(&[b"a_failed_check_is_made_again"]);
        for _ in 0..2 {
            assert_eq!(receipt(name, || Err("no")), Err("no"));
        }
        receipt(name, || Ok::<_, &str>(())).unwrap();
        receipt(name, || Err("asked again")).unwrap();
    }

    #[test]
    fn the_oldest_go_first() {
        let mut newest = Newest::new(2);
        for name in [1, 2, 1, 3] {
            newest.keep(name, name * 10);
        }
        assert_eq!(newest.known.len(), 2);
        assert_eq!(newest.order, [2, 3]);
        assert_eq!(newest.known.get(&3), Some(&30));
        assert_eq!(newest.known.get(&1), None);
    }
}
