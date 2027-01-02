//! The only key store that test builds have. It lives in memory and belongs to
//! one Home folder of one test.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use super::{Nowhere, Patient, Store, Trouble};
use crate::home_key_custody::Key;

#[derive(Default)]
struct Inside {
    items: BTreeMap<String, Key>,
    /// What it answers instead of doing anything.
    trouble: Option<Trouble>,
    /// It gives back a key other than the one it was given.
    garbled: bool,
    /// Names it keeps and does not give to this program.
    withheld: Vec<String>,
    held: bool,
    questions: usize,
    answers: usize,
}

#[derive(Clone, Default)]
pub(crate) struct StandIn(Arc<(Mutex<Inside>, Condvar)>);

/// Until this is dropped the store answers nobody.
pub(crate) struct Hold(StandIn);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.inside().held = false;
        self.0 .0 .1.notify_all();
    }
}

impl StandIn {
    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.0 .0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn answer<T>(&self, act: impl FnOnce(&mut Inside) -> Result<T, Trouble>) -> Result<T, Trouble> {
        let mut inside = self.inside();
        inside.questions += 1;
        let mut inside = self
            .0
             .1
            .wait_while(inside, |inside| inside.held)
            .unwrap_or_else(|error| error.into_inner());
        let said = match inside.trouble {
            Some(trouble) => Err(trouble),
            None => act(&mut inside),
        };
        inside.answers += 1;
        drop(inside);
        self.0 .1.notify_all();
        said
    }

    /// Give this Home the store. Until then the Home has none.
    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn belongs_to(&self, home: &Path) {
        let patient = Patient::new(Arc::new(self.clone()), Duration::from_secs(20));
        homes().insert(crate::auth_state_files::home_key(home), patient);
    }

    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn trouble(&self, trouble: Option<Trouble>) {
        self.inside().trouble = trouble;
    }

    pub(crate) fn garble(&self, garbled: bool) {
        self.inside().garbled = garbled;
    }

    /// The program was updated, so the store does not know it any more. Keys
    /// that are saved from now on are given out again.
    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn program_was_updated(&self) {
        let mut inside = self.inside();
        inside.withheld = inside.items.keys().cloned().collect();
    }

    pub(crate) fn hold(&self) -> Hold {
        self.inside().held = true;
        Hold(self.clone())
    }

    /// Wait until every question so far has its answer.
    pub(crate) fn answered(&self) {
        drop(
            self.0
                 .1
                .wait_while(self.inside(), |inside| inside.answers < inside.questions)
                .unwrap_or_else(|error| error.into_inner()),
        );
    }

    pub(crate) fn questions(&self) -> usize {
        self.inside().questions
    }

    pub(crate) fn items(&self) -> Vec<String> {
        self.inside().items.keys().cloned().collect()
    }

    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn keys(&self) -> Vec<Key> {
        self.inside().items.values().cloned().collect()
    }
}

impl Store for StandIn {
    fn offered(&self) -> bool {
        self.inside().trouble != Some(Trouble::Absent)
    }

    fn create(&self, item: &str, key: &Key) -> Result<(), Trouble> {
        self.answer(|inside| {
            if inside.items.contains_key(item) {
                return Err(Trouble::Refused);
            }
            inside.items.insert(item.to_owned(), key.clone());
            Ok(())
        })
    }

    fn read(&self, item: &str) -> Result<Key, Trouble> {
        self.answer(|inside| {
            let mut key = inside.items.get(item).cloned().ok_or(Trouble::Gone)?;
            if inside.withheld.iter().any(|name| name == item) {
                return Err(Trouble::Refused);
            }
            if inside.garbled {
                key[0] ^= 1;
            }
            Ok(key)
        })
    }

    fn remove(&self, item: &str) -> Result<(), Trouble> {
        self.answer(|inside| {
            inside.items.remove(item);
            Ok(())
        })
    }
}

fn homes() -> MutexGuard<'static, HashMap<PathBuf, Patient>> {
    static HOMES: LazyLock<Mutex<HashMap<PathBuf, Patient>>> = LazyLock::new(Mutex::default);
    HOMES.lock().unwrap_or_else(|error| error.into_inner())
}

/// The key keeper of a test is a process of its own and has a store of its own.
static OF_KEEPER: LazyLock<StandIn> = LazyLock::new(StandIn::default);

pub(crate) fn of(home: &Path) -> Patient {
    let store = || -> Arc<dyn Store> {
        match crate::key_keeper::keeping() {
            true => Arc::new(OF_KEEPER.clone()),
            false => Arc::new(Nowhere),
        }
    };
    homes()
        .get(&crate::auth_state_files::home_key(home))
        .cloned()
        .unwrap_or_else(|| Patient::new(store(), Duration::from_secs(20)))
}
