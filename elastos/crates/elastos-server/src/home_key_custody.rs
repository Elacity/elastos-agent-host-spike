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
const FIRST_RUN_BACKEND: &str = "first-run";
const FIRST_RUN_KDF: &str = "device-hkdf-sha256/v1";
const FIRST_RUN_KEK_DOMAIN: &[u8] = b"elastos.home.first-run-archive-kek/v1";
pub enum PlatformKekAvailability {
    Unavailable,
}
pub fn probe_platform_kek() -> PlatformKekAvailability {
    PlatformKekAvailability::Unavailable
}

pub(crate) const PASSPHRASE_UNLOCK_DISABLED: &str =
    "Home passphrase unlock requires the passphrase-unlock feature (argon2/zeroize)";

pub(crate) fn first_run_archive_kek(device: &Key) -> Key {
    let mut key = Key::default();
    hkdf::Hkdf::<Sha256>::new(None, &device[..])
        .expand(FIRST_RUN_KEK_DOMAIN, &mut *key)
        .expect("32 bytes fit HKDF-SHA256");
    key
}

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
        let passphrase = e.kek_backend == "passphrase" && e.kdf_params.as_deref() == Some(KDF);
        let first_run =
            e.kek_backend == FIRST_RUN_BACKEND && e.kdf_params.as_deref() == Some(FIRST_RUN_KDF);
        ensure!(
            passphrase || first_run,
            "unsupported Home passphrase settings"
        );
        Ok(e)
    }

    pub(crate) fn is_first_run(&self) -> bool {
        self.kek_backend == FIRST_RUN_BACKEND && self.kdf_params.as_deref() == Some(FIRST_RUN_KDF)
    }

    fn aad(&self, did: &str) -> Result<Vec<u8>> {
        // Passphrase v1 keeps the original 4-tuple AAD so Homes wrapped by
        // earlier builds upgrade and downgrade cleanly. First-run (and any
        // mutated header) uses the 6-tuple AAD so rewriting kek_backend or
        // kdf_params always fails authentication.
        if self.kek_backend == "passphrase" && self.kdf_params.as_deref() == Some(KDF) {
            let binding = (SCHEMA, &self.key_purpose, did, self.salt);
            Ok(serde_json::to_vec(&binding)?)
        } else {
            let binding = (
                SCHEMA,
                &self.key_purpose,
                did,
                self.salt,
                &self.kek_backend,
                &self.kdf_params,
            );
            Ok(serde_json::to_vec(&binding)?)
        }
    }
    fn wrap_with(
        id: (&str, &str),
        salt: [u8; 16],
        kek: &Key,
        key: &Key,
        kek_backend: &str,
        kdf_params: &str,
    ) -> Result<Self> {
        let (purpose, did) = id;
        let mut e = Self {
            schema: SCHEMA.into(),
            key_purpose: purpose.into(),
            kek_backend: kek_backend.into(),
            kdf_params: Some(kdf_params.into()),
            salt,
            nonce: rand::random(),
            ciphertext: String::new(),
            key_fingerprint: hex::encode(Sha256::digest(&key[..])),
        };
        e.ciphertext = encrypt(&kek[..], &e.nonce, &key[..], &e.aad(did)?)?;
        Ok(e)
    }
    pub(crate) fn wrap(id: (&str, &str), salt: [u8; 16], kek: &Key, key: &Key) -> Result<Self> {
        Self::wrap_with(id, salt, kek, key, "passphrase", KDF)
    }

    pub(crate) fn wrap_first_run(
        id: (&str, &str),
        salt: [u8; 16],
        kek: &Key,
        key: &Key,
    ) -> Result<Self> {
        Self::wrap_with(id, salt, kek, key, FIRST_RUN_BACKEND, FIRST_RUN_KDF)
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
// Scans can lazily open the first-run key. Explicit lock and unlock take
// the scan guard first, then the vault guard, in that order.
static SCANS: HomeMutexes = OnceLock::new();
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

    /// Test builds without passphrase unlock still need a vault so protected-root
    /// fixtures can open a wrapped key. This does not derive a passphrase.
    #[cfg(all(test, not(feature = "passphrase-unlock")))]
    pub(crate) fn install_for_test(dir: &Path, kek: Key, archive: Key) -> Result<()> {
        VAULTS
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .insert(home_key(dir), Box::new(HomeKeyVault { _kek: kek, archive }));
        Ok(())
    }

    /// Serialize the scan and its commit with lock and unlock. A locked
    /// scan leaves one retry per task, even if startup is repeated.
    pub(crate) fn run_startup(
        dir: &Path,
        task: StartupTask,
        action: impl Fn(&Path) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let _scan = home_mutex(&SCANS, dir)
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

    /// The installed Home opens its archive key with the owner's passphrase.
    /// A new Home gets a wrapped key. A legacy plaintext key is migrated.
    /// Nothing here writes `recovery-archive.key`.
    pub fn unlock_home(dir: &Path, passphrase: Zeroizing<String>) -> Result<()> {
        let trimmed = Zeroizing::new(passphrase.trim().to_owned());
        anyhow::ensure!(trimmed.chars().count() >= 12, "use at least 12 characters");
        Self::unlock_with_kek(dir, trimmed)
    }

    pub fn unlock_with_kek(dir: &Path, backend: impl HomeKekBackend) -> Result<()> {
        let dir = dir.canonicalize()?;
        let _scan = home_mutex(&SCANS, &dir)
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?;
        let pending = {
            let _guard = home_mutex(&LOCKS, &dir)
                .lock()
                .map_err(|_| HomeVaultPoisonedError)?;
            let (vault, directory) = crate::auth::recovery_archive_custody::unlock(&dir, backend)?;
            // The block ends the vault lock. The scan lock stays through startup.
            drop(directory);
            commit_vault(dir.clone(), vault)?
        };
        run_deferred_startup(&dir, pending);
        Ok(())
    }

    /// A Home with no passphrase yet opens its archive from the Home identity.
    /// The same key is written back when the owner later chooses a passphrase.
    ///
    /// Deferred startup stays queued. A protected read can already hold the
    /// principal-root lock when it calls this open, and published-CID startup
    /// takes that same lock. Unlock runs the queue after it drops the vault lock.
    pub(crate) fn ensure_first_run(dir: &Path) -> Result<Key> {
        let dir = dir.canonicalize()?;
        let key = {
            let _guard = home_mutex(&LOCKS, &dir)
                .lock()
                .map_err(|_| HomeVaultPoisonedError)?;
            if let Ok(key) = Self::archive_key(&dir) {
                return Ok(key);
            }
            let (vault, directory) = crate::auth::recovery_archive_custody::open_first_run(&dir)?;
            let key = vault.archive.clone();
            drop(directory);
            insert_vault(&dir, vault)?;
            key
        };
        crate::library::notify_library_events();
        Ok(key)
    }

    pub fn lock(dir: &Path) {
        let dir = home_key(dir);
        let _scan = home_mutex(&SCANS, &dir)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = home_mutex(&LOCKS, &dir)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        VAULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dir);
        drop(_guard);
        crate::library::notify_library_events();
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

fn insert_vault(dir: &Path, vault: HomeKeyVault) -> Result<()> {
    VAULTS
        .lock()
        .map_err(|_| HomeVaultPoisonedError)?
        .insert(home_key(dir), Box::new(vault));
    Ok(())
}

fn commit_vault(dir: PathBuf, vault: HomeKeyVault) -> Result<Option<StartupActions>> {
    let key = home_key(&dir);
    insert_vault(&dir, vault)?;
    Ok(DEFERRED
        .lock()
        .map_err(|_| HomeVaultPoisonedError)?
        .remove(&key))
}

fn run_deferred_startup(dir: &Path, pending: Option<StartupActions>) {
    if let Some(actions) = pending {
        for (task, action) in actions {
            if let Err(error) = action(dir) {
                tracing::warn!(?task, %error, "Home could not finish deferred startup work");
            }
        }
    }
    crate::library::notify_library_events();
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
#[cfg(feature = "passphrase-unlock")]
const DEFERRED_RAN: u8 = 2;
#[cfg(test)]
const VAULT_FREE: u8 = 4;
#[cfg(test)]
const SCAN_HELD: u8 = 8;

#[cfg(test)]
fn arm_deferred_probe(dir: &Path) -> Result<std::sync::Arc<std::sync::atomic::AtomicU8>> {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Arc;

    let flag = Arc::new(AtomicU8::new(0));
    let flag_cb = Arc::clone(&flag);
    HomeKeyVault::run_startup(dir, StartupTask::PublishedCids, move |home| {
        if flag_cb.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(HomeLockedError.into());
        }
        if home_mutex(&LOCKS, home).try_lock().is_ok() {
            flag_cb.fetch_or(VAULT_FREE, Ordering::SeqCst);
        }
        if home_mutex(&SCANS, home).try_lock().is_err() {
            flag_cb.fetch_or(SCAN_HELD, Ordering::SeqCst);
        }
        Ok(())
    })?;
    Ok(flag)
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn unlock_runs_deferred_startup_without_the_vault_lock() -> Result<()> {
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir()?;
    let dir = home.path().canonicalize()?;
    elastos_identity::load_or_create_did(&dir)?;
    let flag = arm_deferred_probe(&dir)?;
    HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new("twelve chars".into()))?;
    assert_eq!(
        flag.load(Ordering::SeqCst),
        DEFERRED_RAN | VAULT_FREE | SCAN_HELD
    );
    HomeKeyVault::lock(&dir);
    Ok(())
}

#[cfg(test)]
fn deferred_startup_is_queued(dir: &Path) -> bool {
    DEFERRED
        .lock()
        .expect("deferred startup map")
        .get(&home_key(dir))
        .is_some_and(|actions| actions.contains_key(&StartupTask::PublishedCids))
}

/// A protected read holds the principal-root lock and then opens a first-run
/// Home. Published-CID startup takes that same lock, so first-run open must
/// leave the queued startup where it is.
#[cfg(test)]
#[test]
fn ensure_first_run_leaves_deferred_startup_queued() -> Result<()> {
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir()?;
    let dir = home.path().canonicalize()?;
    elastos_identity::load_or_create_did(&dir)?;
    let flag = arm_deferred_probe(&dir)?;
    assert_eq!(flag.load(Ordering::SeqCst), 1);
    let _held = crate::auth::PrincipalRootObjectMutation::acquire(&dir)?;
    HomeKeyVault::ensure_first_run(&dir)?;
    assert_eq!(flag.load(Ordering::SeqCst), 1);
    assert!(deferred_startup_is_queued(&dir));
    drop(_held);
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// Unlock is the path that runs startup left queued by a first-run open.
/// The vault lock is free and the scan lock is still held.
#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn unlock_runs_deferred_startup_left_queued_by_first_run() -> Result<()> {
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir()?;
    let dir = home.path().canonicalize()?;
    elastos_identity::load_or_create_did(&dir)?;
    let flag = arm_deferred_probe(&dir)?;
    HomeKeyVault::ensure_first_run(&dir)?;
    assert_eq!(flag.load(Ordering::SeqCst), 1);
    assert!(deferred_startup_is_queued(&dir));
    HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new("twelve chars".into()))?;
    assert_eq!(
        flag.load(Ordering::SeqCst),
        DEFERRED_RAN | VAULT_FREE | SCAN_HELD
    );
    assert!(!deferred_startup_is_queued(&dir));
    HomeKeyVault::lock(&dir);
    Ok(())
}

/// First-run wrap used to encrypt before rewriting `kek_backend`. Binding
/// those fields in AAD makes a rewritten header fail to open.
#[cfg(test)]
#[test]
fn first_run_envelope_aad_binds_kek_backend_and_kdf_params() -> Result<()> {
    let key = Key::new([7; 32]);
    let kek = Key::new([9; 32]);
    let did = "did:example:home";
    let envelope =
        WrappedHomeKeyEnvelopeV1::wrap_first_run(("recovery-archive", did), [5; 16], &kek, &key)?;
    assert!(envelope.open(did, &kek)? == key);
    assert_eq!(envelope.kek_backend, FIRST_RUN_BACKEND);
    assert_eq!(envelope.kdf_params.as_deref(), Some(FIRST_RUN_KDF));

    let mut backend =
        WrappedHomeKeyEnvelopeV1::wrap_first_run(("recovery-archive", did), [5; 16], &kek, &key)?;
    backend.kek_backend = "passphrase".into();
    backend.kdf_params = Some(KDF.into());
    assert_eq!(
        backend.open(did, &kek).err().unwrap().to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );

    let mut kdf =
        WrappedHomeKeyEnvelopeV1::wrap_first_run(("recovery-archive", did), [5; 16], &kek, &key)?;
    kdf.kdf_params = Some(KDF.into());
    assert_eq!(
        kdf.open(did, &kek).err().unwrap().to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );

    let passphrase =
        WrappedHomeKeyEnvelopeV1::wrap(("recovery-archive", did), [5; 16], &kek, &key)?;
    assert!(passphrase.open(did, &kek)? == key);
    Ok(())
}

/// A `v1` passphrase envelope keeps the original 4-tuple AAD so Homes wrapped
/// on earlier builds upgrade and downgrade cleanly, while any rewrite of
/// `kek_backend` or `kdf_params` switches AAD domain and fails to open.
#[cfg(test)]
#[test]
fn passphrase_v1_envelope_keeps_4_tuple_aad_and_rejects_header_rewrites() -> Result<()> {
    let key = Key::new([7; 32]);
    let kek = Key::new([9; 32]);
    let did = "did:example:home";
    let salt = [5; 16];
    let nonce = [3; 12];
    let legacy_aad = serde_json::to_vec(&(SCHEMA, "recovery-archive", did, salt))?;

    let legacy = WrappedHomeKeyEnvelopeV1 {
        schema: SCHEMA.into(),
        key_purpose: "recovery-archive".into(),
        kek_backend: "passphrase".into(),
        kdf_params: Some(KDF.into()),
        salt,
        nonce,
        ciphertext: encrypt(&kek[..], &nonce, &key[..], &legacy_aad)?,
        key_fingerprint: hex::encode(Sha256::digest(&key[..])),
    };
    assert!(legacy.open(did, &kek)? == key);

    let wrapped = WrappedHomeKeyEnvelopeV1::wrap(("recovery-archive", did), salt, &kek, &key)?;
    let raw_ciphertext = b64_url_decode(&wrapped.ciphertext)?;
    let decrypted = decrypt(&kek[..], &wrapped.nonce, &raw_ciphertext, &legacy_aad)?;
    assert_eq!(decrypted.as_slice(), &key[..]);

    let mut rewritten_backend =
        WrappedHomeKeyEnvelopeV1::wrap(("recovery-archive", did), salt, &kek, &key)?;
    rewritten_backend.kek_backend = FIRST_RUN_BACKEND.into();
    rewritten_backend.kdf_params = Some(FIRST_RUN_KDF.into());
    assert_eq!(
        rewritten_backend.open(did, &kek).err().unwrap().to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );

    let mut rewritten_kdf =
        WrappedHomeKeyEnvelopeV1::wrap(("recovery-archive", did), salt, &kek, &key)?;
    rewritten_kdf.kdf_params = Some(FIRST_RUN_KDF.into());
    assert_eq!(
        rewritten_kdf.open(did, &kek).err().unwrap().to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );

    let mut missing_kdf =
        WrappedHomeKeyEnvelopeV1::wrap(("recovery-archive", did), salt, &kek, &key)?;
    missing_kdf.kdf_params = None;
    assert_eq!(
        missing_kdf.open(did, &kek).err().unwrap().to_string(),
        "wrong Home passphrase or corrupted wrapped key"
    );
    Ok(())
}
