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

/// How often each limited token was used, and whether that was its last use.
type UseCounts = HashMap<TokenId, (u32, bool)>;

/// Why a use of a limited token was not counted. Nothing may follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TryUseFailure {
    Revoked,
    LimitExceeded(u32),
    PersistenceFailed(String),
}

/// The most a saved list may hold. ElastOS 2.1 has the same limit and does not
/// start with a longer one.
const MAX_LIST_BYTES: u64 = 16 * 1024 * 1024;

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

    /// Per-token use counts. Locked after `revoked_tokens`.
    use_counts: RwLock<UseCounts>,

    /// Individually revoked token IDs. A token with no use left is not one of
    /// them, though the saved list names it too.
    pub(super) revoked_tokens: RwLock<HashSet<TokenId>>,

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
        // Create directory if needed
        fs::create_dir_all(&path)?;

        let store = Self {
            storage_path: Some(path.as_ref().to_path_buf()),
            ..Self::new()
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
        if advance {
            self.begin_lists_anew(path, dir);
        }
        Ok(epoch)
    }

    /// After a revoke-all every token in the lists is refused by its epoch, so the
    /// lists begin anew. The folder stays locked from the new epoch on, and a use
    /// or a revocation of this process holds a list: nothing of the new epoch goes.
    /// The old lines do no harm, so a failure does not undo the revoke-all.
    fn begin_lists_anew(&self, path: &Path, _dir: fs::File) {
        let lists = (self.revoked_tokens.try_write(), self.use_counts.try_write());
        let (Ok(mut revoked), Ok(mut counts)) = lists else {
            return;
        };
        let folder = SavedLists {
            path,
            #[cfg(unix)]
            dir: _dir,
        };
        let cleared = folder
            .persist_revoked_tokens(&HashSet::new(), &UseCounts::new())
            .and_then(|()| folder.persist_use_counts(&UseCounts::new()));
        match cleared {
            Ok(()) => (*revoked, *counts) = Default::default(),
            Err(error) => tracing::warn!(%error, "the lists of ended permissions were not cleared"),
        }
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
        counts.get(token_id).map_or(0, |(used, _)| *used)
    }

    /// Increment the use count for a token
    ///
    /// Returns the new use count.
    #[cfg(test)]
    pub async fn increment_use_count(&self, token_id: &TokenId) -> u32 {
        let mut counts = self.use_counts.write().await;
        let (used, _) = counts.entry(*token_id).or_default();
        *used += 1;
        *used
    }

    /// Check if a token has exceeded its use limit
    pub async fn has_exceeded_uses(&self, token_id: &TokenId, max_uses: u32) -> bool {
        self.get_use_count(token_id).await >= max_uses
    }

    /// Atomically check-and-increment: a use counts only when its count is
    /// saved, so a token has no more uses after a restart than before it.
    ///
    /// The last use goes into the saved revocation list first. A Home of an
    /// older version reads only that list, and a stop between the two saves
    /// then leaves the token without a use, never with one more.
    pub(crate) async fn try_use_token_durable(
        &self,
        token_id: &TokenId,
        max_uses: u32,
    ) -> Result<u32, TryUseFailure> {
        let failed = |error: io::Error| {
            tracing::warn!(%error, "the use of a limited permission could not be saved and is refused");
            TryUseFailure::PersistenceFailed(error.to_string())
        };
        let left = |counts: &UseCounts| match counts.get(token_id).map_or(0, |(used, _)| *used) {
            used if used >= max_uses => Err(TryUseFailure::LimitExceeded(used)),
            used => Ok(used),
        };
        let mut revoked = self.revoked_tokens.write().await;
        let mut counts = self.use_counts.write().await;
        left(&counts)?;
        let epoch = self.current_epoch();
        let folder = self.open_lists(&mut revoked, &mut counts).map_err(failed)?;
        // Another store revoked all: the token was looked at before that.
        if self.current_epoch() != epoch {
            return Err(TryUseFailure::Revoked);
        }
        let used = left(&counts)?;
        // Also one that was revoked, here or by another store, a moment ago.
        if revoked.contains(token_id) {
            return Err(TryUseFailure::Revoked);
        }
        let last = used + 1 >= max_uses;
        counts.insert(*token_id, (used + 1, last));
        if let Some(folder) = folder {
            let listed = match last {
                true => folder.persist_revoked_tokens(&revoked, &counts),
                false => Ok(()),
            };
            let kept = last && listed.is_ok();
            if let Err(error) = listed.and_then(|()| folder.persist_use_counts(&counts)) {
                // The list has the last use by now, so it stays used here too.
                if !kept {
                    counts.insert(*token_id, (used, false));
                }
                return Err(failed(error));
            }
        }
        Ok(used + 1)
    }

    /// Revoke a specific token
    pub async fn revoke_token(&self, token_id: TokenId) -> std::io::Result<()> {
        let mut revoked = self.revoked_tokens.write().await;
        let mut counts = self.use_counts.write().await;
        // Serialize the snapshot and its replacement under the same lock.
        // An I/O error still leaves the token revoked in this process.
        let folder = self.open_lists(&mut revoked, &mut counts);
        revoked.insert(token_id);
        match folder? {
            Some(folder) => folder.persist_revoked_tokens(&revoked, &counts),
            None => Ok(()),
        }
    }

    /// Check if a specific token is revoked
    pub async fn is_token_revoked(&self, token_id: &TokenId) -> bool {
        self.revoked_tokens.read().await.contains(token_id)
    }

    /// Persist state to disk
    pub async fn persist(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            // Persist epoch
            self.save_epoch(path, false)?;

            // Persist revoked tokens and use counts
            let mut revoked = self.revoked_tokens.write().await;
            let mut counts = self.use_counts.write().await;
            if let Some(folder) = self.open_lists(&mut revoked, &mut counts)? {
                folder.persist_revoked_tokens(&revoked, &counts)?;
                folder.persist_use_counts(&counts)?;
            }
        }
        Ok(())
    }

    /// The epoch saved in the store folder `path`, when the next start can load
    /// everything there. It reads only; a folder that is not there counts as new.
    pub fn check_saved(path: &Path) -> io::Result<u64> {
        read_saved(path).map(|(epoch, _, _)| epoch)
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            let (epoch, revoked, counts) = read_saved(path)?;
            self.set_epoch(epoch);
            *self.revoked_tokens.write().await = revoked;
            *self.use_counts.write().await = counts;
        }
        Ok(())
    }

    /// The saved lists, held for one save; `None` for a store in memory. What
    /// another store saved in the meantime is never taken back, so it stays in
    /// the lists, and counts here too.
    fn open_lists(
        &self,
        revoked: &mut HashSet<TokenId>,
        counts: &mut UseCounts,
    ) -> io::Result<Option<SavedLists<'_>>> {
        let Some(path) = &self.storage_path else {
            return Ok(None);
        };
        let folder = SavedLists {
            path,
            #[cfg(unix)]
            dir: open_store_dir(path)?,
        };
        // Another store revoked all: what is known here of before has ended with it.
        let saved = read_epoch(path)?;
        if self.epoch.fetch_max(saved, Ordering::SeqCst) < saved {
            (*revoked, *counts) = Default::default();
        }
        read_lists(path, revoked, counts)?;
        Ok(Some(folder))
    }
}

/// The store folder, locked while its lists are read and replaced.
struct SavedLists<'a> {
    path: &'a Path,
    #[cfg(unix)]
    dir: fs::File,
}

impl SavedLists<'_> {
    /// The revoked tokens, and those with no use left: one ID in hex per line.
    fn persist_revoked_tokens(
        &self,
        revoked: &HashSet<TokenId>,
        counts: &UseCounts,
    ) -> io::Result<()> {
        let spent = counts.iter().filter(|(_, (_, last))| *last);
        let spent = spent.map(|(id, _)| id).filter(|id| !revoked.contains(id));
        let ids = revoked.iter().chain(spent);
        let lines = ids.map(|id| hex::encode(id.0) + "\n");
        self.replace("revoked_tokens", lines.collect())
    }

    /// One line for each counted token: its ID in hex, its uses, and 1 after
    /// the last one, with a colon between them.
    fn persist_use_counts(&self, counts: &UseCounts) -> io::Result<()> {
        let used = counts.iter().filter(|(_, (used, _))| *used > 0);
        let line = |(id, (used, last)): (&TokenId, &(u32, bool))| {
            format!("{}:{used}:{}\n", hex::encode(id.0), u8::from(*last))
        };
        self.replace("use_counts", used.map(line).collect())
    }

    /// Atomic write via temp + rename.
    fn replace(&self, name: &str, body: String) -> io::Result<()> {
        let path = self.path.join(name);
        if body.len() as u64 > MAX_LIST_BYTES {
            return Err(bad(&path, "too long"));
        }
        let tmp_path = self.path.join(format!("{name}.tmp"));
        check_state_path(&path).and_then(|()| check_state_path(&tmp_path))?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&tmp_path)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp_path, &path)?;
        #[cfg(unix)]
        let dir = &self.dir;
        #[cfg(not(unix))]
        let dir = fs::File::open(self.path)?;
        dir.sync_all()
    }
}

fn bad(path: &Path, why: impl std::fmt::Display) -> io::Error {
    let text = format!("capability {}: {why}; repair or restore", path.display());
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// The one way to read a saved store, for a start and for the check before a
/// rotation. A folder that is not there is a new store; a link in its place is refused.
fn read_saved(path: &Path) -> io::Result<(u64, HashSet<TokenId>, UseCounts)> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Err(bad(path, "a link or no folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e),
    }
    let epoch = read_epoch(path).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => io::Error::new(e.kind(),
            "Invalid capability epoch. Keep Home stopped and restore the latest verified epoch for this Home."),
        _ => e,
    })?;
    let (mut revoked, mut counts) = Default::default();
    read_lists(path, &mut revoked, &mut counts)?;
    Ok((epoch, revoked, counts))
}

/// Adds the saved lists to `revoked` and `counts`. The higher count is the
/// newer one. A token with no use left is told as that, not as revoked.
fn read_lists(
    path: &Path,
    revoked: &mut HashSet<TokenId>,
    counts: &mut UseCounts,
) -> io::Result<()> {
    let list = path.join("use_counts");
    for line in read_state_file(&list)?.iter().flat_map(|body| body.lines()) {
        let (id, used, last) = read_use(line).ok_or_else(|| bad(&list, "malformed use count"))?;
        let known = counts.entry(id).or_default();
        *known = (known.0.max(used), known.1 || last);
    }
    let list = path.join("revoked_tokens");
    for line in read_state_file(&list)?.iter().flat_map(|body| body.lines()) {
        let line = line.trim();
        let fault = ["malformed token id", "blank line"][line.is_empty() as usize];
        let id = TokenId::from_hex(line).map_err(|_| bad(&list, fault))?;
        if !counts.get(&id).is_some_and(|(_, last)| *last) {
            revoked.insert(id);
        }
    }
    Ok(())
}

fn read_use(line: &str) -> Option<(TokenId, u32, bool)> {
    let mut parts = line.trim().splitn(3, ':');
    let id = TokenId::from_hex(parts.next()?).ok()?;
    let used = parts.next()?.parse().ok()?;
    match parts.next() {
        Some("1") => Some((id, used, true)),
        Some("0") | None => Some((id, used, false)),
        Some(_) => None,
    }
}

/// The store folder, locked for one save of its lists.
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
        Ok(file) if file.metadata()?.len() > MAX_LIST_BYTES => Err(bad(path, "too long")),
        Ok(file) => io::read_to_string(file.take(MAX_LIST_BYTES))
            .map(Some)
            .map_err(unreadable),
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
    async fn test_use_counts_persist_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let open = || CapabilityStore::with_persistence(dir.path());
        let (once, twice) = (TokenId([7; 16]), TokenId([8; 16]));
        let store = open().await.unwrap();
        assert_eq!(store.try_use_token_durable(&once, 1).await, Ok(1));
        assert_eq!(store.try_use_token_durable(&twice, 2).await, Ok(1));
        let over = |used| Err(TryUseFailure::LimitExceeded(used));
        assert_eq!(store.try_use_token_durable(&once, 1).await, over(1));

        let reloaded = open().await.unwrap();
        assert_eq!(reloaded.get_use_count(&once).await, 1);
        assert!(reloaded.has_exceeded_uses(&once, 1).await);
        // It is used up, and nobody took it back.
        assert!(!reloaded.is_token_revoked(&once).await);
        assert_eq!(reloaded.try_use_token_durable(&once, 1).await, over(1));
        assert_eq!(reloaded.try_use_token_durable(&twice, 2).await, Ok(2));
        assert_eq!(reloaded.try_use_token_durable(&twice, 2).await, over(2));
        assert_eq!(
            open().await.unwrap().try_use_token_durable(&twice, 2).await,
            over(2)
        );
    }

    /// The saved form is also the one of the 2.1 line. A Home of an older version
    /// reads only the revocation list, so a token with no use left is in it.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn saved_use_counts_have_one_form_and_the_last_use_is_listed_for_an_older_home() {
        let dir = tempfile::tempdir().unwrap();
        let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        let (once, twice) = (TokenId([0x0b; 16]), TokenId([0x0c; 16]));
        let (once_hex, twice_hex) = ("0b".repeat(16), "0c".repeat(16));
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        store.try_use_token_durable(&twice, 2).await.unwrap();
        assert_eq!(read("use_counts"), format!("{twice_hex}:1:0\n"));
        assert!(!dir.path().join("revoked_tokens").exists());
        store.try_use_token_durable(&once, 1).await.unwrap();
        assert_eq!(read("revoked_tokens"), format!("{once_hex}\n"));
        assert!(read("use_counts").contains(&format!("{once_hex}:1:1\n")));
        // A later save, also one by a store that opened it, keeps both.
        store.persist().await.unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        store.revoke_token(TokenId([0x0d; 16])).await.unwrap();
        assert!(read("revoked_tokens").contains(&once_hex));
        assert!(!store.is_token_revoked(&once).await);
        // The mark of the last use may be missing.
        fs::write(
            dir.path().join("use_counts"),
            format!("{twice_hex}:1\n{once_hex}:1:1\n"),
        )
        .unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert_eq!(store.get_use_count(&twice).await, 1);
        assert_eq!(store.get_use_count(&once).await, 1);
    }

    #[tokio::test]
    async fn startup_refuses_malformed_use_counts() {
        let (dir, id) = (tempfile::tempdir().unwrap(), "aa".repeat(16));
        for body in [
            "\n".into(),
            id.clone(),
            format!("{id}00:1:0"),
            format!("{id}:x:0"),
            format!("{id}:4294967296:0"),
            format!("{id}:-1:0"),
            format!("{id}:1:2"),
            format!("{id}:1:0:0"),
        ] {
            fs::write(dir.path().join("use_counts"), &body).unwrap();
            let text = refusal(dir.path()).await;
            assert!(
                text.contains("use_counts: malformed use count"),
                "{body} {text}"
            );
            assert!(CapabilityStore::check_saved(dir.path()).is_err());
        }
    }

    /// A folder in the place of a file being written makes that one save fail.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn test_try_use_token_fails_closed_when_use_counts_target_is_directory() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("use_counts.tmp");
        let refused = |answer| matches!(answer, Err(TryUseFailure::PersistenceFailed(_)));
        let (once, twice) = (TokenId([9; 16]), TokenId([10; 16]));
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        fs::create_dir(&blocked).unwrap();
        // A use that could not be counted is refused, and it can be tried again.
        assert!(refused(store.try_use_token_durable(&twice, 2).await));
        assert_eq!(store.get_use_count(&twice).await, 0);
        // The last use is in the revocation list first, so it stays used.
        assert!(refused(store.try_use_token_durable(&once, 1).await));
        let list = fs::read_to_string(dir.path().join("revoked_tokens")).unwrap();
        assert_eq!(list, format!("{}\n", "09".repeat(16)));
        assert_eq!(
            store.try_use_token_durable(&once, 1).await,
            Err(TryUseFailure::LimitExceeded(1))
        );
        let reloaded = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        assert!(reloaded.is_token_revoked(&once).await);

        // Without that list the last use is not counted either.
        fs::remove_dir(&blocked).unwrap();
        let blocked = dir.path().join("revoked_tokens.tmp");
        fs::create_dir(&blocked).unwrap();
        let other = TokenId([11; 16]);
        assert!(refused(store.try_use_token_durable(&other, 1).await));
        assert_eq!(store.get_use_count(&other).await, 0);
        fs::remove_dir(&blocked).unwrap();
        assert_eq!(store.try_use_token_durable(&other, 1).await, Ok(1));
        assert_eq!(store.try_use_token_durable(&twice, 2).await, Ok(1));
    }

    /// Two processes can have one store open. Each counts what the other saved.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn separate_stores_count_the_uses_of_one_token_together() {
        let dir = tempfile::tempdir().unwrap();
        let open = || CapabilityStore::with_persistence(dir.path());
        let (first, second) = (open().await.unwrap(), open().await.unwrap());
        let (token, other) = (TokenId([3; 16]), TokenId([4; 16]));
        assert_eq!(first.try_use_token_durable(&token, 2).await, Ok(1));
        assert_eq!(second.try_use_token_durable(&other, 5).await, Ok(1));
        assert_eq!(second.try_use_token_durable(&token, 2).await, Ok(2));
        assert_eq!(
            first.try_use_token_durable(&token, 2).await,
            Err(TryUseFailure::LimitExceeded(2))
        );
        first.persist().await.unwrap();
        let reloaded = open().await.unwrap();
        assert_eq!(reloaded.get_use_count(&token).await, 2);
        assert_eq!(reloaded.get_use_count(&other).await, 1);
    }

    /// A right that was taken back is not used once more, whoever took it back.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn a_use_is_refused_once_any_store_has_saved_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let open = || CapabilityStore::with_persistence(dir.path());
        let (first, second) = (open().await.unwrap(), open().await.unwrap());
        let ended = Err(TryUseFailure::Revoked);
        let (revoked, spent) = (TokenId([5; 16]), TokenId([6; 16]));
        second.revoke_token(revoked).await.unwrap();
        assert!(!first.is_token_revoked(&revoked).await);
        assert_eq!(first.try_use_token_durable(&revoked, 2).await, ended);
        assert_eq!(first.get_use_count(&revoked).await, 0);

        // The other store stopped between the two saves of a last use.
        let blocked = dir.path().join("use_counts.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(second.try_use_token_durable(&spent, 1).await.is_err());
        fs::remove_dir(&blocked).unwrap();
        assert_eq!(first.try_use_token_durable(&spent, 1).await, ended);

        // A store in memory has the same rule.
        let memory = CapabilityStore::new();
        memory.revoke_token(revoked).await.unwrap();
        assert_eq!(memory.try_use_token_durable(&revoked, 2).await, ended);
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
        for name in ["epoch", "revoked_tokens", "use_counts"] {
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
        for name in ["epoch", "revoked_tokens", "use_counts"] {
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

    /// As in ElastOS 2.1, which does not start with a longer list.
    #[tokio::test]
    async fn a_list_takes_no_more_than_2_1_reads_and_a_revoke_all_makes_room() {
        let dir = tempfile::tempdir().unwrap();
        let (list, line) = (dir.path().join("revoked_tokens"), 33);
        let full = MAX_LIST_BYTES as usize / line;
        let id = |n: usize| TokenId::from_bytes((n as u128).to_be_bytes());
        let body: String = (0..full).map(|n| hex::encode(id(n).0) + "\n").collect();
        fs::write(&list, &body).unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let error = store.revoke_token(id(full)).await.unwrap_err();
        assert!(error.to_string().contains("too long"), "{error}");
        // It is not saved, so this process refuses the token for as long as it runs.
        assert!(store.is_token_revoked(&id(full)).await);
        assert_eq!(fs::metadata(&list).unwrap().len(), body.len() as u64);

        assert_eq!(store.advance_epoch().unwrap(), 1);
        assert_eq!(fs::read(&list).unwrap(), b"");
        store.revoke_token(id(full)).await.unwrap();
        assert_eq!(
            fs::read_to_string(&list).unwrap(),
            hex::encode(id(full).0) + "\n"
        );

        for name in ["revoked_tokens", "use_counts"] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(name), body.clone() + &hex::encode([7; 16])).unwrap();
            let said = refusal(dir.path()).await;
            assert!(said.contains("too long"), "{name}: {said}");
        }
    }

    /// The lines of ended tokens go, and nothing of a token that came after.
    #[tokio::test]
    async fn a_revoke_all_clears_the_lists_and_counts_in_every_store() {
        let dir = tempfile::tempdir().unwrap();
        let (revoked, used) = (TokenId::from_bytes([1; 16]), TokenId::from_bytes([2; 16]));
        let first = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let second = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        first.revoke_token(revoked).await.unwrap();
        assert_eq!(first.try_use_token_durable(&used, 3).await, Ok(1));
        assert_eq!(first.advance_epoch().unwrap(), 1);
        for name in ["revoked_tokens", "use_counts"] {
            assert_eq!(fs::read(dir.path().join(name)).unwrap(), b"", "{name}");
        }
        assert!(!first.is_token_revoked(&revoked).await);
        assert_eq!(first.get_use_count(&used).await, 0);

        // The other store looked at its token before the revoke-all.
        assert_eq!(
            second.try_use_token_durable(&used, 3).await,
            Err(TryUseFailure::Revoked)
        );
        assert!(!second.is_epoch_valid(0));
        assert_eq!(fs::read(dir.path().join("use_counts")).unwrap(), b"");
        // What it counts from now on is a token of the new epoch.
        assert_eq!(second.try_use_token_durable(&used, 3).await, Ok(1));
        assert_eq!(first.try_use_token_durable(&used, 3).await, Ok(2));
    }

    /// A store that knew ended tokens brings none of their lines back after another
    /// store has revoked all, and has the room that this made.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn a_store_forgets_what_another_store_has_ended_with_a_revoke_all() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("revoked_tokens");
        let id = |n: usize| TokenId::from_bytes((n as u128).to_be_bytes());
        let full = MAX_LIST_BYTES as usize / 33;
        let body: String = (0..full).map(|n| hex::encode(id(n).0) + "\n").collect();
        fs::write(&list, &body).unwrap();
        let used = TokenId([0xbb; 16]);
        fs::write(
            dir.path().join("use_counts"),
            format!("{}:1:0\n", hex::encode(used.0)),
        )
        .unwrap();
        let open = || CapabilityStore::with_persistence(dir.path());
        let (first, second, third) = (
            open().await.unwrap(),
            open().await.unwrap(),
            open().await.unwrap(),
        );
        assert_eq!(first.advance_epoch().unwrap(), 1);

        // A token of the new epoch is taken back, and only that one is written.
        let later = id(full);
        second.revoke_token(later).await.unwrap();
        assert!(second.is_token_revoked(&later).await);
        assert_eq!(
            fs::read_to_string(&list).unwrap(),
            hex::encode(later.0) + "\n"
        );
        assert!(!second.is_token_revoked(&id(0)).await);
        // The same for a use: the first one tells that all was revoked.
        let refused = third.try_use_token_durable(&used, 3).await;
        assert_eq!(refused, Err(TryUseFailure::Revoked));
        assert_eq!(
            third.try_use_token_durable(&TokenId([0xcc; 16]), 3).await,
            Ok(1)
        );
        let counts = fs::read_to_string(dir.path().join("use_counts")).unwrap();
        assert_eq!(counts, format!("{}:1:0\n", "cc".repeat(16)));
        assert!(third.is_token_revoked(&later).await);

        // One that could not be saved because the new list cannot be read is refused here.
        let fourth = open().await.unwrap();
        assert_eq!(first.advance_epoch().unwrap(), 2);
        fs::write(&list, "damaged").unwrap();
        assert!(fourth.revoke_token(id(7)).await.is_err());
        assert!(fourth.is_token_revoked(&id(7)).await);
        fs::remove_file(&list).unwrap();
        fourth.revoke_token(id(8)).await.unwrap();
        assert!(open().await.unwrap().is_token_revoked(&id(7)).await);
    }

    /// The lists cannot be cleared, and a use that is being counted keeps them:
    /// the revoke-all counts all the same.
    #[tokio::test]
    async fn a_revoke_all_counts_when_the_lists_stay() {
        let dir = tempfile::tempdir().unwrap();
        let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
        let id = TokenId::from_bytes([3; 16]);
        store.revoke_token(id).await.unwrap();
        fs::create_dir(dir.path().join("revoked_tokens.tmp")).unwrap();
        assert_eq!(store.advance_epoch().unwrap(), 1);
        assert!(store.is_token_revoked(&id).await);
        fs::remove_dir(dir.path().join("revoked_tokens.tmp")).unwrap();
        let counting = store.use_counts.write().await;
        assert_eq!(store.advance_epoch().unwrap(), 2);
        drop(counting);
        assert!(store.is_token_revoked(&id).await);
        assert_eq!(store.advance_epoch().unwrap(), 3);
        assert!(!store.is_token_revoked(&id).await);
    }

    /// 2.1 also writes `state_epoch`. This version neither needs nor changes it:
    /// an older one there makes 2.1 keep every line, also after the way back.
    #[tokio::test]
    async fn a_store_of_2_1_keeps_its_uses_and_revocations() {
        let dir = tempfile::tempdir().unwrap();
        let (revoked, counted, spent) = ([41; 16], [42; 16], [43; 16]);
        for (name, body) in [
            ("epoch", "2".into()),
            ("state_epoch", "1".into()),
            (
                "revoked_tokens",
                format!("{}\n{}\n", hex::encode(revoked), hex::encode(spent)),
            ),
            (
                "use_counts",
                format!("{}:1:0\n{}:2:1\n", hex::encode(counted), hex::encode(spent)),
            ),
        ] {
            fs::write(dir.path().join(name), body).unwrap();
        }
        for _ in 0..2 {
            let store = CapabilityStore::with_persistence(dir.path()).await.unwrap();
            assert_eq!(store.current_epoch(), 2);
            assert!(store.is_token_revoked(&TokenId(revoked)).await);
            assert!(!store.is_token_revoked(&TokenId(spent)).await);
            assert_eq!(store.get_use_count(&TokenId(counted)).await, 1);
            assert_eq!(
                store.try_use_token_durable(&TokenId(spent), 2).await,
                Err(TryUseFailure::LimitExceeded(2))
            );
            store.persist().await.unwrap();
        }
        let left = fs::read_to_string(dir.path().join("state_epoch")).unwrap();
        assert_eq!(left, "1");
    }
}
