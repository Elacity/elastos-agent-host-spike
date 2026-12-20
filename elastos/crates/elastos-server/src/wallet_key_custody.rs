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
    open_auth_directory, write_secret_json_atomic, HomeMutexes,
};
use crate::home_key_custody::{HomeKeyVault, Key, WrappedHomeKeyEnvelopeV1};

const PURPOSE: &str = "wallet-storage";
const ARCHIVE_PURPOSE: &str = "recovery-archive";
const ACK_TIMEOUT: Duration = Duration::from_secs(5);
const LEGACY_KEY: &str = "the wallet key file is not a 32-byte hex key";
const MISMATCH: &str = "the wallet key does not match the wrapped key";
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
    if !HomeKeyVault::is_unlocked(dir) {
        return Ok(());
    }
    let key = load_or_create_wallet_storage_key(dir)?;
    let request = unlock_request(&key);
    send_bridge(bridge, &request).await
}

pub async fn lock_home_wallet(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    let gate = operation(dir);
    let _guard = gate.lock().await;
    let stopped = stop_provider(dir, registry).await;
    HomeKeyVault::lock(dir);
    stopped
}

pub(crate) static KDF: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(2));

pub(crate) async fn open_home_wallet(
    dir: &Path,
    registry: Option<Arc<ProviderRegistry>>,
    passphrase: Zeroizing<String>,
) -> Result<()> {
    // FIFO Home gate before KDF admission, then Auth directory, migration
    // mutex and nonblocking Wallet directory lock. Release file locks before
    // provider I/O. Each provider call has its own 5 s deadline, never nested.
    let dir = dir.canonicalize()?;
    let gate = operation(&dir).lock_owned().await;
    let permit = KDF.acquire().await?;
    let home = dir.clone();
    let (gate, vault, key) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let (vault, _directory) = crate::auth::recovery_archive_custody::unlock(&home, passphrase)?;
        let key = wallet_key_with_kek(&home, None, vault._kek.clone());
        Ok::<_, anyhow::Error>((gate, vault, key))
    })
    .await
    .map_err(|_| anyhow!("Home unlock failed"))??;

    // One handoff per Home. The worker owns the gate until the live request
    // commits. Dropping either end before commit makes the worker relock.
    let (ready, received) = tokio::sync::oneshot::channel();
    let home = dir.clone();
    let delivery = tokio::spawn(async move {
        let registry = registry.as_deref();
        let result = match key {
            Ok(key) => send_wallet(&home, registry, &unlock_request(&key)).await,
            Err(error) => Err(error),
        };
        if result.is_ok() {
            let (commit, committed) = tokio::sync::oneshot::channel();
            if ready.send(commit).is_ok() && committed.await.is_ok() {
                drop(gate);
                // Startup takes the vault lifecycle mutex after the operation gate is free.
                if !matches!(
                    tokio::task::spawn_blocking(move || HomeKeyVault::resume_startup(&home)).await,
                    Ok(Ok(()))
                ) {
                    tracing::warn!("Home could not resume deferred startup work");
                }
                return Ok(());
            }
        }
        let _ = stop_provider(&home, registry).await;
        HomeKeyVault::lock(&home);
        drop(gate);
        result
    });
    // No await between receipt and publication. Blocking work cannot publish
    // by itself, and a later lock cannot pass the gate before this decision.
    let installed = received.await.map(|commit| {
        vault.publish_wallet(&dir).map(|()| {
            let _ = commit.send(());
        })
    });
    delivery
        .await
        .map_err(|_| anyhow!("Home unlock failed"))??;
    installed.map_err(|_| anyhow!("Home unlock failed"))?
}

pub(crate) fn recovery_archive_envelope_missing(dir: &Path) -> Result<bool> {
    Ok(!present(&archive_envelope_path(dir)?)?)
}

pub(crate) fn load_or_create_wallet_storage_key(dir: &Path) -> Result<Key> {
    wallet_key_for_archive(dir, None)
}

/// Before replacing the archive envelope, pass the proposed envelope and
/// KEK while the old vault is open. The old wallet stays usable until the
/// replacement archive opens. Its first unlock completes the rename.
pub(crate) fn wallet_key_for_archive(
    dir: &Path,
    replacement: Option<(&WrappedHomeKeyEnvelopeV1, &Key)>,
) -> Result<Key> {
    wallet_key_with_kek(dir, replacement, HomeKeyVault::passphrase_kek(dir)?)
}

fn wallet_key_with_kek(
    dir: &Path,
    replacement: Option<(&WrappedHomeKeyEnvelopeV1, &Key)>,
    kek: Key,
) -> Result<Key> {
    // Order: optional Home operation gate, migration mutex, Wallet directory.
    // Never wait on another process or hold the directory across provider I/O.
    let _guard = home_mutex(&MIGRATIONS, dir)
        .lock()
        .map_err(|_| anyhow!("Home key vault lock poisoned"))?;
    let (hex_path, enc_path) = wallet_paths(dir)?;
    let directory = open_auth_directory(enc_path.parent().expect("wallet directory"))?;
    directory.try_lock().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => {
            anyhow!("Another process is updating the wallet key. Try again.")
        }
        std::fs::TryLockError::Error(err) => err.into(),
    })?;
    let did = elastos_identity::load_existing_did(dir)?.1;
    let archive = WrappedHomeKeyEnvelopeV1::read(&archive_envelope_path(dir)?, ARCHIVE_PURPOSE)?;
    let current = archive.open(&did, &kek)?;
    if let Some((next, next_kek)) = replacement {
        ensure!(
            bool::from(current.ct_eq(&*next.open(&did, next_kek)?)),
            "The replacement archive uses a different key."
        );
    }
    let pending = enc_path.with_extension("next.enc");
    let mut legacy = open_legacy(&hex_path)?;
    let key = if present_wallet_key(&enc_path)? {
        let envelope = WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE)?;
        let (opened, promote) = match envelope.open(&did, &kek) {
            Ok(key) => (key, false),
            Err(_) if present_wallet_key(&pending)? => {
                let next = WrappedHomeKeyEnvelopeV1::read(&pending, PURPOSE)?;
                let key = next.open(&did, &kek)?;
                ensure!(
                    next.salt == archive.salt && envelope.same_key(&next),
                    "{MISMATCH}"
                );
                (key, true)
            }
            Err(err) => return Err(err),
        };
        if let Some(LegacyMaterial::Key(plain)) = legacy.as_ref().map(|open| &open.material) {
            ensure!(bool::from(plain.ct_eq(&*opened)), "{MISMATCH}");
        }
        if promote {
            std::fs::rename(&pending, &enc_path)?;
            directory.sync_all()?;
        } else if envelope.salt != archive.salt {
            store_key(&enc_path, archive.salt, &did, &kek, &opened)?;
        }
        opened
    } else {
        ensure!(!present_wallet_key(&pending)?, "{STORE_NEEDS_KEY}");
        match legacy.as_ref().map(|open| &open.material) {
            Some(LegacyMaterial::Key(plain)) => {
                store_key(&enc_path, archive.salt, &did, &kek, plain)?
            }
            Some(LegacyMaterial::InterruptedWipe) => anyhow::bail!("{LEGACY_KEY}"),
            None => {
                refuse_fresh_key_when_store_exists(dir)?;
                store_key(&enc_path, archive.salt, &did, &kek, &fresh_key())?
            }
        }
    };
    if let Some(open) = &mut legacy {
        finish_wipe(&mut open.held)?;
    }
    if let Some((next, next_kek)) = replacement {
        store_key(&pending, next.salt, &did, next_kek, &key)?;
    }
    Ok(key)
}

#[derive(Deserialize)]
struct WalletStoreCustodyView {
    #[serde(default)]
    managed_wallets: Vec<Value>,
    #[serde(default)]
    recovery_check: Option<Value>,
}

fn refuse_fresh_key_when_store_exists(dir: &Path) -> Result<()> {
    let path = dir.join("ElastOS/SystemServices/Wallet/wallet-state.json");
    let Some(bytes) = read_wallet_store(&path)? else {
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

fn archive_envelope_path(dir: &Path) -> Result<PathBuf> {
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

fn present(path: &Path) -> Result<bool> {
    inspect_present(path, false)
}

fn present_wallet_key(path: &Path) -> Result<bool> {
    inspect_present(path, true)
}

fn inspect_present(path: &Path, wallet_key: bool) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if wallet_key {
                anyhow::bail!("{SYMLINK}")
            } else {
                anyhow::bail!("the recovery archive key file is a symlink")
            }
        }
        Ok(meta) if !meta.is_file() => {
            if wallet_key {
                anyhow::bail!("{NOT_REGULAR}")
            } else {
                anyhow::bail!("the recovery archive key file is not a regular file")
            }
        }
        Ok(meta) if wallet_key => {
            // SAFETY: geteuid reads the process credential and takes no pointer.
            let uid = unsafe { libc::geteuid() };
            ensure!(meta.nlink() == 1, "{LINKS}");
            ensure!(meta.uid() == uid, "{OWNER}");
            ensure!(meta.mode() & 0o777 == 0o600, "{PERMISSIONS}");
            Ok(true)
        }
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

enum LegacyMaterial {
    Key(Key),
    InterruptedWipe,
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
    if !bytes.is_empty() && bytes.iter().all(|byte| *byte == 0) {
        return Ok(LegacyMaterial::InterruptedWipe);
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
    let mut raw = [0u8; 32];
    hex::decode_to_slice(text, &mut raw).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    Ok(LegacyMaterial::Key(Zeroizing::new(raw)))
}

fn fresh_key() -> Key {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    Zeroizing::new(raw)
}

fn store_key(path: &Path, salt: [u8; 16], did: &str, kek: &Key, key: &Key) -> Result<Key> {
    write_secret_json_atomic(
        path,
        &WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, did), salt, kek, key)?,
    )?;
    let verified = WrappedHomeKeyEnvelopeV1::read(path, PURPOSE)?.open(did, kek)?;
    ensure!(bool::from(key.ct_eq(&*verified)), "{MISMATCH}");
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

fn remembered_bridge(dir: &Path) -> Option<Arc<ProviderBridge>> {
    bridges().get(&home_key(dir)).and_then(Weak::upgrade)
}

fn operation(dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
    let mut homes = OPERATIONS.lock().unwrap_or_else(|err| err.into_inner());
    homes
        .entry(home_key(dir))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn unlock_request(key: &Key) -> WipingJson {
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
) -> Result<()> {
    match registry {
        Some(registry) => send_registry(dir, registry, request).await,
        None => send_remembered(dir, request).await,
    }
}

async fn send_registry(dir: &Path, registry: &ProviderRegistry, request: &Value) -> Result<()> {
    match tokio::time::timeout(ACK_TIMEOUT, registry.send_raw("wallet", request)).await {
        Ok(Ok(response)) => accepted(&response),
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

async fn send_remembered(dir: &Path, request: &Value) -> Result<()> {
    match remembered_bridge(dir) {
        Some(bridge) => send_bridge(&bridge, request).await,
        None => Ok(()),
    }
}

fn accepted(response: &Value) -> Result<()> {
    if response.get("code").and_then(Value::as_str) == Some("wallet_locked") {
        anyhow::bail!("wallet_locked");
    }
    ensure!(
        response.get("status").and_then(Value::as_str) == Some("ok"),
        "wallet provider refused the request"
    );
    Ok(())
}

async fn stop_provider(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    // Hold the upgraded bridge across unregister so Drop still owns the child
    // if the registry releases its last strong Arc first.
    let held = remembered_bridge(dir);
    let request = json!({"op": "lock"});
    let sent = send_wallet(dir, registry, &request).await;
    if sent.is_ok() {
        // Lock clears the key but leaves this provider running. Keep its
        // weak handle for later locks and shutdown without a registry.
        return Ok(());
    }
    let stopped = shutdown_remembered(dir).await;
    if let Some(registry) = registry {
        let _ = registry.unregister_sub_provider("wallet").await;
    }
    bridges().remove(&home_key(dir));
    drop(held);
    if stopped {
        return Ok(());
    }
    anyhow::bail!("wallet provider did not acknowledge lock")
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
        assert!(bool::from(migrated.ct_eq(&[0x11; 32])));
        assert!(!plain.exists());
    }

    #[test]
    fn wallet_reopens_after_archive_kek_rotation_and_restart() {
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
        wallet_key_for_archive(&dir, Some((&replacement, &kek))).unwrap();
        assert!(std::fs::read(&enc).unwrap() == before);
        assert!(bool::from(
            original.ct_eq(&*load_or_create_wallet_storage_key(&dir).unwrap())
        ));
        write_secret_json_atomic(&archive_envelope_path(&dir).unwrap(), &replacement).unwrap();
        HomeKeyVault::lock(&dir);
        HomeKeyVault::unlock_with_kek(&dir, next).unwrap();
        let reopened = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(bool::from(original.ct_eq(&*reopened)));
        assert!(!enc.with_extension("next.enc").exists());
        assert!(bool::from(
            original.ct_eq(
                &*WrappedHomeKeyEnvelopeV1::read(&enc, PURPOSE)
                    .unwrap()
                    .open(&did, &kek)
                    .unwrap()
            )
        ));
    }

    #[test]
    fn wallet_rewrap_refuses_an_unrelated_archive_before_staging() {
        let (_home, dir) = unlocked_home();
        let did = elastos_identity::load_existing_did(&dir).unwrap().1;
        let (_, enc) = wallet_paths(&dir).unwrap();
        let kek = fresh_key();
        let other =
            WrappedHomeKeyEnvelopeV1::wrap((ARCHIVE_PURPOSE, &did), [42; 16], &kek, &fresh_key())
                .unwrap();
        let refused = wallet_key_for_archive(&dir, Some((&other, &kek)));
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
        assert!(bool::from(
            first.ct_eq(&*envelope.open(&did, &derived).unwrap())
        ));
        let wrong = [9u8; 16];
        let kek = HomeKeyVault::passphrase_kek(&dir).unwrap();
        write_secret_json_atomic(
            &enc_path,
            &WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, &did), wrong, &kek, &first).unwrap(),
        )
        .unwrap();
        let healed = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(bool::from(first.ct_eq(&*healed)));
        assert_eq!(
            WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE)
                .unwrap()
                .salt,
            salt
        );
        HomeKeyVault::lock(&dir);
        HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new(PHRASE.into())).unwrap();
        let second = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(bool::from(first.ct_eq(&*second)));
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
        assert!(bool::from(opened.ct_eq(&*Zeroizing::new(raw))));
        let enc_path = wallet_paths(&dir).unwrap().1;
        write_hex(&dir, &format!("{}\n", "22".repeat(32)));
        let error = load_or_create_wallet_storage_key(&dir)
            .unwrap_err()
            .to_string();
        assert_eq!(error, MISMATCH);
        assert!(hex_path.exists() && enc_path.exists());
    }

    #[test]
    fn interrupted_zero_wipe_unlinks_when_the_wrapped_key_opens() {
        let (_home, dir) = unlocked_home();
        let legacy = "33".repeat(32);
        write_hex(&dir, &format!("{legacy}\n"));
        let opened = load_or_create_wallet_storage_key(&dir).unwrap();
        let hex_path = write_zeros(&dir, 65);
        let again = load_or_create_wallet_storage_key(&dir).unwrap();
        assert!(bool::from(opened.ct_eq(&*again)));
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
        assert!(bool::from(opened.ct_eq(&*again)));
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
        assert!(bool::from(opened.ct_eq(&*Zeroizing::new(raw))));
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
