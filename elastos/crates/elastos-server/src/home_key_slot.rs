//! A second way to Home's keys, beside the passphrase: the key store of the
//! computer that runs Home.
//!
//! The passphrase makes a key, and that key opens both of Home's wrapped files.
//! `home-key-store.enc` holds the same key once more, wrapped by a random key
//! that only the store has. The file alone opens nothing, and neither does the
//! store. Everything here can go away and the passphrase still opens Home, so
//! no step below ever touches the files that the passphrase opens.
//!
//! The caller holds the Home operation gate.
//!
//! When a key keeper has the keys of this Home, it does all of this, and Home
//! only asks for it.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use anyhow::{anyhow, ensure, Context, Result};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::auth::recovery_archive_custody::open_with_any;
use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::{
    home_key, observe_optional_regular_file_identity, open_verified_private_file,
    sync_parent_directory, write_secret_json_atomic,
};
use crate::home_key_custody::{HomeKekBackend, Key, WrappedHomeKeyEnvelopeV1 as Envelope};
use crate::home_key_store::{self as store, the_store, Trouble};

const SCHEMA: &str = "elastos.home.key-store/v1";
pub(crate) const FILE: &str = "home-key-store.enc";
const LONGEST: u64 = 4096;

pub(crate) const OFF: &str =
    the_store!(" is not turned on for this Home. Open Home with your passphrase.");
pub(crate) const STALE: &str = the_store!(" still has the key from before your passphrase was changed. Open Home with your passphrase once, and Home saves the new one there.");
pub(crate) const UNFIT: &str = the_store!(" has a key that does not fit this Home. Open Home with your passphrase once, and Home saves a new one there.");
pub(crate) const UNREADABLE: &str = say!("server.the_file_elastos_system_auth_home_key_store");
/// The store could not be asked to forget the key, and that is no danger.
pub(crate) const LEFT_BEHIND: &str = the_store!(" still has an entry called ElastOS Home key. It opens nothing any more, and you can delete it there.");

/// Why the store did not open Home.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Problem {
    Store(Trouble),
    Off,
    /// The passphrase has changed since the store got its key.
    Stale,
    /// What the store gave opens something else.
    Unfit,
    Unreadable,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Store(trouble) => return trouble.fmt(f),
            Self::Off => OFF,
            Self::Stale => STALE,
            Self::Unfit => UNFIT,
            Self::Unreadable => UNREADABLE,
        })
    }
}
impl std::error::Error for Problem {}

/// The last problem of each Home, so that its owner can read it and Home knows
/// what the next passphrase has to repair.
fn problems() -> MutexGuard<'static, HashMap<PathBuf, Problem>> {
    static PROBLEMS: LazyLock<Mutex<HashMap<PathBuf, Problem>>> = LazyLock::new(Mutex::default);
    PROBLEMS.lock().unwrap_or_else(|error| error.into_inner())
}

fn note(dir: &Path, problem: Option<Problem>) {
    match problem {
        Some(problem) => problems().insert(home_key(dir), problem),
        None => problems().remove(&home_key(dir)),
    };
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    schema: String,
    /// Which kind of store has the key. Another kind is another computer.
    store: String,
    /// The name of the key in the store. It says nothing about this Home.
    item: String,
    /// The salt of the passphrase that made the wrapped key.
    salt: [u8; 16],
    nonce: [u8; 12],
    ciphertext: String,
}

enum Found {
    Off,
    Unreadable,
    On(Slot),
}

impl Slot {
    fn aad(&self, did: &str) -> Result<Vec<u8>> {
        let binding = (SCHEMA, &self.store, &self.item, did, self.salt);
        Ok(serde_json::to_vec(&binding)?)
    }

    fn seal(did: &str, item: &str, salt: [u8; 16], with: &Key, kek: &Key) -> Result<Self> {
        let mut slot = Self {
            schema: SCHEMA.into(),
            store: store::KIND.into(),
            item: item.into(),
            salt,
            nonce: rand::random(),
            ciphertext: String::new(),
        };
        slot.ciphertext = encrypt(&with[..], &slot.nonce, &kek[..], &slot.aad(did)?)?;
        Ok(slot)
    }

    fn open(&self, did: &str, with: &Key) -> Result<Key> {
        let sealed =
            b64_url_decode(&self.ciphertext).map_err(|_| anyhow!("invalid key store file"))?;
        let kek = decrypt(&with[..], &self.nonce, &sealed, &self.aad(did)?)?;
        Key::from_slice(&kek, "invalid key store file")
    }

    fn checked(self) -> Result<Self> {
        let plain_name = self.item.len() == 32
            && self
                .item
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let sealed = b64_url_decode(&self.ciphertext).map_err(|_| anyhow!("invalid encoding"))?;
        ensure!(
            self.schema == SCHEMA && plain_name && sealed.len() == 48,
            "invalid key store file"
        );
        Ok(self)
    }
}

fn paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let auth = elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
        .context("invalid auth state root")?;
    Ok((auth.join(FILE), auth.join("recovery-archive.key.enc")))
}

fn find(dir: &Path) -> Found {
    let read = || -> Result<Option<Slot>> {
        let path = paths(dir)?.0;
        if observe_optional_regular_file_identity(&path, "key store file")?.is_none() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        open_verified_private_file(&path)?
            .take(LONGEST + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= LONGEST, "the file is too large");
        serde_json::from_slice::<Slot>(&bytes)?.checked().map(Some)
    };
    match read() {
        Ok(None) => Found::Off,
        Ok(Some(slot)) => Found::On(slot),
        Err(error) => {
            tracing::warn!(%error, "Home cannot use its key store file");
            Found::Unreadable
        }
    }
}

/// This Home's name and the file that its passphrase opens.
fn passphrase_file(dir: &Path) -> Result<(String, Envelope)> {
    let did = elastos_identity::existing_runtime_did(dir)?;
    let envelope = Envelope::read(&paths(dir)?.1, "recovery-archive")?;
    Ok((did, envelope))
}

/// The key that this passphrase makes. It has opened Home's own file.
pub(crate) fn typed(dir: &Path, passphrase: impl HomeKekBackend) -> Result<Key> {
    let (did, envelope) = passphrase_file(dir)?;
    let keks = passphrase.passphrase_keks(&envelope.salt, false)?;
    let opened = open_with_any(&envelope, &did, keks)?;
    Ok(opened.0)
}

/// What the owner reads about it.
#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    pub(crate) on: bool,
    /// This computer has a store that Home may be able to use.
    pub(crate) offered: bool,
    pub(crate) problem: Option<Problem>,
}

/// Asks the store nothing.
pub(crate) fn state(dir: &Path) -> State {
    if let Some(keeper) = crate::key_keeper::kept(dir) {
        return keeper.key_store_state().unwrap_or_else(|error| {
            tracing::warn!(%error, "the key keeper does not say how the key store is");
            State {
                on: !matches!(find(dir), Found::Off),
                offered: false,
                problem: None,
            }
        });
    }
    let found = find(dir);
    let problem = match &found {
        Found::Off => None,
        Found::Unreadable => Some(Problem::Unreadable),
        Found::On(slot) if slot.store != store::KIND => Some(Problem::Store(Trouble::Gone)),
        Found::On(slot) => {
            let stale = passphrase_file(dir).is_ok_and(|(_, file)| file.salt != slot.salt);
            let noted = problems().get(&home_key(dir)).copied();
            noted.or(stale.then_some(Problem::Stale))
        }
    };
    State {
        on: !matches!(found, Found::Off),
        offered: store::of(dir).offered(),
        problem,
    }
}

/// Write the file and read it back. When that fails, what was there before
/// comes back, or no file at all.
fn write(dir: &Path, did: &str, with: &Key, kek: &Key, slot: &Slot) -> Result<()> {
    let path = paths(dir)?.0;
    let _directory = crate::auth::archive_custody::lock_archive_directory(dir)
        .context("Home cannot use its folder for keys")?;
    let before = match find(dir) {
        Found::On(slot) => Some(slot),
        Found::Off | Found::Unreadable => None,
    };
    let written = write_secret_json_atomic(&path, slot).and_then(|()| match find(dir) {
        Found::On(kept) if kept.open(did, with)? == *kek => Ok(()),
        _ => Err(anyhow!("the key store file did not read back")),
    });
    if written.is_err() {
        let back = match before {
            Some(before) => write_secret_json_atomic(&path, &before),
            None => unlink(&path),
        };
        if let Err(error) = back {
            tracing::warn!(%error, "an unfinished key store file can stay on disk");
        }
    }
    written
}

fn unlink(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => {
            removed?;
            sync_parent_directory(path)
        }
    }
}

/// A new random key under a new name. Nothing of an older one is used again.
fn save_new(dir: &Path, did: &str, salt: [u8; 16], kek: &Key) -> Result<()> {
    let mut name = [0; 16];
    let mut with = Key::default();
    rand::rngs::OsRng.fill_bytes(&mut name);
    rand::rngs::OsRng.fill_bytes(&mut *with);
    let item = hex::encode(name);
    let store = store::of(dir);
    let before = find(dir);
    store.save(&item, &with).map_err(Problem::Store)?;
    let written = Slot::seal(did, &item, salt, &with, kek)
        .and_then(|slot| write(dir, did, &with, kek, &slot));
    if let Err(error) = written {
        let _ = store.remove(&item);
        return Err(error);
    }
    // The new way works, so the store can forget the older key.
    if let Found::On(old) = before {
        if old.store == store::KIND {
            if let Err(trouble) = store.remove(&old.item) {
                tracing::warn!(?trouble, "the key store kept an older entry");
            }
        }
    }
    Ok(())
}

/// This is the passphrase of this Home.
pub(crate) fn check(dir: &Path, passphrase: Zeroizing<String>) -> Result<()> {
    match crate::key_keeper::kept(dir) {
        Some(keeper) => keeper.check_passphrase(&passphrase),
        None => typed(dir, passphrase).map(drop),
    }
}

/// The owner typed the passphrase and lets the store open this Home from now on.
/// `authorize` looks at the owner again after the slow part.
pub(crate) fn let_open(
    dir: &Path,
    passphrase: Zeroizing<String>,
    authorize: &dyn Fn() -> Result<()>,
) -> Result<()> {
    if let Some(keeper) = crate::key_keeper::kept(dir) {
        return keeper.turn_key_store_on(&passphrase, authorize);
    }
    let key = typed(dir, passphrase)?;
    authorize()?;
    turn_on(dir, &key)
}

/// Let the store open this Home from now on. `kek` is the key that the owner's
/// passphrase just made.
pub(crate) fn turn_on(dir: &Path, kek: &Key) -> Result<()> {
    let (did, envelope) = passphrase_file(dir)?;
    // A key that does not open Home is never kept.
    envelope.open(&did, kek)?;
    save_new(dir, &did, envelope.salt, kek)?;
    note(dir, None);
    Ok(())
}

/// The key that the passphrase makes, from the store. It has opened Home's own
/// file when this returns it.
pub(crate) fn open(dir: &Path) -> Result<Key> {
    let opened = open_noting_nothing(dir);
    let problem = opened
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<Problem>())
        .copied();
    note(dir, problem.filter(|problem| *problem != Problem::Off));
    opened
}

fn open_noting_nothing(dir: &Path) -> Result<Key> {
    let slot = match find(dir) {
        Found::On(slot) => slot,
        Found::Off => return Err(Problem::Off.into()),
        Found::Unreadable => return Err(Problem::Unreadable.into()),
    };
    if slot.store != store::KIND {
        return Err(Problem::Store(Trouble::Gone).into());
    }
    let (did, envelope) = passphrase_file(dir)?;
    if slot.salt != envelope.salt {
        return Err(Problem::Stale.into());
    }
    let with = store::of(dir).read(&slot.item).map_err(Problem::Store)?;
    let kek = slot.open(&did, &with).map_err(|_| Problem::Unfit)?;
    envelope.open(&did, &kek).map_err(|_| Problem::Unfit)?;
    Ok(kek)
}

/// The same for the Home that is open now, wherever its keys are.
pub(crate) fn renew_open(dir: &Path) {
    let renewed = match crate::key_keeper::kept(dir) {
        Some(keeper) => keeper.renew_key_store(),
        None => {
            crate::home_key_custody::HomeKeyVault::passphrase_kek(dir).map(|kek| renew(dir, &kek))
        }
    };
    if let Err(error) = renewed {
        tracing::warn!(%error, "the key store did not get the key of this Home");
    }
}

/// The owner's passphrase just opened Home, or just changed. Repair what kept
/// the store from opening it, if that is in Home's hands. A Home on another
/// computer stays with the passphrase until its owner chooses again there.
pub(crate) fn renew(dir: &Path, kek: &Key) {
    let Found::On(slot) = find(dir) else {
        return;
    };
    if slot.store != store::KIND {
        return;
    }
    let noted = problems().get(&home_key(dir)).copied();
    let again = || -> Result<()> {
        let (did, envelope) = passphrase_file(dir)?;
        envelope.open(&did, kek)?;
        if slot.salt == envelope.salt {
            return match noted {
                Some(Problem::Store(Trouble::Refused) | Problem::Unfit) => {
                    save_new(dir, &did, envelope.salt, kek)
                }
                Some(problem) => Err(problem.into()),
                None => Ok(()),
            };
        }
        match store::of(dir).read(&slot.item) {
            Ok(with) => {
                let new = Slot::seal(&did, &slot.item, envelope.salt, &with, kek)?;
                write(dir, &did, &with, kek, &new)
            }
            Err(Trouble::Refused) => save_new(dir, &did, envelope.salt, kek),
            Err(trouble) => Err(Problem::Store(trouble).into()),
        }
    };
    let problem = match again() {
        Ok(()) => None,
        Err(error) => {
            tracing::warn!(%error, "the key store does not open Home yet");
            Some(
                error
                    .downcast_ref::<Problem>()
                    .copied()
                    .unwrap_or(Problem::Stale),
            )
        }
    };
    note(dir, problem);
}

/// Only the passphrase opens Home from now on. The file goes first: from then on
/// what the store has opens nothing. Returns whether the store still has it.
pub(crate) fn turn_off(dir: &Path) -> Result<bool> {
    if let Some(keeper) = crate::key_keeper::kept(dir) {
        return keeper.turn_key_store_off();
    }
    let found = find(dir);
    if matches!(found, Found::Off) {
        return Ok(false);
    }
    {
        let _directory = crate::auth::archive_custody::lock_archive_directory(dir)
            .context("Home cannot use its folder for keys")?;
        unlink(&paths(dir)?.0)?;
    }
    note(dir, None);
    Ok(match found {
        Found::On(slot) if slot.store == store::KIND => store::of(dir).remove(&slot.item).is_err(),
        _ => false,
    })
}

/// Before the data folder of a stopped Home is deleted.
pub fn forget(dir: &Path) -> Result<()> {
    ensure!(!turn_off(dir)?, LEFT_BEHIND);
    Ok(())
}

#[cfg(all(test, feature = "passphrase-unlock"))]
mod tests;
