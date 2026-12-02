//! Content revision for a unix file whose `stat` metadata can stay unchanged.
//!
//! Nanosecond ctime moves when a rewrite restores mtime. A rewrite inside one
//! timestamp tick can keep device, inode, size, mode, mtime, and ctime. When
//! the platform reports no generation count, the revision is the sha256 of the
//! whole file. A later lookup reuses that hash only for the same full identity
//! (device, inode, size, mode, mtime, and ctime) and the same generation count.
//! An entry with neither a hash nor a generation count is never reused. On
//! macOS a non-zero generation count covers a file above the cheap hash limit,
//! and a smaller file still carries its hash. Windows does not compile this
//! module.

#[cfg(any(test, feature = "test-fixtures"))]
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;

use sha2::{Digest, Sha256};

/// Largest regular file hashed when a generation count already proves the body.
///
/// Without a generation count the whole file is hashed, at any size. The
/// installed components manifest is refused above 4 MiB, so every accepted
/// `components.json` is inside this limit.
pub const CHEAP_CONTENT_HASH_LIMIT: u64 = 4 * 1024 * 1024;

/// Bytes and, on macOS, the generation count that distinguish one file body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRevision {
    pub generation: Option<u32>,
    pub content_hash: Option<[u8; 32]>,
}

impl ContentRevision {
    /// No content discriminator. Callers still compare their own ctime stamp.
    pub fn metadata_only() -> Self {
        Self {
            generation: None,
            content_hash: None,
        }
    }

    /// Revision of an open file. The file offset is left where it was.
    pub fn of_file(file: &File) -> io::Result<Self> {
        Self::observe_file(file, generation_of_fd)
    }

    /// Platform generation count. This does not read the file body.
    pub fn generation(file: &File) -> Option<u32> {
        generation_of_fd(file)
    }

    /// sha256 of a regular file. A hash already recorded for this identity is
    /// reused. `poll` runs before the read and between chunks so a caller can
    /// cancel a cold hash.
    pub fn body_hash(
        file: &File,
        mut poll: impl FnMut() -> io::Result<()>,
    ) -> io::Result<[u8; 32]> {
        let before = file.metadata()?;
        if !before.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "hash requires a regular file",
            ));
        }
        let generation = generation_of_fd(file);
        if let Some(hash) = recall_body(&before, generation) {
            let after = file.metadata()?;
            if same_unix_metadata(&before, &after) && generation_of_fd(file) == generation {
                return Ok(hash);
            }
        }
        let hash = hash_file(file, before.len(), &mut poll)?;
        let after = file.metadata()?;
        if !same_unix_metadata(&before, &after) || generation_of_fd(file) != generation {
            return Err(changed());
        }
        remember(&after, generation, Some(hash));
        Ok(hash)
    }

    /// `generation_of` is the platform counter. Linux passes a function that
    /// returns `None`, and the whole file is then hashed unless this identity
    /// was hashed already.
    fn observe_file(file: &File, generation_of: impl Fn(&File) -> Option<u32>) -> io::Result<Self> {
        let before = file.metadata()?;
        let generation = generation_of(file);
        if let Some(revision) = recall(&before, generation) {
            let after = file.metadata()?;
            if same_unix_metadata(&before, &after) && generation_of(file) == generation {
                return Ok(revision);
            }
        }
        let content_hash = if before.is_file() && hashes_whole_file(generation, before.len()) {
            Some(hash_file(file, before.len(), &mut || Ok(()))?)
        } else {
            None
        };
        let after = file.metadata()?;
        if !same_unix_metadata(&before, &after) || generation_of(file) != generation {
            return Err(changed());
        }
        if before.is_file() && (content_hash.is_some() || generation.is_some()) {
            remember(&after, generation, content_hash);
        }
        Ok(Self {
            generation,
            content_hash,
        })
    }

    /// Revision of a symlink's own text, not the file it points at.
    pub fn of_symlink(path: &Path) -> io::Result<Self> {
        let before = std::fs::symlink_metadata(path)?;
        let generation = generation_of_path(path);
        let target = std::fs::read_link(path)?;
        let bytes = std::os::unix::ffi::OsStrExt::as_bytes(target.as_os_str());
        let content_hash = if hashes_whole_file(generation, bytes.len() as u64) {
            Some(Sha256::digest(bytes).into())
        } else {
            None
        };
        let after = std::fs::symlink_metadata(path)?;
        if !same_unix_metadata(&before, &after) || generation_of_path(path) != generation {
            return Err(changed());
        }
        let reread = std::fs::read_link(path)?;
        if reread != target {
            return Err(changed());
        }
        Ok(Self {
            generation,
            content_hash,
        })
    }
}

/// Marks the thread that opened a preparation inventory.
///
/// A content hash on that thread is refused until the guard drops. The guard
/// may move with the inventory; dropping it on another thread still clears the
/// thread that opened it.
pub struct InventoryContentLock {
    thread: ThreadId,
}

impl InventoryContentLock {
    pub fn enter() -> Self {
        let thread = std::thread::current().id();
        with_stamp_locks(|locks| {
            let depth = locks.entry(thread).or_insert(0);
            *depth = depth.saturating_add(1);
        });
        Self { thread }
    }
}

impl Drop for InventoryContentLock {
    fn drop(&mut self) {
        with_stamp_locks(|locks| {
            let Some(depth) = locks.get_mut(&self.thread) else {
                return;
            };
            *depth = depth.saturating_sub(1);
            if *depth == 0 {
                locks.remove(&self.thread);
            }
        });
    }
}

fn stamp_locks() -> &'static Mutex<HashMap<ThreadId, u32>> {
    static LOCKS: OnceLock<Mutex<HashMap<ThreadId, u32>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_stamp_locks<T>(f: impl FnOnce(&mut HashMap<ThreadId, u32>) -> T) -> T {
    let mut locks = stamp_locks().lock().unwrap_or_else(|err| err.into_inner());
    f(&mut locks)
}

fn stamp_lock_held() -> bool {
    with_stamp_locks(|locks| {
        locks
            .get(&std::thread::current().id())
            .copied()
            .unwrap_or(0)
            > 0
    })
}

#[cfg(any(test, feature = "test-fixtures"))]
thread_local! {
    static CONTENT_HASHES: Cell<u64> = const { Cell::new(0) };
    static CONTENT_HASHES_UNDER_LOCK: Cell<u64> = const { Cell::new(0) };
}

#[cfg(any(test, feature = "test-fixtures"))]
pub fn testing_reset_content_hash_counts() {
    CONTENT_HASHES.with(|count| count.set(0));
    CONTENT_HASHES_UNDER_LOCK.with(|count| count.set(0));
}

#[cfg(any(test, feature = "test-fixtures"))]
pub fn testing_content_hash_count() -> u64 {
    CONTENT_HASHES.with(|count| count.get())
}

#[cfg(any(test, feature = "test-fixtures"))]
pub fn testing_content_hash_under_lock_count() -> u64 {
    CONTENT_HASHES_UNDER_LOCK.with(|count| count.get())
}

fn note_content_hash() {
    #[cfg(any(test, feature = "test-fixtures"))]
    CONTENT_HASHES.with(|count| count.set(count.get().saturating_add(1)));
}

fn note_content_hash_under_lock() {
    #[cfg(any(test, feature = "test-fixtures"))]
    CONTENT_HASHES_UNDER_LOCK.with(|count| count.set(count.get().saturating_add(1)));
}

/// A missing generation count cannot stand in for the bytes, at any size.
fn hashes_whole_file(generation: Option<u32>, len: u64) -> bool {
    generation.is_none() || len <= CHEAP_CONTENT_HASH_LIMIT
}

const CACHE_LIMIT: usize = 64;

struct CacheEntry {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    generation: Option<u32>,
    body_hash: Option<[u8; 32]>,
}

impl CacheEntry {
    fn matches(&self, meta: &fs::Metadata, generation: Option<u32>) -> bool {
        self.dev == meta.dev()
            && self.ino == meta.ino()
            && self.len == meta.len()
            && self.mode == meta.mode()
            && self.mtime == meta.mtime()
            && self.mtime_nsec == meta.mtime_nsec()
            && self.ctime == meta.ctime()
            && self.ctime_nsec == meta.ctime_nsec()
            && self.generation == generation
    }
}

fn cache() -> &'static Mutex<Vec<CacheEntry>> {
    static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

/// A stored hash for this identity. Metadata without a hash is not a hit when
/// the file has no generation count, and a generation count is not a hit for a
/// file this revision still hashes.
fn recall(meta: &fs::Metadata, generation: Option<u32>) -> Option<ContentRevision> {
    if !meta.is_file() {
        return None;
    }
    let cache = cache().lock().unwrap_or_else(|err| err.into_inner());
    let entry = cache.iter().find(|entry| entry.matches(meta, generation))?;
    let want_hash = hashes_whole_file(generation, meta.len());
    if want_hash && entry.body_hash.is_none() {
        return None;
    }
    Some(ContentRevision {
        generation,
        content_hash: if want_hash { entry.body_hash } else { None },
    })
}

fn recall_body(meta: &fs::Metadata, generation: Option<u32>) -> Option<[u8; 32]> {
    let cache = cache().lock().unwrap_or_else(|err| err.into_inner());
    cache
        .iter()
        .find(|entry| entry.matches(meta, generation))
        .and_then(|entry| entry.body_hash)
}

fn remember(meta: &fs::Metadata, generation: Option<u32>, body_hash: Option<[u8; 32]>) {
    let mut cache = cache().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(entry) = cache
        .iter_mut()
        .find(|entry| entry.dev == meta.dev() && entry.ino == meta.ino())
    {
        let same = entry.matches(meta, generation);
        entry.len = meta.len();
        entry.mode = meta.mode();
        entry.mtime = meta.mtime();
        entry.mtime_nsec = meta.mtime_nsec();
        entry.ctime = meta.ctime();
        entry.ctime_nsec = meta.ctime_nsec();
        entry.generation = generation;
        if let Some(hash) = body_hash {
            entry.body_hash = Some(hash);
        } else if !same {
            entry.body_hash = None;
        }
        return;
    }
    if cache.len() == CACHE_LIMIT {
        cache.remove(0);
    }
    cache.push(CacheEntry {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        mode: meta.mode(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
        generation,
        body_hash,
    });
}

/// Device, inode, size, mode, and timestamps, including nanosecond ctime.
pub fn same_unix_metadata(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && before.len() == after.len()
        && before.mode() == after.mode()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

fn changed() -> io::Error {
    io::Error::other("file changed while reading its stamp")
}

fn hash_file(
    file: &File,
    len: u64,
    poll: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<[u8; 32]> {
    if stamp_lock_held() {
        note_content_hash_under_lock();
        return Err(io::Error::other(
            "content hash refused while the inventory lock is held",
        ));
    }
    note_content_hash();
    poll()?;
    let mut hasher = Sha256::new();
    let mut offset = 0u64;
    let mut buf = [0u8; 64 * 1024];
    while offset < len {
        poll()?;
        let want = usize::try_from((len - offset).min(buf.len() as u64))
            .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))?;
        let read = match file.read_at(&mut buf[..want], offset) {
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if read == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "stamp read ended early",
            ));
        }
        hasher.update(&buf[..read]);
        offset += read as u64;
    }
    Ok(hasher.finalize().into())
}

#[cfg(target_os = "macos")]
fn generation_of_fd(file: &File) -> Option<u32> {
    use std::os::fd::AsRawFd;
    read_generation(|list, buf, size| {
        // SAFETY: `list` and `buf` are live for this call, and `size` is `buf`'s length.
        unsafe { fgetattrlist(file.as_raw_fd(), list, buf, size, FSOPT_ATTR_CMN_EXTENDED) }
    })
}

#[cfg(not(target_os = "macos"))]
fn generation_of_fd(_file: &File) -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
fn generation_of_path(path: &Path) -> Option<u32> {
    let Ok(path) = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
    else {
        return None;
    };
    read_generation(|list, buf, size| {
        // SAFETY: `path` is a nul-terminated path, and `list` and `buf` are live for this call.
        unsafe {
            getattrlist(
                path.as_ptr(),
                list,
                buf,
                size,
                FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
            )
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn generation_of_path(_path: &Path) -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
const FSOPT_NOFOLLOW: libc::c_ulong = 0x0000_0001;
#[cfg(target_os = "macos")]
const FSOPT_ATTR_CMN_EXTENDED: libc::c_ulong = 0x0000_0020;
#[cfg(target_os = "macos")]
const ATTR_CMN_GEN_COUNT: u32 = 0x0008_0000;
#[cfg(target_os = "macos")]
const ATTR_BIT_MAP_COUNT: u16 = 5;

#[cfg(target_os = "macos")]
#[repr(C)]
struct Attrlist {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getattrlist(
        path: *const libc::c_char,
        attrlist: *mut Attrlist,
        buf: *mut libc::c_void,
        size: libc::size_t,
        options: libc::c_ulong,
    ) -> libc::c_int;
    fn fgetattrlist(
        fd: libc::c_int,
        attrlist: *mut Attrlist,
        buf: *mut libc::c_void,
        size: libc::size_t,
        options: libc::c_ulong,
    ) -> libc::c_int;
}

/// A generation count of 0 is invalid and cannot show that the bytes are unchanged.
#[cfg(target_os = "macos")]
fn read_generation(
    query: impl FnOnce(*mut Attrlist, *mut libc::c_void, libc::size_t) -> libc::c_int,
) -> Option<u32> {
    let mut list = Attrlist {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_GEN_COUNT,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut buf = GenerationCount {
        length: 0,
        count: 0,
    };
    let size = libc::size_t::try_from(std::mem::size_of::<GenerationCount>()).ok()?;
    if query(
        &mut list,
        std::ptr::from_mut(&mut buf).cast::<libc::c_void>(),
        size,
    ) != 0
    {
        return None;
    }
    if buf.length < 8 || buf.count == 0 {
        None
    } else {
        Some(buf.count)
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct GenerationCount {
    length: u32,
    count: u32,
}

#[cfg(target_os = "macos")]
const _: () = assert!(std::mem::size_of::<GenerationCount>() == 8);

#[cfg(test)]
mod tests {
    use std::fs::{self, FileTimes, OpenOptions};
    use std::io::Write;

    use super::*;

    #[test]
    fn small_file_hash_changes_when_same_size_rewrite_restores_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("components.json");
        fs::write(&path, b"aaaaaaaaaa").unwrap();
        let before = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        let again = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert_eq!(before, again, "an unchanged file keeps its revision");
        assert!(before.content_hash.is_some());

        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"bbbbbbbbbb").unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);

        let after_meta = fs::metadata(&path).unwrap();
        assert_eq!(after_meta.len(), 10);
        assert_eq!(after_meta.modified().unwrap(), modified);
        let after = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert_ne!(
            before.content_hash, after.content_hash,
            "same-size bytes must change the content hash when mtime is restored"
        );
        #[cfg(target_os = "macos")]
        assert_ne!(
            before.generation, after.generation,
            "macOS generation count must move on a same-size rewrite"
        );
    }

    /// A generation count covers a file above the cheap limit, so the body is
    /// not hashed. The count still moves on a same-size rewrite.
    #[cfg(target_os = "macos")]
    #[test]
    fn large_file_generation_changes_when_same_size_rewrite_restores_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfs.ext4");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(CHEAP_CONTENT_HASH_LIMIT + 1).unwrap();
        let before = ContentRevision::of_file(&file).unwrap();
        assert!(before.content_hash.is_none());
        assert!(before.generation.is_some());
        let modified = file.metadata().unwrap().modified().unwrap();
        file.write_all(&[0x5a]).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        let after = ContentRevision::of_file(&file).unwrap();
        assert!(after.content_hash.is_none());
        assert_eq!(file.metadata().unwrap().len(), CHEAP_CONTENT_HASH_LIMIT + 1);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
        assert_ne!(before.generation, after.generation);
    }

    // Linux `of_file` calls `observe_file` with `generation_of_fd`, which
    // returns None. Passing None here runs that same function on macOS, where
    // a real file would otherwise report a generation count.
    #[test]
    fn large_file_without_generation_hashes_full_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = large_file(dir.path(), "rootfs.ext4");
        let open = || File::open(&path).unwrap();
        let before = ContentRevision::observe_file(&open(), |_| None).unwrap();
        let again = ContentRevision::observe_file(&open(), |_| None).unwrap();
        assert_eq!(
            before, again,
            "an unchanged file keeps its full-content hash"
        );
        assert!(before.generation.is_none());
        assert!(
            before.content_hash.is_some(),
            "no generation count must hash a file above 4 MiB"
        );

        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        rewrite_first_byte(&path, modified);
        let after_meta = fs::metadata(&path).unwrap();
        assert_eq!(after_meta.len(), CHEAP_CONTENT_HASH_LIMIT + 1);
        assert_eq!(after_meta.modified().unwrap(), modified);
        let after = ContentRevision::observe_file(&open(), |_| None).unwrap();
        assert_ne!(
            before.content_hash, after.content_hash,
            "a same-tick rewrite of a file above 4 MiB must change the hash when no generation count exists"
        );
    }

    /// The production entry on a platform that has no generation count.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn large_file_of_file_hashes_full_content_without_a_generation_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = large_file(dir.path(), "rootfs.ext4");
        let before = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert!(before.generation.is_none());
        assert!(before.content_hash.is_some());
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        rewrite_first_byte(&path, modified);
        let after = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            CHEAP_CONTENT_HASH_LIMIT + 1
        );
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_ne!(before.content_hash, after.content_hash);
    }

    #[test]
    fn unchanged_file_is_hashed_once_and_a_change_is_hashed_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.gguf");
        fs::write(&path, b"aaaaaaaa").unwrap();
        testing_reset_content_hash_counts();
        let open = || File::open(&path).unwrap();
        let before = ContentRevision::of_file(&open()).unwrap();
        let again = ContentRevision::of_file(&open()).unwrap();
        assert_eq!(before, again);
        assert_eq!(testing_content_hash_count(), 1);
        assert_eq!(testing_content_hash_under_lock_count(), 0);
        let body = ContentRevision::body_hash(&open(), || Ok(())).unwrap();
        assert_eq!(before.content_hash, Some(body));
        assert_eq!(
            testing_content_hash_count(),
            1,
            "a second read of the same identity reuses the hash"
        );

        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"bbbbbbbb").unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);
        let after = ContentRevision::of_file(&open()).unwrap();
        assert_ne!(before.content_hash, after.content_hash);
        assert_eq!(testing_content_hash_count(), 2);
        assert_eq!(testing_content_hash_under_lock_count(), 0);
    }

    #[test]
    fn content_hash_refuses_while_the_inventory_lock_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.gguf");
        fs::write(&path, b"aaaaaaaa").unwrap();
        testing_reset_content_hash_counts();
        let file = File::open(&path).unwrap();
        let guard = InventoryContentLock::enter();
        let refused = ContentRevision::of_file(&file).unwrap_err();
        assert!(refused.to_string().contains("inventory lock"), "{refused}");
        assert_eq!(testing_content_hash_count(), 0);
        assert_eq!(testing_content_hash_under_lock_count(), 1);
        drop(guard);
        let revision = ContentRevision::of_file(&file).unwrap();
        assert!(revision.content_hash.is_some());
        assert_eq!(testing_content_hash_count(), 1);
        assert_eq!(testing_content_hash_under_lock_count(), 1);
    }

    #[test]
    fn inventory_lock_refusal_ends_when_another_thread_drops_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.gguf");
        fs::write(&path, b"aaaaaaaa").unwrap();
        let file = File::open(&path).unwrap();
        let guard = InventoryContentLock::enter();
        let refused = ContentRevision::of_file(&file).unwrap_err();
        assert!(refused.to_string().contains("inventory lock"), "{refused}");
        std::thread::spawn(move || drop(guard)).join().unwrap();
        let revision = ContentRevision::of_file(&file).unwrap();
        assert!(revision.content_hash.is_some());
    }

    fn large_file(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(CHEAP_CONTENT_HASH_LIMIT + 1).unwrap();
        file.write_all(&[0x11]).unwrap();
        file.sync_all().unwrap();
        path
    }

    fn rewrite_first_byte(path: &std::path::Path, modified: std::time::SystemTime) {
        let mut file = OpenOptions::new().write(true).open(path).unwrap();
        file.write_all(&[0x22]).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
    }
}
