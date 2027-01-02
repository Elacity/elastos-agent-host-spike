//! The key store of the computer that runs Home: the login Keychain of a Mac,
//! the Secret Service of a Linux desktop.
//!
//! Home keeps one random key there for each time an owner chose it. That key
//! opens nothing without the file beside Home's other keys, and the passphrase
//! never depends on it. Every question has an end: a store that does not answer
//! is a store that did not open Home.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crate::home_key_custody::Key;

#[cfg(any(target_os = "linux", test))]
mod dbus;
#[cfg(any(target_os = "macos", test))]
mod mac;
#[cfg(any(target_os = "linux", test))]
mod secret_service;
#[cfg(test)]
pub(crate) mod stand_in;
#[cfg(test)]
mod stand_in_desktop;

/// What a person can find in the store, by this name.
pub(crate) const ITEM_LABEL: &str = "ElastOS Home key";
#[cfg(any(target_os = "macos", target_os = "linux", test))]
const SERVICE: &str = "org.elastos.runtime.home-key";

/// The kind of store, as the file beside Home's keys names it.
#[cfg(target_os = "macos")]
pub(crate) const KIND: &str = "macos-login-keychain";
#[cfg(not(target_os = "macos"))]
pub(crate) const KIND: &str = "linux-secret-service";

/// The store in the words a person reads.
#[cfg(target_os = "macos")]
macro_rules! the_store {
    ($end:literal) => {
        concat!("The Keychain of the Mac that runs this Home", $end)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! the_store {
    ($end:literal) => {
        concat!("The key store of the computer that runs this Home", $end)
    };
}
pub(crate) use the_store;

/// The short name of the store, for a button.
#[cfg(target_os = "macos")]
pub(crate) const SHORT_NAME: &str = "Keychain";
#[cfg(not(target_os = "macos"))]
pub(crate) const SHORT_NAME: &str = "key store";

pub(crate) const ABSENT: &str =
    the_store!(" cannot be used from here. Open Home with your passphrase.");
pub(crate) const LOCKED: &str =
    the_store!(" is locked. Unlock it there, or open Home with your passphrase.");
pub(crate) const REFUSED: &str = the_store!(" did not give this version of Home the key. Open Home with your passphrase once, and Home saves the key there again.");
pub(crate) const GONE: &str = the_store!(" does not have the key of this Home. That happens when Home was moved to another computer. Open Home with your passphrase. Then you can turn this on again in Home keys.");
pub(crate) const SILENT: &str = the_store!(" did not answer. Open Home with your passphrase.");

/// Why the store did not do what Home asked.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Trouble {
    /// There is no store that this program can use.
    Absent,
    /// The person has to unlock it first.
    Locked,
    /// It has the key and does not give it to this program.
    Refused,
    /// It does not have the key.
    Gone,
    /// It did not answer in time, or not in a way Home understands.
    Silent,
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Absent => ABSENT,
            Self::Locked => LOCKED,
            Self::Refused => REFUSED,
            Self::Gone => GONE,
            Self::Silent => SILENT,
        })
    }
}
impl std::error::Error for Trouble {}

/// One store of one person. A key has a random name, so two Homes never meet.
pub(crate) trait Store: Send + Sync {
    /// Whether it makes sense to offer it here. Asks the store nothing.
    fn offered(&self) -> bool;
    /// Never replaces a key.
    fn create(&self, item: &str, key: &Key) -> Result<(), Trouble>;
    fn read(&self, item: &str) -> Result<Key, Trouble>;
    /// A key that is not there is removed.
    fn remove(&self, item: &str) -> Result<(), Trouble>;
}

/// A store that can keep nobody waiting.
#[derive(Clone)]
pub(crate) struct Patient {
    store: Arc<dyn Store>,
    /// A question that never came back is still under way.
    asked: Arc<AtomicBool>,
    patience: Duration,
}

impl Patient {
    fn new(store: Arc<dyn Store>, patience: Duration) -> Self {
        Self {
            store,
            asked: Arc::default(),
            patience,
        }
    }

    pub(crate) fn offered(&self) -> bool {
        self.store.offered()
    }

    /// Keep the key and read it back. Nothing stays when that fails.
    pub(crate) fn save(&self, item: &str, key: &Key) -> Result<(), Trouble> {
        let (name, wanted) = (item.to_owned(), key.clone());
        self.ask(move |store| {
            store.create(&name, &wanted)?;
            let kept = store.read(&name).and_then(|kept| {
                if kept == wanted {
                    Ok(())
                } else {
                    Err(Trouble::Refused)
                }
            });
            if kept.is_err() {
                let _ = store.remove(&name);
            }
            kept
        })
    }

    pub(crate) fn read(&self, item: &str) -> Result<Key, Trouble> {
        let name = item.to_owned();
        self.ask(move |store| store.read(&name))
    }

    pub(crate) fn remove(&self, item: &str) -> Result<(), Trouble> {
        let name = item.to_owned();
        self.ask(move |store| store.remove(&name))
    }

    /// The store runs on a thread of its own. A call into it cannot be broken
    /// off, so the next question waits for nothing while one still hangs.
    fn ask<T: Send + 'static>(
        &self,
        question: impl FnOnce(&dyn Store) -> Result<T, Trouble> + Send + 'static,
    ) -> Result<T, Trouble> {
        // Only Runtime holds Home's keys.
        if elastos_identity::object_helper_process() {
            return Err(Trouble::Absent);
        }
        if self.asked.swap(true, Ordering::AcqRel) {
            return Err(Trouble::Silent);
        }
        struct Answered(Arc<AtomicBool>);
        impl Drop for Answered {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let answered = Answered(self.asked.clone());
        let store = self.store.clone();
        let (answer, waiting) = mpsc::channel();
        std::thread::Builder::new()
            .name("home-key-store".into())
            .spawn(move || {
                let said = question(&*store);
                // The next question can start before this answer is read.
                drop(answered);
                let _ = answer.send(said);
            })
            .map_err(|_| Trouble::Silent)?;
        waiting
            .recv_timeout(self.patience)
            .unwrap_or(Err(Trouble::Silent))
    }
}

/// `ELASTOS_HOME_KEY_STORE=off` on the program that runs Home turns the store
/// off for everybody. Home then opens with the passphrase only.
#[cfg(not(test))]
fn switched_off() -> bool {
    std::env::var_os("ELASTOS_HOME_KEY_STORE").is_some_and(|value| value == "off")
}

/// The store of this computer. Test builds of this crate know only stand-ins,
/// so no test can reach the store of the person who runs it.
#[cfg(not(test))]
pub(crate) fn of(_home: &std::path::Path) -> Patient {
    static STORE: std::sync::LazyLock<Patient> = std::sync::LazyLock::new(|| {
        #[cfg(target_os = "macos")]
        let store: Arc<dyn Store> = Arc::new(mac::Login(mac::Security));
        #[cfg(target_os = "linux")]
        let store: Arc<dyn Store> = Arc::new(secret_service::Desktop::of_this_session());
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let store: Arc<dyn Store> = Arc::new(Nowhere);
        // A desktop may have to start its store first.
        Patient::new(store, Duration::from_secs(10))
    });
    if switched_off() {
        return Patient::new(Arc::new(Nowhere), Duration::from_secs(1));
    }
    STORE.clone()
}

#[cfg(test)]
pub(crate) use stand_in::of;

/// A computer without a store that Home can use.
struct Nowhere;

impl Store for Nowhere {
    fn offered(&self) -> bool {
        false
    }
    fn create(&self, _: &str, _: &Key) -> Result<(), Trouble> {
        Err(Trouble::Absent)
    }
    fn read(&self, _: &str) -> Result<Key, Trouble> {
        Err(Trouble::Absent)
    }
    fn remove(&self, _: &str) -> Result<(), Trouble> {
        Err(Trouble::Absent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_does_not_read_back_is_not_kept() {
        let kept = stand_in::StandIn::default();
        let store = Patient::new(Arc::new(kept.clone()), Duration::from_secs(20));
        let key = Key::new([7; 32]);
        store.save("one", &key).unwrap();
        assert!(store.read("one").unwrap() == key);
        kept.garble(true);
        assert_eq!(store.save("two", &key), Err(Trouble::Refused));
        kept.garble(false);
        assert_eq!(kept.items(), ["one"]);
        assert_eq!(store.read("two").err(), Some(Trouble::Gone));
        // The same name again never replaces what is there.
        assert!(store.save("one", &Key::new([8; 32])).is_err());
        assert!(store.read("one").unwrap() == key);
        store.remove("one").unwrap();
        store.remove("one").unwrap();
        assert!(kept.items().is_empty());
    }

    #[test]
    fn a_store_that_hangs_keeps_nobody_waiting_and_works_again_later() {
        let kept = stand_in::StandIn::default();
        let store = Patient::new(Arc::new(kept.clone()), Duration::from_millis(50));
        let hold = kept.hold();
        let started = std::time::Instant::now();
        assert_eq!(store.read("one").err(), Some(Trouble::Silent));
        // Its patience is a twentieth of a second. A busy machine needs longer.
        assert!(started.elapsed() < Duration::from_secs(10));
        // The first question still hangs. The second does not even begin.
        assert_eq!(store.read("one").err(), Some(Trouble::Silent));
        assert_eq!(kept.questions(), 1);
        drop(hold);
        kept.answered();
        let store = Patient {
            patience: Duration::from_secs(20),
            ..store
        };
        let limit = std::time::Instant::now() + Duration::from_secs(20);
        while store.asked.load(Ordering::Acquire) {
            assert!(std::time::Instant::now() < limit, "the store stayed busy");
            std::thread::yield_now();
        }
        store.save("one", &Key::new([1; 32])).unwrap();
        assert!(store.read("one").is_ok());
    }

    #[test]
    fn a_store_that_breaks_is_one_that_did_not_answer() {
        struct Broken;
        impl Store for Broken {
            fn offered(&self) -> bool {
                true
            }
            fn create(&self, _: &str, _: &Key) -> Result<(), Trouble> {
                panic!("the store broke")
            }
            fn read(&self, _: &str) -> Result<Key, Trouble> {
                panic!("the store broke")
            }
            fn remove(&self, _: &str) -> Result<(), Trouble> {
                Ok(())
            }
        }
        let store = Patient::new(Arc::new(Broken), Duration::from_secs(20));
        assert_eq!(store.read("one").err(), Some(Trouble::Silent));
        // It let go of the store, so the next question is asked.
        assert_eq!(store.remove("one"), Ok(()));
    }

    #[test]
    fn a_computer_without_a_store_offers_none() {
        let store = Patient::new(Arc::new(Nowhere), Duration::from_secs(20));
        assert!(!store.offered());
        let key = Key::new([1; 32]);
        assert_eq!(store.save("one", &key), Err(Trouble::Absent));
        assert_eq!(store.read("one").err(), Some(Trouble::Absent));
        assert_eq!(store.remove("one"), Err(Trouble::Absent));
    }

    /// Each sentence says what the owner can do, and none of them says that the
    /// Home is lost.
    #[test]
    fn every_trouble_names_the_passphrase_as_the_way_in() {
        for trouble in [
            Trouble::Absent,
            Trouble::Locked,
            Trouble::Refused,
            Trouble::Gone,
            Trouble::Silent,
        ] {
            let text = trouble.to_string();
            assert!(text.contains("with your passphrase"), "{text}");
            for word in ["Internet", "network", "Carrier", "DID"] {
                assert!(!text.contains(word), "{text}");
            }
        }
    }
}
