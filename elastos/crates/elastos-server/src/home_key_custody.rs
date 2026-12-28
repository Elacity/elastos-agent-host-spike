//! A vault entry becomes visible only after the on-disk key round-trips.
#[cfg(unix)]
use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad as decrypt,
    encrypt_aes256_gcm_bytes_with_aad as encrypt,
};
use crate::auth_state_files::{home_key, home_mutex, HomeMutexes};
use crate::letter_forms::keyboard_forms;
#[cfg(unix)]
use anyhow::{anyhow, Context};
use anyhow::{ensure, Result};
#[cfg(unix)]
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::collections::HashMap;
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Heap-pinned 32-byte secret. Moving the handle does not leave a stack copy
/// of the key bytes.
#[derive(Clone)]
pub struct SecretKey32(Box<Zeroizing<[u8; 32]>>);

impl SecretKey32 {
    pub(crate) fn new(bytes: [u8; 32]) -> Self {
        Self::from_zeroizing(Zeroizing::new(bytes))
    }

    pub(crate) fn from_zeroizing(bytes: Zeroizing<[u8; 32]>) -> Self {
        Self(Box::new(bytes))
    }

    pub(crate) fn from_slice(bytes: &[u8], error: &'static str) -> Result<Self> {
        ensure!(bytes.len() == 32, error);
        let mut key = Self::default();
        key.copy_from_slice(bytes);
        Ok(key)
    }

    pub(crate) fn ct_eq(&self, other: &Self) -> bool {
        bool::from(subtle::ConstantTimeEq::ct_eq(
            self.0.as_slice(),
            other.0.as_slice(),
        ))
    }
}

impl Default for SecretKey32 {
    fn default() -> Self {
        Self::new([0; 32])
    }
}

impl std::ops::Deref for SecretKey32 {
    type Target = [u8; 32];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for SecretKey32 {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl AsRef<[u8]> for SecretKey32 {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

impl PartialEq for SecretKey32 {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for SecretKey32 {}

impl std::fmt::Debug for SecretKey32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey32")
    }
}

impl Zeroize for SecretKey32 {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for SecretKey32 {
    fn drop(&mut self) {
        self.zeroize();
        #[cfg(all(test, unix))]
        crate::library::context_tests::observe_secret_wipe(self.0.as_slice());
    }
}

impl ZeroizeOnDrop for SecretKey32 {}

pub(crate) type Key = SecretKey32;

pub(crate) const OTHER_ARCHIVE_KEY: &str = "An older version left its own Home key. Move ElastOS/System/Auth/recovery-archive.key out of the Home folder, then unlock again.";

#[cfg(unix)]
pub(crate) const SAME_PASSPHRASE: &str =
    "That is the passphrase this Home has now. Choose another one.";
/// The disk failed twice: the change may or may not be on it.
#[cfg(unix)]
pub(crate) const CHANGE_UNSURE: &str = "Home could not finish changing the passphrase and locked itself. Unlock it with the new passphrase. If that does not open it, use the old one.";

/// One rule for the page and the terminal: `passphrase_fits`. Spaces count.
pub(crate) const PASSPHRASE_LENGTH: &str = "Use 12 to 128 characters";

fn fits(text: &str) -> bool {
    (12..=128).contains(&text.chars().count())
}

/// The same letters, each as one character. Keyboards differ: a Mac's
/// Vietnamese one types the dot of "ạ" behind the "a".
fn whole_letters(raw: &str) -> Zeroizing<String> {
    Zeroizing::new(crate::letter_forms::composed(raw).into_owned())
}

/// A new passphrase counts with whole letters, so its length is the same on
/// every keyboard. One that is there may be as long as any keyboard wrote it.
pub(crate) fn passphrase_fits(raw: &str, new: bool) -> bool {
    if new {
        return fits(&whole_letters(raw));
    }
    keyboard_forms(raw).iter().any(|form| fits(form))
}

/// Passphrase bytes owned by Home custody. CLI strips one terminal line
/// ending; the server accepts the exact remaining bytes.
pub struct HomePassphrase(Zeroizing<String>);

impl HomePassphrase {
    pub fn from_stdin_line(line: &str) -> Result<Self> {
        let mut raw = line;
        if let Some(stripped) = raw.strip_suffix('\n') {
            raw = stripped;
            if let Some(stripped) = raw.strip_suffix('\r') {
                raw = stripped;
            }
        }
        Self::from_exact(raw)
    }

    pub fn from_exact(raw: &str) -> Result<Self> {
        ensure!(passphrase_fits(raw, false), PASSPHRASE_LENGTH);
        Ok(Self(Zeroizing::new(raw.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The key itself. Only the managed Runtime uses it, with the key its gateway
/// derived from the owner's passphrase.
#[cfg(unix)]
impl HomeKekBackend for SecretKey32 {
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Ok(self)
    }
}

#[cfg(unix)]
impl HomeKekBackend for HomePassphrase {
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key> {
        self.0.derive_passphrase_kek(salt)
    }

    fn passphrase_keks(self, salt: &[u8; 16], new: bool) -> Result<Vec<Key>> {
        self.0.passphrase_keks(salt, new)
    }
}

#[cfg(unix)]
const SCHEMA: &str = "elastos.home.wrapped-key/v1";
#[cfg(unix)]
const KDF: &str = "argon2id:v=19,m=19456,t=2,p=1,len=32";
pub enum PlatformKekAvailability {
    Unavailable,
}
pub fn probe_platform_kek() -> PlatformKekAvailability {
    PlatformKekAvailability::Unavailable
}

pub(crate) const PASSPHRASE_UNLOCK_DISABLED: &str =
    "This version of Home cannot unlock with a passphrase.";

#[cfg(unix)]
pub(crate) const PLAINTEXT_PRESENT: &str =
    "Run elastos security wrap-keys to wrap this Home's recovery key.";
#[cfg(unix)]
pub(crate) const NO_WRAPPED_KEY: &str = "This Home has no wrapped recovery key";

#[cfg(unix)]
pub(crate) fn passphrase_unlock_compiled() -> bool {
    cfg!(feature = "passphrase-unlock")
}

#[cfg(all(unix, not(feature = "passphrase-unlock")))]
#[derive(Debug)]
pub(crate) struct PassphraseUnlockDisabled;
#[cfg(all(unix, not(feature = "passphrase-unlock")))]
impl std::error::Error for PassphraseUnlockDisabled {}
#[cfg(all(unix, not(feature = "passphrase-unlock")))]
impl std::fmt::Display for PassphraseUnlockDisabled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(PASSPHRASE_UNLOCK_DISABLED)
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct UnsupportedHomePassphraseSettings;
#[cfg(unix)]
impl std::error::Error for UnsupportedHomePassphraseSettings {}
#[cfg(unix)]
impl std::fmt::Display for UnsupportedHomePassphraseSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unsupported Home passphrase settings")
    }
}

#[cfg(unix)]
pub trait HomeKekBackend: Sized {
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key>;

    /// The one key of a new passphrase, or each key that may open a Home.
    fn passphrase_keks(self, salt: &[u8; 16], _new: bool) -> Result<Vec<Key>> {
        Ok(vec![self.derive_passphrase_kek(salt)?])
    }
}
#[cfg(unix)]
impl HomeKekBackend for Zeroizing<String> {
    #[cfg(not(feature = "passphrase-unlock"))]
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Err(PassphraseUnlockDisabled.into())
    }

    #[cfg(feature = "passphrase-unlock")]
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key> {
        use argon2::{Algorithm, Argon2, Block, Params, Version};

        ensure!(fits(&self), PASSPHRASE_LENGTH);
        let mut key_bytes = Key::default();
        let params = Params::new(19456, 2, 1, Some(32)).expect("fixed v1 parameters");
        // Block implements Zeroize only when Argon2 also clears its internal digest.
        let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
        let kdf = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        kdf.hash_password_into_with_memory(self.as_bytes(), salt, &mut *key_bytes, &mut memory[..])
            .map_err(|_| anyhow!("Home key derivation failed"))?;
        Ok(key_bytes)
    }

    /// A new passphrase is kept with whole letters. One from before that rule is
    /// kept as its keyboard wrote it, so it opens with each way of writing it.
    fn passphrase_keks(self, salt: &[u8; 16], new: bool) -> Result<Vec<Key>> {
        if new {
            return Ok(vec![whole_letters(&self).derive_passphrase_kek(salt)?]);
        }
        ensure!(passphrase_fits(&self, false), PASSPHRASE_LENGTH);
        keyboard_forms(&self)
            .into_iter()
            .filter(|text| fits(text))
            .map(|text| text.derive_passphrase_kek(salt))
            .collect()
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
impl WrappedHomeKeyEnvelopeV1 {
    pub(crate) fn read(path: &Path, purpose: &str) -> Result<Self> {
        let file = crate::auth_state_files::open_verified_private_file(path)?;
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
        let raw = decrypt(&kek[..], &self.nonce, &bytes, &self.aad(did)?)
            .map_err(|_| HomePassphraseMismatch)?;
        ensure!(
            self.key_fingerprint == hex::encode(Sha256::digest(&raw[..])),
            "the key fingerprint does not match"
        );
        Key::from_slice(&raw, "the key fingerprint does not match")
    }

    /// Both files say so. Whoever opens one learns whether it is true.
    pub(crate) fn same_key(&self, other: &Self) -> bool {
        self.key_fingerprint == other.key_fingerprint
    }

    #[cfg(unix)]
    pub(crate) fn passphrase_backend(&self) -> bool {
        self.kek_backend == "passphrase" && self.kdf_params.as_deref() == Some(KDF)
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct HomePassphraseMismatch;
#[cfg(unix)]
impl std::error::Error for HomePassphraseMismatch {}
#[cfg(unix)]
impl std::fmt::Display for HomePassphraseMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wrong Home passphrase or corrupted wrapped key")
    }
}

#[cfg(any(unix, test))]
#[derive(Debug)]
pub(crate) struct HomeLockedError;
#[cfg(any(unix, test))]
impl std::error::Error for HomeLockedError {}
#[cfg(any(unix, test))]
impl std::fmt::Display for HomeLockedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("home_locked")
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct CustodyError(pub(crate) String);
#[cfg(unix)]
impl std::error::Error for CustodyError {}
#[cfg(unix)]
impl std::fmt::Display for CustodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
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

#[cfg(unix)]
#[derive(Clone, Debug)]
pub(crate) struct EnvelopeSummary {
    pub(crate) path: PathBuf,
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) enum HomeKeyState {
    FreshUninitialized,
    LockedWrapped(EnvelopeSummary),
    /// An updated Home whose owner has not set a passphrase. It works with the
    /// key it has.
    NoPassphrase(SecretKey32),
    Unlocked(SecretKey32),
}

#[cfg(unix)]
#[derive(Clone)]
pub(crate) enum UnlockOwner {
    Session(String, u64),
    Operator(std::time::Instant),
}

pub struct HomeKeyVault {
    #[cfg(unix)]
    pub(crate) kek: Key,
    #[cfg(unix)]
    pub(crate) did: String,
    #[cfg(unix)]
    pub(crate) archive: Key,
    #[cfg(unix)]
    pub(crate) unlocked_by: Option<UnlockOwner>,
}
static LOCKS: HomeMutexes = OnceLock::new();
/// Counts closings, so an open connection learns of one at once.
pub(crate) static CLOSINGS: LazyLock<tokio::sync::watch::Sender<u64>> =
    LazyLock::new(|| tokio::sync::watch::channel(0).0);
static VAULTS: LazyLock<Mutex<HashMap<PathBuf, Box<HomeKeyVault>>>> = LazyLock::new(Mutex::default);

#[cfg(all(test, unix))]
thread_local! {
    static LOCK_BEFORE_ARCHIVE_LOOKUP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// Writers serialize startup, authorization and publication. A transition can
// enter Auth or principal-root mutation, then take the directory flock and
// finally VAULTS. Readers already holding either mutation lock only take the
// directory flock and VAULTS. They never wait for the transition mutex.
#[cfg(unix)]
fn transition(dir: &Path) -> Result<std::sync::MutexGuard<'static, ()>> {
    home_mutex(&LOCKS, dir)
        .lock()
        .map_err(|_| HomeVaultPoisonedError.into())
}

fn closing_transition(dir: &Path) -> std::sync::MutexGuard<'static, ()> {
    home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(unix)]
#[derive(Debug, Eq, Hash, PartialEq)]
pub(crate) enum StartupTask {
    PublishedCids,
    LeftoverCopies,
    CommunityProfiles,
}

#[cfg(unix)]
type StartupActions = HashMap<StartupTask, Box<dyn Fn(&Path) -> Result<()> + Send>>;
#[cfg(unix)]
static DEFERRED: LazyLock<Mutex<HashMap<PathBuf, StartupActions>>> = LazyLock::new(Mutex::default);

// Only the synchronous readiness scan can read the candidate. Other threads
// continue to see the published vault until both verification and audit succeed.
tokio::task_local! {
    static CHECKING: (PathBuf, Key, String, Key);
}

/// Dropping the HTTP handler cancels derivation, disk changes and publication
/// at their next checkpoint under the Home transition lock.
#[derive(Clone)]
pub(crate) struct CancellationFlag(Arc<AtomicBool>);

impl CancellationFlag {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    #[cfg(unix)]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub(crate) struct CancelOnDrop(pub(crate) CancellationFlag);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
        #[cfg(all(test, unix, feature = "passphrase-unlock"))]
        note_unlock_handler_drop(&self.0);
    }
}

impl HomeKeyVault {
    #[cfg(all(test, unix, feature = "passphrase-unlock"))]
    pub(crate) fn unlock_for_test(dir: &Path) -> Result<()> {
        Self::unlock_with_kek(dir, Zeroizing::new("test Home passphrase".into()))
    }

    /// Serialize the scan and its commit with lock and unlock. A locked
    /// scan leaves one retry per task, even if startup is repeated.
    #[cfg(unix)]
    pub(crate) fn run_startup(
        dir: &Path,
        task: StartupTask,
        action: impl Fn(&Path) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let _guard = transition(dir)?;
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

    #[cfg(unix)]
    pub(crate) fn inspect(dir: &Path) -> Result<HomeKeyState> {
        let dir = dir.canonicalize().unwrap_or_else(|_| home_key(dir));
        let state = crate::auth::archive_custody::inspect_locked(&dir)?;
        ensure!(
            !home_mutex(&LOCKS, &dir).is_poisoned(),
            HomeVaultPoisonedError
        );
        Ok(state)
    }

    #[cfg(unix)]
    pub(crate) fn unlock_existing(
        dir: &Path,
        backend: impl HomeKekBackend,
        cancel: Option<&CancellationFlag>,
    ) -> Result<()> {
        let owner = UnlockOwner::Operator(std::time::Instant::now());
        Self::commit(dir, backend, false, Some(owner), cancel)
    }

    #[cfg(unix)]
    pub(crate) fn wrap_keys(
        dir: &Path,
        backend: impl HomeKekBackend,
        cancel: Option<&CancellationFlag>,
    ) -> Result<()> {
        let owner = UnlockOwner::Operator(std::time::Instant::now());
        Self::commit(dir, backend, true, Some(owner), cancel)
    }

    /// Open the wrapped key without publishing it. The roots are checked with
    /// this candidate before a wallet or another reader can use it. `go_on`
    /// answers with an error when the person no longer waits.
    #[cfg(unix)]
    pub(crate) fn wallet_candidate(
        dir: &Path,
        backend: impl HomeKekBackend,
        go_on: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let dir = dir.canonicalize()?;
        let _guard = transition(&dir)?;
        go_on()?;
        let (vault, directory) = crate::auth::recovery_archive_custody::unlock_checked(
            &dir,
            backend,
            false,
            Some(go_on),
            None,
        )?;
        // Readiness takes the directory lock itself. Only this task can use
        // the candidate until the session and audit pass.
        drop(directory);
        vault
            .with_candidate(&dir, || {
                use crate::api::auth_gateway as roots;
                roots::finish_stopped_protection(&dir, go_on)?;
                match roots::verify_configured_principal_roots_ready(&dir) {
                    // Somebody put a file into a folder after the start.
                    Err(error) if error.is::<crate::auth::PrincipalRootMigrationRequiredV1>() => {
                        go_on()?;
                        roots::plain_files_wait_for_unlock(&dir)?;
                        roots::finish_stopped_protection(&dir, go_on)?;
                        roots::verify_configured_principal_roots_ready(&dir)
                    }
                    checked => checked,
                }
            })
            .context("Home could not finish the key check")?;
        Ok(vault)
    }

    /// For an unlock that does not go through [`Self::wallet_candidate`]: finish
    /// a stopped protection run before it. Home is still locked for everybody
    /// then. The caller holds no lock of the sign-in records or of the files;
    /// that is why the unlock itself never does this.
    #[cfg(unix)]
    pub(crate) fn finish_stopped_protection(
        dir: &Path,
        backend: impl HomeKekBackend,
        cancel: Option<&CancellationFlag>,
    ) -> Result<()> {
        if crate::auth::reads::protection_was_stopped(dir)? {
            Self::wallet_candidate(dir, backend, &|| {
                ensure!(
                    !cancel.is_some_and(CancellationFlag::is_cancelled),
                    "Home unlock was cancelled"
                );
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Only `body` can use this key; for every other reader Home stays locked.
    #[cfg(unix)]
    fn with_candidate<T>(&self, dir: &Path, body: impl FnOnce() -> T) -> T {
        let keys = (
            dir.to_path_buf(),
            self.kek.clone(),
            self.did.clone(),
            self.archive.clone(),
        );
        CHECKING.sync_scope(keys, body)
    }

    #[cfg(unix)]
    pub(crate) fn publish_wallet(
        mut self,
        dir: &Path,
        check: impl FnOnce() -> Result<String>,
    ) -> Result<()> {
        let _guard = transition(dir)?;
        self.unlocked_by = Some(UnlockOwner::Session(check()?, crate::auth::now_ts()));
        VAULTS
            .lock()
            .map_err(|_| HomeVaultPoisonedError)?
            .insert(home_key(dir), Box::new(self));
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn resume_startup(dir: &Path) -> Result<()> {
        let _guard = transition(dir)?;
        if Self::is_unlocked(dir) {
            Self::finish_startup(dir)?;
        }
        Ok(())
    }

    #[cfg(unix)]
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

    #[cfg(unix)]
    fn commit(
        dir: &Path,
        backend: impl HomeKekBackend,
        wrap: bool,
        unlocked_by: Option<UnlockOwner>,
        cancel: Option<&CancellationFlag>,
    ) -> Result<()> {
        let dir = dir.canonicalize()?;
        #[cfg(all(test, unix, feature = "passphrase-unlock"))]
        struct NoteUnlockCommitDone(PathBuf);
        #[cfg(all(test, unix, feature = "passphrase-unlock"))]
        impl Drop for NoteUnlockCommitDone {
            fn drop(&mut self) {
                note_unlock_commit_done(&self.0);
            }
        }
        #[cfg(all(test, unix, feature = "passphrase-unlock"))]
        let _note_done = NoteUnlockCommitDone(dir.clone());
        let _guard = transition(&dir)?;
        let (mut vault, directory) =
            crate::auth::archive_custody::unlock(&dir, backend, wrap, cancel)?;
        vault.unlocked_by = unlocked_by;
        #[cfg(all(test, feature = "passphrase-unlock"))]
        wait_unlock_publish_hold(&dir, cancel);
        {
            let mut vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
            ensure!(
                !cancel.is_some_and(CancellationFlag::is_cancelled),
                "Home unlock was cancelled"
            );
            let previous = vaults.insert(dir.clone(), Box::new(vault));
            if cancel.is_some_and(CancellationFlag::is_cancelled) {
                if let Some(original) = previous {
                    vaults.insert(dir, original);
                } else {
                    vaults.remove(&dir);
                }
                anyhow::bail!("Home unlock was cancelled");
            }
        }
        drop(directory);
        Self::finish_startup(&dir)
    }

    /// Whether `current` is the passphrase of this open Home, and what `next`
    /// makes. Nothing changes here.
    #[cfg(unix)]
    pub(crate) fn next_passphrase(
        dir: &Path,
        current: Zeroizing<String>,
        next: Zeroizing<String>,
    ) -> Result<([u8; 16], Key)> {
        let kek = Self::passphrase_kek(dir)?;
        let salt = crate::auth::archive_custody::wrapped_salt(dir)?;
        let same = whole_letters(&current) == whole_letters(&next);
        let typed = current.passphrase_keks(&salt, false)?;
        ensure!(
            typed.iter().any(|key| key.ct_eq(&kek)),
            HomePassphraseMismatch
        );
        ensure!(!same, SAME_PASSPHRASE);
        let salt = rand::random();
        let next = next.passphrase_keks(&salt, true)?.pop();
        Ok((salt, next.ok_or(HomePassphraseMismatch)?))
    }

    /// Give an open Home the passphrase that [`Self::next_passphrase`] checked.
    /// Both wrapped files hold the same keys as before, and Home stays open.
    #[cfg(unix)]
    pub(crate) fn change_passphrase(dir: &Path, (salt, next): ([u8; 16], Key)) -> Result<()> {
        let dir = dir.canonicalize()?;
        let _guard = transition(&dir)?;
        let (kek, did, archive) = {
            let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
            let vault = vaults.get(&dir).ok_or(HomeLockedError)?;
            (vault.kek.clone(), vault.did.clone(), vault.archive.clone())
        };
        let publish = || {
            let mut vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
            vaults.get_mut(&dir).ok_or(HomeLockedError)?.kek = next.clone();
            Ok(())
        };
        let id = ("recovery-archive", did.as_str());
        let file = WrappedHomeKeyEnvelopeV1::wrap(id, salt, &next, &archive)?;
        crate::wallet_key_custody::with_next_key(&dir, &did, (&kek, &next), &file, || {
            let keys = (did.as_str(), &kek, &archive);
            crate::auth::archive_custody::rewrap(&dir, keys, (&file, &next), publish)
        })
    }

    pub fn lock(dir: &Path) {
        let dir = home_key(dir);
        let _guard = closing_transition(&dir);
        let _directory = crate::auth::archive_custody::lock_archive_directory(&dir);
        Self::remove(&dir);
    }

    fn remove(dir: &Path) -> bool {
        let removed = VAULTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(dir)
            .is_some();
        // A Home that just got its passphrase closes without a vault.
        CLOSINGS.send_modify(|count| *count += 1);
        #[cfg(unix)]
        crate::api::home_door::retire_all(dir);
        crate::api::gateway::end_library_uploads(dir);
        removed
    }

    pub fn is_unlocked(dir: &Path) -> bool {
        let dir = home_key(dir);
        CHECKING
            .try_with(|(path, ..)| path == &dir)
            .unwrap_or(false)
            || VAULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&dir)
    }

    #[cfg(unix)]
    pub(crate) fn passphrase_kek(dir: &Path) -> Result<Key> {
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        let vault = vaults.get(&home_key(dir)).ok_or(HomeLockedError)?;
        Ok(vault.kek.clone())
    }

    #[cfg(unix)]
    pub(crate) fn archive_key(dir: &Path) -> Result<Key> {
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        Ok(vaults
            .get(&home_key(dir))
            .ok_or(HomeLockedError)?
            .archive
            .clone())
    }

    /// The caller holds the Auth directory lock. Decide locked state and copy
    /// the keys in one VAULTS lookup, then release the map before decryption.
    /// A pending unlock is private to its readiness scan.
    #[cfg(unix)]
    pub(crate) fn wrapped_archive_key(
        dir: &Path,
        envelope: &WrappedHomeKeyEnvelopeV1,
    ) -> Result<Option<Key>> {
        let dir = home_key(dir);
        // Reproduce the removal shared by lock and session expiry at this
        // exact point without relying on thread scheduling.
        #[cfg(test)]
        if LOCK_BEFORE_ARCHIVE_LOOKUP.replace(false) {
            assert!(Self::remove(&dir));
        }
        let pending = CHECKING.try_with(|(path, kek, did, archive)| {
            (path == &dir).then(|| (kek.clone(), did.clone(), archive.clone()))
        });
        let (kek, did, archive) = if let Ok(Some(keys)) = pending {
            keys
        } else {
            let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
            let Some(vault) = vaults.get(&dir) else {
                return Ok(None);
            };
            (vault.kek.clone(), vault.did.clone(), vault.archive.clone())
        };
        let wrapped = envelope.open(&did, &kek)?;
        ensure!(
            wrapped.ct_eq(&archive),
            "the wrapped recovery archive key does not match the open Home key"
        );
        Ok(Some(archive))
    }

    #[cfg(unix)]
    pub(crate) fn cached_archive_matches(dir: &Path, opened: &Key) -> Result<()> {
        let vaults = VAULTS.lock().map_err(|_| HomeVaultPoisonedError)?;
        let vault = vaults.get(&home_key(dir)).ok_or(HomeLockedError)?;
        ensure!(
            vault.archive.ct_eq(opened),
            "the wrapped recovery archive key does not match the open Home key"
        );
        Ok(())
    }
}

/// Protected files stay closed: the wrapped key is not open in this process.
#[cfg(unix)]
pub(crate) fn locked(dir: &Path) -> bool {
    !HomeKeyVault::is_unlocked(dir)
        && !crate::api::home_lock_gateway::home_lock_status(dir).is_ok_and(|s| !s.locked)
}

/// A Home locks its apps once it has a wrapped key. Unreadable custody counts
/// as locked.
#[cfg(unix)]
pub(crate) fn apps_locked(dir: &Path) -> bool {
    !HomeKeyVault::is_unlocked(dir)
        && !matches!(
            HomeKeyVault::inspect(dir),
            Ok(HomeKeyState::FreshUninitialized
                | HomeKeyState::NoPassphrase(_)
                | HomeKeyState::Unlocked(_))
        )
}

/// Whether this Home has a passphrase, open or not.
#[cfg(unix)]
pub(crate) fn has_passphrase(dir: &Path) -> bool {
    !matches!(
        HomeKeyVault::inspect(dir),
        Ok(HomeKeyState::FreshUninitialized | HomeKeyState::NoPassphrase(_))
    )
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
fn active_owner(dir: &Path, unlocked_by: Option<UnlockOwner>) -> bool {
    use crate::auth::{self, PrincipalKind};
    let idle = idle_secs(std::env::var("ELASTOS_HOME_LOCK_IDLE_SECS").ok().as_deref());
    let unlocked_by = match unlocked_by {
        Some(UnlockOwner::Operator(start))
            if std::time::Instant::now()
                .checked_duration_since(start)
                .is_some_and(|age| age.as_secs() < idle) =>
        {
            return true;
        }
        // An operator window that ended leaves the Home open only while an
        // owner is active in it.
        Some(UnlockOwner::Operator(_)) | None => None,
        Some(UnlockOwner::Session(id, time)) => Some((id, time)),
    };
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

#[cfg(unix)]
pub(crate) fn record_lock(
    dir: &Path,
    auth: &Path,
    principal: Option<&str>,
    reason: &str,
    confirmed: bool,
) -> Result<()> {
    let _guard = closing_transition(dir);
    close_and_record(dir, auth, principal, reason, confirmed)
}

/// Closes the keys for a sign-out whose own lock still goes on. Home stays open
/// when that lock has ended, because whoever opened Home since then has a
/// sign-in of their own, and while an owner is active. The look and the closing
/// are one step, so an unlock is before both or after both.
#[cfg(unix)]
pub(crate) fn record_lock_while(
    dir: &Path,
    auth: &Path,
    principal: Option<&str>,
    reason: &str,
    goes_on: impl FnOnce() -> bool,
) -> Result<()> {
    let _guard = closing_transition(dir);
    if !goes_on() || owner_has_home_open(dir, auth) {
        return Ok(());
    }
    close_and_record(dir, auth, principal, reason, true)
}

#[cfg(unix)]
fn close_and_record(
    dir: &Path,
    auth: &Path,
    principal: Option<&str>,
    reason: &str,
    confirmed: bool,
) -> Result<()> {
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

#[cfg(unix)]
pub(crate) async fn watch_sessions(
    home: PathBuf,
    registry: Option<Arc<elastos_runtime::provider::ProviderRegistry>>,
) {
    // Seconds until an unfinished lock is tried again, and between tries.
    let (mut left, mut pause) = (3u64, 3u64);
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        // Also after a lock by hand: nobody may be there to try it again.
        if !crate::wallet_key_custody::lock_is_unfinished(&home) {
            (left, pause) = (3, 3);
        } else if left > 1 {
            left -= 1;
        } else {
            crate::wallet_key_custody::finish_lock_again(&home, registry.as_deref()).await;
            pause = (2 * pause).min(60);
            left = pause;
        }
        if HomeKeyVault::is_unlocked(&home) {
            if let Err(error) =
                crate::wallet_key_custody::lock_if_idle(&home, registry.clone(), None).await
            {
                tracing::warn!(%error, "Home idle lock failed");
                close_after_failed_lock(&home).await;
            }
        }
    }
}

/// Closes what a failed idle lock may have left open. An owner can have opened
/// Home since that lock ended, so it looks once more, in one step with the
/// closing as a sign-out does.
#[cfg(unix)]
async fn close_after_failed_lock(home: &Path) {
    let home = home.to_owned();
    let closed = tokio::task::spawn_blocking(move || {
        let auth = crate::api::gateway::home_launch_auth_data_dir(&home);
        let reason = crate::wallet_key_custody::NO_OWNER;
        record_lock_while(&home, &auth, None, reason, || true)
    });
    if let Err(error) = closed.await.unwrap_or_else(|error| Err(error.into())) {
        tracing::warn!(%error, "the lock after a failed idle lock was not recorded");
    }
}

// The Home operation gate covers this decision and the ensuing provider lock.
// Release the lifecycle mutex before provider I/O.
#[cfg(unix)]
pub(crate) fn active_session(dir: &Path, auth: &Path) -> bool {
    let _guard = closing_transition(dir);
    owner_has_home_open(dir, auth)
}

#[cfg(unix)]
fn owner_has_home_open(dir: &Path, auth: &Path) -> bool {
    let unlocked_by = VAULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&home_key(dir))
        .and_then(|vault| vault.unlocked_by.clone());
    active_owner(auth, unlocked_by)
}

#[cfg(unix)]
pub(crate) fn wrap(
    dir: &Path,
    backend: impl HomeKekBackend,
    authorize: impl Fn() -> Result<String>,
) -> Result<()> {
    let _guard = transition(dir)?;
    // Recheck the owner after derivation and before committing migration.
    let owner = authorize()?;
    let check = || {
        ensure!(authorize()? == owner, "Home owner changed");
        Ok(())
    };
    drop(crate::auth::recovery_archive_custody::unlock_checked(
        dir,
        backend,
        true,
        Some(&check),
        None,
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

#[cfg(unix)]
pub(crate) fn record_home_audit(
    dir: &Path,
    event_type: &str,
    principal: Option<&str>,
    reason: &str,
    result: &str,
) -> Result<()> {
    if matches!(event_type, "auth.home.keys_wrapped" | "auth.home.unlocked") {
        crate::auth::recovery_archive_custody::mark_passphrase(dir);
    }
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
pub(crate) fn assert_secret_key32_wiped_on_drop() {
    let key = SecretKey32::new([7; 32]);
    drop(key);
}

/// Levers that only tests pull, and a lock written the way the page writes it.
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) use test_hooks::*;
#[cfg(all(test, unix, feature = "passphrase-unlock"))]
mod test_hooks {
    use super::*;

    impl HomeKeyVault {
        /// The two steps of an owner unlock, without a wallet between them.
        pub(crate) fn open(
            dir: &Path,
            backend: impl HomeKekBackend,
            check: impl FnOnce() -> Result<String>,
        ) -> Result<()> {
            Self::wallet_candidate(dir, backend, &|| Ok(()))?.publish_wallet(dir, check)?;
            Self::resume_startup(dir)
        }
    }

    type UnlockPublishHold = (
        PathBuf,
        std::sync::mpsc::Sender<()>,
        std::sync::mpsc::Receiver<()>,
    );

    static HOLD_UNLOCK_PUBLISH: Mutex<Option<UnlockPublishHold>> = Mutex::new(None);

    pub(crate) fn arm_unlock_publish_hold(
        dir: &Path,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let dir = dir.canonicalize().unwrap_or_else(|_| home_key(dir));
        *HOLD_UNLOCK_PUBLISH
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((dir, entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    // Other tests unlock their own Homes meanwhile. Only the armed one counts.
    static UNLOCK_COMMIT_DONE: Mutex<Option<(PathBuf, std::sync::mpsc::Sender<()>)>> =
        Mutex::new(None);

    pub(crate) fn arm_unlock_commit_done(dir: &Path) -> std::sync::mpsc::Receiver<()> {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let dir = dir.canonicalize().unwrap_or_else(|_| home_key(dir));
        *UNLOCK_COMMIT_DONE
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((dir, done_tx));
        done_rx
    }

    pub(super) fn note_unlock_commit_done(dir: &Path) {
        let armed = UNLOCK_COMMIT_DONE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take_if(|(armed, _)| armed == dir);
        if let Some((_, done)) = armed {
            let _ = done.send(());
        }
    }

    pub(super) fn wait_unlock_publish_hold(dir: &Path, cancel: Option<&CancellationFlag>) {
        let mut slot = HOLD_UNLOCK_PUBLISH
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let matched = slot.as_ref().is_some_and(|(held, _, _)| held == dir);
        let hold = if matched { slot.take() } else { None };
        drop(slot);
        if let Some((_, entered, release)) = hold {
            // The handler that is waited for is the one of this unlock.
            if let Some((held, _)) = UNLOCK_HANDLER_DROP
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_mut()
            {
                *held = cancel.cloned();
            }
            let _ = entered.send(());
            let _ = release.recv_timeout(std::time::Duration::from_secs(30));
        }
    }

    type UnlockHandlerDrop = (Option<CancellationFlag>, std::sync::mpsc::Sender<()>);
    static UNLOCK_HANDLER_DROP: Mutex<Option<UnlockHandlerDrop>> = Mutex::new(None);

    pub(crate) fn arm_unlock_handler_drop() -> std::sync::mpsc::Receiver<()> {
        let (drop_tx, drop_rx) = std::sync::mpsc::channel();
        *UNLOCK_HANDLER_DROP
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((None, drop_tx));
        drop_rx
    }

    pub(super) fn note_unlock_handler_drop(flag: &CancellationFlag) {
        let of_the_held = |held: &Option<CancellationFlag>| {
            held.as_ref()
                .is_some_and(|held| Arc::ptr_eq(&held.0, &flag.0))
        };
        let armed = UNLOCK_HANDLER_DROP
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take_if(|(held, _)| of_the_held(held));
        if let Some((_, dropped)) = armed {
            let _ = dropped.send(());
        }
    }

    pub(crate) fn lock_and_record(dir: &Path, principal: Option<&str>, reason: &str) -> Result<()> {
        let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
        record_lock(dir, &auth, principal, reason, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    impl HomeKeyVault {
        pub(crate) fn unlock_with_kek(dir: &Path, backend: impl HomeKekBackend) -> Result<()> {
            Self::commit(dir, backend, true, None, None)
        }
    }

    /// Somebody unlocks Home while a sign-out looks whether its own lock still
    /// goes on. The unlock comes after the closing, so Home stays open for them.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn an_unlock_is_never_between_the_look_and_the_closing_of_a_sign_out() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        crate::auth::archive_custody::unlock_fixture(dir);
        let auth = crate::api::gateway::home_launch_auth_data_dir(dir);
        let (opened, opens) = std::sync::mpsc::channel();
        let mut unlock = None;
        record_lock_while(dir, &auth, None, "nobody is signed in", || {
            let dir = dir.to_owned();
            unlock = Some(std::thread::spawn(move || {
                opened.send(HomeKeyVault::unlock_for_test(&dir)).unwrap();
            }));
            let while_it_looks = opens.recv_timeout(std::time::Duration::from_secs(1));
            assert!(while_it_looks.is_err(), "Home was unlocked in between");
            true
        })?;
        opens.recv()??;
        unlock.expect("the look ran").join().unwrap();
        assert!(HomeKeyVault::is_unlocked(dir));

        // The lock has ended meanwhile, so Home belongs to who opened it.
        record_lock_while(dir, &auth, None, "nobody is signed in", || false)?;
        assert!(HomeKeyVault::is_unlocked(dir));
        record_lock_while(dir, &auth, None, "nobody is signed in", || true)?;
        assert!(!HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn archive_inspection_reports_locked_when_vault_closes_before_lookup() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        crate::auth::archive_custody::unlock_fixture(dir);
        assert!(HomeKeyVault::is_unlocked(dir));
        LOCK_BEFORE_ARCHIVE_LOOKUP.set(true);
        let state = HomeKeyVault::inspect(dir)?;
        assert!(matches!(state, HomeKeyState::LockedWrapped(summary) if summary.path.is_file()));
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert!(crate::auth::reads::archive_key_state(dir)?.locked);
        assert!(
            crate::auth::archive_custody::load_existing_recovery_archive_key(dir)
                .is_err_and(|error| error.is::<HomeLockedError>())
        );
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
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
            std::panic::catch_unwind(|| HomeKeyVault::unlock_with_kek(dir, PanickingBackend))
                .is_err()
        );
        assert!(HomeKeyVault::unlock_with_kek(dir, PanickingBackend)
            .is_err_and(|err| err.is::<HomeVaultPoisonedError>()));
        assert!(HomeKeyVault::inspect(dir).is_err_and(|err| err.is::<HomeVaultPoisonedError>()));
        HomeKeyVault::lock(dir);
        assert!(!HomeKeyVault::is_unlocked(dir));
        assert!(HomeKeyVault::archive_key(dir).is_err_and(|err| err.is::<HomeLockedError>()));
        Ok(())
    }

    #[test]
    fn home_passphrase_from_exact_keeps_spaces_and_a_literal_cr() {
        let spaced = HomePassphrase::from_exact("  twelve chars  ").unwrap();
        assert_eq!(spaced.as_str(), "  twelve chars  ");
        let literal = HomePassphrase::from_exact("twelve chars\r").unwrap();
        assert_eq!(literal.as_str(), "twelve chars\r");
        assert!(HomePassphrase::from_exact("eleven char").is_err());
    }

    #[test]
    fn secret_key32_is_wiped_on_drop() {
        #[cfg(unix)]
        crate::library::context_tests::reset_secret_wipes();
        assert_secret_key32_wiped_on_drop();
        #[cfg(unix)]
        assert!(
            crate::library::context_tests::secret_wipe_count() >= 1,
            "SecretKey32 drop did not observe a wipe"
        );
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn custody_helpers_return_secret_key32_wiped_on_drop() {
        fn assert_secret(key: SecretKey32) {
            let before = crate::library::context_tests::secret_wipe_count();
            drop(key);
            assert!(
                crate::library::context_tests::secret_wipe_count() > before,
                "SecretKey32 drop did not observe a wipe"
            );
        }
        crate::library::context_tests::reset_secret_wipes();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let did = elastos_identity::load_or_create_did(dir).unwrap().1;
        HomeKeyVault::unlock_with_kek(dir, Zeroizing::new("test Home passphrase".into())).unwrap();
        assert_secret(HomeKeyVault::archive_key(dir).unwrap());
        assert_secret(
            crate::auth::archive_custody::load_or_create_recovery_archive_key(dir).unwrap(),
        );
        assert_secret(
            crate::auth::archive_custody::load_existing_recovery_archive_key(dir).unwrap(),
        );
        let enc = dir.join("ElastOS/System/Auth/recovery-archive.key.enc");
        let envelope = WrappedHomeKeyEnvelopeV1::read(&enc, "recovery-archive").unwrap();
        let kek = Zeroizing::new("test Home passphrase".to_owned())
            .derive_passphrase_kek(&envelope.salt)
            .unwrap();
        assert_secret(envelope.open(&did, &kek).unwrap());
        let protection =
            crate::auth::store_test_principal_root_protection(dir, "person:local:owner");
        let archive = protection.protectors[0].archive.clone().unwrap();
        let kit = crate::auth::recovery_kit_from_archive(dir, &archive).unwrap();
        assert_secret(crate::auth::recovery_kit_data_key(&kit).unwrap());
        assert_secret(
            crate::auth::derive_recovery_wrapping_key(
                &kit.recovery_phrase,
                &crate::auth::b64_url_decode(&kit.salt).unwrap(),
                &kit.principal_id,
                &kit.localhost_root,
            )
            .unwrap(),
        );
        let mut agent = protection.clone();
        agent.principal_id = "agent:local:wipe".into();
        assert_secret(
            crate::auth::owner_root_wrap_key(
                dir,
                "person:local:owner",
                &protection.localhost_root,
                &agent,
            )
            .unwrap()
            .expect("owner wrap key"),
        );
        let root_key =
            crate::auth::principal_root_data_key_from_protection(dir, &protection).unwrap();
        drop(root_key);
        HomeKeyVault::lock(dir);
    }

    #[test]
    fn decrypt_aes256_gcm_bytes_returns_zeroizing() {
        let key = [9u8; 32];
        let nonce = [3u8; 12];
        let sealed = crate::auth::encrypt_aes256_gcm_bytes(&key, &nonce, b"plain").unwrap();
        let raw = crate::auth::b64_url_decode(&sealed).unwrap();
        let opened: Zeroizing<Vec<u8>> =
            crate::auth::decrypt_aes256_gcm_bytes(&key, &nonce, &raw).unwrap();
        assert_eq!(&opened[..], b"plain");
        let opened_aad: Zeroizing<Vec<u8>> =
            crate::auth::decrypt_aes256_gcm_bytes_with_aad(&key, &nonce, &raw, &[]).unwrap();
        assert_eq!(&opened_aad[..], b"plain");
    }

    #[cfg(unix)]
    #[test]
    fn published_cid_reconcile_returns_while_startup_holds_the_home_lock() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let dir = dir.clone();
            move || {
                crate::library::reconcile_published_cids(&dir);
                let inspected = HomeKeyVault::inspect(&dir).map(|_| ());
                let _ = tx.send(inspected);
            }
        });
        rx.recv_timeout(std::time::Duration::from_secs(15))
            .expect("published CID reconcile deadlocked while holding the Home lock")
            .expect("inspect after published CID reconcile");
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn unlock_finishes_deferred_startup_inspect_without_deadlock() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().to_path_buf();
        elastos_identity::load_or_create_did(&dir).unwrap();
        HomeKeyVault::unlock_with_kek(&dir, Zeroizing::new("test Home passphrase".into())).unwrap();
        HomeKeyVault::lock(&dir);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let dir = dir.clone();
            move || {
                crate::library::reconcile_published_cids(&dir);
                let unlocked = HomeKeyVault::unlock_with_kek(
                    &dir,
                    Zeroizing::new("test Home passphrase".into()),
                )
                .map(|_| HomeKeyVault::is_unlocked(&dir));
                HomeKeyVault::lock(&dir);
                let _ = tx.send(unlocked);
            }
        });
        let unlocked = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("deferred published CID reconcile deadlocked during unlock")
            .expect("unlock after locked published CID reconcile");
        assert!(unlocked, "unlock left Home locked");
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn standalone_serve_expires_operator_only_while_mounted() -> Result<()> {
        use crate::api::server::{build_router, tests::server_config};
        use axum::{body::Body, http::Request};
        use std::time::{Duration, Instant};
        use tower::ServiceExt;
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let _lock = crate::host_lock::acquire_host_process_lock(dir, "serve", "fixture")?;
        elastos_identity::load_or_create_did(dir)?;
        let mut config = server_config(&home).await;
        config.local_apps_dir = Some(dir.into());
        config.attach_secret = Some("fixture-secret".into());
        let shell = config
            .session_registry
            .create_session(elastos_runtime::session::SessionType::Shell, None)
            .await;
        let app = build_router(config)?;
        let request = Request::post("/api/security/wrap-keys")
            .header("Authorization", format!("Bearer {}", shell.token))
            .body(Body::from("twelve chars"))?;
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let expire = || {
            let mut vaults = VAULTS.lock().unwrap();
            let vault = vaults.get_mut(&home_key(dir)).unwrap();
            let Some(UnlockOwner::Operator(start)) = &mut vault.unlocked_by else {
                panic!("expected operator unlock")
            };
            *start = Instant::now() - Duration::from_secs(crate::auth::AUTH_SESSION_TTL_SECS);
        };
        // The watcher looks every second of Tokio time. From here on that time
        // stands still while a look goes on, so the look ends inside the wait.
        tokio::time::pause();
        expire();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            !HomeKeyVault::is_unlocked(dir),
            "standalone operator did not expire"
        );
        drop(app);
        HomeKeyVault::unlock_existing(dir, HomePassphrase::from_exact("twelve chars")?, None)?;
        expire();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let still_open = HomeKeyVault::is_unlocked(dir);
        HomeKeyVault::lock(dir);
        assert!(still_open, "the old watcher locked the next vault");
        Ok(())
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn operator_session_expires_and_refuses_a_future_start() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        elastos_identity::load_or_create_did(dir)?;
        let ttl = std::time::Duration::from_secs(crate::auth::AUTH_SESSION_TTL_SECS);
        let now = std::time::Instant::now();
        for start in [now - ttl, now + ttl] {
            HomeKeyVault::wrap_keys(dir, HomePassphrase::from_exact("twelve chars")?, None)?;
            VAULTS
                .lock()
                .unwrap()
                .get_mut(&home_key(dir))
                .unwrap()
                .unlocked_by = Some(UnlockOwner::Operator(start));
            crate::wallet_key_custody::lock_if_idle(dir, None, None).await?;
            assert!(HomeKeyVault::inspect(dir)
                .is_ok_and(|state| matches!(state, HomeKeyState::LockedWrapped(_))));
        }
        Ok(())
    }

    #[cfg(unix)]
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

    #[test]
    fn moving_a_home_key_preserves_its_wiping_allocation() {
        let key = Key::new([7; 32]);
        let bytes = key.as_ptr();
        let moved = Box::new(key);
        assert_eq!(bytes, moved.as_ptr());
        assert_eq!(&moved[..], &[7; 32]);
        #[cfg(unix)]
        crate::library::context_tests::reset_secret_wipes();
        drop(moved);
        #[cfg(unix)]
        assert!(crate::library::context_tests::secret_wipe_count() > 0);
    }

    #[cfg(unix)]
    #[test]
    fn publish_wallet_uses_the_home_behind_a_symlink() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().canonicalize()?;
        let alias = home.join("Home alias");
        std::os::unix::fs::symlink(&home, &alias)?;
        HomeKeyVault {
            unlocked_by: None,
            kek: Key::default(),
            did: String::new(),
            archive: Key::new([7; 32]),
        }
        .publish_wallet(&alias, || Ok("alias session".into()))?;
        assert!(HomeKeyVault::is_unlocked(&home));
        assert_eq!(*HomeKeyVault::archive_key(&alias)?, [7; 32]);
        HomeKeyVault::lock(&home);
        assert!(!HomeKeyVault::is_unlocked(&alias));
        Ok(())
    }

    #[cfg(unix)]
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
            kek: Key::default(),
            did: String::new(),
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

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn page_and_terminal_share_one_passphrase_rule() {
        let exact = |count: usize| "a".repeat(count);
        for (text, accepted) in [
            (exact(11), false),
            (exact(12), true),
            (format!(" {}", exact(11)), true),
            (exact(128), true),
            (format!("{} ", exact(128)), false),
            ("é".repeat(128), true),
        ] {
            assert_eq!(HomePassphrase::from_exact(&text).is_ok(), accepted);
            assert_eq!(
                HomePassphrase::from_stdin_line(&format!("{text}\r\n")).is_ok(),
                accepted
            );
            let derived = Zeroizing::new(text).derive_passphrase_kek(&[1; 16]);
            assert_eq!(derived.is_ok(), accepted);
        }
    }

    /// "ạ" is one character, an "a" and a dot, or, on a Mac's Vietnamese
    /// keyboard with a hat, the hat first. All open the same Home.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn a_passphrase_opens_however_the_keyboard_writes_its_letters() -> Result<()> {
        const WHOLE: &str = "mật khẩu của Lan";
        const APART: &str = "ma\u{323}\u{302}t kha\u{302}\u{309}u cu\u{309}a Lan";
        const KEYBOARD: &str = "m\u{e2}\u{323}t kh\u{e2}\u{309}u cu\u{309}a Lan";
        /// What a Home before the rule kept: the text as it was typed.
        struct AsTyped(&'static str);
        impl HomeKekBackend for AsTyped {
            fn derive_passphrase_kek(self, salt: &[u8; 16]) -> Result<Key> {
                Zeroizing::new(self.0.to_owned()).derive_passphrase_kek(salt)
            }
        }
        let typed = |text: &str| HomePassphrase::from_exact(text).unwrap();
        for set in [WHOLE, APART, KEYBOARD] {
            let home = tempfile::tempdir()?;
            elastos_identity::load_or_create_did(home.path())?;
            HomeKeyVault::wrap_keys(home.path(), typed(set), None)?;
            for open in [WHOLE, APART, KEYBOARD] {
                HomeKeyVault::lock(home.path());
                HomeKeyVault::unlock_existing(home.path(), typed(open), None)?;
            }
            HomeKeyVault::lock(home.path());
            let other = HomeKeyVault::unlock_existing(home.path(), typed("mat khau cua Lan"), None);
            assert!(other.unwrap_err().is::<HomePassphraseMismatch>());
        }
        // The last one had twelve characters on the Mac and has eight letters.
        let short = ("ạạạạabcd", "a\u{323}a\u{323}a\u{323}a\u{323}abcd");
        for (set, open) in [WHOLE, APART, KEYBOARD]
            .into_iter()
            .flat_map(|set| [WHOLE, APART, KEYBOARD].map(|open| (set, open)))
            .chain([(short.1, short.0)])
        {
            let home = tempfile::tempdir()?;
            elastos_identity::load_or_create_did(home.path())?;
            HomeKeyVault::wrap_keys(home.path(), AsTyped(set), None)?;
            HomeKeyVault::lock(home.path());
            HomeKeyVault::unlock_existing(home.path(), typed(open), None)?;
            HomeKeyVault::lock(home.path());
            let other = HomeKeyVault::unlock_existing(home.path(), typed("mat khau cua Lan"), None);
            assert!(other.unwrap_err().is::<HomePassphraseMismatch>());
        }

        // Twelve characters typed, eight letters: too short for a new one.
        let short = short.1;
        assert!(passphrase_fits(short, false) && !passphrase_fits(short, true));
        let home = tempfile::tempdir()?;
        elastos_identity::load_or_create_did(home.path())?;
        let refused = HomeKeyVault::wrap_keys(home.path(), typed(short), None).unwrap_err();
        assert_eq!(refused.to_string(), PASSPHRASE_LENGTH);
        // 128 letters are 256 characters on such a keyboard.
        assert!(passphrase_fits(&"a\u{323}".repeat(128), true));
        assert!(!passphrase_fits(&"a\u{323}".repeat(129), false));
        Ok(())
    }
}
