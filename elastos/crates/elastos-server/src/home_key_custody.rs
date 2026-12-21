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
    "Home passphrase unlock requires the passphrase-unlock feature (argon2/zeroize)";
pub(crate) const PLAINTEXT_PRESENT: &str =
    "Run elastos security wrap-keys to wrap this Home's recovery key.";
pub(crate) const NO_WRAPPED_KEY: &str = "This Home has no wrapped recovery key";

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
        let (mut vault, directory) =
            crate::auth::recovery_archive_custody::unlock(&dir, backend, None, check.is_some())?;
        let held = if let Some(check) = check {
            // Root reads take the directory lock themselves. The lifecycle
            // guard still serializes this operation with lock and startup.
            drop(directory);
            CHECKING
                .sync_scope((dir.clone(), vault.archive.clone()), || {
                    crate::api::auth_gateway::verify_configured_principal_roots_ready(&dir)
                })
                .context("Home could not finish the key check")?;
            let session = check()?;
            vault.unlocked_by = Some((session, crate::auth::now_ts()));
            None
        } else {
            Some(directory)
        };
        VAULTS
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .insert(dir.clone(), Box::new(vault));
        drop(held);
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

fn active_owner(dir: &Path, unlocked_by: Option<(String, u64)>) -> Result<bool> {
    use crate::auth::{self, PrincipalKind};
    let now = auth::now_ts();
    let idle = idle_secs(std::env::var("ELASTOS_HOME_LOCK_IDLE_SECS").ok().as_deref());
    let ready = auth::reads::verify_ready(dir)?;
    let state = ready.state();
    let wallet = auth::wallet_signin::sessions(dir, state)?;
    for session in state.sessions.iter().chain(&wallet) {
        let grant = &session.grant;
        // An unlock counts only for the session that authorized it. An old
        // session cannot keep the vault open when that owner signs out.
        let unlocked_at = unlocked_by
            .as_ref()
            .filter(|(id, _)| id == &grant.session_id)
            .map_or(0, |(_, time)| *time);
        if session_within_idle(
            grant.expires_at,
            session.revoked_at.is_some(),
            now,
            idle,
            unlocked_at,
        ) && grant.apps.iter().any(|app| app == "home")
        {
            let Ok(person) = auth::load_principal_for_proof_binding(dir, &grant.proof_binding_id)
            else {
                continue;
            };
            if person.principal_id == grant.principal_id
                && person.kind == PrincipalKind::Human
                && person.retired_at.is_none()
                && auth::is_admin(&person)
                && auth::ensure_proof_binding_not_revoked(&person).is_ok()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn locked(dir: &Path) -> bool {
    !crate::api::home_lock_gateway::home_lock_status(dir).is_ok_and(|s| !s.locked)
}

#[derive(Debug)]
pub(crate) struct StopFailed;
impl std::error::Error for StopFailed {}
impl std::fmt::Display for StopFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Home could not confirm all app stops")
    }
}

// Called on a blocking worker after releasing the Home lifecycle guard.
// The epoch gate invalidates in-flight agent registrations before the snapshot.
// The hold carries a flag only. No vault or registry mutex spans an await.
fn stop_apps(dir: &Path) -> Result<()> {
    use crate::api::{agent_plane, home_lock_gateway};
    let managed = crate::runtime_control::home_runtime_coord_path(dir)
        .try_exists()
        .unwrap_or(true);
    if !managed && agent_plane::watched_runtimes(dir).is_empty() {
        return Ok(());
    }
    let handle = tokio::runtime::Handle::try_current().map_err(|_| StopFailed)?;
    handle.block_on(async {
        let _hold = agent_plane::hold_off(dir, None).await;
        let planes = agent_plane::watched_runtimes(dir);
        let local =
            futures_util::future::join_all(planes.iter().map(|r| r.lock_active_home_state()));
        let (local, managed) = tokio::join!(local, home_lock_gateway::stop_managed(dir));
        ensure!(
            local.into_iter().all(|ok| ok) && managed.is_ok(),
            StopFailed
        );
        Ok(())
    })
}

pub(crate) fn lock_and_record(dir: &Path, principal: Option<&str>, reason: &str) -> Result<()> {
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let _guard = home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let audit = HomeKeyVault::remove(&home_key(dir))
        .then(|| record_home_audit(&auth, "auth.home.locked", principal, reason));
    drop(_guard);
    stop_apps(dir)?;
    audit.unwrap_or(Ok(()))
}

pub(crate) async fn watch_sessions(home: PathBuf) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if HomeKeyVault::is_unlocked(&home) {
            recheck_sessions(&home, None).await;
        }
    }
}

pub(crate) async fn recheck_sessions(dir: &Path, principal: Option<&str>) {
    let home = dir.to_owned();
    let owner = principal.map(str::to_owned);
    if tokio::task::spawn_blocking(move || check_sessions(&home, owner.as_deref()))
        .await
        .is_err()
    {
        HomeKeyVault::lock(dir);
    }
}

pub(crate) fn check_sessions(dir: &Path, principal: Option<&str>) {
    // A concurrent unlock can still be verifying a private candidate.
    let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
    let _guard = home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = home_key(dir);
    let unlocked_by = {
        let vaults = VAULTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(vault) = vaults.get(&home) else {
            return;
        };
        vault.unlocked_by.clone()
    };
    if matches!(active_owner(&auth, unlocked_by), Ok(true)) {
        return;
    }
    HomeKeyVault::remove(&home);
    if record_home_audit(
        &auth,
        "auth.home.locked",
        principal,
        "no active owner session",
    )
    .is_err()
    {
        tracing::warn!("Home locked but its audit record could not be saved");
    }
    drop(_guard);
    if stop_apps(dir).is_err() {
        tracing::warn!("Home could not confirm all app stops");
    }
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
    drop(_guard);
    stop_apps(dir)?;
    if was_open {
        record_home_audit(
            &auth,
            "auth.home.locked",
            Some(&owner),
            "owner wrapped home keys",
        )?;
    }
    record_home_audit(
        &auth,
        "auth.home.keys_wrapped",
        Some(&owner),
        "owner wrapped home keys",
    )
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
