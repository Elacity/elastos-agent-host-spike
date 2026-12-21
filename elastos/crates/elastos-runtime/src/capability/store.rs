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
    epoch_lock: Mutex<()>, // serializes epoch file writes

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
    /// Returns new epoch, or prior epoch on error (keeps published epoch; Unit 2 returns Result).
    pub fn advance_epoch(&self) -> u64 {
        let _guard = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let new_epoch = self.epoch.load(Ordering::SeqCst) + 1;

        if let Some(path) = &self.storage_path {
            if let Err((published, e)) = persist_epoch_file(path, new_epoch) {
                tracing::error!("CRITICAL: epoch {new_epoch} failed (published={published}): {e}");
                self.set_epoch(new_epoch - u64::from(!published));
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
            persist_epoch_file(path, self.current_epoch()).map_err(|(_, e)| e)?;
            drop(g);

            // Persist revoked tokens
            self.persist_revoked_tokens(&*self.revoked_tokens.write().await)?;
        }
        Ok(())
    }

    /// Load state from disk
    async fn load_state(&self) -> std::io::Result<()> {
        if let Some(path) = &self.storage_path {
            self.set_epoch(read_published_epoch(path)?.unwrap_or(0));
            if let Some(body) = read_state_file(&path.join("revoked_tokens"))? {
                let mut revoked = self.revoked_tokens.write().await;
                for s in body.lines().map(str::trim) {
                    let e = if s.is_empty() { "blank" } else { "malformed" };
                    let a = hex::decode(s).ok().and_then(|v| v.try_into().ok());
                    let b = a.ok_or_else(|| invalid(format!("capability revoked_tokens {e}")))?;
                    revoked.insert(TokenId(b));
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
fn regular(ok: bool) -> std::io::Result<()> {
    ok.then_some(()).ok_or_else(|| invalid(NOT_REGULAR))
}
/// Atomically persist `epoch`; `Err((true, e))` means rename published before dir sync failed.
fn persist_epoch_file(dir: &Path, epoch: u64) -> Result<(), (bool, std::io::Error)> {
    let stage = || -> std::io::Result<fs::File> {
        let (ep, tmp) = (dir.join("epoch"), dir.join("epoch.tmp"));
        if read_published_epoch(dir)? > Some(epoch) {
            return Err(invalid("capability epoch must not go backwards"));
        }
        check_state_path(&tmp, false).and_then(|()| dir_hook(dir, true))?;
        let (dir_fd, mut file) = (open_store_dir(dir)?, epoch_tmp_opts().open(&tmp)?);
        #[cfg(unix)]
        regular(file.metadata()?.is_file())?;
        #[cfg(unix)]
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        write!(file, "{epoch}").and_then(|()| file.sync_all())?;
        fs::rename(&tmp, &ep).map(|()| dir_fd)
    };
    let fd = stage().map_err(|e| (false, e))?;
    dir_hook(dir, false).map_err(|e| (true, e))?;
    fd.sync_all().map_err(|e| (true, e))
}
fn read_published_epoch(dir: &Path) -> std::io::Result<Option<u64>> {
    let err = |_| invalid("capability epoch is malformed");
    match read_state_file(&dir.join("epoch"))? {
        Some(s) => Ok(Some(s.trim().parse().map_err(err)?)),
        None => Ok(None),
    }
}
#[cfg(not(test))]
fn dir_hook(_dir: &Path, _open: bool) -> std::io::Result<()> {
    Ok(())
}
#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
fn dir_hook(dir: &Path, open: bool) -> std::io::Result<()> {
    let err = || Err(std::io::Error::other("dir fault"));
    match (open, FAULT.get()) {
        (true, 1) | (false, 2) => (FAULT.set(0), err()).1,
        (false, 3) => (FAULT.set(0), fs::remove_file(dir.join("epoch"))?, err()).2,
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
    o.read(true).write(true).custom_flags(0x0200_0000).open(dir)
}
#[cfg(not(any(unix, windows)))]
fn open_store_dir(_dir: &Path) -> std::io::Result<fs::File> {
    let m = "capability store directory sync unsupported";
    Err(std::io::Error::new(ErrorKind::Unsupported, m))
}
fn epoch_tmp_opts() -> fs::OpenOptions {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    o
}
fn check_state_path(path: &Path, allow_non_regular: bool) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(invalid(IS_SYMLINK)),
        Ok(m) => regular(allow_non_regular || m.is_file()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(unreadable(e)),
    }
}
fn read_state_file(path: &Path) -> std::io::Result<Option<String>> {
    check_state_path(path, false)?;
    let mut o = fs::OpenOptions::new();
    #[cfg(unix)]
    o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = match o.read(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(invalid(IS_SYMLINK)),
        Err(e) => return Err(unreadable(e)),
    };
    regular(file.metadata().map_err(unreadable)?.is_file())?;
    let mut s = String::new();
    file.read_to_string(&mut s).map_err(unreadable)?;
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
    use std::io::ErrorKind::{self, InvalidData};
    use tempfile::tempdir;
    async fn open(d: &Path) -> CapabilityStore {
        CapabilityStore::with_persistence(d).await.unwrap()
    }
    async fn err_is(d: &Path, s: &str) {
        let e = CapabilityStore::with_persistence(d).await.err().unwrap();
        assert!(e.kind() == InvalidData && e.to_string().contains(s), "{e}");
    }
    async fn bad(d: &Path, f: &str, b: &str, m: &str) {
        fs::write(d.join(f), b).unwrap();
        err_is(d, m).await;
    }
    #[cfg(any(unix, windows))]
    fn rt<T>(f: impl std::future::Future<Output = T>) -> T {
        let mut b = tokio::runtime::Builder::new_current_thread();
        b.enable_all().build().unwrap().block_on(f)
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
        let d = tempdir().unwrap();
        bad(d.path(), "epoch", "not-a-number", "malformed").await;
    }
    #[tokio::test]
    async fn with_persistence_refuses_malformed_revoked_tokens() {
        let (d, h) = (tempdir().unwrap(), "aa".repeat(16));
        let (p, f) = (d.path(), "revoked_tokens");
        bad(p, f, "not-valid-hex", "malformed").await;
        bad(p, f, "aa\n", "malformed").await;
        bad(p, f, &format!("{h}00\n"), "malformed").await;
        bad(p, f, "\n", "blank").await;
        bad(p, f, &format!("{h}\n \n"), "blank").await;
        for (b, rev) in [("", false), (&format!("{}\n", h.to_uppercase()), true)] {
            fs::write(p.join(f), b).unwrap();
            assert!(open(p).await.is_token_revoked(&TokenId([0xaa; 16])).await == rev);
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn persist_refuses_epoch_symlink_and_leaves_target() {
        fn timed<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(tx.send(f())));
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
        }
        let d = tempdir().unwrap();
        let (p, out, s) = (d.path(), d.path().join("o"), open(d.path()).await);
        fs::write(&out, "7").unwrap();
        for n in ["epoch", "epoch.tmp", "revoked_tokens"] {
            let link = p.join(n);
            std::os::unix::fs::symlink(&out, &link).unwrap();
            assert!(n == "revoked_tokens" || s.persist().await.is_err());
            assert!(n == "revoked_tokens" || s.advance_epoch() == 0 && s.current_epoch() == 0);
            if n != "epoch.tmp" {
                err_is(p, "symlink").await;
            }
            assert!(fs::read_to_string(&out).unwrap() == "7" && fs::remove_file(&link).is_ok());
        }
        let (ep, fp, fifo) = (p.join("epoch"), p.to_path_buf(), p.join("epoch.tmp"));
        for q in [&fp.join("revoked_tokens"), &fifo] {
            let c = std::ffi::CString::new(q.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        }
        timed(move || rt(err_is(&fp, NOT_REGULAR)));
        let mut o = fs::OpenOptions::new();
        o.read(true).custom_flags(libc::O_NONBLOCK);
        let r = o.open(&fifo).unwrap();
        assert!(s.advance_epoch() == 0 && s.current_epoch() == 0 && !ep.exists());
        assert!(Read::read(&mut &r, &mut [0; 1]).unwrap_or(0) == 0);
        assert!((drop(r), timed(move || s.advance_epoch())) == ((), 0));
        fs::create_dir(&ep).unwrap();
        err_is(p, NOT_REGULAR).await;
    }
    #[cfg(unix)]
    #[test]
    fn epoch_mode_0600() {
        let k = "ELASTOS_UMASK_CHILD";
        if std::env::var_os(k).is_none() {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            let t = "capability::store::tests::epoch_mode_0600";
            let o = c.args(["--exact", t]).env(k, "1").output().unwrap();
            assert!(o.status.success() && o.stdout.windows(8).any(|w| w == b"1 passed"));
            return;
        }
        unsafe { libc::umask(0o022) };
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = tempdir().unwrap();
        let (p, tmp) = (d.path(), d.path().join("epoch.tmp"));
        assert!(epoch_tmp_opts().open(&tmp).is_ok() && mode(&tmp) == 0o600);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(rt(open(p)).advance_epoch() == 1 && mode(&p.join("epoch")) == 0o600);
        assert!(rt(open(p)).advance_epoch() == 2 && mode(&p.join("epoch")) == 0o600);
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn advance_epoch_keeps_published_epoch_when_directory_sync_fails() {
        fn race<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
            let bar = std::sync::Barrier::new(2);
            std::thread::scope(|sc| {
                let (h, vb) = (sc.spawn(|| (bar.wait(), a()).1), (bar.wait(), b()).1);
                (h.join().unwrap(), vb)
            })
        }
        let (d, u) = (tempdir().unwrap(), tempdir().unwrap());
        let (s, su) = (open(d.path()).await, open(u.path()).await);
        let (ep, rv) = (d.path().join("epoch"), u.path().join("revoked_tokens"));
        assert!((FAULT.set(1), s.advance_epoch(), FAULT.get()) == ((), 0, 0));
        assert!((FAULT.set(1), s.persist().await.unwrap_err().kind()) == ((), ErrorKind::Other));
        assert!(!ep.exists() && (FAULT.set(2), s.advance_epoch(), s.current_epoch()) == ((), 0, 1));
        assert!(fs::read_to_string(&ep).unwrap() == "1" && s.persist().await.is_ok());
        assert_eq!(open(d.path()).await.current_epoch(), 1);
        assert!((FAULT.set(3), su.advance_epoch(), su.current_epoch()) == ((), 0, 1));
        let e = (s.set_epoch(0), s.persist().await.unwrap_err()).1;
        assert!(e.kind() == InvalidData && e.to_string().contains("backwards"));
        assert!(fs::create_dir(&rv).is_ok() && su.persist().await.is_err());
        let d2 = tempdir().unwrap();
        let s2 = open(d2.path()).await;
        let (a, b) = race(|| s2.advance_epoch(), || s2.advance_epoch());
        assert!((a.min(b), a.max(b)) == (1, 2) && open(d2.path()).await.current_epoch() == 2);
        for _ in 0..8 {
            let d3 = tempdir().unwrap();
            let s3 = open(d3.path()).await;
            let (r, adv) = race(|| rt(s3.persist()), || s3.advance_epoch());
            assert!(r.is_ok() && open(d3.path()).await.current_epoch() == adv);
        }
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn with_persistence_refuses_epoch_symlink_on_windows() {
        let d = tempdir().unwrap();
        let out = d.path().join("o");
        fs::write(&out, "7").unwrap();
        std::os::windows::fs::symlink_file(&out, d.path().join("epoch")).unwrap();
        err_is(d.path(), "symlink").await;
        assert_eq!(fs::read_to_string(&out).unwrap(), "7");
    }
    #[cfg(not(any(unix, windows)))]
    #[tokio::test]
    async fn unsupported_platform_refuses_store_directory_sync() {
        let d = tempdir().unwrap();
        let (p, s, u) = (d.path(), open(d.path()).await, ErrorKind::Unsupported);
        assert!(open_store_dir(p).unwrap_err().kind() == u && !p.join("epoch").exists());
        assert!(s.advance_epoch() == 0 && s.current_epoch() == 0 && !p.join("epoch").exists());
        assert!(s.persist().await.unwrap_err().kind() == u);
        assert!(s.revoke_token(TokenId::new()).await.unwrap_err().kind() == u);
    }
}
