//! Runtime custody of the wallet storage key and the provider lock bridge.
use std::ffi::CString;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, ensure, Result};
use elastos_runtime::provider::{ProviderBridge, ProviderError, ProviderRegistry};
use rand::RngCore;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::auth_state_files::{
    ensure_regular_auth_parent, home_key, home_mutex, open_auth_directory, open_secret_key,
    write_secret_json_atomic, HomeMutexes,
};
use crate::home_key_custody::{HomeKeyVault, Key, WrappedHomeKeyEnvelopeV1};

const PURPOSE: &str = "wallet-storage";
const ACK_TIMEOUT: Duration = Duration::from_secs(5);
const LEGACY_KEY: &str = "the wallet key file is not a 32-byte hex key";
const MISMATCH: &str = "the wallet key does not match the wrapped key";
static BRIDGES: LazyLock<Mutex<std::collections::HashMap<PathBuf, Arc<ProviderBridge>>>> =
    LazyLock::new(Mutex::default);
static MIGRATIONS: HomeMutexes = OnceLock::new();

pub fn remember_wallet_bridge(dir: &Path, bridge: Arc<ProviderBridge>) {
    bridges().insert(home_key(dir), bridge);
}
pub async fn deliver_unlocked_home_key(dir: &Path, bridge: &ProviderBridge) -> Result<()> {
    if !HomeKeyVault::is_unlocked(dir) {
        return Ok(());
    }
    let key = load_or_create_wallet_storage_key(dir)?;
    let (_held, request) = unlock_request(&key);
    send_bridge(bridge, &request).await
}
pub async fn lock_home_wallet(dir: &Path, registry: Option<&ProviderRegistry>) -> Result<()> {
    let request = json!({"op": "lock"});
    let sent = match registry {
        Some(registry) => send_registry(registry, &request).await,
        None => send_remembered(dir, &request).await,
    };
    if sent.is_err() && !shutdown_remembered(dir).await {
        anyhow::bail!("wallet provider did not acknowledge lock");
    }
    HomeKeyVault::lock(dir);
    Ok(())
}
pub(crate) async fn open_home_wallet(
    dir: &Path,
    registry: Option<&ProviderRegistry>,
) -> Result<()> {
    let key = match load_or_create_wallet_storage_key(dir) {
        Ok(key) => key,
        Err(err) => {
            HomeKeyVault::lock(dir);
            return Err(err);
        }
    };
    if let Some(registry) = registry {
        if let Err(err) = push_unlocked_key(registry, &key).await {
            let _ = lock_home_wallet(dir, Some(registry)).await;
            return Err(err);
        }
    }
    Ok(())
}
pub(crate) fn load_or_create_wallet_storage_key(dir: &Path) -> Result<Key> {
    let _guard = home_mutex(&MIGRATIONS, dir)
        .lock()
        .map_err(|_| anyhow!("Home key vault lock poisoned"))?;
    let (hex_path, enc_path) = wallet_paths(dir)?;
    let did = elastos_identity::load_existing_did(dir)?.1;
    let kek = HomeKeyVault::passphrase_kek(dir)?;
    let plain = present(&hex_path)?
        .then(|| read_legacy_hex(&hex_path))
        .transpose()?;
    let wrapped = present(&enc_path)?
        .then(|| WrappedHomeKeyEnvelopeV1::read(&enc_path, PURPOSE))
        .transpose()?;
    match (plain, wrapped) {
        (Some(plain), Some(envelope)) => {
            let opened = envelope.open(&did, &kek)?;
            ensure!(bool::from(plain.ct_eq(&*opened)), "{MISMATCH}");
            wipe_and_unlink_secret_file(&hex_path)?;
            Ok(opened)
        }
        (None, Some(envelope)) => envelope.open(&did, &kek),
        (Some(plain), None) => {
            let key = store_key(&enc_path, &did, &kek, &plain)?;
            wipe_and_unlink_secret_file(&hex_path)?;
            Ok(key)
        }
        (None, None) => store_key(&enc_path, &did, &kek, &fresh_key()),
    }
}
fn wallet_paths(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let parent = dir.join("ElastOS/SystemServices/Wallet");
    ensure_regular_auth_parent(dir, &parent)?;
    Ok((parent.join("wallet-key.hex"), parent.join("wallet-key.enc")))
}
fn present(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            anyhow::bail!("{LEGACY_KEY}")
        }
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}
fn read_legacy_hex(path: &Path) -> Result<Key> {
    let file = open_secret_key(path)?;
    let mut bytes = Vec::new();
    file.take(129).read_to_end(&mut bytes)?;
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
    Ok(Zeroizing::new(raw))
}
fn fresh_key() -> Key {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    Zeroizing::new(raw)
}
fn store_key(path: &Path, did: &str, kek: &Key, key: &Key) -> Result<Key> {
    write_secret_json_atomic(
        path,
        &WrappedHomeKeyEnvelopeV1::wrap((PURPOSE, did), rand::random(), kek, key)?,
    )?;
    let verified = WrappedHomeKeyEnvelopeV1::read(path, PURPOSE)?.open(did, kek)?;
    ensure!(bool::from(key.ct_eq(&*verified)), "{MISMATCH}");
    Ok(verified)
}
fn wipe_and_unlink_secret_file(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or_else(|| anyhow!("{LEGACY_KEY}"))?;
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
        .map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    let meta = file.metadata().map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= 128 && meta.mode() & 0o777 == 0o600,
        "{LEGACY_KEY}"
    );
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.write_all(&vec![0u8; meta.len() as usize]))
        .and_then(|_| file.sync_all())
        .map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    let directory = open_auth_directory(parent).map_err(|_| anyhow!("{LEGACY_KEY}"))?;
    // SAFETY: fstatat, fstat, and unlinkat use this directory fd and the open file only.
    let removed = unsafe {
        let mut named: libc::stat = std::mem::zeroed();
        let mut held: libc::stat = std::mem::zeroed();
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            &mut named,
            libc::AT_SYMLINK_NOFOLLOW,
        ) == 0
            && libc::fstat(file.as_raw_fd(), &mut held) == 0
            && named.st_dev == held.st_dev
            && named.st_ino == held.st_ino
            && named.st_nlink == 1
            && named.st_mode & libc::S_IFMT == libc::S_IFREG
            && libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) == 0
    };
    ensure!(removed, "{LEGACY_KEY}");
    ensure!(
        file.metadata()
            .map_err(|_| anyhow!("{LEGACY_KEY}"))?
            .nlink()
            == 0,
        "{LEGACY_KEY}"
    );
    directory.sync_all().map_err(|_| anyhow!("{LEGACY_KEY}"))
}
fn bridges(
) -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Arc<ProviderBridge>>> {
    BRIDGES.lock().unwrap_or_else(|err| err.into_inner())
}
fn unlock_request(key: &Key) -> (Zeroizing<String>, Value) {
    let storage_key_hex = Zeroizing::new(hex::encode(&key[..]));
    (
        storage_key_hex.clone(),
        json!({"op": "unlock", "storage_key_hex": storage_key_hex.as_str()}),
    )
}
async fn push_unlocked_key(registry: &ProviderRegistry, key: &Key) -> Result<()> {
    let (_held, request) = unlock_request(key);
    send_registry(registry, &request).await
}
async fn send_registry(registry: &ProviderRegistry, request: &Value) -> Result<()> {
    match tokio::time::timeout(ACK_TIMEOUT, registry.send_raw("wallet", request)).await {
        Ok(Ok(response)) => accepted(&response),
        Ok(Err(ProviderError::NoProvider(_))) => Ok(()),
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
    let bridge = bridges().get(&home_key(dir)).cloned();
    match bridge {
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
async fn shutdown_remembered(dir: &Path) -> bool {
    let bridge = bridges().remove(&home_key(dir));
    match bridge {
        Some(bridge) => bridge.shutdown().await.is_ok(),
        None => false,
    }
}
