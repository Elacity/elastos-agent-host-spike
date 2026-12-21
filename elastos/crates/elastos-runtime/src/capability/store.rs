//! Capability token storage and revocation
//!
//! Manages:
//! - Global revocation epoch (for mass revocation)
//! - Per-token use counts (for use-limited tokens)
//! - Revocation list (for individual token revocation)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Error, ErrorKind, Result as IoResult, Write};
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
            storage_path: Some(path.clone()),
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

    /// Advance the epoch (mass revocation)
    ///
    /// All tokens with epoch < new_epoch will be rejected.
    /// Persists BEFORE updating in-memory to prevent crash-revive:
    /// if the process dies after persist but before in-memory update,
    /// the next startup loads the higher epoch and tokens stay revoked.
    pub fn advance_epoch(&self) -> u64 {
        let _g = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let next = match &self.storage_path {
            Some(p) => write_epoch(p, self.current_epoch(), true),
            None => Ok(self.current_epoch().saturating_add(1)),
        };
        match next {
            Ok(n) => (self.epoch.store(n, Ordering::SeqCst), n).1,
            Err((p, e)) => {
                tracing::error!("CRITICAL: epoch advance failed: {e}");
                self.epoch.swap(p, Ordering::SeqCst)
            }
        }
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
            let g = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
            write_epoch(path, self.current_epoch(), false).map_err(|(_, e)| e)?;
            drop(g);

            // Persist revoked tokens
            self.persist_revoked_tokens(&*self.revoked_tokens.write().await)?;
        }
        Ok(())
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            self.set_epoch(read_published_epoch(path)?);
            if let Some(body) = read_state_file(&path.join("revoked_tokens"))? {
                let mut revoked = self.revoked_tokens.write().await;
                for s in body.lines().map(str::trim) {
                    let e = if s.is_empty() { "blank" } else { "malformed" };
                    let a = hex::decode(s).ok().and_then(|v| v.try_into().ok());
                    revoked.insert(TokenId(a.ok_or_else(|| invalid(format!("revoked {e}")))?));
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
            check_state_path(&revoked_path).and_then(|()| check_state_path(&tmp_path))?;
            let directory = open_store_dir(path)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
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
#[cfg(windows)]
static WIN_EPOCH_LOCK: Mutex<()> = Mutex::new(());
fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}
fn regular(ok: bool) -> IoResult<()> {
    let e = || invalid("capability state path is not a regular file");
    ok.then_some(()).ok_or_else(e)
}
/// Lock order: epoch_lock -> dir_fd.lock() (Unix) / WIN_EPOCH_LOCK (Windows).
fn write_epoch(dir: &Path, cur: u64, adv: bool) -> Result<u64, (u64, Error)> {
    #[cfg(windows)]
    let _wg = WIN_EPOCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut k, tmp) = (cur, dir.join("epoch.tmp"));
    let mut stage = || -> IoResult<(fs::File, u64)> {
        let fd = open_store_dir(dir)?;
        k = cur.max(read_published_epoch(dir)?);
        let next = match (adv, k.checked_add(1)) {
            (true, Some(n)) => n,
            (true, None) => return Err(invalid("capability epoch overflow")),
            (false, _) if k > cur => return Err(invalid("epoch must not go backwards")),
            (false, _) => cur,
        };
        let mut o = fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        o.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let mut f = check_state_path(&tmp).and_then(|()| o.open(&tmp))?;
        regular(f.metadata()?.is_file())?;
        #[cfg(unix)]
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        write!(f, "{next}").and_then(|()| f.sync_all())?;
        fs::rename(&tmp, dir.join("epoch")).map(|()| (fd, next))
    };
    let (fd, next) = stage().map_err(|e| (k, e))?;
    fd.sync_all().map(|()| next).map_err(|e| (next, e))
}
fn read_published_epoch(dir: &Path) -> IoResult<u64> {
    let e = |_| invalid("capability epoch is malformed");
    read_state_file(&dir.join("epoch"))?.map_or(Ok(0), |s| s.trim().parse().map_err(e))
}
#[cfg(unix)]
fn open_store_dir(dir: &Path) -> IoResult<fs::File> {
    let mut o = fs::OpenOptions::new();
    let f = o.read(true).custom_flags(libc::O_DIRECTORY).open(dir)?;
    f.lock().map(|()| f)
}
#[cfg(windows)]
fn open_store_dir(dir: &Path) -> IoResult<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut o = fs::OpenOptions::new();
    o.read(true).write(true).custom_flags(0x0200_0000).open(dir)
}
#[cfg(not(any(unix, windows)))]
fn open_store_dir(_dir: &Path) -> IoResult<fs::File> {
    Err(Error::new(ErrorKind::Unsupported, "dir sync unsupported"))
}
fn check_state_path(path: &Path) -> IoResult<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(invalid("state path is a symlink")),
        Ok(m) => regular(m.is_file()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(invalid(format!("capability state unreadable: {e}"))),
    }
}
fn read_state_file(path: &Path) -> IoResult<Option<String>> {
    check_state_path(path)?;
    let mut o = fs::OpenOptions::new();
    #[cfg(unix)]
    o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let bad = |e| invalid(format!("capability state unreadable: {e}"));
    match o.read(true).open(path) {
        Ok(f) => regular(f.metadata().map_err(bad)?.is_file())
            .and_then(|()| std::io::read_to_string(f).map_err(bad).map(Some)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => Err(invalid("state path is a symlink")),
        Err(e) => Err(bad(e)),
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
    use tempfile::tempdir;
    fn rt<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Runtime::new().unwrap().block_on(f)
    }
    fn open(d: &Path) -> CapabilityStore {
        rt(CapabilityStore::with_persistence(d)).unwrap()
    }
    fn err_is(d: &Path, s: &str) -> bool {
        let e = rt(CapabilityStore::with_persistence(d)).err().unwrap();
        e.kind() == std::io::ErrorKind::InvalidData && e.to_string().contains(s)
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

    #[test]
    fn with_persistence_refuses_malformed_epoch() {
        let (d, s) = (tempdir().unwrap(), "not-a-number");
        assert!(fs::write(d.path().join("epoch"), s).is_ok() && err_is(d.path(), "malformed"));
    }
    #[test]
    fn with_persistence_refuses_malformed_revoked_tokens() {
        let (d, h, id) = (tempdir().unwrap(), "aa".repeat(16), TokenId([0xaa; 16]));
        let (p, q) = (d.path(), d.path().join("revoked_tokens"));
        let b = |v: &str, s| fs::write(&q, v).is_ok() && err_is(p, s);
        assert!(b("not-valid-hex", "malformed") && b("aa\n", "malformed") && b("\n", "blank"));
        assert!(b(&format!("{h}00\n"), "malformed") && b(&format!("{h}\n \n"), "blank"));
        assert!(fs::write(&q, "").is_ok() && !rt(open(p).is_token_revoked(&id)));
        assert!(fs::write(&q, h.to_uppercase()).is_ok() && rt(open(p).is_token_revoked(&id)));
    }
    #[cfg(unix)]
    #[test]
    fn persist_refuses_epoch_symlink_and_leaves_target() {
        use std::os::unix::fs::PermissionsExt as _;
        let m = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let (d, nr) = (tempdir().unwrap(), "not a regular file");
        let (p, s, u) = (d.path(), open(d.path()), d.path().join("o"));
        let (w, e, t) = (fs::write(&u, "7"), p.join("epoch"), p.join("epoch.tmp"));
        for n in ["epoch", "epoch.tmp", "revoked_tokens"] {
            let l = p.join(n);
            std::os::unix::fs::symlink(&u, &l).unwrap();
            assert!(n == "revoked_tokens" || rt(s.persist()).is_err() && s.advance_epoch() == 0);
            assert!((n == "epoch.tmp" || err_is(p, "symlink")) && fs::remove_file(&l).is_ok());
        }
        assert!(w.is_ok() && s.advance_epoch() == 1 && m(&e) == 0o600 && fs::write(&t, "").is_ok());
        fs::set_permissions(&t, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(open(p).advance_epoch() == 2 && m(&e) == 0o600 && fs::read(&u).unwrap() == b"7");
        for n in ["revoked_tokens", "epoch.tmp", "revoked_tokens.tmp"] {
            let c = std::ffi::CString::new(p.join(n).as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        }
        assert!(err_is(p, nr) && s.advance_epoch() == 1 && fs::remove_file(&e).is_ok());
        assert!(fs::remove_file(p.join("revoked_tokens")).is_ok() && fs::create_dir(&e).is_ok());
        assert!(rt(s.revoke_token(TokenId::new())).is_err() && err_is(p, nr));
    }
    #[cfg(any(unix, windows))]
    #[test]
    fn advance_epoch_and_separate_stores_preserve_progression() {
        let (d, z) = (tempdir().unwrap(), std::sync::Barrier::new(2));
        let (p, s, q) = (d.path(), open(d.path()), d.path().join("r"));
        let (rv, a1, a2) = (p.join("revoked_tokens"), open(&q), open(&q));
        assert!(s.advance_epoch() == 1 && rt(s.persist()).is_ok() && fs::remove_file(&rv).is_ok());
        assert!(fs::create_dir(&rv).is_ok() && rt(s.persist()).is_err());
        let e = (s.set_epoch(0), rt(s.persist()).unwrap_err()).1;
        assert!(e.to_string().contains("backwards") && fs::create_dir(p.join("epoch.tmp")).is_ok());
        let (b, a) = std::thread::scope(|sc| {
            let h = sc.spawn(|| (z.wait(), a1.advance_epoch()).1);
            ((z.wait(), a2.advance_epoch()).1, h.join().unwrap())
        });
        let (hi, lo) = if a > b { (&a1, &a2) } else { (&a2, &a1) };
        assert!((a + b, a * b, hi.advance_epoch(), lo.advance_epoch()) == (3, 2, 3, 4));
        assert!(rt(lo.persist()).is_ok() && rt(hi.persist()).is_err());
        assert!(s.advance_epoch() == 0 && s.current_epoch() == 1 && open(&q).current_epoch() == 4);
    }
    #[cfg(windows)]
    #[test]
    fn with_persistence_refuses_epoch_symlink_on_windows() {
        let d = tempdir().unwrap();
        let (p, l) = (d.path().join("o"), d.path().join("epoch"));
        assert!(fs::write(&p, "7").is_ok() && std::os::windows::fs::symlink_file(&p, &l).is_ok());
        assert!(err_is(d.path(), "symlink") && fs::read(&p).unwrap() == b"7");
    }
    #[cfg(not(any(unix, windows)))]
    #[test]
    fn unsupported_platform_refuses_store_directory_sync() {
        let (d, u) = (tempdir().unwrap(), std::io::ErrorKind::Unsupported);
        let (p, s) = (d.path(), open(d.path()));
        assert!(s.advance_epoch() == 0 && s.current_epoch() == 0 && !p.join("epoch").exists());
        assert!(rt(s.persist()).unwrap_err().kind() == u);
        assert!(rt(s.revoke_token(TokenId::new())).unwrap_err().kind() == u);
    }
}
