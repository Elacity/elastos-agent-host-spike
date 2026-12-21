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

    /// Per-store lock serializing epoch advance and persistence.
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
    /// Returns new epoch, or prior epoch on error (keeps published epoch; Unit 2 returns Result).
    pub fn advance_epoch(&self) -> u64 {
        let _g = self.epoch_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut new_epoch = self.epoch.load(Ordering::SeqCst).saturating_add(1);

        if let Some(path) = &self.storage_path {
            match write_epoch(path, self.current_epoch(), true) {
                Ok(n) => new_epoch = n,
                Err((p, e)) => {
                    tracing::error!("CRITICAL: epoch advance failed: {e}");
                    return self.epoch.swap(p, Ordering::SeqCst);
                }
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
            check_state_path(&revoked_path)?;
            check_state_path(&tmp_path)?;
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
const IS_SYMLINK: &str = "capability state path is a symlink";
const NOT_REGULAR: &str = "capability state path is not a regular file";
fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}
fn unreadable(e: Error) -> Error {
    invalid(format!("capability state unreadable: {e}"))
}
fn regular(ok: bool) -> IoResult<()> {
    ok.then_some(()).ok_or_else(|| invalid(NOT_REGULAR))
}
/// Lock order: CapabilityStore::epoch_lock -> Unix dir_fd.lock() (or Windows WIN_EPOCH_LOCK).
/// `Err((k, e))` carries highest published epoch `k`.
fn write_epoch(dir: &Path, cur: u64, adv: bool) -> Result<u64, (u64, Error)> {
    #[cfg(windows)]
    let _wg = WIN_EPOCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut k, ep, tmp) = (cur, dir.join("epoch"), dir.join("epoch.tmp"));
    let stage = |k: &mut u64| -> IoResult<(fs::File, u64)> {
        let fd = open_store_dir(dir)?;
        *k = cur.max(read_published_epoch(dir)?.unwrap_or(0));
        let next = match (adv, k.checked_add(1)) {
            (true, Some(n)) => n,
            (true, None) => return Err(invalid("capability epoch overflow")),
            (false, _) if *k > cur => return Err(invalid("epoch must not go backwards")),
            (false, _) => cur,
        };
        let mut f = check_state_path(&tmp).and_then(|()| epoch_tmp_opts().open(&tmp))?;
        #[cfg(unix)]
        regular(f.metadata()?.is_file())?;
        #[cfg(unix)]
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        write!(f, "{next}").and_then(|()| f.sync_all())?;
        fs::rename(&tmp, &ep).map(|()| (fd, next))
    };
    let (fd, next) = stage(&mut k).map_err(|e| (k, e))?;
    dir_hook().map_err(|e| (next, e))?;
    fd.sync_all().map(|()| next).map_err(|e| (next, e))
}
fn read_published_epoch(dir: &Path) -> IoResult<Option<u64>> {
    let s = read_state_file(&dir.join("epoch"))?;
    let e = |_| invalid("capability epoch is malformed");
    s.map(|s| s.trim().parse().map_err(e)).transpose()
}
#[cfg(not(test))]
fn dir_hook() -> IoResult<()> {
    Ok(())
}
#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[cfg(test)]
fn dir_hook() -> IoResult<()> {
    let ok = !FAULT.replace(false);
    ok.then_some(()).ok_or_else(|| Error::other("dir fault"))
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
fn epoch_tmp_opts() -> fs::OpenOptions {
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    o
}
fn check_state_path(path: &Path) -> IoResult<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(invalid(IS_SYMLINK)),
        Ok(m) => regular(m.is_file()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(unreadable(e)),
    }
}
fn read_state_file(path: &Path) -> IoResult<Option<String>> {
    check_state_path(path)?;
    let mut o = fs::OpenOptions::new();
    #[cfg(unix)]
    o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match o.read(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(invalid(IS_SYMLINK)),
        Err(e) => return Err(unreadable(e)),
    };
    regular(file.metadata().map_err(unreadable)?.is_file())?;
    std::io::read_to_string(file).map_err(unreadable).map(Some)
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
    async fn open(d: &Path) -> CapabilityStore {
        CapabilityStore::with_persistence(d).await.unwrap()
    }
    async fn err_is(d: &Path, w: Option<(&str, &str)>, s: &str) {
        assert!(w.is_none_or(|(f, b)| fs::write(d.join(f), b).is_ok()));
        let e = CapabilityStore::with_persistence(d).await.err().unwrap();
        assert!(e.kind() == ErrorKind::InvalidData && e.to_string().contains(s));
    }
    #[cfg(any(unix, windows))]
    fn rt<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Runtime::new().unwrap().block_on(f)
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
        err_is(d.path(), Some(("epoch", "not-a-number")), "malformed").await;
    }
    #[tokio::test]
    async fn with_persistence_refuses_malformed_revoked_tokens() {
        let (d, h) = (tempdir().unwrap(), "aa".repeat(16));
        let (p, f) = (d.path(), "revoked_tokens");
        err_is(p, Some((f, "not-valid-hex")), "malformed").await;
        err_is(p, Some((f, "aa\n")), "malformed").await;
        err_is(p, Some((f, &format!("{h}00\n"))), "malformed").await;
        err_is(p, Some((f, "\n")), "blank").await;
        err_is(p, Some((f, &format!("{h}\n \n"))), "blank").await;
        for (b, rev) in [("", false), (&format!("{}\n", h.to_uppercase()), true)] {
            fs::write(p.join(f), b).unwrap();
            assert!(open(p).await.is_token_revoked(&TokenId([0xaa; 16])).await == rev);
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn persist_refuses_epoch_symlink_and_leaves_target() {
        let d = tempdir().unwrap();
        let (p, out, s) = (d.path(), d.path().join("o"), open(d.path()).await);
        fs::write(&out, "7").unwrap();
        for n in ["epoch", "epoch.tmp", "revoked_tokens"] {
            let l = p.join(n);
            std::os::unix::fs::symlink(&out, &l).unwrap();
            assert!(n == "revoked_tokens" || s.persist().await.is_err() && s.advance_epoch() == 0);
            if n != "epoch.tmp" {
                err_is(p, None, "symlink").await;
            }
            assert!(fs::read_to_string(&out).unwrap() == "7" && fs::remove_file(&l).is_ok());
        }
        let (ep, fp, fifo) = (p.join("epoch"), p.to_path_buf(), p.join("epoch.tmp"));
        for q in [&fp.join("revoked_tokens"), &fifo] {
            let c = std::ffi::CString::new(q.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        }
        let h = tokio::task::spawn_blocking(move || {
            rt(err_is(&fp, None, NOT_REGULAR));
            let mut o = fs::OpenOptions::new();
            o.read(true).custom_flags(libc::O_NONBLOCK);
            let mut r = o.open(&fifo).unwrap();
            assert!(s.advance_epoch() == 0 && s.current_epoch() == 0 && !ep.exists());
            assert!(std::io::Read::read(&mut r, &mut [0]).unwrap_or(0) == 0);
            assert!((drop(r), s.advance_epoch()) == ((), 0));
        });
        let r = tokio::time::timeout(std::time::Duration::from_secs(2), h).await;
        assert!(r.unwrap().is_ok() && fs::create_dir(p.join("epoch")).is_ok());
        err_is(p, None, NOT_REGULAR).await;
    }
    #[cfg(unix)]
    #[test]
    fn epoch_mode_0600() {
        let k = "ELASTOS_UMASK_CHILD";
        if std::env::var_os(k).is_none() {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            let t = "capability::store::tests::epoch_mode_0600";
            let o = c.args(["--exact", t]).env(k, "1").output().unwrap();
            return assert!(o.status.success() && o.stdout.windows(8).any(|w| w == b"1 passed"));
        }
        unsafe { libc::umask(0o022) };
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = tempdir().unwrap();
        let (p, tmp) = (d.path(), d.path().join("epoch.tmp"));
        assert!(epoch_tmp_opts().open(&tmp).is_ok() && mode(&tmp) == 0o600);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(rt(open(p)).advance_epoch() == 1 && mode(&p.join("epoch")) == 0o600);
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn advance_epoch_keeps_published_epoch_when_directory_sync_fails() {
        let d = tempdir().unwrap();
        let (p, s) = (d.path(), open(d.path()).await);
        let (ep, rv) = (p.join("epoch"), p.join("revoked_tokens"));
        assert!((FAULT.set(true), s.advance_epoch(), s.current_epoch()) == ((), 0, 1));
        assert!(fs::read_to_string(&ep).unwrap() == "1" && open(p).await.current_epoch() == 1);
        assert!(s.persist().await.is_ok() && fs::remove_file(&rv).is_ok());
        let e = (s.set_epoch(0), s.persist().await.unwrap_err()).1;
        assert!(e.kind() == ErrorKind::InvalidData && e.to_string().contains("backwards"));
        assert!(fs::create_dir(&rv).is_ok() && (s.set_epoch(1), s.persist().await.is_err()).1);
    }
    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn separate_stores_preserve_epoch_progression() {
        fn race<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
            let bar = std::sync::Barrier::new(2);
            std::thread::scope(|sc| {
                let (h, vb) = (sc.spawn(|| (bar.wait(), a()).1), (bar.wait(), b()).1);
                (h.join().unwrap(), vb)
            })
        }
        for _ in 0..8 {
            let d = tempdir().unwrap();
            let (p, s1, s2) = (d.path(), open(d.path()).await, open(d.path()).await);
            let (a, b) = race(|| s1.advance_epoch(), || s2.advance_epoch());
            let (hi, lo) = if a > b { (&s1, &s2) } else { (&s2, &s1) };
            let (r, adv) = race(|| rt(hi.persist()), || hi.advance_epoch());
            assert!((a + b, a * b, adv) == (3, 2, 3) && r.is_ok() && lo.persist().await.is_err());
            assert!(lo.advance_epoch() == 4 && open(p).await.current_epoch() == 4);
        }
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn with_persistence_refuses_epoch_symlink_on_windows() {
        let d = tempdir().unwrap();
        let p = d.path().join("o");
        fs::write(&p, "7").unwrap();
        std::os::windows::fs::symlink_file(&p, d.path().join("epoch")).unwrap();
        err_is(d.path(), None, "symlink").await;
        assert_eq!(fs::read_to_string(&p).unwrap(), "7");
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
    #[cfg(unix)]
    #[tokio::test]
    async fn revoke_token_refuses_fifo_tmp_without_blocking() {
        let d = tempdir().unwrap();
        let store = open(d.path()).await;
        let fifo = d.path().join("revoked_tokens.tmp");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let h = tokio::task::spawn_blocking(move || rt(store.revoke_token(TokenId::new())));
        let err = tokio::time::timeout(std::time::Duration::from_secs(2), h)
            .await
            .expect("revoke_token must not block on a FIFO tmp path")
            .unwrap()
            .expect_err("revoke_token must refuse a FIFO tmp path");
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains(NOT_REGULAR), "{err}");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn independent_stores_do_not_serialize_epoch_advance() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        let store_a = std::sync::Arc::new(open(dir_a.path()).await);
        let store_b = open(dir_b.path()).await;
        let mem = CapabilityStore::new();

        let lock_a = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(dir_a.path())
            .unwrap();
        lock_a.lock().unwrap();

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let store_a_bg = std::sync::Arc::clone(&store_a);
        let handle = std::thread::spawn(move || {
            let _ = entered_tx.send(());
            store_a_bg.advance_epoch()
        });
        entered_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!handle.is_finished(), "store_a should be blocked on dir_a");

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            let m = mem.advance_epoch();
            let b = store_b.advance_epoch();
            let _ = done_tx.send((m, b));
        });
        let independent = done_rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(lock_a);
        assert_eq!(handle.join().unwrap(), 1);
        probe.join().unwrap();
        let result = independent.expect("independent stores must not wait on store_a's epoch lock");
        assert_eq!(result, (1, 1));
    }
}
