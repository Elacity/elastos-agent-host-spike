//! One successful installed release verification for Browser catalogue reads.
//! Real starts use `verify_installed_component_start` and always verify again.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use elastos_common::content_revision::{same_unix_metadata, ContentRevision};
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
    publisher_release_head_path, publisher_release_manifest_path,
};

use crate::sources::TrustedSource;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    uid: u32,
    nlink: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    is_file: bool,
    revision: ContentRevision,
}

impl FileState {
    fn new(meta: &fs::Metadata, is_file: bool, revision: ContentRevision) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mode: meta.mode(),
            uid: meta.uid(),
            nlink: meta.nlink(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            is_file,
            revision,
        }
    }

    fn same_metadata(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && self.len == other.len
            && self.mode == other.mode
            && self.uid == other.uid
            && self.nlink == other.nlink
            && self.mtime == other.mtime
            && self.mtime_nsec == other.mtime_nsec
            && self.ctime == other.ctime
            && self.ctime_nsec == other.ctime_nsec
            && self.is_file == other.is_file
    }

    /// A regular file needs a generation count or a content hash. Metadata
    /// alone is not a completed check when the platform has no change counter.
    fn content_was_checked(&self) -> bool {
        if !self.is_file {
            return true;
        }
        self.revision.generation.is_some() || self.revision.content_hash.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseKey {
    data: PathBuf,
    runtime: PathBuf,
    inputs: Vec<(PathBuf, Option<FileState>)>,
}

struct VerifiedRelease {
    key: ReleaseKey,
    components: Vec<u8>,
}

static VERIFIED: OnceLock<Mutex<Option<VerifiedRelease>>> = OnceLock::new();

fn file_state(path: &Path) -> Option<Option<FileState>> {
    file_state_with(path, true)
}

fn cheap_file_state(path: &Path) -> Option<Option<FileState>> {
    file_state_with(path, false)
}

fn file_state_with(path: &Path, content: bool) -> Option<Option<FileState>> {
    let meta = match fs::symlink_metadata(path) {
        // A reader can follow sources.json through a link. The link's own
        // metadata cannot describe changes to its target, so do not cache it.
        Ok(meta) if meta.file_type().is_symlink() => return None,
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None, // Unreadable inputs always take the full verifier path.
    };
    // Directories have no file body. A regular file records a content hash of
    // the whole body when the platform has no generation count. A cheap read
    // records the same metadata and the generation count, and hashes only
    // when that identity is not the one already checked.
    let state = if meta.is_file() {
        let (opened, revision) = match regular_file_revision(path, content) {
            Ok(opened) => opened,
            Err(_) => return None,
        };
        if !same_unix_metadata(&meta, &opened) {
            return None;
        }
        FileState::new(&opened, true, revision)
    } else {
        let settled = fs::symlink_metadata(path).ok()?;
        if settled.is_file()
            || settled.file_type().is_symlink()
            || !same_unix_metadata(&meta, &settled)
        {
            return None;
        }
        FileState::new(&settled, false, ContentRevision::metadata_only())
    };
    Some(Some(state))
}

/// Open `path`, require the descriptor to be that same regular file, and
/// return the descriptor's metadata with its content revision.
///
/// `content` hashes the body. A cheap read records only the generation count,
/// which is empty on systems that do not report one.
fn regular_file_revision(
    path: &Path,
    content: bool,
) -> std::io::Result<(fs::Metadata, ContentRevision)> {
    let listed = fs::symlink_metadata(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !same_opened_file(&listed, &opened) {
        return Err(std::io::Error::other("opened file does not match the path"));
    }
    let revision = if content {
        ContentRevision::of_file(&file)?
    } else {
        ContentRevision {
            generation: ContentRevision::generation(&file),
            content_hash: None,
        }
    };
    let settled = file.metadata()?;
    // `metadata` follows a symlink. A link that replaced the path after the
    // open must still name the file whose bytes were read.
    let followed = fs::metadata(path)?;
    if !same_opened_file(&opened, &settled)
        || !same_opened_file(&settled, &followed)
        || ContentRevision::generation(&file) != revision.generation
    {
        return Err(std::io::Error::other(
            "file changed while reading its revision",
        ));
    }
    Ok((settled, revision))
}

fn same_opened_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    left.is_file()
        && right.is_file()
        && left.dev() == right.dev()
        && left.ino() == right.ino()
        && left.len() == right.len()
        && left.mtime() == right.mtime()
        && left.mtime_nsec() == right.mtime_nsec()
        && left.ctime() == right.ctime()
        && left.ctime_nsec() == right.ctime_nsec()
}

fn key(data: &Path, runtime: &Path, source: &TrustedSource) -> Option<ReleaseKey> {
    release_key(data, runtime, source, true)
}

fn cheap_key(data: &Path, runtime: &Path, source: &TrustedSource) -> Option<ReleaseKey> {
    release_key(data, runtime, source, false)
}

fn release_key(
    data: &Path,
    runtime: &Path,
    source: &TrustedSource,
    content: bool,
) -> Option<ReleaseKey> {
    if crate::install_transaction::InstallTransaction::has_pending_recovery(runtime) {
        return None;
    }
    let publisher_head = publisher_release_head_path(data);
    let publisher_release = publisher_release_manifest_path(data);
    let installed_head = installation_release_head_path(data);
    let installed_release = installation_release_manifest_path(data);
    let paths = [
        data.to_path_buf(),
        data.join("components.json"),
        data.join("sources.json"),
        data.join("installation"),
        data.join(".elastos.installation-migrate"),
        runtime.to_path_buf(),
        PathBuf::from(&source.install_path),
        runtime.parent()?.to_path_buf(),
        publisher_head.parent()?.to_path_buf(),
        publisher_head,
        publisher_release,
        installed_head,
        installed_release,
    ];
    let mut paths = paths.into_iter().collect::<BTreeSet<_>>();
    // The signed-input reader checks each directory below the data root. A
    // changed parent permission or a replaced intermediate directory also
    // makes the cached result stale.
    for parent in [
        publisher_release_head_path(data),
        installation_release_head_path(data),
    ] {
        let mut current = parent.parent()?;
        while current.starts_with(data) {
            paths.insert(current.to_path_buf());
            if current == data {
                break;
            }
            current = current.parent()?;
        }
    }
    let inputs = paths
        .into_iter()
        .map(|path| {
            let state = if content {
                file_state(&path)?
            } else {
                cheap_file_state(&path)?
            };
            Some((path, state))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ReleaseKey {
        data: data.to_path_buf(),
        runtime: runtime.to_path_buf(),
        inputs,
    })
}

fn same_verified_identity(stored: &ReleaseKey, cheap: &ReleaseKey) -> bool {
    stored.data == cheap.data
        && stored.runtime == cheap.runtime
        && stored.inputs.len() == cheap.inputs.len()
        && stored
            .inputs
            .iter()
            .zip(cheap.inputs.iter())
            .all(|(stored, cheap)| {
                stored.0 == cheap.0 && same_input(stored.1.as_ref(), cheap.1.as_ref())
            })
}

fn same_input(stored: Option<&FileState>, cheap: Option<&FileState>) -> bool {
    match (stored, cheap) {
        (None, None) => true,
        (Some(stored), Some(cheap)) => {
            stored.same_metadata(cheap)
                && stored.revision.generation == cheap.revision.generation
                && stored.content_was_checked()
        }
        _ => false,
    }
}

fn reused_components(data: &Path, runtime: &Path, source: &TrustedSource) -> Option<Vec<u8>> {
    let cheap = cheap_key(data, runtime, source)?;
    let guard = VERIFIED.get_or_init(Default::default).lock().ok()?;
    let cached = guard.as_ref()?;
    if same_verified_identity(&cached.key, &cheap) {
        Some(cached.components.clone())
    } else {
        None
    }
}

pub(super) fn verified_components(
    data: &Path,
    runtime: &Path,
    source: &TrustedSource,
) -> anyhow::Result<Vec<u8>> {
    if let Some(components) = reused_components(data, runtime, source) {
        return Ok(components);
    }
    let data = data.to_path_buf();
    let runtime = runtime.to_path_buf();
    let source = source.clone();
    off_worker(move || verify_and_store(&data, &runtime, &source))
}

fn verify_and_store(
    data: &Path,
    runtime: &Path,
    source: &TrustedSource,
) -> anyhow::Result<Vec<u8>> {
    let before = key(data, runtime, source);
    #[cfg(all(test, target_os = "macos"))]
    count_verification(data);
    let (_, components) =
        crate::installed_release::read_signed_release(data, runtime, source, false, true)?;
    let after = key(data, runtime, source);
    if before.is_some() && before == after {
        if let Ok(mut guard) = VERIFIED.get_or_init(Default::default).lock() {
            *guard = Some(VerifiedRelease {
                key: after.unwrap(),
                components: components.clone(),
            });
        }
    }
    Ok(components)
}

thread_local! {
    static OFF_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Run `work` on Tokio's blocking pool when the caller is an async worker.
/// A thread that is already on that pool, or a process with no runtime,
/// runs `work` directly. A current-thread runtime still uses `spawn_blocking`;
/// `block_in_place` is only for the multi-thread pool.
fn off_worker<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    if OFF_WORKER.with(Cell::get) {
        return work();
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return work();
    };
    let run = move || {
        OFF_WORKER.with(|flag| flag.set(true));
        work()
    };
    if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
        tokio::task::block_in_place(|| finish_blocking(run))
    } else {
        finish_blocking(run)
    }
}

fn finish_blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let task = tokio::task::spawn_blocking(move || {
        let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        let _ = tx.send(value);
    });
    let value = match rx.recv() {
        Ok(Ok(value)) => value,
        Ok(Err(payload)) => std::panic::resume_unwind(payload),
        Err(_) => panic!("catalogue content check was cancelled"),
    };
    drop(task);
    value
}

#[cfg(test)]
fn verify_off_worker_for_test(
    data: PathBuf,
    runtime: PathBuf,
    source: crate::sources::TrustedSource,
) -> (anyhow::Result<Vec<u8>>, std::thread::ThreadId, u64) {
    off_worker(move || {
        let start = elastos_common::content_revision::testing_content_hash_count();
        let result = verify_and_store(&data, &runtime, &source);
        let hashed =
            elastos_common::content_revision::testing_content_hash_count().saturating_sub(start);
        (result, std::thread::current().id(), hashed)
    })
}

#[cfg(all(test, target_os = "macos"))]
static VERIFICATIONS: OnceLock<Mutex<std::collections::HashMap<PathBuf, usize>>> = OnceLock::new();

#[cfg(all(test, target_os = "macos"))]
fn count_verification(data: &Path) {
    if let Ok(mut counts) = VERIFICATIONS.get_or_init(Default::default).lock() {
        *counts.entry(data.to_path_buf()).or_default() += 1;
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn verification_count(data: &Path) -> usize {
    VERIFICATIONS
        .get_or_init(Default::default)
        .lock()
        .ok()
        .and_then(|counts| counts.get(data).copied())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs::{self, FileTimes, OpenOptions};
    use std::io::Write as _;

    use super::*;

    fn clear_clocks(mut key: ReleaseKey) -> ReleaseKey {
        for (_, state) in &mut key.inputs {
            if let Some(state) = state {
                state.mtime = 0;
                state.mtime_nsec = 0;
                state.ctime = 0;
                state.ctime_nsec = 0;
            }
        }
        key
    }

    #[test]
    fn catalogue_cache_key_sees_same_size_inplace_rewrite_with_restored_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let runtime = data.join("runtime");
        fs::write(&runtime, b"runtime-bytes").unwrap();
        fs::write(data.join("components.json"), b"aaaaaaaaaa").unwrap();
        let source: crate::sources::TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "install_path": runtime,
        }))
        .unwrap();
        let before = key(data, &runtime, &source).expect("cache key");
        let again = key(data, &runtime, &source).expect("stable cache key");
        assert_eq!(before, again, "an unchanged release keeps its cache key");

        let components = data.join("components.json");
        let modified = fs::metadata(&components).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&components).unwrap();
        file.write_all(b"bbbbbbbbbb").unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);
        let after_meta = fs::metadata(&components).unwrap();
        assert_eq!(after_meta.len(), 10);
        assert_eq!(after_meta.modified().unwrap(), modified);

        let after = key(data, &runtime, &source).expect("rewritten cache key");
        assert_ne!(before, after);
        assert_ne!(
            clear_clocks(before),
            clear_clocks(after),
            "a same-tick rewrite must still change the catalogue cache key"
        );
    }

    #[test]
    fn catalogue_cache_key_skips_a_symlinked_component() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let runtime = data.join("runtime");
        fs::write(&runtime, b"runtime-bytes").unwrap();
        let real = data.join("components-real.json");
        fs::write(&real, b"aaaaaaaaaa").unwrap();
        std::os::unix::fs::symlink(&real, data.join("components.json")).unwrap();
        let source: crate::sources::TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "install_path": runtime,
        }))
        .unwrap();
        assert!(
            key(data, &runtime, &source).is_none(),
            "a symlink is not a cache key"
        );
    }

    /// This platform's `stat` has no generation count. A file above 4 MiB must
    /// still change the cache key after a same-size rewrite.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn catalogue_cache_key_sees_large_file_rewrite_without_a_generation_count() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let runtime = data.join("runtime");
        fs::write(&runtime, b"runtime-bytes").unwrap();
        let components = data.join("components.json");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&components)
            .unwrap();
        file.set_len(elastos_common::content_revision::CHEAP_CONTENT_HASH_LIMIT + 1)
            .unwrap();
        file.write_all(&[0x11]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let source: crate::sources::TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "install_path": runtime,
        }))
        .unwrap();
        let before = key(data, &runtime, &source).expect("cache key");
        let modified = fs::metadata(&components).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&components).unwrap();
        file.write_all(&[0x22]).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);
        assert_eq!(
            fs::metadata(&components).unwrap().len(),
            elastos_common::content_revision::CHEAP_CONTENT_HASH_LIMIT + 1
        );
        assert_eq!(
            fs::metadata(&components).unwrap().modified().unwrap(),
            modified
        );
        let after = key(data, &runtime, &source).expect("rewritten cache key");
        assert_ne!(
            clear_clocks(before),
            clear_clocks(after),
            "a file above 4 MiB must change the cache key when no generation count exists"
        );
    }

    fn fixture(dir: &Path) -> (PathBuf, crate::sources::TrustedSource) {
        let runtime = dir.join("runtime");
        fs::write(&runtime, b"runtime-bytes").unwrap();
        fs::write(dir.join("components.json"), b"aaaaaaaaaa").unwrap();
        let source = serde_json::from_value(serde_json::json!({
            "name": "fixture",
            "install_path": runtime,
        }))
        .unwrap();
        (runtime, source)
    }

    struct RestoreVerified(Option<VerifiedRelease>);

    impl Drop for RestoreVerified {
        fn drop(&mut self) {
            if let Ok(mut guard) = VERIFIED.get_or_init(Default::default).lock() {
                *guard = self.0.take();
            }
        }
    }

    fn install_cached(key: ReleaseKey, components: &[u8]) -> RestoreVerified {
        let mut guard = VERIFIED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let previous = guard.replace(VerifiedRelease {
            key,
            components: components.to_vec(),
        });
        drop(guard);
        RestoreVerified(previous)
    }

    fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    #[test]
    fn unchanged_catalogue_reuses_verified_bytes_without_hashing_again() {
        let _lock = cache_lock();
        let dir = tempfile::tempdir().unwrap();
        let (runtime, source) = fixture(dir.path());
        let stored = key(dir.path(), &runtime, &source).expect("cache key");
        let _restore = install_cached(stored, b"cached-components");
        elastos_common::content_revision::testing_reset_content_hash_counts();
        let bytes = verified_components(dir.path(), &runtime, &source).unwrap();
        assert_eq!(bytes, b"cached-components");
        assert_eq!(
            elastos_common::content_revision::testing_content_hash_count(),
            0,
            "an unchanged catalogue identity must not hash again"
        );

        let modified = fs::metadata(&runtime).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&runtime).unwrap();
        file.write_all(b"changed!!").unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);
        elastos_common::content_revision::testing_reset_content_hash_counts();
        assert!(verified_components(dir.path(), &runtime, &source).is_err());
        assert!(
            elastos_common::content_revision::testing_content_hash_count() >= 1,
            "a changed runtime must be hashed before it can be trusted again"
        );
    }

    #[test]
    fn catalogue_cache_does_not_trust_metadata_without_a_content_check() {
        let _lock = cache_lock();
        let dir = tempfile::tempdir().unwrap();
        let (runtime, source) = fixture(dir.path());
        let mut stored = key(dir.path(), &runtime, &source).expect("cache key");
        let mut stripped_a_file = false;
        for (_, state) in &mut stored.inputs {
            if let Some(state) = state {
                if state.is_file {
                    state.revision = ContentRevision::metadata_only();
                    stripped_a_file = true;
                }
            }
        }
        assert!(stripped_a_file, "the fixture must record a regular file");
        let _restore = install_cached(stored, b"unchecked");
        assert!(
            verified_components(dir.path(), &runtime, &source).is_err(),
            "metadata without a content hash or generation count is not a cache hit"
        );
    }

    #[test]
    fn catalogue_cache_does_not_trust_a_different_generation() {
        let _lock = cache_lock();
        let dir = tempfile::tempdir().unwrap();
        let (runtime, source) = fixture(dir.path());
        let mut stored = key(dir.path(), &runtime, &source).expect("cache key");
        let mut changed_generation = false;
        for (_, state) in &mut stored.inputs {
            if let Some(state) = state {
                if state.is_file && state.revision.content_hash.is_some() {
                    let next = state.revision.generation.unwrap_or(0).wrapping_add(1);
                    state.revision.generation = Some(next);
                    changed_generation = true;
                    break;
                }
            }
        }
        assert!(changed_generation, "the fixture must record a file hash");
        let _restore = install_cached(stored, b"stale-generation");
        assert!(
            verified_components(dir.path(), &runtime, &source).is_err(),
            "a different generation count is not the checked file"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn catalogue_content_hash_runs_off_the_async_worker() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, source) = fixture(dir.path());
        elastos_common::content_revision::testing_reset_content_hash_counts();
        let worker = std::thread::current().id();
        let (result, hasher, hashes) =
            verify_off_worker_for_test(dir.path().to_path_buf(), runtime, source);
        assert!(result.is_err(), "the fixture is not a signed release");
        assert!(hashes >= 1, "the cold read hashes the runtime");
        assert_ne!(hasher, worker, "the hash must leave the async worker");
        assert_eq!(
            elastos_common::content_revision::testing_content_hash_count(),
            0,
            "the async worker itself must not hash"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn catalogue_content_hash_runs_off_a_current_thread_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, source) = fixture(dir.path());
        elastos_common::content_revision::testing_reset_content_hash_counts();
        let worker = std::thread::current().id();
        let (result, hasher, hashes) =
            verify_off_worker_for_test(dir.path().to_path_buf(), runtime, source);
        assert!(result.is_err(), "the fixture is not a signed release");
        assert!(hashes >= 1, "the cold read hashes the runtime");
        assert_ne!(
            hasher, worker,
            "the hash must leave the current-thread runtime"
        );
        assert_eq!(
            elastos_common::content_revision::testing_content_hash_count(),
            0,
            "the runtime thread itself must not hash"
        );
    }
}
