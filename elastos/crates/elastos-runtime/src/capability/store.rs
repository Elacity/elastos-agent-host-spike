//! Capability token storage and revocation
//!
//! Manages:
//! - Global revocation epoch (for mass revocation)
//! - Per-token use counts (for use-limited tokens)
//! - Revocation list (for individual token revocation)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read, Write};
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

        if let Some(path) = &self.storage_path {
            if let Err((published, e)) = persist_epoch_file(path, new_epoch) {
                tracing::error!(
                    "CRITICAL: Epoch {new_epoch} persist failed for {} (published={published}): {e}",
                    path.join("epoch").display()
                );
                if published {
                    // Keep memory with disk; return old epoch until Unit 2 returns Result.
                    self.epoch.store(new_epoch, Ordering::SeqCst);
                }
                return new_epoch - 1;
            }
        }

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
                persist_epoch_file(path, self.current_epoch()).map_err(|(_, e)| e)?;
            }

            // Persist revoked tokens
            self.persist_revoked_tokens(&*self.revoked_tokens.write().await)?;
        }
        Ok(())
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            if let Some(epoch) = read_published_epoch(path)? {
                self.set_epoch(epoch);
            }
            if let Some(body) = read_state_file(&path.join("revoked_tokens"), "revoked_tokens")? {
                let mut revoked = self.revoked_tokens.write().await;
                let bad = || invalid("capability revoked_tokens entry is malformed");
                for line in body.lines() {
                    let s = line.trim();
                    if s.is_empty() {
                        return Err(invalid("capability revoked_tokens entry is blank"));
                    }
                    let b = hex::decode(s).map_err(|_| bad())?;
                    revoked.insert(TokenId(b.try_into().map_err(|_| bad())?));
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
            check_state_path(&revoked_path, true)?;
            check_state_path(&tmp_path, true)?;
            let directory = open_store_dir(path)?;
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
            directory.sync_all()?;
        }
        Ok(())
    }
}

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

const IS_SYMLINK: &str = "capability state path is a symlink";
const NOT_REGULAR: &str = "capability state path is not a regular file";
fn invalid(msg: impl Into<String>) -> std::io::Error {
    std::io::Error::new(ErrorKind::InvalidData, msg.into())
}
fn unreadable(e: std::io::Error) -> std::io::Error {
    invalid(format!("capability state unreadable: {e}"))
}

/// Atomically persist `epoch`; `Err((true, e))` means rename published before dir sync failed.
fn persist_epoch_file(dir: &Path, epoch: u64) -> Result<(), (bool, std::io::Error)> {
    let stage = || -> std::io::Result<fs::File> {
        let (ep, tmp) = (dir.join("epoch"), dir.join("epoch.tmp"));
        if read_published_epoch(dir)?.is_some_and(|cur| cur > epoch) {
            return Err(invalid("capability epoch must not go backwards"));
        }
        check_state_path(&tmp, false)?;
        dir_hook(dir, true)?;
        let dir_fd = open_store_dir(dir)?;
        let mut file = epoch_tmp_opts().open(&tmp)?;
        #[cfg(unix)]
        {
            let meta = file.metadata()?;
            if !meta.is_file() {
                return Err(invalid(NOT_REGULAR));
            }
            if meta.permissions().mode() & 0o777 != 0o600 {
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
        }
        write!(file, "{epoch}")?;
        file.sync_all()?;
        fs::rename(&tmp, &ep)?;
        Ok(dir_fd)
    };
    let fd = stage().map_err(|e| (false, e))?;
    let sync = dir_hook(dir, false).and_then(|()| fd.sync_all());
    sync.map_err(|e| (true, e))
}

fn read_published_epoch(dir: &Path) -> std::io::Result<Option<u64>> {
    let Some(s) = read_state_file(&dir.join("epoch"), "epoch")? else {
        return Ok(None);
    };
    let err = |_| invalid("capability epoch is malformed");
    Ok(Some(s.trim().parse().map_err(err)?))
}

#[cfg(not(test))]
fn dir_hook(_dir: &Path, _open: bool) -> std::io::Result<()> {
    Ok(())
}
#[cfg(test)]
thread_local! {
    static DIR_FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
fn dir_hook(dir: &Path, open: bool) -> std::io::Result<()> {
    let err = || Err(std::io::Error::other("dir fault"));
    match (open, DIR_FAULT.get()) {
        (true, 1) | (false, 2) => (DIR_FAULT.set(0), err()).1,
        (false, 3) => (DIR_FAULT.set(0), fs::remove_file(dir.join("epoch"))?, err()).2,
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn open_store_dir(dir: &Path) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.read(true).custom_flags(libc::O_DIRECTORY).open(dir)
}
#[cfg(windows)]
fn open_store_dir(dir: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut o = fs::OpenOptions::new();
    o.read(true).write(true).custom_flags(0x0200_0000).open(dir) // FILE_FLAG_BACKUP_SEMANTICS
}
#[cfg(not(any(unix, windows)))]
fn open_store_dir(_dir: &Path) -> std::io::Result<fs::File> {
    let msg = "capability store directory sync is not supported on this platform";
    Err(std::io::Error::new(ErrorKind::Unsupported, msg))
}

fn epoch_tmp_opts() -> fs::OpenOptions {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    o
}

fn check_state_path(path: &Path, allow_non_regular: bool) -> std::io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(invalid(IS_SYMLINK)),
        Ok(m) if !allow_non_regular && !m.is_file() => Err(invalid(NOT_REGULAR)),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(unreadable(e)),
    }
}
fn read_state_file(path: &Path, label: &str) -> std::io::Result<Option<String>> {
    if !check_state_path(path, false)? {
        return Ok(None);
    }
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = match o.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(invalid(IS_SYMLINK)),
        Err(e) => return Err(unreadable(e)),
    };
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Err(invalid(NOT_REGULAR));
    }
    let mut s = String::new();
    file.read_to_string(&mut s)
        .map_err(|e| invalid(format!("capability {label} unreadable: {e}")))?;
    Ok(Some(s))
}

impl Default for CapabilityStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind::{self, InvalidData, Other};

    fn td() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }
    async fn open(d: &Path) -> CapabilityStore {
        CapabilityStore::with_persistence(d).await.unwrap()
    }
    async fn err_is(d: &Path, k: ErrorKind, s: &str) {
        let e = CapabilityStore::with_persistence(d).await.err().unwrap();
        assert!(e.kind() == k && e.to_string().contains(s), "{e}");
    }
    fn rt<T>(f: impl std::future::Future<Output = T>) -> T {
        let mut b = tokio::runtime::Builder::new_current_thread();
        b.enable_all().build().unwrap().block_on(f)
    }
    #[cfg(any(unix, windows))]
    fn race<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
        let bar = std::sync::Barrier::new(2);
        std::thread::scope(|sc| {
            let h = sc.spawn(|| (bar.wait(), a()).1);
            let vb = (bar.wait(), b()).1;
            (h.join().unwrap(), vb)
        })
    }
    #[cfg(unix)]
    fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }
    #[cfg(unix)]
    fn timed<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || drop(tx.send(f())));
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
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
        let d = td();
        fs::write(d.path().join("epoch"), "not-a-number").unwrap();
        err_is(d.path(), InvalidData, "malformed").await;
    }

    #[tokio::test]
    async fn with_persistence_refuses_malformed_revoked_tokens() {
        let d = td();
        let p = d.path().join("revoked_tokens");
        let hex = "00112233445566778899aabbccddeeff";
        for (body, msg) in [
            ("not-valid-hex", "malformed"),
            ("aa\n", "malformed"),
            (&format!("{hex}00\n"), "malformed"),
            ("\n", "blank"),
            (&format!("{hex}\n \n"), "blank"),
        ] {
            fs::write(&p, body).unwrap();
            err_is(d.path(), InvalidData, msg).await;
        }
        let id = TokenId::from_bytes(hex::decode(hex).unwrap().try_into().unwrap());
        for (body, rev) in [("", false), (&format!("{}\n", hex.to_uppercase()), true)] {
            fs::write(&p, body).unwrap();
            assert_eq!(open(d.path()).await.is_token_revoked(&id).await, rev);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn persist_refuses_epoch_symlink_and_leaves_target() {
        use std::os::unix::fs::symlink;
        let d = td();
        let (p, out, s) = (d.path(), d.path().join("o"), open(d.path()).await);
        for (name, body, load) in [
            ("epoch", "sentinel", false),
            ("epoch.tmp", "sentinel", false),
            ("epoch", "7", true),
            ("revoked_tokens", "00112233445566778899aabbccddeeff\n", true),
        ] {
            let link = p.join(name);
            fs::write(&out, body).unwrap();
            symlink(&out, &link).unwrap();
            if load {
                err_is(p, InvalidData, "symlink").await;
            } else {
                assert!(s.persist().await.is_err() && s.advance_epoch() == 0);
                assert_eq!(s.current_epoch(), 0);
            }
            assert_eq!(fs::read_to_string(&out).unwrap(), body);
            fs::remove_file(&link).unwrap();
        }
        fs::create_dir(p.join("epoch")).unwrap();
        err_is(p, InvalidData, "not a regular file").await;
        fs::remove_dir(p.join("epoch")).unwrap();
        let (fp, fifo) = (p.to_path_buf(), p.join("epoch.tmp"));
        mkfifo(&fp.join("revoked_tokens"));
        timed(move || rt(err_is(&fp, InvalidData, "not a regular file")));
        mkfifo(&fifo);
        let mut o = fs::OpenOptions::new();
        o.read(true).custom_flags(libc::O_NONBLOCK);
        let r = o.open(&fifo).unwrap();
        assert_eq!((s.advance_epoch(), s.current_epoch()), (0, 0));
        assert!(!p.join("epoch").exists());
        assert_eq!(Read::read(&mut &r, &mut [0; 1]).unwrap_or(0), 0);
        drop(r);
        assert_eq!(timed(move || s.advance_epoch()), 0);
    }

    #[cfg(unix)]
    #[test]
    fn epoch_mode_0600() {
        let k = "ELASTOS_UMASK_CHILD";
        if std::env::var_os(k).is_none() {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            let t = "capability::store::tests::epoch_mode_0600";
            c.args(["--exact", t, "--test-threads=1"]).env(k, "1");
            let out = c.output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        unsafe { libc::umask(0o022) };
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = td();
        let tmp = d.path().join("epoch.tmp");
        drop(epoch_tmp_opts().open(&tmp).unwrap());
        assert_eq!(mode(&tmp), 0o600);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        for want in [1, 2] {
            assert_eq!(rt(open(d.path())).advance_epoch(), want);
            assert_eq!(mode(&d.path().join("epoch")), 0o600);
        }
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn advance_epoch_keeps_published_epoch_when_directory_sync_fails() {
        let (d, du, d2) = (td(), td(), td());
        let (s, su) = (open(d.path()).await, open(du.path()).await);
        DIR_FAULT.set(1);
        assert_eq!((s.advance_epoch(), DIR_FAULT.get()), (0, 0));
        DIR_FAULT.set(1);
        assert_eq!(s.persist().await.unwrap_err().kind(), Other);
        assert!(!d.path().join("epoch").exists());
        DIR_FAULT.set(2);
        assert_eq!((s.advance_epoch(), s.current_epoch()), (0, 1));
        assert_eq!(fs::read_to_string(d.path().join("epoch")).unwrap(), "1");
        s.persist().await.unwrap();
        assert_eq!(open(d.path()).await.current_epoch(), 1);
        DIR_FAULT.set(3);
        assert_eq!((su.advance_epoch(), su.current_epoch()), (0, 1));
        s.set_epoch(0);
        let e = s.persist().await.unwrap_err();
        assert!(e.kind() == InvalidData && e.to_string().contains("backwards"));
        fs::create_dir(du.path().join("revoked_tokens")).unwrap();
        assert!(su.persist().await.is_err());
        let s2 = open(d2.path()).await;
        let (a, b) = race(|| s2.advance_epoch(), || s2.advance_epoch());
        assert_eq!((a.min(b), a.max(b)), (1, 2));
        assert_eq!(open(d2.path()).await.current_epoch(), 2);
        for _ in 0..8 {
            let d3 = td();
            let s3 = open(d3.path()).await;
            let (r, adv) = race(|| rt(s3.persist()), || s3.advance_epoch());
            r.unwrap();
            assert_eq!(open(d3.path()).await.current_epoch(), adv);
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn with_persistence_refuses_epoch_symlink_on_windows() {
        let d = td();
        let out = d.path().join("o");
        fs::write(&out, "7").unwrap();
        std::os::windows::fs::symlink_file(&out, d.path().join("epoch")).unwrap();
        err_is(d.path(), InvalidData, "symlink").await;
        assert_eq!(fs::read_to_string(&out).unwrap(), "7");
    }

    #[cfg(not(any(unix, windows)))]
    #[tokio::test]
    async fn unsupported_platform_refuses_store_directory_sync() {
        let d = td();
        let (s, u) = (open(d.path()).await, ErrorKind::Unsupported);
        assert_eq!(open_store_dir(d.path()).unwrap_err().kind(), u);
        assert_eq!((s.advance_epoch(), s.current_epoch()), (0, 0));
        assert!(!d.path().join("epoch").exists());
        assert_eq!(s.persist().await.unwrap_err().kind(), u);
        assert_eq!(s.revoke_token(TokenId::new()).await.unwrap_err().kind(), u);
    }
}
