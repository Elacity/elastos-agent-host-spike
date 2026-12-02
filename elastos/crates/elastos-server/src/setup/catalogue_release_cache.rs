//! One successful installed release verification for Browser catalogue reads.
//! Real starts use `verify_installed_component_start` and always verify again.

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
    revision: ContentRevision,
}

impl FileState {
    fn new(meta: &fs::Metadata, revision: ContentRevision) -> Self {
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
            revision,
        }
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
    let meta = match fs::symlink_metadata(path) {
        // A reader can follow sources.json through a link. The link's own
        // metadata cannot describe changes to its target, so do not cache it.
        Ok(meta) if meta.file_type().is_symlink() => return None,
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None, // Unreadable inputs always take the full verifier path.
    };
    // Directories have no file body. A regular file records a content hash of
    // the whole body when the platform has no generation count, so a same-tick
    // rewrite is visible there too.
    let state = if meta.is_file() {
        let (opened, revision) = match regular_file_revision(path) {
            Ok(opened) => opened,
            Err(_) => return None,
        };
        if !same_unix_metadata(&meta, &opened) {
            return None;
        }
        FileState::new(&opened, revision)
    } else {
        let settled = fs::symlink_metadata(path).ok()?;
        if !same_unix_metadata(&meta, &settled) {
            return None;
        }
        FileState::new(&settled, ContentRevision::metadata_only())
    };
    Some(Some(state))
}

/// Open `path`, require the descriptor to be that same regular file, and
/// return the descriptor's metadata with its content revision.
fn regular_file_revision(path: &Path) -> std::io::Result<(fs::Metadata, ContentRevision)> {
    let listed = fs::symlink_metadata(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !same_opened_file(&listed, &opened) {
        return Err(std::io::Error::other("opened file does not match the path"));
    }
    let revision = ContentRevision::of_file(&file)?;
    let settled = file.metadata()?;
    // `metadata` follows a symlink. A link that replaced the path after the
    // open must still name the file whose bytes were hashed.
    let followed = fs::metadata(path)?;
    if !same_opened_file(&opened, &settled) || !same_opened_file(&settled, &followed) {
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
        .map(|path| Some((path.clone(), file_state(&path)?)))
        .collect::<Option<Vec<_>>>()?;
    Some(ReleaseKey {
        data: data.to_path_buf(),
        runtime: runtime.to_path_buf(),
        inputs,
    })
}

pub(super) fn verified_components(
    data: &Path,
    runtime: &Path,
    source: &TrustedSource,
) -> anyhow::Result<Vec<u8>> {
    let before = key(data, runtime, source);
    if let Some(ref key) = before {
        if let Ok(guard) = VERIFIED.get_or_init(Default::default).lock() {
            if let Some(cached) = guard.as_ref() {
                if cached.key == *key {
                    return Ok(cached.components.clone());
                }
            }
        }
    }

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
}
