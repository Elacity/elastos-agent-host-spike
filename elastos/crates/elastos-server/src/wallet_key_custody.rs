//! Runtime custody of the wallet storage key and the provider lock bridge.
use std::ffi::CString;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;

use anyhow::{anyhow, ensure, Result};
use elastos_runtime::provider::{ProviderBridge, ProviderError, ProviderRegistry};
use elastos_wallet_contract::WipingJson;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::auth_state_files::{
    check_secret_key_metadata, ensure_regular_auth_parent, home_key, home_mutex,
    open_auth_directory, remove_files, sync_parent_directory, write_secret_json_atomic,
    HomeMutexes,
};
use crate::home_key_custody::{HomeKeyVault, Key, VaultKeys, WrappedHomeKeyEnvelopeV1};
use crate::key_keeper::{kept, Keeper, WalletAnswer};

const PURPOSE: &str = "wallet-storage";
const ARCHIVE_PURPOSE: &str = "recovery-archive";
const ACK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_WAIT: Duration = Duration::from_secs(1);
/// After this a lock counts as unfinished, and a sign-out is answered.
pub(crate) const STOP_WAIT: Duration = Duration::from_secs(2);
const LEGACY_KEY: &str = "the wallet key file is not a 32-byte hex key";
const KEY_REFUSED: &str = say!("server.the_wallet_provider_could_not_verify_the");
const MISMATCH: &str = "the wallet key does not match the wrapped key";
const OTHER_KEY: &str = say!("server.an_older_version_left_its_own_wallet_key_move");
const SYMLINK: &str = "the wallet key file is a symlink";
const NOT_REGULAR: &str = "the wallet key file is not a regular file";
const PERMISSIONS: &str = "the wallet key file permissions must be 0600";
const OWNER: &str = "another user owns the wallet key file";
const LINKS: &str = "the wallet key file must have one link";
const STORE_NEEDS_KEY: &str = "the wallet store needs its existing key";
const STORE_SYMLINK: &str = "the wallet store is a symlink";
const STORE_NOT_REGULAR: &str = "the wallet store is not a regular file";
const STORE_TOO_LARGE: &str = "the wallet store is too large";
const STORE_UNREADABLE: &str = "the wallet store cannot be read";
const WALLET_STORE: &str = "ElastOS/SystemServices/Wallet/wallet-state.json";
const MAX_WALLET_STORE_BYTES: u64 = 64 * 1024 * 1024;
static BRIDGES: LazyLock<Mutex<std::collections::HashMap<PathBuf, Weak<ProviderBridge>>>> =
    LazyLock::new(Mutex::default);
static MIGRATIONS: HomeMutexes = OnceLock::new();
static OPERATIONS: LazyLock<
    Mutex<std::collections::HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
> = LazyLock::new(Mutex::default);

pub fn remember_wallet_bridge(dir: &Path, bridge: Arc<ProviderBridge>) {
    bridges().insert(home_key(dir), Arc::downgrade(&bridge));
}

pub async fn deliver_unlocked_home_key(dir: &Path, bridge: &ProviderBridge) -> Result<()> {
    let gate = operation(dir);
    let _guard = gate.lock().await;
    let home = dir.to_path_buf();
    if !HomeKeyVault::is_unlocked(dir) {
        // A wallet that cannot start with its key stays locked. Home still starts.
        let existing = tokio::task::spawn_blocking(move || existing_wallet_key(&home)).await?;
        let sent = match existing {
            Ok(Some(key)) => send_bridge(bridge, &unlock_request(&key)).await,
            other => other.map(drop),
        };
        if let Err(error) = sent {
            tracing::warn!(%error, "the wallet did not open with its existing key");
        }
        return Ok(());
    }
    let prepared =
        tokio::task::spawn_blocking(move || prepare_key(&home, HomeKeyVault::vault_keys(&home)?))
            .await?;
    if no_lock_by_hand_waits(dir).is_err() {
        // Wallet starts closed, and the lock has its turn next.
        return Ok(());
    }
    let prepared = prepared?;
    send_bridge(bridge, &unlock_request(&prepared.key)).await?;
    prepared.finish().await?;
    note_closed(dir, None);
    Ok(())
}

pub async fn lock_home_wallet(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    let gate = operation(dir);
    let _guard = gate.lock().await;
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let lock = Arc::new(());
    stop_provider(dir, &auth, registry, None, "gateway shutdown", &lock).await
}

pub(crate) const UNCONFIRMED: &str = say!("server.the_wallet_provider_did_not_confirm_the_lock");
pub(crate) const NO_OWNER: &str = "no active owner session";
const BY_HAND: &str = "owner locked home";
pub(crate) const AUDIT_FAILED: &str = say!("server.home_locked_but_its_audit_record_could_not_be");
const DAMAGED: &str = say!("server.wallet_did_not_open_because_its_key_or_its");
const BUSY: &str = say!("server.another_process_is_updating_the_wallet_key");
const NOT_RUNNING: &str = say!("server.wallet_did_not_answer_restart_home_to_open_it");
pub(crate) const MIGRATION: &str = say!("server.the_wallet_did_not_answer_restart_home_then");

#[derive(Debug)]
pub(crate) struct LockFailure(&'static str);

impl std::fmt::Display for LockFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for LockFailure {}

fn finish_lock(
    dir: &Path,
    auth: &Path,
    principal: Option<&str>,
    reason: &str,
    stopped: Result<()>,
) -> Result<()> {
    let confirmed = stopped.is_ok();
    let recorded = crate::home_key_custody::record_lock(
        dir,
        auth,
        principal,
        if confirmed { reason } else { UNCONFIRMED },
        confirmed,
    )
    .map_err(|_| LockFailure(AUDIT_FAILED));
    stopped?;
    recorded?;
    Ok(())
}

// Called on a blocking worker with the Home operation gate. Neither the
// vault mutex nor a file lock spans a provider round trip (5 s per call).
pub(crate) fn lock_under_gate(
    dir: &Path,
    auth: &Path,
    registry: Option<&ProviderRegistry>,
    principal: Option<&str>,
    reason: &str,
) -> Result<()> {
    tokio::runtime::Handle::current().block_on(async {
        let lock = Arc::new(());
        // The vault closes and the audit row is saved before the app stops.
        let locked = stop_provider(dir, auth, registry, principal, reason, &lock).await;
        let mut stopping = std::pin::pin!(crate::api::home_lock_gateway::stop_apps(dir));
        let stopped = match tokio::time::timeout(STOP_WAIT, &mut stopping).await {
            Ok(stopped) => stopped,
            Err(_) => {
                takes_longer(dir, Arc::downgrade(&lock));
                stopping.await
            }
        };
        let mut homes = unfinished();
        homes.entry(home_key(dir)).or_default().apps = stopped.is_err();
        locked.and(stopped)
    })
}

/// What may still run after a lock. The vault is closed all the same, so nobody
/// gets a key from Home then.
#[derive(Default)]
struct Unfinished {
    /// The wallet did not let go of its key.
    wallet: bool,
    /// Its processes that did not end. Nothing else knows them any more.
    children: Vec<Arc<ProviderBridge>>,
    /// An app or a service did not confirm that it stopped.
    apps: bool,
    /// Locks that take longer. Each keeps its own alive until it has ended and
    /// has noted above what it left, so its end needs no step here.
    late: Vec<Weak<()>>,
    /// Locks by hand, from the moment they are asked for until they have ended.
    by_hand: Vec<Weak<()>>,
}

impl Unfinished {
    /// What locks that have ended did not stop.
    fn left(&self) -> bool {
        self.wallet || self.apps || !self.children.is_empty()
    }
}

/// Asks each process to end. Returns those that did not.
async fn still_running(children: Vec<Arc<ProviderBridge>>) -> Vec<Arc<ProviderBridge>> {
    let mut left = Vec::new();
    for child in children {
        if child.shutdown().await.is_err() {
            left.push(child);
        }
    }
    left
}

/// Home was opened, so what its last lock left is over. A process of the old
/// wallet that has not ended stays known, and the next lock asks it again. A
/// lock that waits for its turn stays known too.
pub(crate) fn unfinished_lock_is_over(dir: &Path) {
    if let Some(home) = unfinished().get_mut(&home_key(dir)) {
        (home.wallet, home.apps) = (false, false);
    }
}

fn unfinished() -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Unfinished>> {
    static LEFT: LazyLock<Mutex<std::collections::HashMap<PathBuf, Unfinished>>> =
        LazyLock::new(Mutex::default);
    LEFT.lock().unwrap_or_else(|error| error.into_inner())
}

/// Notes a lock that takes longer. One that has ended by now adds nothing.
fn takes_longer(dir: &Path, lock: Weak<()>) {
    let mut homes = unfinished();
    let home = homes.entry(home_key(dir)).or_default();
    home.late.retain(|lock| lock.strong_count() > 0);
    home.late.push(lock);
}

/// An owner has locked Home by hand while the caller, who opens it, has the Home
/// operation gate. That lock waits for the gate, and its owner may have read already
/// that Home is locked. So nothing opens Home before it had its turn.
pub(crate) fn no_lock_by_hand_waits(dir: &Path) -> Result<()> {
    let waits = |lock: &Weak<()>| lock.strong_count() > 0;
    let homes = unfinished();
    let home = homes.get(&home_key(dir));
    let waits = home.is_some_and(|home| home.by_hand.iter().any(waits));
    ensure!(!waits, crate::key_keeper::token::STALE);
    Ok(())
}

/// Home is locked, and a wallet or an app may still run with what it had.
pub(crate) fn lock_is_unfinished(dir: &Path) -> bool {
    let goes_on = |lock: &Weak<()>| lock.strong_count() > 0;
    unfinished()
        .get(&home_key(dir))
        .is_some_and(|home| home.left() || home.late.iter().any(goes_on))
}

/// One more try at a lock that is not confirmed yet. An owner who has unlocked
/// Home in the meantime ends it.
pub(crate) async fn finish_lock_again(dir: &Path, registry: Option<&ProviderRegistry>) {
    let gate = operation(dir);
    let _guard = gate.lock().await;
    let key = home_key(dir);
    let (wallet, children) = match unfinished().get(&key) {
        Some(home) if home.left() => (home.wallet, home.children.clone()),
        _ => return,
    };
    let children = still_running(children).await;
    if HomeKeyVault::is_unlocked(dir) {
        unfinished().entry(key).or_default().children = children;
        unfinished_lock_is_over(dir);
        return;
    }
    let wallet = match registry.filter(|_| wallet) {
        Some(registry) => registry.unregister_sub_provider("wallet").await.is_err(),
        None => false,
    };
    let apps = crate::api::home_lock_gateway::stop_apps(dir).await.is_err();
    let left = {
        let mut homes = unfinished();
        let home = homes.entry(key).or_default();
        (home.wallet, home.children, home.apps) = (wallet, children, apps);
        home.left()
    };
    if !left {
        // The failed lock has its own row. The tries between leave none.
        let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
        let held = "everything has stopped now";
        let event = "auth.home.lock_confirmed";
        let saved = crate::home_key_custody::record_home_audit(&auth, event, None, held, "ok");
        if let Err(error) = saved {
            tracing::warn!(%error, "the confirmed lock was not recorded");
        }
    }
}

pub(crate) async fn lock_if_idle(
    dir: &Path,
    registry: Option<Arc<ProviderRegistry>>,
    principal: Option<String>,
) -> Result<()> {
    lock_unless_active(dir, registry, principal, false, Arc::new(())).await
}

/// `lock` lives until this lock has ended, and goes before the gate opens. An
/// owner who locks Home `by_hand` closes it for everybody.
async fn lock_unless_active(
    dir: &Path,
    registry: Option<Arc<ProviderRegistry>>,
    principal: Option<String>,
    by_hand: bool,
    lock: Arc<()>,
) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let home = dir.to_owned();
    let gate = operation(&home).lock_owned().await;
    tokio::task::spawn_blocking(move || {
        let _gate = gate;
        let _lock = lock;
        let stays = || !by_hand && crate::home_key_custody::active_session(&home, &auth);
        if !passphrase_set(&home) || stays() {
            return Ok(());
        }
        lock_under_gate(
            &home,
            &auth,
            registry.as_deref(),
            principal.as_deref(),
            if by_hand { BY_HAND } else { NO_OWNER },
        )
    })
    .await?
}

/// The process that had the keys of an open Home has ended. Home is locked already;
/// this stops its wallet and its apps, as any other lock does. Somebody who locked
/// Home before this had its turn did all that, and then Home stays locked.
pub(crate) async fn lock_after_loss(
    dir: &Path,
    registry: Option<Arc<ProviderRegistry>>,
) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let home = dir.to_owned();
    let gate = operation(&home).lock_owned().await;
    tokio::task::spawn_blocking(move || {
        let _gate = gate;
        let Some(keeper) = kept(&home).filter(|keeper| keeper.is_lost_open()) else {
            return Ok(());
        };
        if HomeKeyVault::is_unlocked(&home) {
            // The owner was faster.
            keeper.take_lost_open();
            return Ok(());
        }
        lock_under_gate(
            &home,
            &auth,
            registry.as_deref(),
            None,
            "the keys were closed",
        )?;
        // Nobody may be there to type the passphrase, and the owner chose that.
        crate::home_opens_itself::open_under_gate(&home, registry.as_deref());
        Ok(())
    })
    .await?
}

/// `lock_if_idle` for a person who signs out. What does not end at once goes on
/// ending without them, and the keys are closed before they get their answer.
/// True when something may still run, as the lock status says at that moment.
pub(crate) async fn lock_for_sign_out(
    dir: &Path,
    registry: Option<Arc<ProviderRegistry>>,
    principal: Option<String>,
    by_hand: bool,
) -> Result<bool> {
    let may_run = |dir: &Path| crate::api::home_lock_gateway::unfinished_lock(dir).is_some();
    let home = dir.to_owned();
    let who = principal.clone();
    let held = Arc::new(());
    let late = Arc::downgrade(&held);
    if by_hand {
        let mut homes = unfinished();
        let locks = &mut homes.entry(home_key(dir)).or_default().by_hand;
        locks.retain(|lock| lock.strong_count() > 0);
        locks.push(late.clone());
    }
    let mut lock =
        tokio::spawn(async move { lock_unless_active(&home, registry, who, by_hand, held).await });
    if let Ok(done) = tokio::time::timeout(STOP_WAIT, &mut lock).await {
        if let Err(error) = done? {
            if error.is::<LockFailure>() || !lock_is_unfinished(dir) {
                return Err(error);
            }
            tracing::warn!(%error, "Home is locked and goes on stopping its apps");
        }
        return Ok(may_run(dir));
    }
    let home = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        let auth = crate::api::gateway::home_launch_auth_data_dir(&home);
        if !passphrase_set(&home) {
            return Ok(false);
        }
        // Before the keys close, so no look finds an ordinary lock.
        takes_longer(&home, late.clone());
        // A lock that has ended closed the keys itself.
        let goes_on = || late.strong_count() > 0;
        let who = principal.as_deref();
        let reason = if by_hand { BY_HAND } else { NO_OWNER };
        crate::home_key_custody::record_lock_while(&home, &auth, who, reason, by_hand, goes_on)
            .map_err(|_| LockFailure(AUDIT_FAILED))?;
        Ok(may_run(&home))
    })
    .await?
}

pub(crate) static KDF: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(2));

// The gateway admits one change per Home before taking a KDF permit.
// Within that gate: lifecycle then Auth for the private readiness scan,
// migration then Wallet for each file phase. Drop all file locks before
// provider I/O. Only the admitted worker can publish or roll back.
pub(crate) fn open_home_wallet<B: crate::home_key_custody::HomeKekBackend>(
    dir: &Path,
    registry: Option<&ProviderRegistry>,
    // The passphrase, or the key it makes when the key store had that.
    opener: B,
    // The caller holds the installation while it sets a passphrase.
    held: Option<&crate::install_transaction::InstallationGuard>,
    // An error when the person no longer waits.
    go_on: &dyn Fn() -> Result<()>,
    current_owner: impl Fn() -> Result<(String, String)>,
) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let home = dir;
    let dir = dir.canonicalize()?;
    let vault = HomeKeyVault::wallet_candidate(&dir, opener, go_on)?;
    let result = (|| {
        let owner = current_owner()?;
        let wallet = open_wallet(&dir, registry, vault.keys.clone());
        no_lock_by_hand_waits(&dir)?;
        ensure!(owner == current_owner()?, "Home owner changed");
        // The unlock has to be saved, and its owner may come to make room.
        crate::disk_reserve::give_up_when_full(&dir);
        settle_wallet(&dir, registry, wallet, held.is_some());
        vault.publish_wallet(&dir, || {
            ensure!(owner == current_owner()?, "Home owner changed");
            crate::home_key_custody::record_home_audit(
                &auth,
                "auth.home.unlocked",
                Some(&owner.0),
                B::HOW,
                "ok",
            )
            .map_err(|_| anyhow!(say!("server.home_could_not_save_the_unlock_audit_record")))?;
            Ok(owner.1)
        })?;
        crate::home_secrets::seal_what_is_readable(&dir);
        open_apps(&dir)
    })();
    if result.is_err() {
        lock_under_gate(home, &auth, registry, None, "Home unlock rolled back")?;
    } else {
        // Home is open. An unfinished lock is over.
        unfinished_lock_is_over(&dir);
        crate::disk_reserve::keep(&dir);
    }
    result
}

/// Give the wallet its key after a local command opened the Home, or after it
/// opened by itself; `who` says that in the security record. The caller
/// holds the Home operation gate and closes both again when this fails.
pub(crate) fn deliver_under_gate(
    dir: &Path,
    auth: &Path,
    registry: Option<&ProviderRegistry>,
    held: bool,
    who: &str,
) -> Result<()> {
    let dir = dir.canonicalize()?;
    let wallet = open_wallet(&dir, registry, HomeKeyVault::vault_keys(&dir)?);
    no_lock_by_hand_waits(&dir)?;
    settle_wallet(&dir, registry, wallet, held);
    no_lock_by_hand_waits(&dir)?;
    crate::home_key_custody::record_home_audit(auth, "auth.home.unlocked", None, who, "ok")?;
    crate::home_secrets::seal_what_is_readable(&dir);
    open_apps(&dir)
}

/// A wallet that does not take its key stays closed and says why. It never
/// keeps the owner's files closed with it.
fn open_wallet(
    dir: &Path,
    registry: Option<&ProviderRegistry>,
    keys: VaultKeys,
) -> Result<PreparedWallet> {
    let prepared = prepare_key(dir, keys)?;
    let request = unlock_request(&prepared.key);
    no_lock_by_hand_waits(dir)?;
    let taken = tokio::runtime::Handle::current().block_on(send_wallet(dir, registry, &request))?;
    // A Home without a wallet has nothing to explain.
    let store = dir.join(WALLET_STORE);
    ensure!(
        taken || (prepared.pending.is_none() && !store.exists()),
        NOT_RUNNING
    );
    Ok(prepared)
}

/// Only a wallet that took its key gives up its old file. One that Home calls
/// closed is told to close.
fn settle_wallet(
    dir: &Path,
    registry: Option<&ProviderRegistry>,
    wallet: Result<PreparedWallet>,
    held: bool,
) {
    let settled = wallet.and_then(|prepared| prepared.commit(held));
    let reason = settled.err().map(|error| {
        tracing::warn!(%error, "Home opened without its wallet");
        let request = json!({ "op": "lock" });
        let close = send_wallet(dir, registry, &request);
        if let Err(error) = tokio::runtime::Handle::current().block_on(close) {
            tracing::warn!(%error, "the wallet did not confirm that it is closed");
        }
        plain_reason(&error)
    });
    note_closed(dir, reason);
}

/// The name of the wallet's file that belongs to this file of Home.
fn next_name(archive: &WrappedHomeKeyEnvelopeV1) -> Result<String> {
    let digest = <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(archive)?);
    Ok(format!("wallet-key.{}.enc", hex::encode(&digest[..16])))
}

/// ElastOS 3.0 kept the wallet's next file beside the one in use while it
/// changed a passphrase. `archive` is Home's own file. The wallet's file that
/// was made with it takes its place, if it holds the same key, and what other
/// changes left goes. The caller holds the wallet's folder.
fn settle_next(enc: &Path, archive: &WrappedHomeKeyEnvelopeV1) -> Result<()> {
    let name = next_name(archive)?;
    let next = enc.with_file_name(&name);
    remove_files(enc, |found| {
        found.starts_with(".wallet-key.") && found.ends_with(".tmp")
            || found.len() == name.len() && found.starts_with("wallet-key.") && found != name
    })?;
    if !present_wallet_key(&next)? {
        return Ok(());
    }
    let read = |path: &Path| WrappedHomeKeyEnvelopeV1::read(path, PURPOSE);
    ensure!(read(enc)?.same_key(&read(&next)?), "{MISMATCH}");
    std::fs::rename(&next, enc)?;
    sync_parent_directory(enc)
}

fn open_apps(dir: &Path) -> Result<()> {
    no_lock_by_hand_waits(dir)?;
    tokio::runtime::Handle::current().block_on(crate::api::home_lock_gateway::open_managed(dir))
}

/// Only a Home with a passphrase can lock, because only its owner can open it
/// again. An unreadable state counts as set.
pub(crate) fn passphrase_set(dir: &Path) -> bool {
    archive_envelope_path(dir).map_or(true, |path| match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    })
}

pub(crate) fn has_existing_key(dir: &Path) -> bool {
    let path = dir.join("ElastOS/SystemServices/Wallet/wallet-key.hex");
    std::fs::symlink_metadata(path).is_ok()
}

/// The Wallet's key, or the key keeper's word for it. The keeper puts the key in on
/// the way to the Wallet.
pub(crate) enum WalletKey {
    Here(Key),
    Kept(String),
}

impl std::fmt::Debug for WalletKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WalletKey")
    }
}

fn existing_wallet_key(dir: &Path) -> Result<Option<WalletKey>> {
    match kept(dir) {
        Some(keeper) => Ok(keeper.existing_wallet_key()?.map(WalletKey::Kept)),
        None => Ok(existing_key(dir)?.map(WalletKey::Here)),
    }
}

/// An updated Home's wallet works with the key it has until the owner sets a
/// passphrase. Reading it changes nothing.
pub(crate) fn existing_key(dir: &Path) -> Result<Option<Key>> {
    let dir = dir.canonicalize()?;
    if passphrase_set(&dir) || !has_existing_key(&dir) {
        return Ok(None);
    }
    match open_legacy(&wallet_paths(&dir)?.0)?.map(|open| open.material) {
        Some(LegacyMaterial::Key(key)) => Ok(Some(key)),
        Some(LegacyMaterial::InterruptedWipe(_)) => anyhow::bail!("{LEGACY_KEY}"),
        None => Ok(None),
    }
}

/// The wallet key is in its wrapped file and nowhere else. A setup that was
/// interrupted still has the old file beside it.
pub(crate) fn only_wrapped(dir: &Path) -> bool {
    // Looking must not make the wallet's folder.
    let wallet = dir.join("ElastOS/SystemServices/Wallet");
    let there = |name| std::fs::symlink_metadata(wallet.join(name)).is_ok();
    there("wallet-key.enc") && !there("wallet-key.hex")
}

/// Wrap the wallet key while the Home still has no passphrase. The file means
/// nothing until the Home gets one, and a later attempt replaces it.
pub(crate) fn wrap_existing(dir: &Path, salt: [u8; 16], did: &str, kek: &Key) -> Result<()> {
    let Some(key) = existing_key(dir)? else {
        return Ok(());
    };
    let (_, enc) = wallet_paths(&dir.canonicalize()?)?;
    store_key(&enc, salt, did, kek, &key)?;
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("wallet wrapped");
    Ok(())
}

/// Both keys as the next start finds them, with the passphrase when it is set.
#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) fn wrapped_pair_for_test(dir: &Path, phrase: &str) -> Result<(Key, Key)> {
    if passphrase_set(dir) {
        HomeKeyVault::unlock_existing(
            dir,
            crate::home_key_custody::HomePassphrase::from_exact(phrase)?,
            None,
        )?;
        let wallet = load_or_create_wallet_storage_key(dir)?;
        return Ok((HomeKeyVault::archive_key(dir)?, wallet));
    }
    let archive = crate::auth::archive_custody::load_existing_recovery_archive_key(dir)?;
    Ok((
        archive,
        existing_key(dir)?.ok_or_else(|| anyhow!("no wallet key"))?,
    ))
}

/// Why the wallet stayed closed when its Home opened, in plain words.
static CLOSED: LazyLock<Mutex<std::collections::HashMap<PathBuf, &'static str>>> =
    LazyLock::new(Mutex::default);

pub(crate) fn closed_reason(dir: &Path) -> Option<&'static str> {
    let closed = CLOSED.lock().unwrap_or_else(|error| error.into_inner());
    closed.get(&home_key(dir)).copied()
}

fn note_closed(dir: &Path, reason: Option<&'static str>) {
    let mut closed = CLOSED.lock().unwrap_or_else(|error| error.into_inner());
    match reason {
        Some(reason) => closed.insert(home_key(dir), reason),
        None => closed.remove(&home_key(dir)),
    };
}

fn plain_reason(error: &anyhow::Error) -> &'static str {
    match error.to_string().as_str() {
        OTHER_KEY => OTHER_KEY,
        CHANGED => CHANGED,
        BUSY => BUSY,
        NOT_RUNNING | "wallet provider did not acknowledge the request" => NOT_RUNNING,
        _ => DAMAGED,
    }
}

/// The wallet must take its existing key before that key moves. Nothing has
/// changed yet when it does not.
pub(crate) fn require_wallet(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    if let Some(key) = existing_wallet_key(dir)? {
        let request = unlock_request(&key);
        let taken =
            tokio::runtime::Handle::current().block_on(send_wallet(dir, registry, &request))?;
        ensure!(taken, "{MIGRATION}");
    }
    Ok(())
}

/// Give the wallet its existing key back when setting a passphrase failed.
pub(crate) fn restore_existing(dir: &Path, registry: Option<&ProviderRegistry>) {
    let sent = existing_wallet_key(dir).and_then(|key| {
        let Some(key) = key else { return Ok(()) };
        let request = unlock_request(&key);
        tokio::runtime::Handle::current()
            .block_on(send_wallet(dir, registry, &request))
            .map(drop)
    });
    if let Err(error) = sent {
        tracing::warn!(%error, "the wallet did not open with its existing key");
    }
}

pub(crate) const WALLET_WAITS: &str = say!("server.the_wallet_key_has_not_moved_under_the");
pub(crate) const WALLET_UNREAD: &str = say!("server.the_passphrase_stays_as_it_is_because_home");

/// The wallet key wrapped for the next passphrase, or nothing when this Home has
/// no wallet key yet. Nothing on the disk changes here.
pub(crate) fn rewrapped(
    dir: &Path,
    did: &str,
    kek: &Key,
    (salt, next): ([u8; 16], &Key),
) -> Result<Option<WrappedHomeKeyEnvelopeV1>> {
    let _guard = home_mutex(&MIGRATIONS, dir)
        .lock()
        .map_err(|_| anyhow!("Home key vault lock poisoned"))?;
    ensure!(!has_existing_key(dir), WALLET_WAITS);
    let (_, enc) = wallet_paths(dir)?;
    let _directory = wallet_directory(&enc)?;
    if !present_wallet_key(&enc)? {
        return Ok(None);
    }
    let key = WrappedHomeKeyEnvelopeV1::read(&enc, PURPOSE)
        .and_then(|file| file.open(did, kek))
        .map_err(|_| anyhow!(WALLET_UNREAD))?;
    WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, did), salt, next, &key).map(Some)
}

/// Home's own file has the new passphrase, or a change stopped before that.
pub(crate) fn finish_change(dir: &Path, did: &str, kek: &Key) -> Result<()> {
    let _guard = home_mutex(&MIGRATIONS, dir)
        .lock()
        .map_err(|_| anyhow!("Home key vault lock poisoned"))?;
    let (_, enc) = wallet_paths(dir)?;
    let _directory = wallet_directory(&enc)?;
    let archive = WrappedHomeKeyEnvelopeV1::read(&archive_envelope_path(dir)?, ARCHIVE_PURPOSE)?;
    settle_next(&enc, &archive)?;
    finish_change_here(dir, &enc, &archive, did, kek)
}

/// `archive` is Home's own file, and `kek` opens it. The record of a change
/// counts only for the file that this change wrote. Then the wallet's file is
/// the one from the record, and the record can go.
fn finish_change_here(
    dir: &Path,
    enc: &Path,
    archive: &WrappedHomeKeyEnvelopeV1,
    did: &str,
    kek: &Key,
) -> Result<()> {
    use crate::auth::recovery_archive_custody::{change_record, forget_change};
    let Some(change) = change_record(dir)? else {
        return Ok(());
    };
    archive.open(did, kek)?;
    if let (true, Some(wallet)) = (change.archive == *archive, &change.wallet) {
        let key = wallet.open(did, kek)?;
        // Another key never takes the place of the one that the wallet has.
        let before = WrappedHomeKeyEnvelopeV1::read(enc, PURPOSE)?;
        ensure!(before.same_key(wallet), "{MISMATCH}");
        write_secret_json_atomic(enc, wallet)?;
        #[cfg(test)]
        crate::auth::archive_custody::stop::here("wallet rewrapped");
        let kept = WrappedHomeKeyEnvelopeV1::read(enc, PURPOSE)?.open(did, kek)?;
        ensure!(kept.ct_eq(&key), "{MISMATCH}");
    }
    forget_change(dir)
}

/// A program that starts at this moment shares every open lock until it runs,
/// so a lock just let go can look taken for some milliseconds.
fn wallet_directory(enc: &Path) -> Result<crate::host_lock::FileLock> {
    let directory = open_auth_directory(enc.parent().expect("wallet directory"))?;
    crate::host_lock::FileLock::exclusive_within(directory, LOCK_WAIT).map_err(|err| {
        match err.kind() {
            std::io::ErrorKind::WouldBlock => anyhow!(BUSY),
            _ => err.into(),
        }
    })
}

struct PreparedWallet {
    key: WalletKey,
    /// The old key file is still there, and these keys open the Home it is in.
    pending: Option<(PathBuf, Pending)>,
}

enum Pending {
    Here { kek: Key, archive: Key },
    Kept(Arc<Keeper>),
}

impl PreparedWallet {
    // Only a positive provider reply permits destructive migration. Reopen
    // under the same locks and check the accepted key before writing anything.
    async fn finish(self) -> Result<()> {
        if self.pending.is_some() {
            tokio::task::spawn_blocking(move || self.commit(false)).await??;
        }
        Ok(())
    }

    fn commit(self, held: bool) -> Result<WalletKey> {
        if let Some((dir, pending)) = self.pending {
            // The wallet is open either way. The next unlock moves its key.
            let accepted = (!held).then(|| crate::update_controller::accepted_installation(&dir));
            if let Some(Err(error)) = &accepted {
                tracing::warn!(%error, "the wallet key moves at a later unlock");
                return Ok(self.key);
            }
            match (&pending, &self.key) {
                (Pending::Here { kek, archive }, WalletKey::Here(key)) => {
                    wallet_key_with_kek(&dir, kek, archive, Some(key))?;
                }
                (Pending::Kept(keeper), WalletKey::Kept(key)) => keeper.wallet_took(key)?,
                _ => anyhow::bail!("the wallet key and its Home do not match"),
            }
        }
        Ok(self.key)
    }
}

fn prepare_key(dir: &Path, keys: VaultKeys) -> Result<PreparedWallet> {
    let (key, pending) = match keys {
        VaultKeys::Here { kek, archive } => {
            let (key, pending) = wallet_key_with_kek(dir, &kek, &archive, None)?;
            let pending = pending.then_some(Pending::Here { kek, archive });
            (WalletKey::Here(key), pending)
        }
        VaultKeys::Kept(vault) => {
            let WalletAnswer { key, pending } = vault.wallet_key()?;
            let pending = pending.then(|| Pending::Kept(vault.keeper()));
            (WalletKey::Kept(key), pending)
        }
    };
    let pending = pending.map(|pending| (dir.to_owned(), pending));
    Ok(PreparedWallet { key, pending })
}

#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) fn load_or_create_wallet_storage_key(dir: &Path) -> Result<Key> {
    // Storage tests exercise both phases. Gateway tests supply the actual reply.
    match prepare_key(dir, HomeKeyVault::vault_keys(dir)?)?.commit(false)? {
        WalletKey::Here(key) => Ok(key),
        WalletKey::Kept(_) => anyhow::bail!("the key keeper has the wallet key"),
    }
}

/// The key, and whether its old file is still there. `accepted` is the key that the
/// Wallet has taken: with it the old file goes.
pub(crate) fn wallet_key_with_kek(
    dir: &Path,
    kek: &Key,
    expected_archive: &Key,
    accepted: Option<&Key>,
) -> Result<(Key, bool)> {
    // Order: optional Home operation gate, migration mutex, Wallet directory.
    // Never hold the directory across provider I/O.
    let _guard = home_mutex(&MIGRATIONS, dir)
        .lock()
        .map_err(|_| anyhow!("Home key vault lock poisoned"))?;
    let (hex_path, enc_path) = wallet_paths(dir)?;
    let _directory = wallet_directory(&enc_path)?;
    let did = elastos_identity::existing_runtime_did(dir)?;
    let archive = WrappedHomeKeyEnvelopeV1::read(&archive_envelope_path(dir)?, ARCHIVE_PURPOSE)?;
    ensure!(
        expected_archive.ct_eq(&archive.open(&did, kek)?),
        say!("server.the_replacement_archive_uses_a_different_key")
    );
    let finished = settle_next(&enc_path, &archive)
        .and_then(|()| finish_change_here(dir, &enc_path, &archive, &did, kek));
    if let Err(error) = finished {
        // Whether the wallet opens is decided by its own file below.
        tracing::warn!(%error, "an earlier change of the passphrase is not finished");
    }
    let mut legacy = open_legacy(&hex_path)?;
    let key = if present_wallet_key(&enc_path)? {
        let envelope = WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE)?;
        let opened = envelope
            .open(&did, kek)
            .map_err(|_| anyhow!("{MISMATCH}"))?;
        if let Some(open) = &legacy {
            open.material.verify(&opened)?;
        }
        check_accepted(accepted, &opened)?;
        if envelope.salt != archive.salt {
            store_key(&enc_path, archive.salt, &did, kek, &opened)?;
        }
        opened
    } else {
        match legacy.as_ref().map(|open| &open.material) {
            Some(LegacyMaterial::Key(plain)) => {
                check_accepted(accepted, plain)?;
                if accepted.is_some() {
                    store_key(&enc_path, archive.salt, &did, kek, plain)?
                } else {
                    plain.clone()
                }
            }
            Some(LegacyMaterial::InterruptedWipe(_)) => anyhow::bail!("{LEGACY_KEY}"),
            None => {
                ensure!(accepted.is_none(), "{CHANGED}");
                refuse_fresh_key_when_store_exists(dir)?;
                store_key(&enc_path, archive.salt, &did, kek, &fresh_key())?
            }
        }
    };
    if let Some(open) = &mut legacy {
        if accepted.is_none() {
            return Ok((key, true));
        }
        finish_wipe(&mut open.held)?;
    }
    Ok((key, false))
}

const CHANGED: &str = say!("server.the_wallet_key_changed_during_unlock_try");

fn check_accepted(accepted: Option<&Key>, key: &Key) -> Result<()> {
    ensure!(accepted.is_none_or(|sent| sent.ct_eq(key)), "{CHANGED}");
    Ok(())
}

#[derive(Deserialize)]
struct WalletStoreCustodyView {
    #[serde(default)]
    managed_wallets: Vec<Value>,
    #[serde(default)]
    recovery_check: Option<Value>,
}

/// Whether a kit has each Wallet key of this person. `in_a_kit` gets the key's account
/// and when the key was made or imported on this Home. Deleted keys do not count, nor
/// does one whose address its owner has linked from another wallet since: Wallet uses
/// it no more and puts it into no kit. All this is readable while Wallet is closed.
pub(crate) fn every_wallet_key(
    dir: &Path,
    principal_id: &str,
    in_a_kit: impl Fn(&str, u64) -> bool,
) -> Result<bool> {
    #[derive(Deserialize)]
    struct Store {
        #[serde(default)]
        managed_wallets: Vec<StoredKey>,
        #[serde(default)]
        accounts: Vec<StoredAccount>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct StoredAccount {
        principal_id: String,
        account_id: String,
        proof_type: String,
        connector_id: Option<String>,
        revoked_at: Option<u64>,
    }
    #[derive(Deserialize)]
    struct StoredKey {
        principal_id: String,
        #[serde(default)]
        account_id: String,
        created_at: u64,
        #[serde(default)]
        revoked_at: Option<u64>,
    }
    let Some(bytes) = read_wallet_store(&dir.join(WALLET_STORE))? else {
        return Ok(true);
    };
    let store: Store = serde_json::from_slice(&bytes).map_err(|_| anyhow!("{STORE_UNREADABLE}"))?;
    let linked_from_elsewhere = |key: &&StoredKey| {
        use crate::api::gateway::gateway_wallet::gateway_wallet_send::is_managed_wallet_proof_type;
        let mut accounts = (store.accounts.iter())
            .filter(|account| account.principal_id == principal_id)
            .filter(|account| account.account_id == key.account_id && account.revoked_at.is_none())
            .map(|account| {
                account.connector_id.is_some() || !is_managed_wallet_proof_type(&account.proof_type)
            })
            .peekable();
        accounts.peek().is_some() && accounts.all(|elsewhere| elsewhere)
    };
    Ok(store
        .managed_wallets
        .iter()
        .filter(|key| key.principal_id == principal_id && key.revoked_at.is_none())
        .filter(|key| !linked_from_elsewhere(key))
        .all(|key| in_a_kit(&key.account_id, key.created_at)))
}

fn refuse_fresh_key_when_store_exists(dir: &Path) -> Result<()> {
    let Some(bytes) = read_wallet_store(&dir.join(WALLET_STORE))? else {
        return Ok(());
    };
    let store: WalletStoreCustodyView =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("{STORE_UNREADABLE}"))?;
    // A challenge or linked external account writes this file while Home is
    // still locked. Those rows do not need the storage key. Managed secrets
    // and a recovery check do, so a missing wrap must not invent a new key.
    if store.recovery_check.is_some() || !store.managed_wallets.is_empty() {
        anyhow::bail!("{STORE_NEEDS_KEY}");
    }
    Ok(())
}

fn read_wallet_store(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => anyhow::bail!("{STORE_UNREADABLE}"),
        Ok(meta) if meta.file_type().is_symlink() => anyhow::bail!("{STORE_SYMLINK}"),
        Ok(meta) if !meta.is_file() => anyhow::bail!("{STORE_NOT_REGULAR}"),
        Ok(meta) if meta.len() > MAX_WALLET_STORE_BYTES => anyhow::bail!("{STORE_TOO_LARGE}"),
        Ok(_) => {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .map_err(|err| {
                    if err.raw_os_error() == Some(libc::ELOOP) {
                        anyhow!("{STORE_SYMLINK}")
                    } else {
                        anyhow!("{STORE_UNREADABLE}")
                    }
                })?;
            let opened = file.metadata().map_err(|_| anyhow!("{STORE_UNREADABLE}"))?;
            if opened.file_type().is_symlink() {
                anyhow::bail!("{STORE_SYMLINK}");
            }
            ensure!(opened.is_file(), "{STORE_NOT_REGULAR}");
            ensure!(opened.len() <= MAX_WALLET_STORE_BYTES, "{STORE_TOO_LARGE}");
            let mut bytes = Vec::new();
            file.take(MAX_WALLET_STORE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| anyhow!("{STORE_UNREADABLE}"))?;
            ensure!(
                bytes.len() as u64 <= MAX_WALLET_STORE_BYTES,
                "{STORE_TOO_LARGE}"
            );
            Ok(Some(bytes))
        }
    }
}

fn wallet_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let parent = dir.join("ElastOS/SystemServices/Wallet");
    ensure_regular_auth_parent(dir, &parent)?;
    Ok((parent.join("wallet-key.hex"), parent.join("wallet-key.enc")))
}

pub(crate) fn archive_envelope_path(dir: &Path) -> Result<PathBuf> {
    Ok(
        elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
            .ok_or_else(|| anyhow!("invalid auth state root"))?
            .join("recovery-archive.key.enc"),
    )
}

#[cfg(all(test, feature = "passphrase-unlock"))]
fn archive_salt(dir: &Path) -> Result<[u8; 16]> {
    Ok(WrappedHomeKeyEnvelopeV1::read(&archive_envelope_path(dir)?, ARCHIVE_PURPOSE)?.salt)
}

fn present_wallet_key(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => anyhow::bail!("{SYMLINK}"),
        Ok(meta) if !meta.is_file() => anyhow::bail!("{NOT_REGULAR}"),
        Ok(meta) => {
            // SAFETY: geteuid reads the process credential and takes no pointer.
            let uid = unsafe { libc::geteuid() };
            ensure!(meta.nlink() == 1, "{LINKS}");
            ensure!(meta.uid() == uid, "{OWNER}");
            ensure!(meta.mode() & 0o7777 == 0o600, "{PERMISSIONS}");
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

enum LegacyMaterial {
    Key(Key),
    InterruptedWipe(Zeroizing<Vec<u8>>),
}

impl LegacyMaterial {
    fn verify(&self, opened: &Key) -> Result<()> {
        let matches = match self {
            Self::Key(plain) => plain.ct_eq(opened),
            Self::InterruptedWipe(bytes) => {
                // A short write leaves a zero prefix followed by the original
                // hex suffix. Compare every surviving digit, including half bytes.
                let start = bytes.iter().take_while(|b| **b == 0).count().min(64);
                let encoded = Zeroizing::new(hex::encode(&opened[..]));
                bool::from(bytes[start..64].ct_eq(&encoded.as_bytes()[start..]))
            }
        };
        ensure!(matches, "{OTHER_KEY}");
        Ok(())
    }
}

struct HeldLegacy {
    file: std::fs::File,
    name: CString,
    parent: PathBuf,
    len: u64,
}

struct OpenLegacy {
    held: HeldLegacy,
    material: LegacyMaterial,
}

fn open_legacy(path: &Path) -> Result<Option<OpenLegacy>> {
    if !present_wallet_key(path)? {
        return Ok(None);
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("{LEGACY_KEY}"))?
        .to_path_buf();
    let name = CString::new(
        path.file_name()
            .ok_or_else(|| anyhow!("{LEGACY_KEY}"))?
            .as_bytes(),
    )
    .map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                anyhow!("{SYMLINK}")
            } else {
                anyhow!("{LEGACY_KEY}")
            }
        })?;
    let meta = file.metadata().map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    // SAFETY: geteuid reads the process credential and takes no pointer.
    let uid = unsafe { libc::geteuid() };
    ensure!(meta.is_file(), "{NOT_REGULAR}");
    ensure!(meta.nlink() == 1, "{LINKS}");
    ensure!(meta.uid() == uid, "{OWNER}");
    let mode = check_secret_key_metadata(&meta, uid).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    ensure!(mode == 0o600, "{PERMISSIONS}");
    ensure!(meta.len() <= 128, "{LEGACY_KEY}");
    let material = classify_legacy(&mut file, meta.len())?;
    Ok(Some(OpenLegacy {
        held: HeldLegacy {
            file,
            name,
            parent,
            len: meta.len(),
        },
        material,
    }))
}

fn classify_legacy(file: &mut std::fs::File, len: u64) -> Result<LegacyMaterial> {
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(129).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == len && bytes.len() <= 128,
        "{LEGACY_KEY}"
    );
    if bytes.first() == Some(&0) {
        ensure!(
            bytes.len() == 64
                || (bytes.len() == 65 && (bytes[64] == b'\n' || bytes.iter().all(|b| *b == 0))),
            "{LEGACY_KEY}"
        );
        bytes.make_ascii_lowercase();
        return Ok(LegacyMaterial::InterruptedWipe(bytes));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    let text = match text.strip_suffix('\n') {
        Some(rest) if !rest.contains('\n') => rest,
        None if !text.contains('\n') => text,
        _ => anyhow::bail!("{LEGACY_KEY}"),
    };
    ensure!(
        text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{LEGACY_KEY}"
    );
    let mut raw = Key::default();
    hex::decode_to_slice(text, &mut *raw).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    Ok(LegacyMaterial::Key(raw))
}

fn fresh_key() -> Key {
    let mut raw = Key::default();
    rand::rngs::OsRng.fill_bytes(&mut *raw);
    raw
}

fn store_key(path: &Path, salt: [u8; 16], did: &str, kek: &Key, key: &Key) -> Result<Key> {
    write_secret_json_atomic(
        path,
        &WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, did), salt, kek, key)?,
    )?;
    let verified = WrappedHomeKeyEnvelopeV1::read(path, PURPOSE)?.open(did, kek)?;
    ensure!(key.ct_eq(&verified), "{MISMATCH}");
    Ok(verified)
}

fn finish_wipe(held: &mut HeldLegacy) -> Result<()> {
    let len = usize::try_from(held.len).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    let zeros = vec![0u8; len];
    held.file
        .seek(SeekFrom::Start(0))
        .and_then(|_| held.file.write_all(&zeros))
        .and_then(|_| held.file.sync_all())
        .map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    #[cfg(test)]
    crate::auth::archive_custody::stop::here("wallet erased");
    let directory = open_auth_directory(&held.parent).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    // SAFETY: fstatat, fstat, and unlinkat use this directory fd and the open file only.
    let removed = unsafe {
        let mut named: libc::stat = std::mem::zeroed();
        let mut same: libc::stat = std::mem::zeroed();
        libc::fstatat(
            directory.as_raw_fd(),
            held.name.as_ptr(),
            &mut named,
            libc::AT_SYMLINK_NOFOLLOW,
        ) == 0
            && libc::fstat(held.file.as_raw_fd(), &mut same) == 0
            && named.st_dev == same.st_dev
            && named.st_ino == same.st_ino
            && named.st_nlink == 1
            && named.st_mode & libc::S_IFMT == libc::S_IFREG
            && libc::unlinkat(directory.as_raw_fd(), held.name.as_ptr(), 0) == 0
    };
    ensure!(removed, "{LEGACY_KEY}");
    ensure!(
        held.file
            .metadata()
            .map_err(|_| anyhow!("{LEGACY_KEY}"))?
            .nlink()
            == 0,
        "{LEGACY_KEY}"
    );
    directory.sync_all().map_err(|_| anyhow!("{LEGACY_KEY}"))
}

fn bridges(
) -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Weak<ProviderBridge>>> {
    BRIDGES.lock().unwrap_or_else(|err| err.into_inner())
}

pub(crate) fn has_bridge(dir: &Path) -> bool {
    remembered_bridge(dir).is_some()
}

pub(crate) fn is_wallet_refusal(text: &str) -> bool {
    matches!(
        text,
        MIGRATION
            | WALLET_WAITS
            | WALLET_UNREAD
            | CHANGED
            | PERMISSIONS
            | KEY_REFUSED
            | MISMATCH
            | OTHER_KEY
            | NOT_RUNNING
            | DAMAGED
            | STORE_NEEDS_KEY
            | LEGACY_KEY
            | SYMLINK
            | NOT_REGULAR
            | OWNER
            | LINKS
            | STORE_SYMLINK
            | STORE_NOT_REGULAR
            | STORE_TOO_LARGE
            | STORE_UNREADABLE
            | "unsupported Home passphrase settings"
            | "wallet provider refused the request"
            | "wallet provider did not acknowledge the request"
            | BUSY
    )
}

fn remembered_bridge(dir: &Path) -> Option<Arc<ProviderBridge>> {
    bridges().get(&home_key(dir)).and_then(Weak::upgrade)
}

pub(crate) fn operation(dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
    let mut homes = OPERATIONS.lock().unwrap_or_else(|err| err.into_inner());
    homes
        .entry(home_key(dir))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// The question to the Wallet that carries its key, or the keeper's word for it.
pub(crate) const KEPT_KEY: &str = "kept_storage_key";

fn unlock_request(key: &WalletKey) -> WipingJson {
    match key {
        WalletKey::Here(key) => unlock_request_here(key),
        WalletKey::Kept(token) => unlock_request_kept(token),
    }
}

pub(crate) fn unlock_request_kept(token: &str) -> WipingJson {
    WipingJson::from(json!({"op": "unlock", KEPT_KEY: token}))
}

pub(crate) fn unlock_request_here(key: &Key) -> WipingJson {
    let mut storage_key_hex = Zeroizing::new(hex::encode(&key[..]));
    let mut request = WipingJson::from(json!({"op": "unlock"}));
    request.insert(
        "storage_key_hex",
        Value::String(std::mem::take(&mut *storage_key_hex)),
    );
    request
}

async fn send_wallet(
    dir: &Path,
    registry: Option<&ProviderRegistry>,
    request: &Value,
) -> Result<bool> {
    match registry {
        Some(registry) => send_registry(dir, registry, request).await,
        None => send_remembered(dir, request).await,
    }
}

async fn send_registry(dir: &Path, registry: &ProviderRegistry, request: &Value) -> Result<bool> {
    match tokio::time::timeout(ACK_TIMEOUT, registry.send_raw("wallet", request)).await {
        Ok(Ok(response)) => accepted(&response).map(|()| true),
        Ok(Err(ProviderError::NoProvider(_))) => send_remembered(dir, request).await,
        Ok(Err(_)) => anyhow::bail!("wallet provider refused the request"),
        Err(_) => anyhow::bail!("wallet provider did not acknowledge the request"),
    }
}

async fn send_bridge(bridge: &ProviderBridge, request: &Value) -> Result<()> {
    match tokio::time::timeout(ACK_TIMEOUT, bridge.send_raw(request)).await {
        Ok(Ok(response)) => accepted(&response),
        Ok(Err(_)) => anyhow::bail!("wallet provider refused the request"),
        Err(_) => anyhow::bail!("wallet provider did not acknowledge the request"),
    }
}

async fn send_remembered(dir: &Path, request: &Value) -> Result<bool> {
    match remembered_bridge(dir) {
        Some(bridge) => send_bridge(&bridge, request).await.map(|()| true),
        None => Ok(false),
    }
}

fn accepted(response: &Value) -> Result<()> {
    if response.get("code").and_then(Value::as_str) == Some("wallet_locked") {
        anyhow::bail!(KEY_REFUSED);
    }
    ensure!(
        response.get("status").and_then(Value::as_str) == Some("ok"),
        "wallet provider refused the request"
    );
    Ok(())
}

async fn stop_provider(
    dir: &Path,
    auth: &Path,
    registry: Option<&ProviderRegistry>,
    principal: Option<&str>,
    reason: &str,
    lock: &Arc<()>,
) -> Result<()> {
    // Keep the same child alive across unregister, even if the registry
    // releases its last strong reference.
    let held = remembered_bridge(dir);
    let sent = send_wallet(dir, registry, &json!({"op":"lock"})).await;
    let taken = matches!(sent, Ok(true));
    // What an earlier lock could not end is this lock's matter too.
    let earlier = unfinished().get(&home_key(dir)).map(|l| l.children.clone());
    let mut children = still_running(earlier.unwrap_or_default()).await;
    // No raw route can also mean a previous shutdown is still Settling.
    // Unregister is a no-op for an absent provider and retries that state.
    let stopped = taken || matches!(sent, Ok(false)) || shutdown_remembered(dir).await;
    let mut settling = match registry {
        Some(r) if !taken && r.unregister_sub_provider("wallet").await.is_err() => Some(r),
        _ => None,
    };
    let confirmed = stopped && settling.is_none() && children.is_empty();
    // Clear the vault and sign the transition once. What the retries below do
    // not settle, the idle watcher tries again until it holds.
    // A Settling entry rejects raw dispatch. Only unregister retries shutdown.
    let answer = if confirmed {
        Ok(())
    } else {
        takes_longer(dir, Arc::downgrade(lock));
        Err(LockFailure(UNCONFIRMED).into())
    };
    let result = finish_lock(dir, auth, principal, reason, answer);
    children.extend(held.filter(|_| !stopped));
    // Two retries, one second apart. The 5 s lock request has already
    // ended. Keep the Home gate so a later unlock cannot race this cleanup.
    // No vault, file or bridge-map lock spans a wait.
    for _ in 0..2 {
        if settling.is_none() && children.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Some(r) = settling {
            if r.unregister_sub_provider("wallet").await.is_ok() {
                settling = None;
            }
        }
        children = still_running(children).await;
    }
    let mut homes = unfinished();
    let home = homes.entry(home_key(dir)).or_default();
    (home.wallet, home.children) = (settling.is_some(), children);
    result
}

async fn shutdown_remembered(dir: &Path) -> bool {
    let bridge = remembered_bridge(dir);
    bridges().remove(&home_key(dir));
    match bridge {
        Some(bridge) => {
            // A confined shutdown waits until the child is reaped. The first
            // result can still be Timeout after that reap; a second call then
            // reports the completed stop.
            if bridge.shutdown().await.is_ok() {
                true
            } else {
                bridge.shutdown().await.is_ok()
            }
        }
        None => false,
    }
}

#[cfg(all(test, feature = "passphrase-unlock"))]
mod tests {
    use super::*;
    use crate::home_key_custody::HomeKekBackend;
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    const PHRASE: &str = "test Home passphrase";

    /// A real process that answers a stop with an error and goes on.
    async fn stubborn_wallet(dir: &Path) -> (Arc<ProviderBridge>, i32) {
        // Its box lets it write in a folder of its own, not beside Home's keys.
        let own = dir.join("stubborn");
        std::fs::create_dir(&own).unwrap();
        let (program, pid) = (own.join("stubborn.sh"), own.join("stubborn.pid"));
        let script = format!(
            "#!/bin/sh\necho $$ > '{}'\nread -r _\necho '{{\"status\":\"ok\"}}'\nread -r _\n\
             echo '{{\"status\":\"error\",\"code\":\"busy\",\"message\":\"busy\"}}'\n\
             while :; do sleep 1; done\n",
            pid.display()
        );
        crate::test_support::write_from_child(&program, script, 0o700);
        let checked = crate::test_support::fixture_executable(&program);
        let bridge = ProviderBridge::spawn_stdio(&checked, Default::default())
            .await
            .unwrap();
        let pid = std::fs::read_to_string(pid).unwrap();
        (Arc::new(bridge), pid.trim().parse().unwrap())
    }

    /// What an earlier lock left.
    fn note(dir: &Path, wallet: bool, children: Vec<Arc<ProviderBridge>>) {
        let mut homes = unfinished();
        let home = homes.entry(home_key(dir)).or_default();
        (home.wallet, home.children) = (wallet, children);
    }

    fn lives(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the process is there.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// The wallet of an earlier lock has not ended. No list knows it any more,
    /// and the next lock does not hold without asking it.
    #[tokio::test]
    async fn a_lock_asks_what_an_earlier_lock_could_not_end() {
        let (_home, dir) = unlocked_home();
        let (child, pid) = stubborn_wallet(&dir).await;
        assert!(lives(pid));
        let children = vec![child];
        let wallet = true;
        note(&dir, wallet, children);
        let lock = Arc::new(());
        let error = stop_provider(&dir, &dir, None, None, "test", &lock)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), UNCONFIRMED);
        // It has ended at the second question. The lock has not asked the apps
        // yet, and there is nothing left once it has ended too.
        assert!(!lives(pid));
        assert!(lock_is_unfinished(&dir));
        drop(lock);
        assert!(!lock_is_unfinished(&dir));
        let lock = Arc::new(());
        let again = stop_provider(&dir, &dir, None, None, "test", &lock);
        again.await.unwrap();
    }

    /// The new wallet took the lock and an old one has not ended. The lock is
    /// not confirmed before that one has.
    #[tokio::test]
    async fn an_old_wallet_that_lives_keeps_the_lock_unconfirmed() {
        let (_home, dir) = unlocked_home();
        HomeKeyVault::lock(&dir);
        let (child, pid) = stubborn_wallet(&dir).await;
        let children = vec![child];
        let wallet = false;
        note(&dir, wallet, children);
        let confirmed = || {
            let audit = crate::auth::load_auth_state(&dir).unwrap().audit;
            let mut events = audit.iter().map(|row| row.event_type.as_str());
            events.any(|event| event == "auth.home.lock_confirmed")
        };
        assert!(lives(pid));
        finish_lock_again(&dir, None).await;
        assert!(lock_is_unfinished(&dir));
        assert!(!confirmed());
        finish_lock_again(&dir, None).await;
        assert!(!lives(pid));
        assert!(!lock_is_unfinished(&dir));
        assert!(confirmed());
    }

    /// Opening Home ends the lock, but not what it still has to end.
    #[tokio::test]
    async fn an_open_home_still_knows_what_has_not_ended() {
        let (_home, dir) = unlocked_home();
        let child = Arc::new(ProviderBridge::from_io(
            tokio::io::empty(),
            tokio::io::sink(),
        ));
        for (children, known) in [(vec![child], true), (vec![], false)] {
            let wallet = true;
            note(&dir, wallet, children);
            unfinished_lock_is_over(&dir);
            assert_eq!(lock_is_unfinished(&dir), known);
        }
    }

    fn unlocked_home() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().to_path_buf();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(&dir).unwrap();
        HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new(PHRASE.into())).unwrap();
        (home, dir)
    }

    fn write_hex(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("ElastOS/SystemServices/Wallet/wallet-key.hex");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
        path
    }

    fn write_zeros(dir: &Path, len: usize) -> PathBuf {
        let path = dir.join("ElastOS/SystemServices/Wallet/wallet-key.hex");
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let zeros = vec![0u8; len];
        file.write_all(&zeros).unwrap();
        path
    }

    #[test]
    fn wallet_migration_refuses_a_busy_directory_before_writing_or_wiping() {
        let (_home, dir) = unlocked_home();
        let (plain, enc) = wallet_paths(&dir).unwrap();
        let other = open_auth_directory(enc.parent().unwrap()).unwrap();
        other.try_lock().unwrap();
        for legacy in [false, true] {
            if legacy {
                write_hex(&dir, &"11".repeat(32));
            }
            let result = load_or_create_wallet_storage_key(&dir);
            assert_eq!(
                result.err().map(|e| e.to_string()).as_deref(),
                Some("Another process is updating the wallet key. Try again.")
            );
            assert!(!enc.exists());
        }
        assert!(std::fs::read_to_string(&plain).unwrap() == "11".repeat(32));
        drop(other);
        let migrated = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(migrated.ct_eq(&Key::new([0x11; 32])));
        assert!(!plain.exists());
    }

    #[test]
    fn wallet_migration_waits_for_a_lock_that_is_let_go() {
        let (_home, dir) = unlocked_home();
        let (_, enc) = wallet_paths(&dir).unwrap();
        let other = open_auth_directory(enc.parent().unwrap()).unwrap();
        other.try_lock().unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(other);
        });
        load_or_create_wallet_storage_key(&dir).unwrap();
        holder.join().unwrap();
        assert!(enc.is_file());
    }

    #[test]
    fn wallet_unlock_never_promotes_a_staged_envelope() {
        let (_home, dir) = unlocked_home();
        let original = load_or_create_wallet_storage_key(&dir).unwrap();
        let (_, enc) = wallet_paths(&dir).unwrap();
        let did = elastos_identity::load_existing_did(&dir).unwrap().1;
        let archive = HomeKeyVault::archive_key(&dir).unwrap();
        let next = Zeroizing::new("a different Home passphrase".to_owned());
        let salt = [17; 16];
        let kek = next.clone().derive_passphrase_kek(&salt).unwrap();
        let replacement =
            WrappedHomeKeyEnvelopeV1::wrap((ARCHIVE_PURPOSE, &did), salt, &kek, &archive).unwrap();
        let before = std::fs::read(&enc).unwrap();
        // Recovery owns staging. Exercise the wallet reader with a staged envelope.
        store_key(&enc.with_extension("next.enc"), salt, &did, &kek, &original).unwrap();
        assert!(std::fs::read(&enc).unwrap() == before);
        assert!(original.ct_eq(&load_or_create_wallet_storage_key(&dir).unwrap()));
        write_secret_json_atomic(&archive_envelope_path(&dir).unwrap(), &replacement).unwrap();
        HomeKeyVault::lock(&dir);
        HomeKeyVault::unlock_with_kek(&dir, next).unwrap();
        let staged = enc.with_extension("next.enc");
        let candidate = std::fs::read(&staged).unwrap();
        let error =
            load_or_create_wallet_storage_key(&dir).expect_err("only the active envelope can open");
        assert_eq!(error.to_string(), MISMATCH);
        assert!(std::fs::read(&enc).unwrap() == before);
        assert!(std::fs::read(&staged).unwrap() == candidate);
    }

    #[test]
    fn wallet_rewrap_refuses_an_unrelated_archive_before_staging() {
        let (_home, dir) = unlocked_home();
        let did = elastos_identity::load_existing_did(&dir).unwrap().1;
        let (_, enc) = wallet_paths(&dir).unwrap();
        let kek = HomeKeyVault::passphrase_kek(&dir).unwrap();
        let other =
            WrappedHomeKeyEnvelopeV1::wrap((ARCHIVE_PURPOSE, &did), [42; 16], &kek, &fresh_key())
                .unwrap();
        write_secret_json_atomic(&archive_envelope_path(&dir).unwrap(), &other).unwrap();
        let refused = load_or_create_wallet_storage_key(&dir);
        assert_eq!(
            refused.err().unwrap().to_string(),
            "The replacement archive uses a different key."
        );
        assert!(!enc.exists());
        assert!(!enc.with_extension("next.enc").exists());
    }

    #[test]
    fn wallet_rotation_refuses_a_different_staged_key_or_salt() {
        let (_home, dir) = unlocked_home();
        let key = load_or_create_wallet_storage_key(&dir).unwrap();
        let did = elastos_identity::load_existing_did(&dir).unwrap().1;
        let (_, enc) = wallet_paths(&dir).unwrap();
        let pending = enc.with_extension("next.enc");
        let before = std::fs::read(&enc).unwrap();
        let next = Zeroizing::new("replacement passphrase".to_owned());
        let salt = [15; 16];
        let kek = next.clone().derive_passphrase_kek(&salt).unwrap();
        let archive = HomeKeyVault::archive_key(&dir).unwrap();
        let replacement =
            WrappedHomeKeyEnvelopeV1::wrap((ARCHIVE_PURPOSE, &did), salt, &kek, &archive).unwrap();
        write_secret_json_atomic(&archive_envelope_path(&dir).unwrap(), &replacement).unwrap();
        HomeKeyVault::lock(&dir);
        HomeKeyVault::unlock_with_kek(&dir, next).unwrap();
        for (candidate, candidate_salt) in [(fresh_key(), salt), (key, [16; 16])] {
            store_key(&pending, candidate_salt, &did, &kek, &candidate).unwrap();
            let err = load_or_create_wallet_storage_key(&dir).err().unwrap();
            assert_eq!(err.to_string(), MISMATCH);
            assert!(std::fs::read(&enc).unwrap() == before);
            assert!(pending.exists());
        }
        // A managed store still requires its active envelope.
        std::fs::write(
            enc.with_file_name("wallet-state.json"),
            br#"{"managed_wallets":[{}]}"#,
        )
        .unwrap();
        std::fs::remove_file(&enc).unwrap();
        let err = load_or_create_wallet_storage_key(&dir).err().unwrap();
        assert_eq!(err.to_string(), STORE_NEEDS_KEY);
        assert!(!enc.exists());
    }

    #[test]
    fn fresh_wallet_key_uses_the_archive_salt_and_restart_reopens_it() {
        let (_home, dir) = unlocked_home();
        let first = load_or_create_wallet_storage_key(&dir).unwrap();
        let (hex_path, enc_path) = wallet_paths(&dir).unwrap();
        assert!(!hex_path.exists());
        assert_eq!(
            std::fs::metadata(&enc_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let envelope = WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE).unwrap();
        let salt = archive_salt(&dir).unwrap();
        assert_eq!(envelope.salt, salt);
        let derived = Zeroizing::<String>::new(PHRASE.to_string())
            .derive_passphrase_kek(&envelope.salt)
            .unwrap();
        let did = elastos_identity::load_existing_did(&dir).unwrap().1;
        assert!(first.ct_eq(&envelope.open(&did, &derived).unwrap()));
        let wrong = [9u8; 16];
        let kek = HomeKeyVault::passphrase_kek(&dir).unwrap();
        write_secret_json_atomic(
            &enc_path,
            &WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, &did), wrong, &kek, &first).unwrap(),
        )
        .unwrap();
        let healed = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(first.ct_eq(&healed));
        assert_eq!(
            WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE)
                .unwrap()
                .salt,
            salt
        );
        HomeKeyVault::lock(&dir);
        HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new(PHRASE.into())).unwrap();
        let second = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(first.ct_eq(&second));
        assert!(!hex_path.exists());
    }

    #[test]
    fn legacy_hex_migrates_and_a_mismatch_keeps_both_files() {
        let (_home, dir) = unlocked_home();
        let legacy = "11".repeat(32);
        let hex_path = write_hex(&dir, &format!("{legacy}\n"));
        let opened = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(!hex_path.exists());
        let raw: [u8; 32] = hex::decode(&legacy).unwrap().try_into().unwrap();
        assert!(opened.ct_eq(&Key::new(raw)));
        let enc_path = wallet_paths(&dir).unwrap().1;
        write_hex(&dir, &format!("{}\n", "22".repeat(32)));
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, OTHER_KEY);
        assert!(hex_path.exists() && enc_path.exists());
    }

    #[test]
    fn missing_or_replaced_key_cannot_commit_an_earlier_reply() {
        let (_home, dir) = unlocked_home();
        let plain = write_hex(&dir, &"aa".repeat(32));
        let keys = HomeKeyVault::vault_keys(&dir).unwrap();
        let first = prepare_key(&dir, keys.clone()).unwrap();
        let second = prepare_key(&dir, keys).unwrap();
        std::fs::remove_file(&plain).unwrap();
        assert_eq!(first.commit(false).unwrap_err().to_string(), CHANGED);
        assert!(!plain.with_extension("enc").exists());
        write_hex(&dir, &"bb".repeat(32));
        load_or_create_wallet_storage_key(&dir).unwrap();
        let bytes = std::fs::read(plain.with_extension("enc")).unwrap();
        assert_eq!(second.commit(false).unwrap_err().to_string(), CHANGED);
        assert_eq!(std::fs::read(plain.with_extension("enc")).unwrap(), bytes);
    }

    #[test]
    fn torn_wipe_requires_an_open_wrap_and_matching_surviving_digits() {
        let (_home, dir) = unlocked_home();
        let legacy = "aB".repeat(32);
        let torn = format!("{}{}\n", "\0".repeat(17), &legacy[17..]);
        let plain = write_hex(&dir, &torn);
        assert_eq!(
            load_or_create_wallet_storage_key(&dir)
                .unwrap_err()
                .to_string(),
            LEGACY_KEY
        );
        assert!(std::fs::read_to_string(&plain).unwrap() == torn);
        std::fs::write(&plain, &legacy).unwrap();
        let key = load_or_create_wallet_storage_key(&dir).unwrap();
        write_hex(&dir, &torn);
        let recovered = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(key.ct_eq(&recovered));
        assert!(!plain.exists());
        for bad in [
            "\0".repeat(63),
            "\0".repeat(66),
            "\0".repeat(129),
            format!("{}x", "\0".repeat(64)),
        ] {
            write_hex(&dir, &bad);
            assert_eq!(
                load_or_create_wallet_storage_key(&dir)
                    .unwrap_err()
                    .to_string(),
                LEGACY_KEY
            );
            assert!(std::fs::read_to_string(&plain).unwrap() == bad);
            std::fs::remove_file(&plain).unwrap();
        }
        let other = format!("{}{}", "\0".repeat(63), "c");
        write_hex(&dir, &other);
        assert_eq!(
            load_or_create_wallet_storage_key(&dir)
                .unwrap_err()
                .to_string(),
            OTHER_KEY
        );
        assert!(std::fs::read_to_string(plain).unwrap() == other);
    }

    #[test]
    fn interrupted_zero_wipe_unlinks_when_the_wrapped_key_opens() {
        let (_home, dir) = unlocked_home();
        let legacy = "33".repeat(32);
        write_hex(&dir, &format!("{legacy}\n"));
        let opened = load_or_create_wallet_storage_key(&dir).unwrap();
        let hex_path = write_zeros(&dir, 65);
        let again = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(opened.ct_eq(&again));
        assert!(!hex_path.exists());
        write_zeros(&dir, 65);
        std::fs::remove_file(wallet_paths(&dir).unwrap().1).unwrap();
        assert!(load_or_create_wallet_storage_key(&dir).is_err());
        assert!(dir
            .join("ElastOS/SystemServices/Wallet/wallet-key.hex")
            .exists());
    }

    #[test]
    fn wrong_passphrase_does_not_open_the_wallet_key() {
        let (_home, dir) = unlocked_home();
        let opened = load_or_create_wallet_storage_key(&dir).unwrap();
        HomeKeyVault::lock(&dir);
        assert!(
            HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new("wrong phrase!!".into())).is_err()
        );
        assert!(!HomeKeyVault::is_unlocked(&dir));
        assert!(load_or_create_wallet_storage_key(&dir).is_err());
        HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new(PHRASE.into())).unwrap();
        let again = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(opened.ct_eq(&again));
    }

    #[test]
    fn missing_wallet_key_with_existing_store_does_not_write_a_fresh_wrap() {
        let (_home, dir) = unlocked_home();
        let wallet = dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        std::fs::write(
            wallet.join("wallet-state.json"),
            br#"{"managed_wallets":[{}],"recovery_check":{"nonce":[0,0,0,0,0,0,0,0,0,0,0,0],"tag":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"#,
        )
        .unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_NEEDS_KEY);
        assert!(!wallet.join("wallet-key.enc").exists());
        let legacy = "44".repeat(32);
        write_hex(&dir, &format!("{legacy}\n"));
        let opened = load_or_create_wallet_storage_key(&dir).unwrap();
        let raw: [u8; 32] = hex::decode(&legacy).unwrap().try_into().unwrap();
        assert!(opened.ct_eq(&Key::new(raw)));
        assert!(!wallet.join("wallet-key.hex").exists());
    }

    #[test]
    fn symlink_and_loose_wallet_key_refusals_name_the_cause() {
        let (_home, dir) = unlocked_home();
        let wallet = dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        let target = wallet.join("wallet-key.real");
        std::fs::write(&target, format!("{}\n", "55".repeat(32))).unwrap();
        std::os::unix::fs::symlink(&target, wallet.join("wallet-key.hex")).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, SYMLINK);
        std::fs::remove_file(wallet.join("wallet-key.hex")).unwrap();
        let hex_path = write_hex(&dir, &format!("{}\n", "55".repeat(32)));
        std::fs::set_permissions(&hex_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, PERMISSIONS);
        std::fs::remove_file(&hex_path).unwrap();
        load_or_create_wallet_storage_key(&dir).unwrap();
        let enc_path = wallet_paths(&dir).unwrap().1;
        std::fs::set_permissions(&enc_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, PERMISSIONS);
    }

    fn write_store(dir: &Path, body: &[u8]) -> PathBuf {
        let wallet = dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        let path = wallet.join("wallet-state.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn empty_wallet_store_without_managed_keys_allows_the_first_wrap() {
        let (_home, dir) = unlocked_home();
        write_store(
            &dir,
            br#"{"accounts":[{"account_id":"wallet:ext"}],"managed_wallets":[],"challenges":[{"challenge_id":"c1"}]}"#,
        );
        load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn corrupt_wallet_store_refuses_a_fresh_wrap() {
        let (_home, dir) = unlocked_home();
        write_store(&dir, b"{");
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_UNREADABLE);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn symlink_wallet_store_refuses_a_fresh_wrap() {
        let (_home, dir) = unlocked_home();
        let wallet = dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(&wallet).unwrap();
        let target = wallet.join("wallet-state.real");
        std::fs::write(&target, br#"{"managed_wallets":[]}"#).unwrap();
        std::os::unix::fs::symlink(&target, wallet.join("wallet-state.json")).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_SYMLINK);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn oversized_wallet_store_refuses_a_fresh_wrap() {
        let (_home, dir) = unlocked_home();
        let path = write_store(&dir, b"{}");
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_WALLET_STORE_BYTES + 1).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_TOO_LARGE);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn recovery_check_without_a_wrap_refuses_a_fresh_key() {
        let (_home, dir) = unlocked_home();
        write_store(
            &dir,
            br#"{"managed_wallets":[],"recovery_check":{"nonce":[0,0,0,0,0,0,0,0,0,0,0,0],"tag":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"#,
        );
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_NEEDS_KEY);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn managed_wallets_without_a_wrap_refuse_a_fresh_key() {
        let (_home, dir) = unlocked_home();
        write_store(&dir, br#"{"managed_wallets":[{}],"recovery_check":null}"#);
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_NEEDS_KEY);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }

    #[test]
    fn directory_wallet_store_refuses_a_fresh_wrap() {
        let (_home, dir) = unlocked_home();
        let wallet = dir.join("ElastOS/SystemServices/Wallet");
        std::fs::create_dir_all(wallet.join("wallet-state.json")).unwrap();
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, STORE_NOT_REGULAR);
        assert!(!wallet_paths(&dir).unwrap().1.exists());
    }
}
