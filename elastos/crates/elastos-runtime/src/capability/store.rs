//! Capability token storage and revocation
//!
//! Manages:
//! - Global revocation epoch (for mass revocation)
//! - Per-token use counts (for use-limited tokens)
//! - Revocation list (for individual token revocation)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use super::token::TokenId;

const LOCK_WAIT: Duration = Duration::from_secs(1);
#[cfg(unix)]
const LIST_WAIT: Duration = Duration::from_secs(30);

#[cfg(all(unix, not(elastos_unsupported_os_check)))]
pub(super) fn directory(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(any(not(unix), elastos_unsupported_os_check))]
pub(super) fn directory(_: &Path) -> io::Result<fs::File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "This platform cannot safely replace the capability key or epoch.",
    ))
}

#[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
thread_local! {
    pub(super) static READ_ONLY_STAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAILED_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(all(test, unix, not(elastos_unsupported_os_check))))]
fn open_stage(path: &Path, options: &fs::OpenOptions) -> io::Result<fs::File> {
    options.open(path)
}

#[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
fn open_stage(path: &Path, options: &fs::OpenOptions) -> io::Result<fs::File> {
    let file = options.open(path)?;
    // Exercise a real write error even for a privileged test runner.
    if READ_ONLY_STAGE.replace(false) {
        return fs::File::open(path);
    }
    Ok(file)
}

pub(super) fn stage(dir: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut options = fs::File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = tempfile::Builder::new().make_in(dir, |path| open_stage(path, &options))?;
    file.as_file_mut().write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(not(all(test, unix, not(elastos_unsupported_os_check))))]
fn sync_folder(dir: &fs::File) -> io::Result<()> {
    dir.sync_all()
}

#[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
fn sync_folder(dir: &fs::File) -> io::Result<()> {
    if FAILED_SYNC.replace(false) {
        return Err(io::Error::other("the folder sync failed"));
    }
    dir.sync_all()
}

fn read_epoch(dir: &Path) -> io::Result<u64> {
    let path = dir.join("epoch");
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
        Ok(m) if !m.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a regular epoch file",
            ))
        }
        Ok(_) => {}
    }
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    // Up to 20 decimal digits and CRLF. Read one extra byte to detect overflow.
    let mut value = String::new();
    options
        .read(true)
        .open(path)?
        .take(23)
        .read_to_string(&mut value)?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid capability epoch");
    if value.len() > 22 {
        return Err(invalid());
    }
    value.trim().parse().map_err(|_| invalid())
}

pub(super) fn next_epoch(value: u64) -> io::Result<u64> {
    value.checked_add(1).ok_or_else(exhausted_epoch)
}

fn exhausted_epoch() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Capability epoch exhausted")
}

/// Capability store - manages token state
///
/// Owns the revocation epoch as an instance field (not process-global),
/// which makes it testable without `serial_test` and ready for
/// multi-runtime scenarios.
pub struct CapabilityStore {
    /// Revocation epoch — all tokens with epoch < this value are rejected.
    epoch: AtomicU64,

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

    pub(super) fn rotation_dir(&self, root: &Path) -> PathBuf {
        self.storage_path
            .clone()
            .unwrap_or_else(|| root.join("capability_store"))
    }

    pub(super) fn lock_epoch(&self, path: &Path) -> io::Result<(fs::File, u64)> {
        let dir = directory(path)?;
        lock_folder(&dir, LOCK_WAIT)?;
        Ok((dir, read_epoch(path)?.max(self.current_epoch())))
    }

    // An older process cannot save its state over a newer one, for example at
    // its shutdown after a rotation.
    fn save_epoch(&self, path: &Path, advance: bool) -> io::Result<u64> {
        let (dir, newest) = self.lock_epoch(path)?;
        if !advance && newest > self.current_epoch() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The saved permission state is newer than the state of this process. It was left as it is.",
            ));
        }
        let epoch = if advance { next_epoch(newest)? } else { newest };
        stage(path, epoch.to_string().as_bytes())?.persist(path.join("epoch"))?;
        // The file already has the new epoch. Memory follows it even if the folder
        // sync then fails, so this process refuses what the next start refuses.
        self.set_epoch(epoch);
        sync_folder(&dir)?;
        Ok(epoch)
    }

    /// Advance the epoch only after the revocation is durable.
    pub fn advance_epoch(&self) -> io::Result<u64> {
        if let Some(path) = &self.storage_path {
            return self.save_epoch(path, true);
        }
        self.epoch
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .map(|old| old + 1)
            .map_err(|_| exhausted_epoch())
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
    #[cfg(test)]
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
        self.persist_revoked_tokens(&mut revoked)
    }

    /// Check if a specific token is revoked
    pub async fn is_token_revoked(&self, token_id: &TokenId) -> bool {
        let revoked = self.revoked_tokens.read().await;
        revoked.contains(token_id)
    }

    /// Persist state to disk
    pub async fn persist(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            // Persist epoch
            self.save_epoch(path, false)?;

            // Persist revoked tokens
            self.persist_revoked_tokens(&mut *self.revoked_tokens.write().await)?;
        }
        Ok(())
    }

    /// The epoch saved in the store folder `path`, when the next start can load
    /// everything there. It reads only; a folder that is not there counts as new.
    pub fn check_saved(path: &Path) -> io::Result<u64> {
        read_saved(path).map(|(epoch, _)| epoch)
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            let (epoch, revoked) = read_saved(path)?;
            self.set_epoch(epoch);
            *self.revoked_tokens.write().await = revoked;
        }
        Ok(())
    }

    /// Persist revoked tokens to disk (atomic write via temp + rename). A
    /// revocation is never taken back, so the tokens that another store saved in
    /// the meantime stay in the list, and count here too.
    fn persist_revoked_tokens(&self, revoked: &mut HashSet<TokenId>) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            let revoked_path = path.join("revoked_tokens");
            let tmp_path = path.join("revoked_tokens.tmp");
            check_state_path(&revoked_path).and_then(|()| check_state_path(&tmp_path))?;
            #[cfg(unix)]
            let folder = open_store_dir(path)?;
            revoked.extend(read_revoked(path)?);
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut file = options.open(&tmp_path)?;
            for id in revoked.iter() {
                writeln!(file, "{}", hex::encode(id.0))?;
            }
            file.sync_all()?;
            fs::rename(&tmp_path, &revoked_path)?;
            #[cfg(not(unix))]
            let folder = fs::File::open(path)?;
            folder.sync_all()?;
        }
        Ok(())
    }
}

fn bad(path: &Path, why: impl std::fmt::Display) -> io::Error {
    let text = format!("capability {}: {why}; repair or restore", path.display());
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// The one way to read a saved store, for a start and for the check before a
/// rotation. A folder that is not there is a new store; a link in its place is refused.
fn read_saved(path: &Path) -> io::Result<(u64, HashSet<TokenId>)> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Err(bad(path, "a link or no folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, HashSet::new())),
        Err(e) => return Err(e),
    }
    let epoch = read_epoch(path).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => io::Error::new(e.kind(),
            "Invalid capability epoch. Keep Home stopped and restore the latest verified epoch for this Home."),
        _ => e,
    })?;
    Ok((epoch, read_revoked(path)?))
}

fn read_revoked(path: &Path) -> io::Result<HashSet<TokenId>> {
    let list = path.join("revoked_tokens");
    let mut revoked = HashSet::new();
    for line in read_state_file(&list)?.iter().flat_map(|body| body.lines()) {
        let line = line.trim();
        let fault = ["malformed token id", "blank line"][line.is_empty() as usize];
        revoked.insert(TokenId::from_hex(line).map_err(|_| bad(&list, fault))?);
    }
    Ok(revoked)
}

/// The store folder, locked for one save of the revocation list.
#[cfg(unix)]
fn open_store_dir(dir: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = fs::File::options();
    let dir = options
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    lock_folder(&dir, LIST_WAIT)?;
    Ok(dir)
}

/// Wait for another writer, but not for a stuck one.
fn lock_folder(dir: &fs::File, wait: Duration) -> io::Result<()> {
    let end = Instant::now() + wait;
    while let Err(busy) = dir.try_lock() {
        if !matches!(busy, fs::TryLockError::WouldBlock) || Instant::now() >= end {
            return Err(busy.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn open_regular(path: &Path, options: &mut fs::OpenOptions) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = check_state_path(path).and_then(|()| options.open(path))?;
    let regular = file.metadata()?.is_file();
    regular
        .then_some(file)
        .ok_or_else(|| bad(path, "not a regular file"))
}

fn check_state_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Err(bad(path, "is a symlink")),
        Ok(meta) if !meta.is_file() => Err(bad(path, "not a regular file")),
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(bad(path, format_args!("unreadable: {e}")))
        }
        _ => Ok(()),
    }
}

fn read_state_file(path: &Path) -> io::Result<Option<String>> {
    let unreadable = |e| bad(path, format_args!("unreadable: {e}"));
    match open_regular(path, fs::OpenOptions::new().read(true)) {
        Ok(file) => io::read_to_string(file).map(Some).map_err(unreadable),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(e),
        Err(e) => Err(unreadable(e)),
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

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn persistence_reports_a_failed_revocation_list_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        std::fs::create_dir(dir.path().join("revoked_tokens.tmp")).unwrap();
        assert!(
            store.persist().await.is_err(),
            "a failed revoke-list write must reach the caller"
        );
    }

    #[tokio::test]
    async fn startup_refuses_damaged_epoch_until_restored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("epoch");
        let open = || CapabilityStore::with_persistence(dir.path());
        assert_eq!(open().await.unwrap().current_epoch(), 0);
        for damaged in [b"".as_slice(), b"12x", &[0xff], b"18446744073709551616"] {
            fs::write(&path, damaged).unwrap();
            let error = open().await.err().expect("refuse damaged epoch");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "Invalid capability epoch. Keep Home stopped and restore the latest verified epoch for this Home.");
            assert_eq!(fs::read(&path).unwrap(), damaged);
        }
        fs::write(&path, b"42\r\n").unwrap();
        let restored = open().await.unwrap();
        assert_eq!(restored.current_epoch(), 42);
        assert!(!restored.is_epoch_valid(41));
    }

    #[test]
    fn memory_epoch_exhaustion_refuses_revocation() {
        let store = CapabilityStore::new();
        store.set_epoch(u64::MAX);
        let error = store.advance_epoch().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "Capability epoch exhausted");
        assert_eq!(store.current_epoch(), u64::MAX);
    }

    #[test]
    fn test_epoch() {
        let store = CapabilityStore::new();

        assert_eq!(store.current_epoch(), 0);

        let new_epoch = store.advance_epoch().unwrap();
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

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn test_persistence() {
        let temp_dir = tempfile::tempdir().unwrap();

        // Create store and add some state
        {
            let store = CapabilityStore::with_persistence(temp_dir.path())
                .await
                .unwrap();
            store.advance_epoch().unwrap();
            store.advance_epoch().unwrap();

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

    async fn refusal(dir: &Path) -> String {
        let opened = CapabilityStore::with_persistence(dir).await;
        opened.err().expect("refuse damaged state").to_string()
    }

    #[tokio::test]
    async fn startup_refuses_malformed_revocation_list() {
        let (dir, id) = (tempfile::tempdir().unwrap(), "aa".repeat(16));
        let list = dir.path().join("revoked_tokens");
        for (body, fault) in [
            ("not-valid-hex".into(), "malformed"),
            ("aa\n".into(), "malformed"),
            ("\n".into(), "blank line"),
            (format!("{id}00\n"), "malformed"),
            (format!("{id}\n \n"), "blank line"),
        ] {
            fs::write(&list, body).unwrap();
            let text = refusal(dir.path()).await;
            assert!(text.contains(&format!("revoked_tokens: {fault}")), "{text}");
        }
        for (body, revoked) in [(String::new(), false), (id.to_uppercase(), true)] {
            fs::write(&list, body).unwrap();
            let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
            assert_eq!(store.is_token_revoked(&TokenId([0xaa; 16])).await, revoked);
        }
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn state_links_and_folders_are_refused_and_left_alone() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let store = CapabilityStore::with_persistence(path).await.unwrap();
        let target = path.join("target");
        fs::write(&target, "7").unwrap();
        for name in ["epoch", "revoked_tokens"] {
            let state = path.join(name);
            symlink(&target, &state).unwrap();
            let text = refusal(path).await;
            assert!(
                text.contains("symlink") || text.contains("regular"),
                "{text}"
            );
            assert!(store.persist().await.is_err(), "{name}");
            assert_eq!(fs::read(&target).unwrap(), b"7");
            fs::remove_file(&state).unwrap();
            fs::create_dir(&state).unwrap();
            assert!(refusal(path).await.contains("regular"));
            fs::remove_dir(&state).unwrap();
        }
        let linked = path.join("linked store");
        symlink(path, &linked).unwrap();
        assert!(refusal(&linked).await.contains("a link or no folder"));
        let staged = path.join("revoked_tokens.tmp");
        symlink(&target, &staged).unwrap();
        let error = store.revoke_token(TokenId::new()).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("revoked_tokens.tmp: is a symlink"));
        assert_eq!(fs::read(&target).unwrap(), b"7");
    }

    /// Opening a pipe must refuse at once, with no writer on the other end. It runs
    /// in a process of its own, so that an open which waits ends this test in time.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn a_state_pipe_is_refused_at_once() {
        const CHILD: &str = "ELASTOS_STORE_PIPE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let test = "capability::store::tests::a_state_pipe_is_refused_at_once";
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env(CHILD, "1")
                .spawn()
                .unwrap();
            let end = Instant::now() + Duration::from_secs(15);
            let ended = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break Some(status);
                }
                if Instant::now() >= end {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    break None;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            return assert!(ended.is_some_and(|status| status.success()), "{ended:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        for name in ["epoch", "revoked_tokens"] {
            let state = dir.path().join(name);
            let pipe = std::ffi::CString::new(state.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: the path is a live, NUL-terminated string.
            assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
            assert!(refusal(dir.path()).await.contains("regular"));
            fs::remove_file(&state).unwrap();
        }
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn an_epoch_on_disk_counts_in_memory_when_the_folder_sync_fails() {
        let dir = tempfile::tempdir().unwrap();
        let open = || CapabilityStore::with_persistence(dir.path());
        let store = open().await.unwrap();
        FAILED_SYNC.set(true);
        assert!(store.advance_epoch().is_err());
        assert_eq!(fs::read(dir.path().join("epoch")).unwrap(), b"1");
        assert_eq!(store.current_epoch(), 1);
        assert!(!store.is_epoch_valid(0));
        // A later save keeps the epoch, and a retry moves on from it.
        store.persist().await.unwrap();
        assert_eq!(open().await.unwrap().current_epoch(), 1);
        assert_eq!(store.advance_epoch().unwrap(), 2);
    }

    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn separate_stores_only_move_the_epoch_forward() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let open = || CapabilityStore::with_persistence(path);
        let (first, second) = (open().await.unwrap(), open().await.unwrap());
        assert_eq!(first.advance_epoch().unwrap(), 1);
        assert_eq!(second.advance_epoch().unwrap(), 2);
        let (one, two) = (TokenId([1; 16]), TokenId([2; 16]));
        second.revoke_token(two).await.unwrap();
        // The older store cannot save its epoch or its list over the newer ones.
        let saved = || ["epoch", "revoked_tokens"].map(|name| fs::read(path.join(name)).unwrap());
        let before = saved();
        let error = first.persist().await.unwrap_err();
        assert!(error.to_string().contains("newer"), "{error}");
        assert_eq!(saved(), before);
        // Its own new revocation is added to the newer list.
        first.revoke_token(one).await.unwrap();
        assert!(first.is_token_revoked(&two).await);
        let reopened = open().await.unwrap();
        assert_eq!(reopened.current_epoch(), 2);
        assert!(reopened.is_token_revoked(&one).await);
        assert!(reopened.is_token_revoked(&two).await);
        // So does a full save of a store with the same epoch and a shorter list.
        second.persist().await.unwrap();
        assert!(open().await.unwrap().is_token_revoked(&one).await);
        // A list that cannot be read is not written over.
        fs::write(path.join("revoked_tokens"), "damaged").unwrap();
        assert!(second.revoke_token(TokenId([3; 16])).await.is_err());
        assert_eq!(fs::read(path.join("revoked_tokens")).unwrap(), b"damaged");
        fs::remove_file(path.join("revoked_tokens")).unwrap();
        assert_eq!(
            fs::metadata(path.join("epoch")).unwrap().mode() & 0o777,
            0o600
        );
        // Another writer that holds the folder is waited for: nothing is saved until it is done.
        let held = open_store_dir(path).unwrap();
        let writer = std::thread::spawn(move || first.advance_epoch());
        std::thread::sleep(Duration::from_millis(120));
        assert!(!writer.is_finished(), "the epoch was saved past the lock");
        assert_eq!(open().await.unwrap().current_epoch(), 2);
        drop(held);
        assert_eq!(writer.join().unwrap().unwrap(), 3);
        assert_eq!(open().await.unwrap().current_epoch(), 3);
    }
}
