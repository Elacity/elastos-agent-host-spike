//! What the lock of Home covers beside files and the wallet: keys for online
//! AI, the keys that sign a maker's apps and shared links, and the disk of
//! Browser with the sign-ins to websites.
//!
//! Each kind has its own key, made from the key in Home's wrapped file. So
//! there is no new key file that can get lost, and a new passphrase changes
//! nothing here. A file keeps its name: the sealed content takes the place of
//! the readable one in one rename, and an older ElastOS refuses it.
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use anyhow::{anyhow, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::auth::{
    b64_url, b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::home_key;
use crate::home_key_custody::{
    has_passphrase, HomeKekBackend, HomeKeyVault, HomeLockedError, HomePassphrase,
    HomePassphraseMismatch, Key,
};
use crate::key_keeper::{Keeper, KeyFile};

mod signing;
pub use signing::ask_in_this_terminal;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) use signing::ask_running_home;
pub(crate) use signing::{
    answer_command, open_signing_key, seal_signing_key, signing_key_content, Answer, Request, PATH,
};

/// Each kind has a key of its own.
pub(crate) const AI_KEY: &str = "online-ai-key";
pub(crate) const APP_SIGNING_KEY: &str = "app-signing-key";
pub(crate) const LINK_SIGNING_KEY: &str = "link-signing-key";
pub(crate) const BROWSER_DISK: &str = "browser-disk";

const SCHEMA: &str = "elastos.home.sealed/v1";
/// How a sealed file begins, also a damaged one.
const BEGINS: &[u8] = br#"{"schema":"elastos.home.sealed/"#;
/// A text inside another file, sealed in its place.
const TEXT: &str = "elastos.home.sealed/v1:";
const NOT_HERE: &str = "only the process that keeps the keys opens this one";
const DAMAGED: &str = "a key file of this Home is damaged";
/// The file is whole, and another Home made it.
pub(crate) const OTHER_HOME: &str = "This key file belongs to another Home";

#[derive(Serialize, Deserialize)]
struct Sealed {
    schema: String,
    purpose: String,
    /// The file it was sealed for, so no file takes the place of another.
    name: String,
    nonce: [u8; 12],
    sealed: String,
    /// Opens a copy of the file on another computer with the passphrase of the
    /// day the copy was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    with_passphrase: Option<ByPassphrase>,
}

#[derive(Serialize, Deserialize)]
struct ByPassphrase {
    kdf: String,
    salt: [u8; 16],
    nonce: [u8; 12],
    sealed: String,
}

impl Sealed {
    fn read(bytes: &[u8], purpose: &str, name: &str) -> Result<Self> {
        let file: Self = serde_json::from_slice(bytes).map_err(|_| anyhow!(DAMAGED))?;
        ensure!(
            file.schema == SCHEMA && file.purpose == purpose && file.name == name,
            DAMAGED
        );
        Ok(file)
    }

    fn aad(&self, salt: Option<&[u8; 16]>) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            SCHEMA,
            &self.purpose,
            &self.name,
            salt,
        ))?)
    }
}

pub(crate) fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(BEGINS)
}

/// The most bytes that `secret` bytes can take in a sealed file.
pub(crate) const fn sealed_limit(secret: usize) -> usize {
    1024 + (secret + 16).div_ceil(3) * 4
}

/// Whether the lock of this open Home covers its secrets. Not while it has no
/// passphrase. A closed Home is an error.
pub(crate) fn covers(dir: &Path) -> Result<bool> {
    let home = home_of(dir);
    if !has_passphrase(&home) {
        return Ok(false);
    }
    ensure!(HomeKeyVault::is_unlocked(&home), HomeLockedError);
    Ok(true)
}

/// The key for one kind of secret, in the process that may have it. None while this
/// Home has no passphrase, because its lock covers nothing then. A closed Home is an
/// error.
pub(crate) fn own_key(dir: &Path, purpose: &str) -> Result<Option<Key>> {
    let home = home_of(dir);
    if !has_passphrase(&home) {
        return Ok(None);
    }
    Ok(Some(derive(&HomeKeyVault::archive_key(&home)?, purpose)))
}

/// The process that keeps the keys of this Home, when it is not this one.
pub(crate) fn keeper_of(dir: &Path) -> Option<std::sync::Arc<Keeper>> {
    crate::key_keeper::kept(&home_of(dir))
}

/// The Runtime that runs the apps has a folder of its own and this Home's keys.
fn home_of(dir: &Path) -> PathBuf {
    crate::api::gateway::home_launch_auth_data_dir(dir)
}

fn derive(archive: &Key, purpose: &str) -> Key {
    let mut key = Key::default();
    hkdf::Hkdf::<sha2::Sha256>::new(None, &archive[..])
        .expand_multi_info(
            &[SCHEMA.as_bytes(), b"\0", purpose.as_bytes()],
            &mut key[..],
        )
        .expect("32 bytes");
    key
}

fn seal_with(key: &Key, purpose: &str, name: &str, secret: &[u8]) -> Result<Sealed> {
    let mut file = Sealed {
        schema: SCHEMA.into(),
        purpose: purpose.into(),
        name: name.into(),
        nonce: rand::random(),
        sealed: String::new(),
        with_passphrase: None,
    };
    file.sealed = encrypt(&key[..], &file.nonce, secret, &file.aad(None)?)?;
    Ok(file)
}

fn open_with(key: &Key, bytes: &[u8], purpose: &str, name: &str) -> Result<Zeroizing<Vec<u8>>> {
    let file = Sealed::read(bytes, purpose, name)?;
    let sealed = b64_url_decode(&file.sealed).map_err(|_| anyhow!(DAMAGED))?;
    decrypt(&key[..], &file.nonce, &sealed, &file.aad(None)?).map_err(|_| anyhow!(OTHER_HOME))
}

/// What to write for `secret`: sealed, or as it is while there is no passphrase.
pub(crate) fn protect(dir: &Path, purpose: &str, name: &str, secret: &[u8]) -> Result<Vec<u8>> {
    if let Some(keeper) = keeper_of(dir) {
        ensure!(purpose == AI_KEY, NOT_HERE);
        return match covers(dir)? {
            true => keeper.seal_ai_key(name, secret),
            false => Ok(secret.to_vec()),
        };
    }
    match own_key(dir, purpose)? {
        Some(key) => Ok(serde_json::to_vec(&seal_with(
            &key, purpose, name, secret,
        )?)?),
        None => Ok(secret.to_vec()),
    }
}

/// What a file holds. One that is not sealed yet is read as it is.
pub(crate) fn reveal(
    dir: &Path,
    purpose: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<Zeroizing<Vec<u8>>> {
    if !is_sealed(&bytes) {
        return Ok(Zeroizing::new(bytes));
    }
    if let Some(keeper) = keeper_of(dir) {
        ensure!(purpose == AI_KEY, NOT_HERE);
        return keeper.open_ai_key(name, &bytes);
    }
    let key = own_key(dir, purpose)?.context(OTHER_HOME)?;
    open_with(&key, &bytes, purpose, name)
}

/// The same for a text that is a part of another file.
pub(crate) fn protect_text(dir: &Path, purpose: &str, name: &str, text: &str) -> Result<String> {
    if text.starts_with(TEXT) || !covers(dir)? {
        return Ok(text.to_owned());
    }
    let sealed = protect(dir, purpose, name, text.as_bytes())?;
    Ok(format!("{TEXT}{}", b64_url(&sealed)))
}

pub(crate) fn reveal_text(dir: &Path, purpose: &str, name: &str, text: &str) -> Result<String> {
    let Some(sealed) = text.strip_prefix(TEXT) else {
        return Ok(text.to_owned());
    };
    let bytes = b64_url_decode(sealed).map_err(|_| anyhow!(DAMAGED))?;
    let secret = reveal(dir, purpose, name, bytes)?;
    String::from_utf8(secret.to_vec()).map_err(|_| anyhow!(DAMAGED))
}

pub(crate) fn text_is_sealed(text: &str) -> bool {
    text.starts_with(TEXT)
}

/// Everything that a file with a copy for another computer needs: Home's own
/// key and the one of the passphrase.
pub(crate) struct Keyring {
    archive: Key,
    kek: Key,
    salt: [u8; 16],
}

impl Keyring {
    /// None while this Home has no passphrase. A closed Home is an error.
    pub(crate) fn of(dir: &Path) -> Result<Option<Self>> {
        let home = home_of(dir);
        if !has_passphrase(&home) {
            return Ok(None);
        }
        // Another passphrase can come between two looks. Its salt belongs to it.
        for _ in 0..3 {
            let kek = HomeKeyVault::passphrase_kek(&home)?;
            let salt = crate::auth::archive_custody::wrapped_salt(&home)?;
            let archive = HomeKeyVault::archive_key(&home)?;
            if HomeKeyVault::passphrase_kek(&home)? == kek {
                return Ok(Some(Self { archive, kek, salt }));
            }
        }
        anyhow::bail!("the passphrase of this Home changes at the moment")
    }

    /// For a command in a terminal, whose Home does not run or is locked.
    pub(crate) fn with_passphrase(dir: &Path, passphrase: HomePassphrase) -> Result<Self> {
        use crate::auth::archive_custody as archive;
        let did = elastos_identity::load_existing_did(dir)?.1;
        let salt = archive::wrapped_salt(dir)?;
        let (kek, archive) =
            archive::open_wrapped(dir, &did, passphrase.passphrase_keks(&salt, false)?)?;
        Ok(Self { archive, kek, salt })
    }

    pub(crate) fn seal(&self, purpose: &str, name: &str, secret: &[u8]) -> Result<Vec<u8>> {
        let mut file = seal_with(&derive(&self.archive, purpose), purpose, name, secret)?;
        let nonce: [u8; 12] = rand::random();
        file.with_passphrase = Some(ByPassphrase {
            kdf: crate::home_key_custody::KDF.into(),
            salt: self.salt,
            nonce,
            sealed: encrypt(&self.kek[..], &nonce, secret, &file.aad(Some(&self.salt))?)?,
        });
        Ok(serde_json::to_vec(&file)?)
    }

    pub(crate) fn open(
        &self,
        purpose: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        open_with(&derive(&self.archive, purpose), bytes, purpose, name)
    }

    /// Whether a copy of this file opens with the passphrase of today.
    pub(crate) fn is_current(&self, purpose: &str, name: &str, bytes: &[u8]) -> bool {
        Sealed::read(bytes, purpose, name).is_ok_and(|file| {
            file.with_passphrase
                .is_some_and(|with| with.salt == self.salt)
        })
    }
}

/// Opens a copy that came from another computer, with the passphrase that its
/// Home had when the copy was made.
pub(crate) fn open_copy(
    purpose: &str,
    name: &str,
    bytes: &[u8],
    passphrase: HomePassphrase,
) -> Result<Zeroizing<Vec<u8>>> {
    let file = Sealed::read(bytes, purpose, name)?;
    let with = file.with_passphrase.as_ref().context(OTHER_HOME)?;
    ensure!(with.kdf == crate::home_key_custody::KDF, DAMAGED);
    let sealed = b64_url_decode(&with.sealed).map_err(|_| anyhow!(DAMAGED))?;
    let aad = file.aad(Some(&with.salt))?;
    passphrase
        .passphrase_keks(&with.salt, false)?
        .iter()
        .find_map(|kek| decrypt(&kek[..], &with.nonce, &sealed, &aad).ok())
        .ok_or_else(|| HomePassphraseMismatch.into())
}

/// `write` puts a sealed file in the place of the readable `old` one, and then
/// this overwrites what was there. A stop before the rename leaves the old file
/// whole, and one after it the new file.
pub(crate) fn wipe_after(mut old: File, write: impl FnOnce() -> Result<()>) -> Result<()> {
    let length = old.metadata()?.len();
    write()?;
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("sealed in place");
    // The new file counts. A disk that refuses this keeps an unnamed old one.
    let wiped = old
        .rewind()
        .and_then(|()| std::io::copy(&mut std::io::repeat(0).take(length), &mut old))
        .and_then(|_| old.sync_all());
    if let Err(error) = wiped {
        tracing::warn!(%error, "the bytes of a file that is sealed now were not overwritten");
    }
    Ok(())
}

const AI_KEYS_WAIT: &str = say!("server.whoever_can_read_this_computers_disk_can_read");
const APP_KEY_WAITS: &str = say!("server.whoever_can_read_this_computers_disk_can_read_2");
const LINK_KEY_WAITS: &str = say!("server.whoever_can_read_this_computers_disk_can_read_3");
pub(crate) const BROWSER_WAITS: &str =
    say!("server.whoever_can_read_this_computers_disk_can_read_4");
const GAP: &str = say!("server.the_lock_does_not_cover_everything_yet");
const GOES_ON: &str = say!("server.home_goes_on_with_this_while_it_is_open_and");
const STILL_WORKING: &str = say!("server.home_is_still_working_on_this_so_leave_home");
const TRIES_AGAIN: &str = say!("server.home_tries_again_when_you_unlock_it");

/// What the lock of an open Home does not cover yet, in a person's words.
static READABLE: LazyLock<Mutex<HashMap<PathBuf, BTreeSet<&'static str>>>> =
    LazyLock::new(Mutex::default);

pub(crate) fn note(dir: &Path, what: &'static str, readable: bool) {
    let mut homes = READABLE.lock().unwrap_or_else(|error| error.into_inner());
    let left = homes.entry(home_key(dir)).or_default();
    match readable {
        true => left.insert(what),
        false => left.remove(what),
    };
}

/// Home was opened: seal what an older version, or a Home without a passphrase,
/// left readable. A failure keeps nobody out. The owner reads what is left, and
/// the next unlock tries again.
pub(crate) fn seal_what_is_readable(dir: &Path) {
    let settle = |what: &'static str, sealed: Result<()>| {
        note(dir, what, sealed.is_err());
        if let Err(error) = sealed {
            tracing::warn!("{what}: not under the lock yet: {error:#}");
        }
    };
    settle(AI_KEYS_WAIT, crate::api::seal_hosted_keys(dir));
    let (apps, links) = match keeper_of(dir) {
        Some(keeper) => (
            keeper.seal_key_file(KeyFile::Apps),
            keeper.seal_key_file(KeyFile::Links),
        ),
        None => (
            crate::publisher_key::seal_key_file(dir),
            crate::shares::seal_key_file(dir),
        ),
    };
    settle(APP_KEY_WAITS, apps);
    settle(LINK_KEY_WAITS, links);
    if let Err(error) = crate::home_opens_itself::renew(dir) {
        tracing::warn!("this Home may not open by itself after a restart: {error:#}");
    }
    // The largest one goes on beside this, so nobody waits for it at an unlock.
    crate::api::seal_disks_while_open(dir);
}

fn readable_now(dir: &Path) -> Option<String> {
    let readable = READABLE.lock().unwrap_or_else(|error| error.into_inner());
    let left = readable
        .get(&home_key(dir))
        .filter(|left| !left.is_empty())?;
    let sentences = [GAP].into_iter().chain(left.iter().copied());
    Some(sentences.collect::<Vec<_>>().join(" "))
}

/// What an open Home could not put under its lock, in words for its owner.
pub(crate) fn not_covered(dir: &Path) -> Option<String> {
    Some(format!("{} {GOES_ON}", readable_now(dir)?))
}

/// The same for whoever has just locked it.
pub(crate) fn left_by_a_lock(dir: &Path) -> Option<String> {
    let goes_on = crate::api::disks_go_on(dir);
    let left = readable_now(dir)?;
    Some(match goes_on {
        true => format!("{left} {STILL_WORKING}"),
        false => format!("{left} {TRIES_AGAIN}"),
    })
}

/// The same file as a later version may write it: with a field that this one
/// does not know in each of these places. An Undo brings this version back to it.
#[cfg(test)]
pub(crate) fn of_a_later_version(
    kept: &impl serde::Serialize,
    places: &[&str],
) -> serde_json::Value {
    let mut later = serde_json::to_value(kept).unwrap();
    for place in places {
        let object = later.pointer_mut(place).and_then(|it| it.as_object_mut());
        object
            .unwrap()
            .insert("since".into(), "a later version".into());
    }
    later
}

#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) mod tests;
