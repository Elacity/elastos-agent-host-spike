//! A vault entry becomes visible only after the on-disk key round-trips.
use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::{home_key, home_mutex, HomeMutexes};
use anyhow::{anyhow, ensure, Context, Result};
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
    "This version of Home cannot unlock with a passphrase.";
pub(crate) const PLAINTEXT_PRESENT: &str =
    "Run elastos security wrap-keys to wrap this Home's recovery key.";
pub(crate) const NO_WRAPPED_KEY: &str = "This Home has no wrapped recovery key";

#[cfg(not(feature = "passphrase-unlock"))]
#[derive(Debug)]
pub(crate) struct PassphraseUnlockDisabled;
#[cfg(not(feature = "passphrase-unlock"))]
impl std::error::Error for PassphraseUnlockDisabled {}
#[cfg(not(feature = "passphrase-unlock"))]
impl std::fmt::Display for PassphraseUnlockDisabled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(PASSPHRASE_UNLOCK_DISABLED)
    }
}

#[derive(Debug)]
pub(crate) struct UnsupportedHomePassphraseSettings;
impl std::error::Error for UnsupportedHomePassphraseSettings {}
impl std::fmt::Display for UnsupportedHomePassphraseSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unsupported Home passphrase settings")
    }
}

pub trait HomeKekBackend {
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key>;
}
impl HomeKekBackend for Zeroizing<String> {
    #[cfg(not(feature = "passphrase-unlock"))]
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Err(PassphraseUnlockDisabled.into())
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
        if e.kek_backend != "passphrase" || e.kdf_params.as_deref() != Some(KDF) {
            return Err(UnsupportedHomePassphraseSettings.into());
        }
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
                .map_err(|_| HomePassphraseMismatch)?,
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
pub(crate) struct HomePassphraseMismatch;
impl std::error::Error for HomePassphraseMismatch {}
impl std::fmt::Display for HomePassphraseMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wrong Home passphrase or corrupted wrapped key")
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
    pub(crate) unlocked_by: Option<(String, u64)>,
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

// Only the synchronous readiness scan can read the candidate. Other threads
// continue to see the published vault until both verification and audit succeed.
tokio::task_local! {
    static CHECKING: (PathBuf, Key);
}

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
        Self::open(dir, backend, None)
    }

    pub(crate) fn open(
        dir: &Path,
        backend: impl HomeKekBackend,
        check: Option<&dyn Fn() -> Result<String>>,
    ) -> Result<()> {
        let dir = dir.canonicalize()?;
        let _guard = home_mutex(&LOCKS, &dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        if let Some(check) = check {
            let mut vault = Self::existing_candidate(&dir, backend)?;
            vault.unlocked_by = Some((check()?, crate::auth::now_ts()));
            vault.install(&dir)?;
        } else {
            let (vault, directory) =
                crate::auth::recovery_archive_custody::unlock(&dir, backend, None, false)?;
            vault.install(&dir)?;
            drop(directory);
        }
        Self::finish_startup(&dir)
    }

    fn verify_roots(&self, dir: &Path) -> Result<()> {
        CHECKING
            .sync_scope((dir.to_path_buf(), self.archive.clone()), || {
                crate::api::auth_gateway::verify_configured_principal_roots_ready(dir)
            })
            .context("Home could not finish the key check")?;
        Ok(())
    }

    pub(crate) fn wallet_candidate(dir: &Path, backend: impl HomeKekBackend) -> Result<Self> {
        let _guard = home_mutex(&LOCKS, dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        Self::existing_candidate(dir, backend)
    }

    fn existing_candidate(dir: &Path, backend: impl HomeKekBackend) -> Result<Self> {
        // Root reads take the Auth directory lock themselves.
        let (vault, directory) =
            crate::auth::recovery_archive_custody::unlock(dir, backend, None, true)?;
        drop(directory);
        vault.verify_roots(dir)?;
        Ok(vault)
    }

    fn install(self, dir: &Path) -> Result<()> {
        let dir = home_key(dir);
        VAULTS
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .insert(dir, Box::new(self));
        Ok(())
    }

    pub(crate) fn publish_wallet(
        mut self,
        dir: &Path,
        check: impl FnOnce() -> Result<String>,
    ) -> Result<()> {
        let _guard = home_mutex(&LOCKS, dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        self.unlocked_by = Some((check()?, crate::auth::now_ts()));
        self.install(dir)
    }

    pub(crate) fn resume_startup(dir: &Path) -> Result<()> {
        let _guard = home_mutex(&LOCKS, dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        if Self::is_unlocked(dir) {
            Self::finish_startup(dir)?;
        }
        Ok(())
    }

    fn finish_startup(dir: &Path) -> Result<()> {
        let dir = home_key(dir);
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
        Self::remove(&dir);
    }

    fn remove(dir: &Path) -> bool {
        VAULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(dir)
            .is_some()
    }

    pub fn is_unlocked(dir: &Path) -> bool {
        let dir = home_key(dir);
        CHECKING.try_with(|(path, _)| path == &dir).unwrap_or(false)
            || VAULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&dir)
    }

    #[cfg(unix)]
    pub(crate) fn passphrase_kek(dir: &Path) -> Result<Key> {
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        let vault = vaults.get(&home_key(dir)).ok_or(HomeLockedError)?;
        Ok(vault._kek.clone())
    }

    pub(crate) fn archive_key(dir: &Path) -> Result<Key> {
        let dir = home_key(dir);
        if let Ok(Some(key)) = CHECKING.try_with(|(path, key)| (path == &dir).then(|| key.clone()))
        {
            return Ok(key);
        }
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        let vault = vaults.get(&dir).ok_or(HomeLockedError)?;
        Ok(vault.archive.clone())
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

fn session_within_idle(
    expires_at: u64,
    revoked: bool,
    now: u64,
    idle: u64,
    unlocked_at: u64,
) -> bool {
    if revoked || expires_at <= now {
        return false;
    }
    let last_activity = expires_at.saturating_sub(crate::auth::AUTH_SESSION_TTL_SECS);
    now.saturating_sub(last_activity.max(unlocked_at)) < idle
}

fn active_owner(dir: &Path, unlocked_by: Option<(String, u64)>) -> bool {
    use crate::auth::{self, PrincipalKind};
    let idle = idle_secs(std::env::var("ELASTOS_HOME_LOCK_IDLE_SECS").ok().as_deref());
    // The same grant must pass both the owner and the idle checks. An
    // unlock counts only for the session that authorized it.
    auth::reads::owner_session_remains(dir, |session, now| {
        let grant = &session.grant;
        let unlocked_at = unlocked_by
            .as_ref()
            .filter(|(id, _)| id == &grant.session_id)
            .map_or(0, |(_, time)| *time);
        session_within_idle(
            grant.expires_at,
            session.revoked_at.is_some(),
            now,
            idle,
            unlocked_at,
        ) && auth::load_principal_for_proof_binding(dir, &grant.proof_binding_id).is_ok_and(
            |person| {
                person.principal_id == grant.principal_id
                    && person.kind == PrincipalKind::Human
                    && person.retired_at.is_none()
                    && auth::is_admin(&person)
                    && auth::ensure_proof_binding_not_revoked(&person).is_ok()
            },
        )
    })
}

#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) fn lock_and_record(dir: &Path, principal: Option<&str>, reason: &str) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    record_lock(dir, &auth, principal, reason, true)
}

pub(crate) fn record_lock(
    dir: &Path,
    auth: &Path,
    principal: Option<&str>,
    reason: &str,
    confirmed: bool,
) -> Result<()> {
    let _guard = home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if HomeKeyVault::remove(&home_key(dir)) || !confirmed {
        record_home_audit(
            auth,
            "auth.home.locked",
            principal,
            reason,
            if confirmed { "ok" } else { "failed" },
        )?;
    }
    Ok(())
}

pub(crate) async fn watch_sessions(
    home: PathBuf,
    registry: Option<std::sync::Arc<elastos_runtime::provider::ProviderRegistry>>,
) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if HomeKeyVault::is_unlocked(&home) {
            if let Err(error) =
                crate::wallet_key_custody::lock_if_idle(&home, registry.clone(), None).await
            {
                tracing::warn!(%error, "Home idle lock failed");
            }
        }
    }
}

// The Home operation gate covers this decision and the ensuing provider lock.
// Release the lifecycle mutex before provider I/O.
pub(crate) fn active_session(dir: &Path, auth: &Path) -> bool {
    let _guard = home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let unlocked_by = VAULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&home_key(dir))
        .and_then(|v| v.unlocked_by.clone());
    active_owner(auth, unlocked_by)
}

pub(crate) fn wrap(
    dir: &Path,
    backend: impl HomeKekBackend,
    authorize: impl Fn() -> Result<String>,
) -> Result<()> {
    let _guard = home_mutex(&LOCKS, dir)
        .lock()
        .map_err(|_| HomeVaultPoisonedError)?;
    // The fenced object provider still opens the original. Custody verifies
    // both keys on each retry and keeps the newly wrapped Home locked.
    let owner = authorize()?;
    let check = || {
        ensure!(authorize()? == owner, "Home owner changed");
        Ok(())
    };
    drop(crate::auth::recovery_archive_custody::unlock(
        dir,
        backend,
        Some(&check),
        false,
    )?);
    let was_open = HomeKeyVault::remove(&home_key(dir));
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    if was_open {
        record_home_audit(
            &auth,
            "auth.home.locked",
            Some(&owner),
            "owner wrapped home keys",
            "ok",
        )?;
    }
    record_home_audit(
        &auth,
        "auth.home.keys_wrapped",
        Some(&owner),
        "owner wrapped home keys",
        "ok",
    )
}

pub(crate) fn record_home_audit(
    dir: &Path,
    event_type: &str,
    principal: Option<&str>,
    reason: &str,
    result: &str,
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
            result: result.to_string(),
            reason: reason.to_string(),
            occurred_at: crate::auth::now_ts(),
            signer_did: None,
            signature: None,
        },
    )
}

#[cfg(test)]
#[test]
fn publish_wallet_uses_the_home_behind_a_symlink() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().canonicalize()?;
    let alias = home.join("Home alias");
    std::os::unix::fs::symlink(&home, &alias)?;
    HomeKeyVault {
        unlocked_by: None,
        _kek: Key::default(),
        archive: Zeroizing::new([7; 32]),
    }
    .publish_wallet(&alias, || Ok("alias session".into()))?;
    assert!(HomeKeyVault::is_unlocked(&home));
    assert_eq!(*HomeKeyVault::archive_key(&alias)?, [7; 32]);
    HomeKeyVault::lock(&home);
    assert!(!HomeKeyVault::is_unlocked(&alias));
    Ok(())
}

#[cfg(test)]
#[test]
fn resume_startup_drains_the_home_behind_a_symlink_once() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let root = tempfile::tempdir()?;
    let home = root.path().canonicalize()?;
    let alias = home.join("Home alias");
    std::os::unix::fs::symlink(&home, &alias)?;
    let runs = Arc::new(AtomicUsize::new(0));
    let started = runs.clone();
    let expected = home.clone();
    HomeKeyVault::run_startup(&home, StartupTask::PublishedCids, move |dir| {
        HomeKeyVault::archive_key(dir)?;
        assert_eq!(dir, expected);
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })?;
    HomeKeyVault {
        unlocked_by: None,
        _kek: Key::default(),
        archive: Key::default(),
    }
    .publish_wallet(&home, || Ok("startup session".into()))?;
    HomeKeyVault::resume_startup(&alias)?;
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    HomeKeyVault::resume_startup(&home)?;
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    HomeKeyVault::lock(&home);
    Ok(())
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
    assert!(session_within_idle(expires_at, false, activity + 30, 60, 0));
    assert!(!session_within_idle(
        expires_at,
        false,
        activity + 60,
        60,
        0
    ));
    assert!(!session_within_idle(
        expires_at, false, expires_at, ttl, expires_at
    ));
    assert!(!session_within_idle(
        expires_at,
        true,
        activity + 1,
        ttl,
        activity + 1
    ));
}
