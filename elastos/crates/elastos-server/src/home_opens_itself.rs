//! A Home that opens by itself after a restart: the owner of a server chose it.
//!
//! It takes two halves. A random key lies in a folder beside Home's data
//! folder. In Home's own folder lies the key of the passphrase, sealed with it.
//! One half opens nothing, so a copy of Home's folder alone still needs the
//! passphrase. Whoever has the whole disk has both, and the page says that
//! before the owner chooses.
//!
//! While the choice is on, nobody has to be signed in for Home to stay open. An
//! owner can still lock it, and then it stays locked until an owner unlocks it
//! or Home starts again.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{anyhow, ensure, Context, Result};
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};

use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::{
    home_key, open_verified_private_file, sync_parent_directory, write_secret_json_atomic,
};
use crate::home_key_custody::{HalvesOfKeeper, HomeKeyVault, HomePassphraseMismatch, Key};
use crate::wallet_key_custody as wallet;

const SCHEMA: &str = "elastos.home.opens-by-itself/v1";
/// What a person reads when Home could not do what its owner chose.
const PASSPHRASE_CHANGED: &str = say!("server.this_home_could_not_open_by_itself_because");
const HALF_GONE: &str = say!("server.this_home_could_not_open_by_itself_because_a");
const NOT_SEEN: &str = say!("server.home_could_not_see_whether_it_may_open_by");
const NOT_OPENED: &str = say!("server.this_home_should_open_by_itself_and_could_not");
pub(crate) const NO_PLACE: &str = say!("server.home_cannot_write_beside_its_data_folder_so");

/// The half in Home's folder.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Half {
    schema: String,
    /// Belongs to the passphrase whose key this is.
    salt: [u8; 16],
    nonce: [u8; 12],
    sealed: String,
}

fn half_path(dir: &Path) -> Result<PathBuf> {
    let auth = elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth");
    let auth = auth.context("invalid auth state root")?;
    Ok(auth.join("opens-by-itself.enc"))
}

/// The half beside Home's folder: `<data folder>-opens-by-itself/key`.
pub(crate) fn key_path(dir: &Path) -> Result<PathBuf> {
    let beside = elastos_runtime::provider::key_beside(&dir.canonicalize()?);
    Ok(beside.context(NO_PLACE)?.join("key"))
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    On,
    Off,
    /// One half without the other is no choice.
    OneHalf,
    /// A place that cannot be looked at. It counts as off, and nothing goes.
    Unknown,
}

fn choice(dir: &Path) -> Choice {
    let there = |path: Result<PathBuf>| -> Result<bool> {
        match std::fs::symlink_metadata(path?) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    };
    match (there(half_path(dir)), there(key_path(dir))) {
        (Ok(true), Ok(true)) => Choice::On,
        (Ok(false), Ok(false)) => Choice::Off,
        (Ok(_), Ok(_)) => Choice::OneHalf,
        _ => Choice::Unknown,
    }
}

/// Whether the owner chose it, on this computer.
pub(crate) fn is_on(dir: &Path) -> bool {
    choice(dir) == Choice::On
}

fn read_key(dir: &Path) -> Result<Key> {
    let mut key = Key::default();
    let mut file = open_verified_private_file(&key_path(dir)?)?;
    ensure!(file.metadata()?.len() == 32, HALF_GONE);
    file.read_exact(&mut key[..])?;
    ensure!(key != Key::default(), HALF_GONE);
    Ok(key)
}

/// Whether the key was overwritten and its name stayed: the owner turned this off,
/// and a Home from before was stopped in the middle of it.
fn key_is_erased(dir: &Path) -> bool {
    let key = key_path(dir).and_then(|path| open_verified_private_file(&path));
    let mut bytes = Vec::new();
    key.is_ok_and(|file| file.take(33).read_to_end(&mut bytes).is_ok()) && bytes == [0; 32]
}

fn read_half(dir: &Path) -> Result<Half> {
    let mut bytes = Vec::new();
    let file = open_verified_private_file(&half_path(dir)?)?;
    file.take(4097).read_to_end(&mut bytes)?;
    let half: Half = serde_json::from_slice(&bytes).map_err(|_| anyhow!(HALF_GONE))?;
    ensure!(half.schema == SCHEMA, HALF_GONE);
    Ok(half)
}

fn write_half(dir: &Path, key: &Key) -> Result<()> {
    let kek = HomeKeyVault::passphrase_kek(dir)?;
    let mut half = Half {
        schema: SCHEMA.into(),
        salt: crate::auth::archive_custody::wrapped_salt(dir)?,
        nonce: rand::random(),
        sealed: String::new(),
    };
    half.sealed = encrypt(&key[..], &half.nonce, &kek[..], &aad(&half)?)?;
    write_secret_json_atomic(&half_path(dir)?, &half)?;
    ensure!(open_halves(dir)? == kek, HALF_GONE);
    Ok(())
}

fn aad(half: &Half) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(SCHEMA, half.salt))?)
}

/// The key that the passphrase makes, from the two halves.
pub(crate) fn open_halves(dir: &Path) -> Result<Key> {
    let put_together = halves(dir);
    put_together.map_err(|error| match error.to_string().as_str() {
        HALF_GONE => error,
        _ => error.context(HALF_GONE),
    })
}

fn halves(dir: &Path) -> Result<Key> {
    let half = read_half(dir)?;
    let sealed = b64_url_decode(&half.sealed).map_err(|_| anyhow!(HALF_GONE))?;
    let raw = decrypt(&read_key(dir)?[..], &half.nonce, &sealed, &aad(&half)?)
        .map_err(|_| anyhow!(HALF_GONE))?;
    Key::from_slice(&raw, HALF_GONE)
}

/// Whether there is a place for the key, asked before the owner's yes is used up.
pub(crate) fn check_place(dir: &Path) -> Result<()> {
    let path = key_path(dir)?;
    let folder = path.parent().context(NO_PLACE)?;
    match std::fs::symlink_metadata(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // Home puts its key into no link and no file.
        found => {
            ensure!(!found.is_ok_and(|meta| !meta.is_dir()), NO_PLACE);
            return Ok(());
        }
    }
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(folder)
        .and_then(|()| std::fs::remove_dir(folder))
        .map_err(|_| anyhow!(NO_PLACE))
}

/// The caller has checked the owner, their passkey and the passphrase. Home is
/// open. A stop between the two files leaves one half, which is off.
pub(crate) fn turn_on(dir: &Path) -> Result<()> {
    let on = match crate::key_keeper::kept(dir) {
        Some(keeper) => keeper.make_halves(),
        None => make_halves(dir),
    };
    // A keeper that ended in the middle can have left halves that nobody confirmed.
    if on.is_err() {
        turn_off(dir)?;
    }
    on
}

/// The process that has the keys does this.
pub(crate) fn make_halves(dir: &Path) -> Result<()> {
    turn_off(dir)?;
    let path = key_path(dir)?;
    let folder = path.parent().context(NO_PLACE)?;
    let made = (|| -> Result<Key> {
        let mut private = std::fs::DirBuilder::new();
        private.recursive(true).mode(0o700).create(folder)?;
        let meta = std::fs::symlink_metadata(folder)?;
        // SAFETY: geteuid reads the process credential and takes no pointer.
        let ours = std::os::unix::fs::MetadataExt::uid(&meta) == unsafe { libc::geteuid() };
        ensure!(meta.is_dir() && ours, "the folder belongs to somebody else");
        let key = Key::new(rand::random());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        file.write_all(&key[..])?;
        file.sync_all()?;
        sync_parent_directory(&path)?;
        sync_parent_directory(folder)?;
        Ok(key)
    })()
    .map_err(|error| {
        tracing::warn!("a Home that opens by itself needs a place for its key: {error:#}");
        anyhow!(NO_PLACE)
    });
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("first half");
    let on = made.and_then(|key| write_half(dir, &key));
    if on.is_err() {
        turn_off(dir)?;
    }
    on
}

/// Removes both halves, and the key first: without it the other opens nothing.
pub(crate) fn turn_off(dir: &Path) -> Result<()> {
    let key = key_path(dir)?;
    // Home makes no link. Behind one only the key that fits its own half is Home's.
    if key.parent().is_some_and(Path::is_symlink) && halves(dir).is_err() {
        tracing::warn!("{} is behind a link and stays", key.display());
        return remove(&half_path(dir)?);
    }
    let old = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(&key);
    // The name goes first: a stop leaves one half, which is off.
    remove(&key)?;
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("key removed");
    match old {
        Ok(mut old) => {
            // Its bytes go too, where the disk writes in place.
            if let Err(error) = old.write_all(&[0; 32]).and_then(|()| old.sync_all()) {
                tracing::warn!(%error, "a removed key was not overwritten");
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(%error, "a removed key was not overwritten"),
    }
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("key overwritten");
    if let Some(folder) = key.parent() {
        // Whatever else lies there is not Home's.
        let _ = std::fs::remove_dir(folder);
    }
    remove(&half_path(dir)?)
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => sync_parent_directory(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Home is open with its passphrase of today. When the owner's choice is on, the
/// halves have to fit it; a half without the other is no choice and goes.
pub(crate) fn renew(dir: &Path) -> Result<()> {
    note(dir, None);
    match choice(dir) {
        Choice::On => {}
        Choice::Off => return Ok(()),
        Choice::OneHalf => return turn_off(dir),
        Choice::Unknown => anyhow::bail!("the choice of the owner cannot be read"),
    }
    match crate::key_keeper::kept(dir) {
        Some(keeper) => keeper.renew_halves(),
        None => renew_halves(dir),
    }
}

/// The process that has the keys does this.
pub(crate) fn renew_halves(dir: &Path) -> Result<()> {
    if key_is_erased(dir) {
        // The owner had turned it off.
        return turn_off(dir);
    }
    let kek = HomeKeyVault::passphrase_kek(dir)?;
    if open_halves(dir).is_ok_and(|held| held == kek) {
        return Ok(());
    }
    let key = read_key(dir).context(HALF_GONE)?;
    write_half(dir, &key)
}

static STAYED_LOCKED: LazyLock<Mutex<HashMap<PathBuf, &'static str>>> =
    LazyLock::new(Mutex::default);

fn note(dir: &Path, why: Option<&'static str>) {
    let mut homes = STAYED_LOCKED.lock().unwrap_or_else(|e| e.into_inner());
    match why {
        Some(why) => homes.insert(home_key(dir), why),
        None => homes.remove(&home_key(dir)),
    };
}

/// Why this Home waits for its passphrase although it should open by itself.
pub(crate) fn why_locked(dir: &Path) -> Option<&'static str> {
    let homes = STAYED_LOCKED.lock().unwrap_or_else(|e| e.into_inner());
    homes.get(&home_key(dir)).copied()
}

/// Home starts. Whatever goes wrong here leaves it locked, and it starts.
pub(crate) async fn open_at_start(dir: PathBuf, registry: Option<Arc<ProviderRegistry>>) {
    let gate = wallet::operation(&dir).lock_owned().await;
    let work = tokio::task::spawn_blocking(move || {
        let _gate = gate;
        open_under_gate(&dir, registry.as_deref());
    });
    if let Err(error) = work.await {
        tracing::warn!(%error, "Home did not open by itself");
    }
}

/// The same for a caller that holds the Home operation gate, after the program that
/// keeps the keys had to start again.
pub(crate) fn open_under_gate(dir: &Path, registry: Option<&ProviderRegistry>) {
    // Home's own half is written last. When only it is there, the owner chose
    // this, and the other half got lost or this folder is a copy.
    let chosen = || half_path(dir).is_ok_and(|half| half.symlink_metadata().is_ok());
    match choice(dir) {
        Choice::On => {}
        Choice::OneHalf if chosen() => return note(dir, Some(HALF_GONE)),
        Choice::Off | Choice::OneHalf => return,
        Choice::Unknown => return note(dir, Some(NOT_SEEN)),
    }
    if HomeKeyVault::is_unlocked(dir) {
        return;
    }
    if let Err(error) = open(dir, registry) {
        tracing::warn!("Home did not open by itself: {error:#}");
        if wallet::no_lock_by_hand_waits(dir).is_err() {
            // The owner has just locked it. That is no fault to tell them about.
            return;
        }
        let why = match error.to_string().as_str() {
            HALF_GONE => HALF_GONE,
            _ if error.is::<HomePassphraseMismatch>() => PASSPHRASE_CHANGED,
            _ => NOT_OPENED,
        };
        note(dir, Some(why));
    }
}

fn open(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    if crate::key_keeper::kept(dir).is_some() {
        HomeKeyVault::finish_stopped_protection(dir, HalvesOfKeeper, None)?;
        HomeKeyVault::unlock_existing(dir, HalvesOfKeeper, None)?;
    } else {
        let kek = open_halves(dir)?;
        HomeKeyVault::finish_stopped_protection(dir, kek.clone(), None)?;
        HomeKeyVault::unlock_existing(dir, kek, None)?;
    }
    let opened = wallet::deliver_under_gate(dir, &auth, registry, false, "home opened by itself");
    if let Err(error) = opened {
        wallet::lock_under_gate(dir, &auth, registry, None, "Home unlock rolled back")?;
        return Err(error);
    }
    wallet::unfinished_lock_is_over(dir);
    HomeKeyVault::resume_startup(dir)
}
