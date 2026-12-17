//! A vault entry becomes visible only after the on-disk key round-trips.
use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::{home_key, home_mutex, HomeMutexes};
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};
use zeroize::Zeroizing;

pub(crate) type Key = Zeroizing<[u8; 32]>;
const SCHEMA: &str = "elastos.home.wrapped-key/v1";
const KDF: &str = "argon2id:v=19,m=19456,t=2,p=1,len=32";
pub enum PlatformKekAvailability {
    Unavailable,
}
pub fn probe_platform_kek() -> PlatformKekAvailability {
    PlatformKekAvailability::Unavailable
}

pub(crate) const PASSPHRASE_UNLOCK_DISABLED: &str =
    "Home passphrase unlock requires the passphrase-unlock feature (argon2/zeroize)";

pub trait HomeKekBackend {
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key>;
}
impl HomeKekBackend for Zeroizing<String> {
    #[cfg(not(feature = "passphrase-unlock"))]
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        anyhow::bail!(PASSPHRASE_UNLOCK_DISABLED)
    }

    #[cfg(feature = "passphrase-unlock")]
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key> {
        use argon2::{Algorithm, Argon2, Block, Params, Version};

        ensure!(self.chars().count() >= 12, "use at least 12 characters");
        let mut key = Key::default();
        let params = Params::new(19456, 2, 1, Some(32)).expect("fixed v1 parameters");
        // Block implements Zeroize only when Argon2 also clears its internal digest.
        let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
        let kdf = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        kdf.hash_password_into_with_memory(self.as_bytes(), salt, &mut *key, &mut memory[..])
            .map_err(|_| anyhow!("Home key derivation failed"))?;
        Ok(key)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WrappedHomeKeyEnvelopeV1 {
    schema: String,
    key_purpose: String,
    kek_backend: String,
    kdf_params: Option<String>,
    pub(crate) salt: [u8; 16],
    nonce: [u8; 12],
    ciphertext: String,
    key_fingerprint: String,
}

impl WrappedHomeKeyEnvelopeV1 {
    pub(crate) fn read(path: &Path, purpose: &str) -> Result<Self> {
        let file = crate::auth_state_files::open_secret_key(path)?;
        ensure!(
            file.metadata()?.len() <= 8192,
            "the wrapped key file is too large"
        );
        let mut bytes = Vec::new();
        file.take(8193).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 8192, "the wrapped key file is too large");
        let e: Self = serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid wrapped key"))?;
        ensure!(
            e.schema == SCHEMA && e.key_purpose == purpose,
            "wrong wrapped key format or purpose"
        );
        ensure!(
            e.kek_backend == "passphrase" && e.kdf_params.as_deref() == Some(KDF),
            "unsupported Home passphrase settings"
        );
        Ok(e)
    }

    fn aad(&self, did: &str) -> Result<Vec<u8>> {
        let binding = (SCHEMA, &self.key_purpose, did, self.salt);
        Ok(serde_json::to_vec(&binding)?)
    }
    pub(crate) fn wrap(id: (&str, &str), salt: [u8; 16], kek: &Key, key: &Key) -> Result<Self> {
        let (purpose, did) = id;
        let mut e = Self {
            schema: SCHEMA.into(),
            key_purpose: purpose.into(),
            kek_backend: "passphrase".into(),
            kdf_params: Some(KDF.into()),
            salt,
            nonce: rand::random(),
            ciphertext: String::new(),
            key_fingerprint: hex::encode(Sha256::digest(&key[..])),
        };
        e.ciphertext = encrypt(&kek[..], &e.nonce, &key[..], &e.aad(did)?)?;
        Ok(e)
    }

    /// Return the decoded ciphertext so opening the key uses exactly the
    /// same structural checks as locked startup.
    pub(crate) fn validate_structure(&self) -> Result<Vec<u8>> {
        let bytes = b64_url_decode(&self.ciphertext)
            .map_err(|_| anyhow!("invalid wrapped key encoding"))?;
        ensure!(bytes.len() == 48, "invalid wrapped key length");
        ensure!(
            self.key_fingerprint.len() == 64
                && self
                    .key_fingerprint
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "invalid wrapped recovery key"
        );
        Ok(bytes)
    }

    pub(crate) fn open(&self, did: &str, kek: &Key) -> Result<Key> {
        let bytes = self.validate_structure()?;
        let raw = Zeroizing::new(
            decrypt(&kek[..], &self.nonce, &bytes, &self.aad(did)?)
                .map_err(|_| anyhow!("wrong Home passphrase or corrupted wrapped key"))?,
        );
        ensure!(
            self.key_fingerprint == hex::encode(Sha256::digest(&raw[..])),
            "the key fingerprint does not match"
        );
        let mut key = Key::default();
        key.copy_from_slice(&raw);
        Ok(key)
    }

    pub(crate) fn passphrase_backend(&self) -> bool {
        self.kek_backend == "passphrase" && self.kdf_params.as_deref() == Some(KDF)
    }
}

#[derive(Debug)]
pub(crate) struct HomeLockedError;
impl std::error::Error for HomeLockedError {}
impl std::fmt::Display for HomeLockedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("home_locked")
    }
}

#[derive(Debug)]
pub struct HomeVaultPoisonedError;
impl std::error::Error for HomeVaultPoisonedError {}
impl std::fmt::Display for HomeVaultPoisonedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Home key vault lock poisoned")
    }
}

pub struct HomeKeyVault {
    pub(crate) _kek: Key,
    pub(crate) archive: Key,
}
static LOCKS: HomeMutexes = OnceLock::new();
static VAULTS: LazyLock<Mutex<HashMap<PathBuf, Box<HomeKeyVault>>>> = LazyLock::new(Mutex::default);

#[derive(Debug, Eq, Hash, PartialEq)]
pub(crate) enum StartupTask {
    PublishedCids,
    CommunityProfiles,
}

type StartupActions = HashMap<StartupTask, Box<dyn Fn(&Path) -> Result<()> + Send>>;
static DEFERRED: LazyLock<Mutex<HashMap<PathBuf, StartupActions>>> = LazyLock::new(Mutex::default);

impl HomeKeyVault {
    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(crate) fn unlock_for_test(dir: &Path) -> Result<()> {
        Self::unlock_with_kek(dir, Zeroizing::new("test Home passphrase".into()))
    }

    /// Serialize the scan and its commit with lock and unlock. A locked
    /// scan leaves one retry per task, even if startup is repeated.
    pub(crate) fn run_startup(
        dir: &Path,
        task: StartupTask,
        action: impl Fn(&Path) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let _guard = home_mutex(&LOCKS, dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        match action(dir) {
            Err(err) if err.is::<HomeLockedError>() => {
                DEFERRED
                    .lock()
                    .map_err(|_| HomeVaultPoisonedError)?
                    .entry(home_key(dir))
                    .or_default()
                    .insert(task, Box::new(action));
                Ok(())
            }
            result => result,
        }
    }

    pub fn unlock_with_kek(dir: &Path, backend: impl HomeKekBackend) -> Result<()> {
        let dir = dir.canonicalize()?;
        let _guard = home_mutex(&LOCKS, &dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        let (vault, directory) = crate::auth::recovery_archive_custody::unlock(&dir, backend)?;
        VAULTS
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .insert(dir.clone(), Box::new(vault));
        // Protected reads take the Auth directory lock themselves. Keep
        // only this Home's lifecycle guard while finishing startup.
        drop(directory);
        let pending = DEFERRED
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .remove(&dir);
        if let Some(actions) = pending {
            for (task, action) in actions {
                if let Err(error) = action(&dir) {
                    tracing::warn!(?task, %error, "Home could not finish deferred startup work");
                }
            }
        }
        Ok(())
    }

    pub fn lock(dir: &Path) {
        let dir = home_key(dir);
        let _guard = home_mutex(&LOCKS, &dir)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        VAULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dir);
    }

    pub fn is_unlocked(dir: &Path) -> bool {
        VAULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&home_key(dir))
    }

    pub(crate) fn archive_key(dir: &Path) -> Result<Key> {
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        let vault = vaults.get(&home_key(dir)).ok_or(HomeLockedError)?;
        Ok(vault.archive.clone())
    }
}

pub(crate) fn seal_initial_home_kek(_dir: &Path) -> Result<()> {
    match probe_platform_kek() {
        PlatformKekAvailability::Unavailable => {
            tracing::debug!("platform Home key unavailable");
        }
    }
    Ok(())
}

pub(crate) fn unseal_after_passkey_sign_in(dir: &Path) {
    if HomeKeyVault::is_unlocked(dir) {
        return;
    }
    match probe_platform_kek() {
        PlatformKekAvailability::Unavailable => {
            tracing::debug!("passkey sign-in left the Home locked");
        }
    }
}

pub(crate) fn idle_secs(configured: Option<&str>) -> u64 {
    let default = crate::auth::AUTH_SESSION_TTL_SECS;
    match configured.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => match value.parse::<u64>() {
            Ok(secs) if (1..=default).contains(&secs) => secs,
            _ => default,
        },
        None => default,
    }
}

pub(crate) fn session_within_idle(expires_at: u64, revoked: bool, now: u64, idle: u64) -> bool {
    if revoked || expires_at <= now {
        return false;
    }
    let last_activity = expires_at.saturating_sub(crate::auth::AUTH_SESSION_TTL_SECS);
    now.saturating_sub(last_activity) < idle
}

fn active_human_session(dir: &Path, now: u64, idle: u64) -> Result<bool> {
    let Some(root) =
        elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
    else {
        anyhow::bail!("invalid auth state root");
    };
    match std::fs::symlink_metadata(root.join("auth-state.json")) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => anyhow::bail!("auth state is not a regular file"),
        Err(err) => return Err(err.into()),
    }
    let state = crate::auth::load_auth_state(dir)?;
    Ok(state.sessions.iter().any(|session| {
        session_within_idle(
            session.grant.expires_at,
            session.revoked_at.is_some(),
            now,
            idle,
        ) && state.principals.iter().any(|principal| {
            principal.principal_id == session.grant.principal_id
                && principal.kind == crate::auth::PrincipalKind::Human
                && principal.retired_at.is_none()
        })
    }))
}

pub(crate) fn lock_and_record(dir: &Path, principal: Option<&str>, reason: &str) -> Result<bool> {
    let was_unlocked = HomeKeyVault::is_unlocked(dir);
    HomeKeyVault::lock(dir);
    if was_unlocked {
        record_home_audit(dir, "auth.home.locked", principal, reason)?;
    }
    Ok(was_unlocked)
}

pub(crate) fn lock_home_if_no_active_human_sessions(
    vault_dir: &Path,
    sessions_dir: &Path,
    principal: Option<&str>,
) -> Result<bool> {
    let now = crate::auth::now_ts();
    let idle = idle_secs(std::env::var("ELASTOS_HOME_LOCK_IDLE_SECS").ok().as_deref());
    let consider = |dir: &Path| match active_human_session(dir, now, idle) {
        Ok(active) => Ok(active),
        Err(error) => {
            HomeKeyVault::lock(vault_dir);
            Err(error)
        }
    };
    if consider(sessions_dir)?
        || (home_key(vault_dir) != home_key(sessions_dir) && consider(vault_dir)?)
    {
        return Ok(false);
    }
    lock_and_record(vault_dir, principal, "no active human session")
}

pub(crate) fn record_home_audit(
    dir: &Path,
    event_type: &str,
    principal: Option<&str>,
    reason: &str,
) -> Result<()> {
    let mut id = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut id);
    crate::auth::append_audit_event(
        dir,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:{}", hex::encode(id)),
            event_type: event_type.to_string(),
            principal_id: principal
                .filter(|value| !value.is_empty() && value.len() <= 256)
                .map(str::to_string),
            proof_binding_id: None,
            session_id: None,
            challenge_id: None,
            capsule_id: None,
            result: "ok".to_string(),
            reason: reason.to_string(),
            occurred_at: crate::auth::now_ts(),
            signer_did: None,
            signature: None,
        },
    )
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn lock_clears_keys_after_backend_panic() -> Result<()> {
    struct PanickingBackend;
    impl HomeKekBackend for PanickingBackend {
        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            panic!("test backend panic")
        }
    }

    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    HomeKeyVault::unlock_with_kek(dir, Zeroizing::new("test Home passphrase".to_owned()))?;
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(
        std::panic::catch_unwind(|| HomeKeyVault::unlock_with_kek(dir, PanickingBackend)).is_err()
    );
    assert!(HomeKeyVault::unlock_with_kek(dir, PanickingBackend)
        .is_err_and(|err| err.is::<HomeVaultPoisonedError>()));
    HomeKeyVault::lock(dir);
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert!(HomeKeyVault::archive_key(dir).is_err_and(|err| err.is::<HomeLockedError>()));
    Ok(())
}

#[cfg(test)]
#[test]
fn idle_window_follows_the_session_ttl_unless_a_shorter_value_is_configured() {
    let ttl = crate::auth::AUTH_SESSION_TTL_SECS;
    assert_eq!(idle_secs(None), ttl);
    assert_eq!(idle_secs(Some("30")), 30);
    assert_eq!(idle_secs(Some("0")), ttl);
    assert_eq!(idle_secs(Some("nope")), ttl);
    assert_eq!(idle_secs(Some("999999999")), ttl);
    let expires_at = 500_000u64;
    let activity = expires_at - ttl;
    assert!(session_within_idle(expires_at, false, activity + 30, 60));
    assert!(!session_within_idle(expires_at, false, activity + 60, 60));
    assert!(!session_within_idle(expires_at, false, expires_at, ttl));
    assert!(!session_within_idle(expires_at, true, activity + 1, ttl));
}
