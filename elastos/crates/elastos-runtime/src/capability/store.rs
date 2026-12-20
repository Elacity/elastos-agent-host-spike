//! Capability token storage and revocation
//!
//! Manages:
//! - Global revocation epoch (for mass revocation)
//! - Per-token use counts (for use-limited tokens)
//! - Revocation list (for individual token revocation)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::sync::RwLock;

use super::token::TokenId;

/// Capability store - manages token state
///
/// Owns the revocation epoch as an instance field (not process-global),
/// which makes it testable without `serial_test` and ready for
/// multi-runtime scenarios.
pub struct CapabilityStore {
    /// Revocation epoch — all tokens with epoch < this value are rejected.
    epoch: AtomicU64,

    /// Serializes epoch file writes so concurrent advances cannot race.
    epoch_lock: Mutex<()>,

    /// Per-token use counts
    use_counts: RwLock<HashMap<TokenId, u32>>,

    /// Individually revoked token IDs
    revoked_tokens: RwLock<HashSet<TokenId>>,

    /// Path for persistence (optional)
    storage_path: Option<PathBuf>,
}

impl CapabilityStore {
    /// Create a new in-memory capability store
    pub fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            epoch_lock: Mutex::new(()),
            use_counts: RwLock::new(HashMap::new()),
            revoked_tokens: RwLock::new(HashSet::new()),
            storage_path: None,
        }
    }

    /// Create a capability store with persistence
    pub async fn with_persistence(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();

        // Create directory if needed
        fs::create_dir_all(&path)?;

        let store = Self {
            epoch: AtomicU64::new(0),
            epoch_lock: Mutex::new(()),
            use_counts: RwLock::new(HashMap::new()),
            revoked_tokens: RwLock::new(HashSet::new()),
            storage_path: Some(path.clone()),
        };

        // Load persisted state
        store.load_state().await?;

        Ok(store)
    }

    /// Get the current revocation epoch
    pub fn current_epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Advance the epoch (mass revocation)
    ///
    /// All tokens with epoch < new_epoch will be rejected.
    /// Persists BEFORE updating in-memory to prevent crash-revive:
    /// if the process dies after persist but before in-memory update,
    /// the next startup loads the higher epoch and tokens stay revoked.
    /// Returns the new epoch value.
    pub fn advance_epoch(&self) -> u64 {
        let _guard = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let new_epoch = self.epoch.load(Ordering::SeqCst) + 1;

        // Persist FIRST — crash-safe ordering
        if let Some(path) = &self.storage_path {
            if let Err(e) = persist_epoch_file(path, new_epoch) {
                // Rename may already have published the new epoch. Keep memory
                // with disk so a later persist cannot write the old epoch back.
                if read_published_epoch(path).ok().flatten() == Some(new_epoch) {
                    tracing::error!(
                        "CRITICAL: Epoch {} published to {} but directory sync failed: {}.",
                        new_epoch,
                        path.join("epoch").display(),
                        e
                    );
                    // Keep memory with the published epoch so a later persist
                    // cannot write the old value back. Do not return the new
                    // epoch: directory sync failed, so the write is not durable.
                    // Unit 2 returns this persistence error from a fallible API.
                    self.epoch.store(new_epoch, Ordering::SeqCst);
                    return new_epoch.saturating_sub(1);
                }
                tracing::error!(
                    "CRITICAL: Failed to persist epoch to {}: {}. Epoch advance aborted.",
                    path.join("epoch").display(),
                    e
                );
                // Do NOT advance in-memory if persistence failed —
                // better to fail the revocation than to have in-memory
                // and on-disk diverge.
                return self.epoch.load(Ordering::SeqCst);
            }
        }

        // Only update in-memory after successful persistence
        self.epoch.store(new_epoch, Ordering::SeqCst);
        new_epoch
    }

    /// Set the epoch to a specific value (for initialization/loading)
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::SeqCst);
    }

    /// Check if a token's epoch is valid
    pub fn is_epoch_valid(&self, token_epoch: u64) -> bool {
        token_epoch >= self.current_epoch()
    }

    /// Get the use count for a token
    pub async fn get_use_count(&self, token_id: &TokenId) -> u32 {
        let counts = self.use_counts.read().await;
        counts.get(token_id).copied().unwrap_or(0)
    }

    /// Increment the use count for a token
    ///
    /// Returns the new use count.
    pub async fn increment_use_count(&self, token_id: &TokenId) -> u32 {
        let mut counts = self.use_counts.write().await;
        let count = counts.entry(*token_id).or_insert(0);
        *count += 1;
        *count
    }

    /// Check if a token has exceeded its use limit
    pub async fn has_exceeded_uses(&self, token_id: &TokenId, max_uses: u32) -> bool {
        self.get_use_count(token_id).await >= max_uses
    }

    /// Atomically check-and-increment: if current count < max_uses, increment and
    /// return Ok(new_count). Otherwise return Err(current_count).
    ///
    /// This prevents the TOCTOU race in separate read-then-write use-count checks.
    pub async fn try_use_token(&self, token_id: &TokenId, max_uses: u32) -> Result<u32, u32> {
        let mut counts = self.use_counts.write().await;
        let count = counts.entry(*token_id).or_insert(0);
        if *count >= max_uses {
            return Err(*count);
        }
        *count += 1;
        Ok(*count)
    }

    /// Revoke a specific token
    pub async fn revoke_token(&self, token_id: TokenId) -> std::io::Result<()> {
        let mut revoked = self.revoked_tokens.write().await;
        revoked.insert(token_id);
        // Serialize the snapshot and its replacement under the same lock.
        // An I/O error still leaves the token revoked in this process.
        self.persist_revoked_tokens(&revoked)
    }

    /// Check if a specific token is revoked
    pub async fn is_token_revoked(&self, token_id: &TokenId) -> bool {
        let revoked = self.revoked_tokens.read().await;
        revoked.contains(token_id)
    }

    /// Persist state to disk
    pub async fn persist(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            {
                let _guard = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
                persist_epoch_file(path, self.current_epoch())?;
            }

            // Persist revoked tokens
            self.persist_revoked_tokens(&*self.revoked_tokens.write().await)?;
        }
        Ok(())
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            // Load epoch
            let epoch_path = path.join("epoch");
            if let Some(mut file) = open_state_file(&epoch_path)? {
                let mut content = String::new();
                file.read_to_string(&mut content).map_err(|e| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("capability epoch unreadable: {e}"),
                    )
                })?;
                let epoch = content.trim().parse::<u64>().map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "capability epoch is malformed",
                    )
                })?;
                self.set_epoch(epoch);
            }

            // Load revoked tokens
            let revoked_path = path.join("revoked_tokens");
            if let Some(mut file) = open_state_file(&revoked_path)? {
                let mut content = String::new();
                file.read_to_string(&mut content).map_err(|e| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("capability revoked_tokens unreadable: {e}"),
                    )
                })?;
                let mut revoked = self.revoked_tokens.write().await;
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "capability revoked_tokens entry is blank",
                        ));
                    }
                    let bytes = hex::decode(trimmed).map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "capability revoked_tokens entry is malformed",
                        )
                    })?;
                    if bytes.len() != 16 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "capability revoked_tokens entry is malformed",
                        ));
                    }
                    let mut arr = [0u8; 16];
                    arr.copy_from_slice(&bytes);
                    revoked.insert(TokenId(arr));
                }
            }
        }
        Ok(())
    }

    /// Persist revoked tokens to disk (atomic write via temp + rename)
    fn persist_revoked_tokens(&self, revoked: &HashSet<TokenId>) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            let revoked_path = path.join("revoked_tokens");
            let tmp_path = path.join("revoked_tokens.tmp");
            refuse_symlink_state_path(&revoked_path)?;
            refuse_symlink_state_path(&tmp_path)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut file = options.open(&tmp_path)?;
            for id in revoked {
                writeln!(file, "{}", hex::encode(id.0))?;
            }
            file.sync_all()?;
            fs::rename(&tmp_path, &revoked_path)?;
            fs::File::open(path)?.sync_all()?;
        }
        Ok(())
    }
}

/// Atomically persist the epoch file (temp + sync + rename + dir sync).
fn persist_epoch_file(dir: &Path, epoch: u64) -> std::io::Result<()> {
    let epoch_path = dir.join("epoch");
    refuse_non_regular_state_path(&epoch_path)?;
    refuse_epoch_regression(dir, epoch)?;
    let tmp_path = dir.join("epoch.tmp");
    refuse_non_regular_state_path(&tmp_path)?;
    // Open the directory before the rename. An open error must not leave the
    // new epoch on disk while the caller keeps the old epoch in memory.
    let directory = open_epoch_directory(dir)?;
    let mut file = open_epoch_temp(&tmp_path)?;
    write!(file, "{epoch}")?;
    file.sync_all()?;
    fs::rename(&tmp_path, &epoch_path)?;
    sync_epoch_directory(&directory)?;
    Ok(())
}

/// Read the published epoch, or `None` when the file is absent.
fn read_published_epoch(dir: &Path) -> std::io::Result<Option<u64>> {
    let Some(mut file) = open_state_file(&dir.join("epoch"))? else {
        return Ok(None);
    };
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    Ok(Some(content.trim().parse::<u64>().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "capability epoch is malformed",
        )
    })?))
}

/// Refuse writing an epoch lower than the one already on disk.
fn refuse_epoch_regression(dir: &Path, epoch: u64) -> std::io::Result<()> {
    if let Some(current) = read_published_epoch(dir)? {
        if current > epoch {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "capability epoch must not go backwards",
            ));
        }
    }
    Ok(())
}

/// Sync the store directory after the epoch rename.
#[cfg(not(test))]
fn sync_epoch_directory(directory: &fs::File) -> std::io::Result<()> {
    directory.sync_all()
}

/// Test build: a planted flag can fail the directory sync after rename.
#[cfg(test)]
fn sync_epoch_directory(directory: &fs::File) -> std::io::Result<()> {
    if FAIL_EPOCH_DIR_SYNC.with(|flag| flag.replace(false)) {
        return Err(std::io::Error::other(
            "capability epoch directory sync failed",
        ));
    }
    directory.sync_all()
}

// When set, the next directory open or sync for an epoch write fails.
#[cfg(test)]
thread_local! {
    static FAIL_EPOCH_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_EPOCH_DIR_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Open `dir` so the directory sync uses that handle.
#[cfg(not(test))]
fn open_epoch_directory(dir: &Path) -> std::io::Result<fs::File> {
    open_epoch_directory_os(dir)
}

/// Test build: a planted flag can fail the directory open before rename.
#[cfg(test)]
fn open_epoch_directory(dir: &Path) -> std::io::Result<fs::File> {
    if FAIL_EPOCH_DIR_OPEN.with(|flag| flag.replace(false)) {
        return Err(std::io::Error::other(
            "capability epoch directory open failed",
        ));
    }
    open_epoch_directory_os(dir)
}

/// Unix: `O_DIRECTORY` so a regular file cannot stand in for the store folder.
#[cfg(unix)]
fn open_epoch_directory_os(dir: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(dir)
}

/// Windows needs `FILE_FLAG_BACKUP_SEMANTICS` to open a directory handle.
#[cfg(windows)]
fn open_epoch_directory_os(dir: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
}

/// Other platforms have no directory-handle sync, so epoch writes fail closed.
#[cfg(not(any(unix, windows)))]
fn open_epoch_directory_os(dir: &Path) -> std::io::Result<fs::File> {
    let _ = dir;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "capability epoch directory sync is not supported on this platform",
    ))
}

/// Open options for `epoch.tmp`: private mode `0o600`, no symlink follow, non-blocking.
fn epoch_temp_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options
}

/// Create or replace `epoch.tmp` without following a symlink or blocking on a fifo.
fn open_epoch_temp(path: &Path) -> std::io::Result<fs::File> {
    let file = epoch_temp_options().open(path)?;
    #[cfg(unix)]
    tighten_epoch_temp(&file)?;
    Ok(file)
}

/// Refuse a fifo that `O_NONBLOCK` could open, and set the temp file to `0o600`.
#[cfg(unix)]
fn tighten_epoch_temp(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "capability state path is not a regular file",
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Open a persisted state file with `O_NOFOLLOW` and `O_NONBLOCK` on Unix.
/// Missing is clean. A fifo returns instead of blocking. A symlink is refused
/// on every platform, including those without `O_NOFOLLOW`.
fn open_state_file(path: &Path) -> std::io::Result<Option<fs::File>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "capability state path is a symlink",
            ));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "capability state path is not a regular file",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("capability state unreadable: {e}"),
            ));
        }
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    match options.open(path) {
        Ok(file) => {
            let meta = file.metadata().map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("capability state unreadable: {e}"),
                )
            })?;
            if !meta.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "capability state path is not a regular file",
                ));
            }
            Ok(Some(file))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "capability state path is a symlink",
        )),
        Err(e) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("capability state unreadable: {e}"),
        )),
    }
}

/// Refuse an existing state path that is a symlink. Missing is clean.
/// A FIFO is left for the caller: `revoked_tokens.tmp` may be a FIFO that
/// holds a save until a reader opens it.
fn refuse_symlink_state_path(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "capability state path is a symlink",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("capability state unreadable: {e}"),
        )),
    }
}

/// Refuse an existing epoch path that is a symlink or non-regular file.
fn refuse_non_regular_state_path(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "capability state path is not a regular file",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("capability state unreadable: {e}"),
        )),
    }
}

impl Default for CapabilityStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn make_fifo(path: &Path) {
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "mkfifo");
    }

    /// Run `work` on another thread so a blocking `open` fails the test
    /// instead of stalling the suite.
    #[cfg(unix)]
    fn expect_within_two_seconds<T: Send + 'static>(
        label: &'static str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        match receiver.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(value) => value,
            Err(_) => panic!("{label} blocked for more than 2 seconds"),
        }
    }

    #[cfg(unix)]
    fn file_mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Force the common umask so a missing tighten-to-`0o600` shows up as `0o644`.
    /// `umask(2)` is process-global, so these tests take one mutex first.
    #[cfg(unix)]
    static UMASK_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    struct RestoreUmask {
        previous: libc::mode_t,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    #[cfg(unix)]
    impl RestoreUmask {
        fn group_read() -> Self {
            let lock = UMASK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            Self {
                previous: unsafe { libc::umask(0o022) },
                _lock: lock,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for RestoreUmask {
        fn drop(&mut self) {
            unsafe { libc::umask(self.previous) };
        }
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn persistence_reports_a_failed_revocation_list_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        std::fs::create_dir(dir.path().join("revoked_tokens")).unwrap();
        assert!(
            store.persist().await.is_err(),
            "a failed revoke-list write must reach the caller"
        );
    }

    #[test]
    fn test_epoch() {
        let store = CapabilityStore::new();

        assert_eq!(store.current_epoch(), 0);

        let new_epoch = store.advance_epoch();
        assert_eq!(new_epoch, 1);
        assert_eq!(store.current_epoch(), 1);

        assert!(store.is_epoch_valid(1));
        assert!(!store.is_epoch_valid(0));
    }

    #[tokio::test]
    async fn test_use_counts() {
        let store = CapabilityStore::new();
        let token_id = TokenId::new();

        assert_eq!(store.get_use_count(&token_id).await, 0);

        store.increment_use_count(&token_id).await;
        assert_eq!(store.get_use_count(&token_id).await, 1);

        store.increment_use_count(&token_id).await;
        assert_eq!(store.get_use_count(&token_id).await, 2);

        assert!(!store.has_exceeded_uses(&token_id, 3).await);
        assert!(store.has_exceeded_uses(&token_id, 2).await);
    }

    #[tokio::test]
    async fn test_token_revocation() {
        let store = CapabilityStore::new();
        let token_id = TokenId::new();

        assert!(!store.is_token_revoked(&token_id).await);

        store.revoke_token(token_id).await.unwrap();
        assert!(store.is_token_revoked(&token_id).await);
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn test_persistence() {
        let temp_dir = tempfile::tempdir().unwrap();

        // Create store and add some state
        {
            let store = CapabilityStore::with_persistence(temp_dir.path())
                .await
                .unwrap();
            store.advance_epoch();
            store.advance_epoch();

            let token_id = TokenId::from_bytes([1u8; 16]);
            store.revoke_token(token_id).await.unwrap();
            store.persist().await.unwrap();
        }

        // Load in new store
        {
            let store = CapabilityStore::with_persistence(temp_dir.path())
                .await
                .unwrap();
            assert_eq!(store.current_epoch(), 2);

            let token_id = TokenId::from_bytes([1u8; 16]);
            assert!(store.is_token_revoked(&token_id).await);
        }
    }

    #[tokio::test]
    async fn with_persistence_refuses_malformed_epoch() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("epoch"), "not-a-number").unwrap();
        assert!(
            CapabilityStore::with_persistence(dir.path()).await.is_err(),
            "malformed epoch must fail closed"
        );
    }

    #[tokio::test]
    async fn with_persistence_refuses_malformed_revoked_tokens() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("revoked_tokens"), "not-valid-hex").unwrap();
        assert!(
            CapabilityStore::with_persistence(dir.path()).await.is_err(),
            "malformed revoked_tokens must fail closed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn persist_refuses_epoch_symlink_and_leaves_target() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside_target");
        fs::write(&outside, "sentinel").unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        std::os::unix::fs::symlink(&outside, dir.path().join("epoch")).unwrap();
        assert!(
            store.persist().await.is_err(),
            "persist must refuse an epoch symlink"
        );
        assert_eq!(
            fs::read_to_string(&outside).unwrap(),
            "sentinel",
            "symlink target must stay unchanged"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn with_persistence_refuses_epoch_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside_epoch");
        fs::write(&outside, "7").unwrap();
        std::os::unix::fs::symlink(&outside, dir.path().join("epoch")).unwrap();
        let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
            panic!("an epoch symlink must fail closed");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "7");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn with_persistence_refuses_revoked_tokens_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside_revoked");
        let body = "00112233445566778899aabbccddeeff\n";
        fs::write(&outside, body).unwrap();
        std::os::unix::fs::symlink(&outside, dir.path().join("revoked_tokens")).unwrap();
        let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
            panic!("a revoked_tokens symlink must fail closed");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), body);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn with_persistence_refuses_epoch_symlink_on_non_unix() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside_epoch");
        fs::write(&outside, "7").unwrap();
        std::os::windows::fs::symlink_file(&outside, dir.path().join("epoch"))
            .expect("create epoch symlink");
        let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
            panic!("an epoch symlink must fail closed");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "7");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn with_persistence_refuses_non_regular_epoch() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("epoch")).unwrap();
        let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
            panic!("a directory epoch must fail closed");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn with_persistence_refuses_non_regular_revoked_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        make_fifo(&path.join("revoked_tokens"));
        let loaded = expect_within_two_seconds("revoked_tokens fifo", move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(CapabilityStore::with_persistence(&path))
        });
        let Err(err) = loaded else {
            panic!("a fifo must not load as revoked_tokens");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[tokio::test]
    async fn with_persistence_refuses_wrong_length_revoked_token() {
        for line in ["aa\n", "00112233445566778899aabbccddeeff00\n"] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("revoked_tokens"), line).unwrap();
            let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
                panic!("wrong-length revoked token must fail closed: {line}");
            };
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{line}: {err}");
            assert!(err.to_string().contains("malformed"), "{line}: {err}");
        }
    }

    #[tokio::test]
    async fn with_persistence_refuses_blank_revoked_tokens() {
        for body in [
            "\n",
            "   \n",
            "00112233445566778899aabbccddeeff\n\nffeeddccbbaa99887766554433221100\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("revoked_tokens"), body).unwrap();
            let Err(err) = CapabilityStore::with_persistence(dir.path()).await else {
                panic!("a blank revoked_tokens record must fail closed: {body:?}");
            };
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidData,
                "{body:?}: {err}"
            );
            assert_eq!(
                err.to_string(),
                "capability revoked_tokens entry is blank",
                "{body:?}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn with_persistence_accepts_empty_and_ordinary_revoked_tokens() {
        let empty = tempfile::tempdir().unwrap();
        fs::write(empty.path().join("revoked_tokens"), "").unwrap();
        let store = CapabilityStore::with_persistence(empty.path())
            .await
            .expect("an empty revoked_tokens file is an empty set");
        let token_id = TokenId::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]);
        assert!(!store.is_token_revoked(&token_id).await);

        let ordinary = tempfile::tempdir().unwrap();
        fs::write(
            ordinary.path().join("revoked_tokens"),
            "00112233445566778899AABBCCDDEEFF\n",
        )
        .unwrap();
        let store = CapabilityStore::with_persistence(ordinary.path())
            .await
            .expect("mixed-case hex with a trailing newline must load");
        assert!(store.is_token_revoked(&token_id).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn advance_epoch_refuses_epoch_tmp_symlink_and_leaves_target() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside_target");
        fs::write(&outside, "sentinel").unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        std::os::unix::fs::symlink(&outside, dir.path().join("epoch.tmp")).unwrap();
        assert_eq!(
            store.advance_epoch(),
            0,
            "an epoch.tmp symlink must abort the advance"
        );
        assert_eq!(store.current_epoch(), 0);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "sentinel");
    }

    #[cfg(unix)]
    #[test]
    fn epoch_temp_options_creates_file_mode_0600_before_tighten() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("epoch.tmp");
        let _umask = RestoreUmask::group_read();
        let _file = epoch_temp_options().open(&tmp).unwrap();
        assert_eq!(
            file_mode(&tmp),
            0o600,
            "a new epoch.tmp must be created mode 0600 without waiting for fchmod"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn advance_epoch_creates_epoch_file_mode_0600() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let _umask = RestoreUmask::group_read();
        assert_eq!(store.advance_epoch(), 1);
        assert_eq!(
            file_mode(&dir.path().join("epoch")),
            0o600,
            "a new epoch file must be private"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn advance_epoch_tightens_existing_epoch_tmp_to_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let tmp = dir.path().join("epoch.tmp");
        fs::write(&tmp, "stale").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(store.advance_epoch(), 1);
        assert_eq!(
            file_mode(&dir.path().join("epoch")),
            0o600,
            "an existing epoch.tmp must be tightened before it becomes epoch"
        );
        assert_eq!(fs::read_to_string(dir.path().join("epoch")).unwrap(), "1");
    }

    /// Opening the store directory after the rename can leave epoch `1` on disk
    /// while `advance_epoch` still returns `0`. Injected open failure must abort
    /// before rename, so this fails if that open moves after rename.
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn advance_epoch_leaves_epoch_untouched_when_directory_cannot_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        FAIL_EPOCH_DIR_OPEN.with(|flag| flag.set(true));
        assert_eq!(
            store.advance_epoch(),
            0,
            "a directory that cannot be opened must abort the advance"
        );
        assert!(
            !FAIL_EPOCH_DIR_OPEN.with(|flag| flag.get()),
            "epoch persistence must open the store directory before rename"
        );
        assert_eq!(store.current_epoch(), 0);
        assert!(
            !dir.path().join("epoch").exists(),
            "epoch must stay untouched when the directory cannot be opened"
        );
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn persist_leaves_epoch_untouched_when_directory_cannot_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        FAIL_EPOCH_DIR_OPEN.with(|flag| flag.set(true));
        let err = store
            .persist()
            .await
            .expect_err("persist must fail when the directory cannot be opened");
        assert!(
            !FAIL_EPOCH_DIR_OPEN.with(|flag| flag.get()),
            "persist must open the store directory before rename"
        );
        assert!(
            err.to_string()
                .contains("capability epoch directory open failed"),
            "{err}"
        );
        assert!(
            !dir.path().join("epoch").exists(),
            "persist must not publish epoch when the directory cannot be opened"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn open_epoch_directory_succeeds_for_a_real_store_dir() {
        let dir = tempfile::tempdir().unwrap();
        open_epoch_directory(dir.path()).expect("a real store directory must open for sync");
    }

    /// After rename the new epoch is on disk. A directory-sync error must not
    /// leave memory behind, or a later persist writes the old epoch back.
    /// Returning the new epoch would report a write that is not durable.
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn advance_epoch_keeps_published_epoch_when_directory_sync_fails() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        FAIL_EPOCH_DIR_SYNC.with(|flag| flag.set(true));
        let returned = store.advance_epoch();
        assert!(
            !FAIL_EPOCH_DIR_SYNC.with(|flag| flag.get()),
            "epoch persistence must sync the store directory"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("epoch")).unwrap(),
            "1",
            "rename must publish the new epoch before directory sync"
        );
        assert_eq!(
            store.current_epoch(),
            1,
            "memory must keep the published epoch when directory sync fails"
        );
        assert_eq!(
            returned, 0,
            "advance_epoch must not report success when directory sync fails"
        );
        store.persist().await.unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("epoch")).unwrap(),
            "1",
            "persist must not overwrite a published epoch with a stale in-memory value"
        );
        let loaded = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(loaded.current_epoch(), 1);
    }

    #[cfg(not(any(unix, windows)))]
    #[test]
    fn open_epoch_directory_refuses_unsupported_platform() {
        let dir = tempfile::tempdir().unwrap();
        let err = open_epoch_directory(dir.path())
            .expect_err("an unsupported platform must refuse directory open");
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(
            err.to_string(),
            "capability epoch directory sync is not supported on this platform"
        );
    }

    #[cfg(not(any(unix, windows)))]
    #[tokio::test]
    async fn epoch_write_refuses_unsupported_platform() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(
            store.advance_epoch(),
            0,
            "an unsupported platform must abort the epoch advance"
        );
        assert_eq!(store.current_epoch(), 0);
        assert!(
            !dir.path().join("epoch").exists(),
            "epoch must stay unpublished when directory sync is unsupported"
        );
        let err = store
            .persist()
            .await
            .expect_err("persist must refuse an unsupported directory sync");
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(
            err.to_string(),
            "capability epoch directory sync is not supported on this platform"
        );
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn persist_refuses_to_lower_a_published_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(store.advance_epoch(), 1);
        store.set_epoch(0);
        let err = store
            .persist()
            .await
            .expect_err("persist must refuse to write a lower epoch");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("must not go backwards"), "{err}");
        assert_eq!(fs::read_to_string(dir.path().join("epoch")).unwrap(), "1");
        let loaded = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(loaded.current_epoch(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn advance_epoch_refuses_epoch_tmp_fifo_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        make_fifo(&dir.path().join("epoch.tmp"));
        let epoch = expect_within_two_seconds("epoch.tmp fifo", move || store.advance_epoch());
        assert_eq!(epoch, 0, "a fifo must not accept the new epoch");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn advance_epoch_refuses_epoch_tmp_fifo_held_open() {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let fifo = dir.path().join("epoch.tmp");
        make_fifo(&fifo);
        let reader = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        assert_eq!(
            store.advance_epoch(),
            0,
            "an open fifo must not take the epoch"
        );
        assert_eq!(store.current_epoch(), 0);
        assert!(!dir.path().join("epoch").exists());
        let mut pulled = String::new();
        let _ = Read::read_to_string(&mut &reader, &mut pulled);
        assert!(pulled.is_empty(), "epoch bytes reached the fifo: {pulled}");
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn concurrent_advance_epoch_calls_keep_every_update() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            std::sync::Arc::new(CapabilityStore::with_persistence(dir.path()).await.unwrap());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let store = std::sync::Arc::clone(&store);
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store.advance_epoch()
            }));
        }
        let mut epochs = Vec::new();
        for handle in handles {
            epochs.push(handle.join().unwrap());
        }
        epochs.sort();
        assert_eq!(epochs, vec![1, 2], "each advance must land");
        assert_eq!(store.current_epoch(), 2);
        let loaded = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(loaded.current_epoch(), 2, "disk must keep both advances");
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn persist_does_not_regress_a_concurrent_advance() {
        for _ in 0..8 {
            let dir = tempfile::tempdir().unwrap();
            let store =
                std::sync::Arc::new(CapabilityStore::with_persistence(dir.path()).await.unwrap());
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let advancing = std::sync::Arc::clone(&store);
            let advance_barrier = std::sync::Arc::clone(&barrier);
            let advancer = std::thread::spawn(move || {
                advance_barrier.wait();
                advancing.advance_epoch()
            });
            let persisting = std::sync::Arc::clone(&store);
            let persist_barrier = barrier;
            let persister = std::thread::spawn(move || {
                persist_barrier.wait();
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(persisting.persist())
            });
            let advanced = advancer.join().unwrap();
            persister.join().unwrap().unwrap();
            let loaded = CapabilityStore::with_persistence(dir.path()).await.unwrap();
            assert_eq!(
                loaded.current_epoch(),
                store.current_epoch(),
                "persist must not rewrite a newer epoch"
            );
            assert_eq!(loaded.current_epoch(), advanced);
        }
    }
}
