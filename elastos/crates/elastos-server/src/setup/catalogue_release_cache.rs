//! Installed release checks for catalogue presentation only.
//! Starts and installation always verify independently.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
    publisher_release_head_path, publisher_release_manifest_path,
};

use crate::sources::TrustedSource;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct FileState {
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
}

impl From<fs::Metadata> for FileState {
    fn from(meta: fs::Metadata) -> Self {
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
        }
    }
}

impl FileState {
    /// How a file or folder differs from what a check saw.
    pub(super) fn change(old: &Option<Self>, now: &Option<Option<Self>>) -> Option<&'static str> {
        let (old, now) = match (old, now) {
            (_, None) => return Some("unreadable"),
            (None, Some(None)) => return None,
            (None, Some(Some(_))) => return Some("new"),
            (Some(_), Some(None)) => return Some("missing"),
            (Some(old), Some(Some(now))) => (old, now),
        };
        if (old.dev, old.ino) != (now.dev, now.ino) {
            Some("replaced")
        } else if (old.mode, old.uid) != (now.mode, now.uid) {
            Some("access")
        } else if old.len != now.len {
            Some("size")
        } else {
            (old != now).then_some("time")
        }
    }

    /// How a folder's identity, owner or access differs. Home writes its own files
    /// in some folders above an input, which changes their times and nothing the
    /// check depends on. Every file the check reads keeps its full state.
    pub(super) fn folder_change(
        old: &Option<Self>,
        now: &Option<Option<Self>>,
    ) -> Option<&'static str> {
        let (old, now) = match (old, now) {
            (_, None) => return Some("unreadable"),
            (None, Some(None)) => return None,
            (None, Some(Some(_))) => return Some("new"),
            (Some(_), Some(None)) => return Some("missing"),
            (Some(old), Some(Some(now))) => (old, now),
        };
        if (old.dev, old.ino) != (now.dev, now.ino) {
            Some("replaced")
        } else if (old.mode, old.uid) != (now.mode, now.uid) {
            Some("access")
        } else {
            None
        }
    }

    /// The stamp still falls in the current one-second tick.
    ///
    /// A same-size write on a one-second filesystem, or during a coarse Linux
    /// ctime tick, can keep both `mtime` and `ctime`. One second is the coarser
    /// of those two clocks. A stamp from this second, or from the future, is
    /// not safe to cache.
    pub(super) fn in_current_coarse_tick(&self) -> bool {
        coarse_unix_second_is_current(self.mtime) || coarse_unix_second_is_current(self.ctime)
    }
}

fn coarse_unix_second_is_current(seconds: i64) -> bool {
    let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return true;
    };
    let Ok(now_seconds) = i64::try_from(now.as_secs()) else {
        return true;
    };
    seconds >= now_seconds
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReleaseKey {
    data: PathBuf,
    runtime: PathBuf,
    source: serde_json::Value,
    inputs: Vec<(PathBuf, Option<FileState>)>,
}

impl ReleaseKey {
    fn home_folder(&self, path: &Path, publisher: &Path) -> bool {
        path.starts_with(&self.data) && path != publisher && publisher.starts_with(path)
    }

    fn publisher_stamps_stable(&self) -> bool {
        let publisher = publisher_release_head_path(&self.data);
        self.inputs.iter().all(|(path, state)| {
            self.home_folder(path, &publisher)
                || !state
                    .as_ref()
                    .is_some_and(FileState::in_current_coarse_tick)
        })
    }

    pub(super) fn stamps_in_current_coarse_tick(&self) -> bool {
        self.inputs
            .iter()
            .filter_map(|(_, state)| state.as_ref())
            .any(FileState::in_current_coarse_tick)
    }

    pub(super) fn is_current(&self) -> bool {
        self.changed_input().is_none()
    }

    /// The first input that is no longer current, and how it differs.
    pub(super) fn changed_input(&self) -> Option<(&PathBuf, &'static str)> {
        let publisher = publisher_release_head_path(&self.data);
        self.inputs.iter().find_map(|(path, state)| {
            let current = file_state(path);
            // Runtime creates its start lock and coordinates in the Home root
            // while the shell loads, and saves wallet, library and publisher
            // files in the folders above the publisher's release. Bind those
            // folders by identity and access mode. Each release input below
            // them keeps its full stamp.
            let how = if self.home_folder(path, &publisher) {
                FileState::folder_change(state, &current)
            } else {
                FileState::change(state, &current)
            }?;
            Some((path, how))
        })
    }
}

struct VerifiedRelease {
    key: ReleaseKey,
    components: Vec<u8>,
}

static VERIFIED: OnceLock<Mutex<Option<VerifiedRelease>>> = OnceLock::new();

type Publishers = BTreeMap<String, String>;
type PublisherSlot = Mutex<Option<(ReleaseKey, Publishers)>>;

/// Keep the installed reader's strict source policy separate from the Browser
/// probe, which can follow a linked source. Only the display names are shared.
pub(crate) fn catalogue_release_signers(data: &Path) -> anyhow::Result<Publishers> {
    static PUBLISHERS: PublisherSlot = Mutex::new(None);
    verified_publishers(&PUBLISHERS, data, super::installed_release_signers)
}

fn verified_publishers(
    cache: &PublisherSlot,
    data: &Path,
    verify: impl FnOnce(&Path) -> anyhow::Result<Publishers>,
) -> anyhow::Result<Publishers> {
    // The gateway runs this on a blocking worker. One slot, one verifier.
    // Take the snapshot after waiting, so every waiter checks the live files.
    // Neither startup nor the installation writer acquires this mutex.
    let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
    let Some(source) = super::installed_release_source(data)? else {
        return Ok(Publishers::new());
    };
    let runtime = fs::canonicalize(&source.install_path)?;
    if let Some((cached, publishers)) = slot.as_ref() {
        if cached.data == data
            && cached.runtime == runtime
            && cached.source == serde_json::to_value(&source)?
            && cached.publisher_stamps_stable()
            && cached.is_current()
        {
            return Ok(publishers.clone());
        }
    }

    *slot = None;
    let before = key(data, &runtime, &source);
    let stable = before
        .as_ref()
        .is_some_and(ReleaseKey::publisher_stamps_stable);
    let publishers = verify(data)?;
    if let Some(snapshot) = before {
        // Home may create its start lock in the data root during this read.
        // is_current checks that folder by identity and all signed files by stamp.
        if !snapshot.is_current() {
            return Ok(Publishers::new());
        }
        if stable {
            *slot = Some((snapshot, publishers.clone()));
        }
    }
    Ok(publishers)
}

#[cfg(test)]
#[test]
fn publisher_verification_discards_changed_inputs_and_skips_unstable_stamps() {
    let home = crate::installed_release::tests::Fixture::new();
    let data = &home.data;
    let cache = PublisherSlot::default();
    let names = Publishers::from([("app".into(), "did:example:publisher".into())]);
    let manifest = data.join("components.json");
    super::wait_until_browser_stamps_are_stable(data);
    let result = verified_publishers(&cache, data, |_| {
        // A second caller cannot begin its own read while this one verifies.
        assert!(matches!(
            cache.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        fs::write(&manifest, b"changed")?;
        Ok(names.clone())
    })
    .unwrap();
    assert!(result.is_empty());
    assert!(cache.lock().unwrap().is_none());
    // A future stamp reliably exercises the coarse-clock rule across a second boundary.
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&manifest)
        .unwrap()
        .set_modified(future)
        .unwrap();
    assert_eq!(
        verified_publishers(&cache, data, |_| Ok(names.clone())).unwrap(),
        names
    );
    assert!(cache.lock().unwrap().is_none());
}

/// A list whose time cannot tell a later change yet is read, and not kept.
#[cfg(test)]
#[test]
fn components_with_unstable_stamps_are_read_and_not_kept() {
    let home = crate::installed_release::tests::Fixture::new();
    let data = &home.data;
    let source = super::installed_release_source(data).unwrap().unwrap();
    let runtime = fs::canonicalize(&source.install_path).unwrap();
    let list = data.join("components.json");
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(&list).unwrap();
    file.set_modified(future).unwrap();
    let read = verified_components(data, &runtime, &source).unwrap();
    assert_eq!(read, fs::read(&list).unwrap());
    let kept = VERIFIED.get_or_init(Default::default).lock().unwrap();
    assert!(kept.as_ref().is_none_or(|kept| kept.key.data != *data));
}

pub(super) fn file_state(path: &Path) -> Option<Option<FileState>> {
    match fs::symlink_metadata(path) {
        // A reader can follow sources.json through a link. The link's own
        // metadata cannot describe changes to its target, so do not cache it.
        Ok(meta) if meta.file_type().is_symlink() => None,
        Ok(meta) => Some(Some(meta.into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None, // Unreadable inputs always take the full verifier path.
    }
}

fn key(data: &Path, runtime: &Path, source: &TrustedSource) -> Option<ReleaseKey> {
    if crate::install_transaction::InstallTransaction::has_pending_recovery(runtime) {
        return None;
    }
    inputs_key(data, runtime, source)
}

pub(super) fn inputs_key(
    data: &Path,
    runtime: &Path,
    source: &TrustedSource,
) -> Option<ReleaseKey> {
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
        crate::install_transaction::InstallTransaction::pending_recovery_path(runtime)?,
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
        source: serde_json::to_value(source).ok()?,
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
    let (_, components) = crate::installed_release::read_catalogue_release(data, runtime, source)?;
    let after = key(data, runtime, source);
    let stable = after
        .as_ref()
        .is_some_and(ReleaseKey::publisher_stamps_stable);
    if stable && before == after {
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
