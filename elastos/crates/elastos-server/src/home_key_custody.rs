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

pub(crate) use crate::home_kek_platform::Key;
pub use crate::home_kek_platform::{
    probe_platform_kek, seal_or_unseal_platform_kek, PlatformKekAvailability,
};
const SCHEMA: &str = "elastos.home.wrapped-key/v1";
const KDF: &str = "argon2id:v=19,m=19456,t=2,p=1,len=32";

#[cfg(all(test, target_os = "macos", not(elastos_unsupported_os_check)))]
#[test]
fn macos_keychain_is_available() {
    let _fixture = crate::home_kek_platform::TestKeychain::new().expect("create test Keychain");
    assert_eq!(probe_platform_kek(), PlatformKekAvailability::Available);
}

pub(crate) const PASSPHRASE_UNLOCK_DISABLED: &str =
    "Home passphrase unlock requires the passphrase-unlock feature (argon2/zeroize)";

pub trait HomeKekBackend {
    fn kek_backend_name(&self) -> &'static str;

    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key>;

    fn home_kek(self, did: &str, salt: &[u8; 16], creating: bool) -> Result<Key>;

    /// A key already stored for `did`, for an envelope that is not final yet.
    /// `None` means this backend has nothing stored to try.
    fn stored_kek(&self, _did: &str) -> Result<Option<Key>> {
        Ok(None)
    }

    /// Finish a staged platform seal, including verification of the stored key.
    fn commit_kek(_did: &str, _key: &Key) -> Result<()>
    where
        Self: Sized,
    {
        anyhow::bail!("Home key backend cannot store a platform key")
    }
}
impl HomeKekBackend for Zeroizing<String> {
    fn kek_backend_name(&self) -> &'static str {
        "passphrase"
    }

    fn home_kek(self, _: &str, salt: &[u8; 16], _: bool) -> Result<Key> {
        self.derive_passphrase_kek(salt)
    }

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

pub struct MacosKeychainKek;

impl HomeKekBackend for MacosKeychainKek {
    fn kek_backend_name(&self) -> &'static str {
        "macos-keychain"
    }

    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        anyhow::bail!("the macOS Keychain backend does not use a passphrase")
    }

    fn home_kek(self, did: &str, _: &[u8; 16], creating: bool) -> Result<Key> {
        if !creating {
            return seal_or_unseal_platform_kek(did, None);
        }
        // The envelope file is written before the Keychain insert. Generating
        // the key here must not store it.
        elastos_identity::decode_did_key(did)?;
        ensure!(
            sealing_kek_backend(probe_platform_kek()) == "macos-keychain",
            "Home platform key storage is unavailable"
        );
        let mut key = Key::default();
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
        Ok(key)
    }

    fn stored_kek(&self, did: &str) -> Result<Option<Key>> {
        crate::home_kek_platform::existing_platform_kek(did)
    }

    fn commit_kek(did: &str, key: &Key) -> Result<()> {
        crate::home_kek_platform::commit_platform_kek(did, key)
    }
}

pub(crate) fn sealing_kek_backend(availability: PlatformKekAvailability) -> &'static str {
    match availability {
        PlatformKekAvailability::Available => "macos-keychain",
        PlatformKekAvailability::Unavailable | PlatformKekAvailability::Unsupported => "passphrase",
    }
}

pub(crate) fn check_backend(stored: Option<&str>, requested: &'static str) -> Result<()> {
    if let Some(name) = stored {
        ensure!(
            requested == name,
            "Home key backend does not match the envelope"
        );
    }
    match requested {
        "passphrase" => ensure!(
            cfg!(feature = "passphrase-unlock"),
            PASSPHRASE_UNLOCK_DISABLED
        ),
        "macos-keychain" => {}
        _ => anyhow::bail!("unsupported Home key backend"),
    }
    Ok(())
}

pub(crate) fn envelope_kek(
    stored_backend: Option<&str>,
    backend: impl HomeKekBackend,
    did: &str,
    salt: &[u8; 16],
) -> Result<(&'static str, Key)> {
    let name = backend.kek_backend_name();
    check_backend(stored_backend, name)?;
    let kek = backend.home_kek(did, salt, stored_backend.is_none())?;
    Ok((name, kek))
}

fn kdf_params_for(backend: &str) -> Result<Option<String>> {
    match backend {
        "passphrase" => Ok(Some(KDF.to_owned())),
        "macos-keychain" => Ok(None),
        _ => anyhow::bail!("unsupported Home key backend"),
    }
}

fn accept_stored_backend(backend: &str, kdf_params: Option<&str>) -> Result<()> {
    match backend {
        "passphrase" => {
            ensure!(
                kdf_params == Some(KDF),
                "unsupported Home passphrase settings"
            );
        }
        "macos-keychain" => {
            ensure!(kdf_params.is_none(), "unsupported Home keychain settings");
        }
        _ => anyhow::bail!("unsupported Home key backend"),
    }
    Ok(())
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
        accept_stored_backend(&e.kek_backend, e.kdf_params.as_deref())?;
        Ok(e)
    }

    pub(crate) fn backend_name(&self) -> &str {
        &self.kek_backend
    }

    fn aad(&self, did: &str) -> Result<Vec<u8>> {
        let binding = (SCHEMA, &self.key_purpose, did, self.salt);
        Ok(serde_json::to_vec(&binding)?)
    }
    #[cfg(test)]
    pub(crate) fn wrap(id: (&str, &str), salt: [u8; 16], kek: &Key, key: &Key) -> Result<Self> {
        Self::wrap_named("passphrase", id, salt, kek, key)
    }

    pub(crate) fn wrap_named(
        backend: &str,
        id: (&str, &str),
        salt: [u8; 16],
        kek: &Key,
        key: &Key,
    ) -> Result<Self> {
        let (purpose, did) = id;
        let mut e = Self {
            schema: SCHEMA.into(),
            key_purpose: purpose.into(),
            kek_backend: backend.to_owned(),
            kdf_params: kdf_params_for(backend)?,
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
                .map_err(|_| anyhow!("cannot open the wrapped Home key"))?,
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

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn lock_clears_keys_after_backend_panic() -> Result<()> {
    struct PanickingBackend;
    impl HomeKekBackend for PanickingBackend {
        fn kek_backend_name(&self) -> &'static str {
            "passphrase"
        }

        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            panic!("test backend panic")
        }

        fn home_kek(self, _: &str, salt: &[u8; 16], _: bool) -> Result<Key> {
            self.derive_passphrase_kek(salt)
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
struct StandInBackend {
    name: &'static str,
    kek: Key,
}

#[cfg(test)]
impl HomeKekBackend for StandInBackend {
    fn kek_backend_name(&self) -> &'static str {
        self.name
    }

    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Ok(self.kek)
    }

    fn home_kek(self, _: &str, _: &[u8; 16], _: bool) -> Result<Key> {
        Ok(self.kek)
    }
}

#[cfg(test)]
#[test]
fn sealing_backend_follows_platform_availability() {
    assert_eq!(
        sealing_kek_backend(PlatformKekAvailability::Available),
        "macos-keychain"
    );
    assert_eq!(
        sealing_kek_backend(PlatformKekAvailability::Unavailable),
        "passphrase"
    );
    assert_eq!(
        sealing_kek_backend(PlatformKekAvailability::Unsupported),
        "passphrase"
    );
}

#[cfg(test)]
#[test]
fn macos_keychain_envelope_round_trips_through_a_stand_in() -> Result<()> {
    let did = "did:example:home";
    let purpose = "recovery-archive";
    let salt = [5; 16];
    let kek = Key::new([9; 32]);
    let archive = Key::new([7; 32]);
    let (name, produced) = envelope_kek(
        None,
        StandInBackend {
            name: "macos-keychain",
            kek: kek.clone(),
        },
        did,
        &salt,
    )?;
    assert_eq!(name, "macos-keychain");
    assert!(produced == kek);
    let sealed =
        WrappedHomeKeyEnvelopeV1::wrap_named(name, (purpose, did), salt, &produced, &archive)?;
    assert!(sealed.kdf_params.is_none());
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key.enc");
    crate::auth_state_files::write_secret_json_atomic(&path, &sealed)?;
    let read = WrappedHomeKeyEnvelopeV1::read(&path, purpose)?;
    assert_eq!(read.backend_name(), "macos-keychain");
    let (_, opened) = envelope_kek(
        Some(read.backend_name()),
        StandInBackend {
            name: "macos-keychain",
            kek: kek.clone(),
        },
        did,
        &read.salt,
    )?;
    assert!(opened == kek);
    assert!(read.open(did, &opened)? == archive);
    Ok(())
}

#[cfg(test)]
#[test]
fn envelope_refuses_an_unknown_kek_backend() -> Result<()> {
    let did = "did:example:home";
    let purpose = "recovery-archive";
    let sealed = WrappedHomeKeyEnvelopeV1::wrap(
        (purpose, did),
        [5; 16],
        &Key::new([9; 32]),
        &Key::new([7; 32]),
    )?;
    let mut value = serde_json::to_value(sealed)?;
    value["kek_backend"] = "unknown-backend".into();
    let home = tempfile::tempdir()?;
    let path = home.path().join("recovery-archive.key.enc");
    crate::auth_state_files::write_secret_json_atomic(&path, &value)?;
    let error = WrappedHomeKeyEnvelopeV1::read(&path, purpose)
        .err()
        .map(|error| error.to_string());
    assert_eq!(error.as_deref(), Some("unsupported Home key backend"));

    value["kek_backend"] = "macos-keychain".into();
    value["kdf_params"] = KDF.into();
    crate::auth_state_files::write_secret_json_atomic(&path, &value)?;
    assert!(WrappedHomeKeyEnvelopeV1::read(&path, purpose)
        .is_err_and(|error| error.to_string() == "unsupported Home keychain settings"));
    Ok(())
}

#[cfg(test)]
#[test]
fn envelope_kek_refuses_a_mismatched_backend() -> Result<()> {
    struct Exploding;
    impl HomeKekBackend for Exploding {
        fn kek_backend_name(&self) -> &'static str {
            "passphrase"
        }

        fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
            panic!("passphrase derivation ran")
        }

        fn home_kek(self, _: &str, _: &[u8; 16], _: bool) -> Result<Key> {
            panic!("Home key backend ran")
        }
    }

    let did = "did:example:home";
    let salt = [5; 16];
    let error = envelope_kek(Some("macos-keychain"), Exploding, did, &salt)
        .unwrap_err()
        .to_string();
    assert_eq!(error, "Home key backend does not match the envelope");
    let passphrase = StandInBackend {
        name: "passphrase",
        kek: Key::new([3; 32]),
    };
    #[cfg(feature = "passphrase-unlock")]
    {
        let (name, produced) = envelope_kek(None, passphrase, did, &salt)?;
        assert_eq!(name, "passphrase");
        assert!(produced == Key::new([3; 32]));
    }
    #[cfg(not(feature = "passphrase-unlock"))]
    {
        let error = envelope_kek(None, passphrase, did, &salt)
            .unwrap_err()
            .to_string();
        assert!(error.contains("passphrase-unlock") && error.contains("zeroize"));
    }
    let error = envelope_kek(
        Some("passphrase"),
        StandInBackend {
            name: "macos-keychain",
            kek: Key::new([3; 32]),
        },
        did,
        &salt,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(error, "Home key backend does not match the envelope");
    Ok(())
}

#[cfg(test)]
#[cfg(not(feature = "passphrase-unlock"))]
#[test]
fn macos_keychain_backend_does_not_require_passphrase_unlock() -> Result<()> {
    let did = "did:example:home";
    let salt = [5; 16];
    let (name, produced) = envelope_kek(
        None,
        StandInBackend {
            name: "macos-keychain",
            kek: Key::new([4; 32]),
        },
        did,
        &salt,
    )?;
    assert_eq!(name, "macos-keychain");
    assert!(produced == Key::new([4; 32]));
    let error = envelope_kek(
        None,
        StandInBackend {
            name: "passphrase",
            kek: Key::new([4; 32]),
        },
        did,
        &salt,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("passphrase-unlock") && error.contains("zeroize"));
    Ok(())
}
