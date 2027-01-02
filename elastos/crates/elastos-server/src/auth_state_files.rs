//! Secret auth-state files and the lock files beside them.

use std::fs::File;
use std::path::Path;

#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

#[cfg(unix)]
use std::io::Read;
use std::io::{ErrorKind, Write};

use anyhow::{anyhow, Context};
use serde::Serialize;
#[cfg(unix)]
use sha2::{Digest, Sha256};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Per-Home mutexes for one process: one map of them per caller. The map
/// keeps one entry per distinct Home the process opens, for the life of the
/// process, like the other per-Home state maps.
pub(crate) type HomeMutexes = OnceLock<Mutex<HashMap<PathBuf, &'static Mutex<()>>>>;

/// The SHA-256 of the sign-in records.
pub(crate) fn records_digest(bytes: &[u8]) -> [u8; 32] {
    static LAST: LastDigests = LastDigests(Mutex::new(Vec::new()));
    LAST.digest(bytes, |bytes| {
        <sha2::Sha256 as sha2::Digest>::digest(bytes).into()
    })
}

type Digested = std::sync::Arc<(Vec<u8>, [u8; 32])>;

/// Nearly every request of a page reads the sign-in records, many times a
/// second, and they rarely change. So all their bytes are compared with the
/// ones digested last, and only other bytes are digested.
struct LastDigests(Mutex<Vec<Digested>>);

impl LastDigests {
    fn digest(&self, bytes: &[u8], digest: impl Fn(&[u8]) -> [u8; 32]) -> [u8; 32] {
        let last = || {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // The comparison runs without the lock, on references to the kept bytes.
        let known = last().clone();
        if let Some(same) = known.iter().find(|known| known.0 == bytes) {
            return same.1;
        }
        let digested = digest(bytes);
        let mut last = last();
        last.insert(0, std::sync::Arc::new((bytes.to_vec(), digested)));
        last.truncate(2);
        digested
    }
}

/// The stable per-Home key: the canonical data folder. A folder that does not
/// exist yet resolves through its deepest existing ancestor, so one Home keeps
/// one key across its creation, and two spellings of one folder (a symlink,
/// `dir/.`) share one key. This only reads the path; it never creates one.
pub(crate) fn home_key(data_dir: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(data_dir) {
        return canonical;
    }
    let absolute = if data_dir.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(data_dir))
            .unwrap_or_else(|_| data_dir.to_path_buf())
    } else {
        data_dir.to_path_buf()
    };
    let mut parts: Vec<std::path::Component<'_>> = absolute.components().collect();
    let mut suffix = Vec::new();
    while !parts.is_empty() {
        let prefix: PathBuf = parts.iter().collect();
        if let Ok(mut canonical) = std::fs::canonicalize(&prefix) {
            for component in suffix.into_iter().rev() {
                match component {
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        canonical.pop();
                    }
                    other => canonical.push(other.as_os_str()),
                }
            }
            return canonical;
        }
        if let Some(last) = parts.pop() {
            suffix.push(last);
        }
    }
    absolute
}

/// This Home's mutex in `locks`, keyed by the canonical data folder. It is
/// leaked so a held guard can be `'static`. A process that opens many Homes,
/// as the test suite does, keeps one Home's writers out of another's queue.
pub(crate) fn home_mutex(locks: &'static HomeMutexes, data_dir: &Path) -> &'static Mutex<()> {
    let key = home_key(data_dir);
    let mut homes = locks
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    homes
        .entry(key)
        .or_insert_with(|| Box::leak(Box::new(Mutex::new(()))))
}

/// The auth-state mutation mutex of one Home. The state file lock is still
/// taken under it.
pub(crate) fn auth_state_mutation_lock(data_dir: &Path) -> &'static Mutex<()> {
    static LOCKS: HomeMutexes = OnceLock::new();
    home_mutex(&LOCKS, data_dir)
}

#[cfg(not(unix))]
fn unsupported_on_this_platform() -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported on this platform",
    )
    .into()
}

#[cfg(unix)]
pub(crate) fn open_new_secret_file(path: &Path) -> anyhow::Result<File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    options
        .open(path)
        .with_context(|| format!("failed to create secret state file {path:?}"))
}

#[cfg(not(unix))]
pub(crate) fn open_new_secret_file(_path: &Path) -> anyhow::Result<File> {
    Err(unsupported_on_this_platform())
}

/// The data folder of this Home, before a save below it. It keeps the rights
/// that an earlier installer or the owner's umask gave it (0755, 0775), as Home
/// starts and signs in over it. Every folder below it stays owner-only.
#[cfg(unix)]
pub(crate) fn ensure_own_data_root(data_dir: &Path) -> anyhow::Result<()> {
    elastos_runtime::provider::installed_release::check_directory_mode(data_dir, 0o002, false)
        .context("this Home's data folder must be its owner's, and not everybody may change it")
}

#[cfg(not(unix))]
pub(crate) fn ensure_own_data_root(_data_dir: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
pub(crate) fn ensure_regular_auth_parent(data_dir: &Path, parent: &Path) -> anyhow::Result<()> {
    let relative = parent
        .strip_prefix(data_dir)
        .map_err(|_| anyhow!("auth state path escaped its data root"))?;
    let mut current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let metadata = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                match std::fs::create_dir(&current) {
                    // Another program of this Home made it a moment ago. What
                    // stands there is looked at below like any other folder.
                    Err(err) if err.kind() != ErrorKind::AlreadyExists => {
                        return Err(err).with_context(|| {
                            format!("failed to create auth state path {current:?}")
                        });
                    }
                    _ => {}
                }
                std::fs::symlink_metadata(&current).with_context(|| {
                    format!("failed to inspect created auth state path {current:?}")
                })?
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to inspect auth state path {current:?}"));
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            anyhow::bail!("auth state path must use regular non-symlink directories");
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn ensure_regular_auth_parent(_data_dir: &Path, _parent: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
#[rustfmt::skip]
pub(crate) fn open_regular_lock_file(path: &Path, label: &str) -> anyhow::Result<File> {
    if elastos_identity::object_helper_process() && path.file_name().is_some_and(|n| n == "audit-chain-required.json.lock") {
        // Runtime holds this lock while it writes both records. Before Runtime
        // makes it, the helper locks the Auth folder.
        let mut options = OpenOptions::new();
        options.read(true).custom_flags(libc::O_NOFOLLOW);
        match options.open(path) {
            Ok(file) if file.metadata()?.is_file() => return Ok(file),
            Ok(_) => anyhow::bail!("{label} lock must be a regular non-symlink file"),
            Err(err) if err.kind() != ErrorKind::NotFound => return Err(err).with_context(|| format!("failed to open {label} lock {path:?}")),
            Err(_) => {}
        }
        let folder = path.parent().context("audit lock has no folder")?;
        return options.custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(folder).with_context(|| format!("failed to open {label} folder {folder:?}"));
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let file = options
        .open(path)
        .with_context(|| format!("failed to open {label} lock {path:?}"))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        anyhow::bail!("{label} lock must be a regular non-symlink file");
    }
    // The mode belongs to the inode this descriptor already holds.
    #[cfg(test)]
    before_lock_file_mode(path);
    restrict_open_file_mode(&file, 0o600)
        .with_context(|| format!("failed to restrict secret file permissions for {path:?}"))?;
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn open_regular_lock_file(_path: &Path, _label: &str) -> anyhow::Result<File> {
    Err(unsupported_on_this_platform())
}

/// The object helper refuses these sign-in and audit records, and the
/// temporary names `write_secret_bytes_atomic` builds for them. Lock files
/// stay openable: a read still has to take the lock, and the lock is not the
/// record.
pub(crate) const OBJECT_HELPER_AUTH_WRITE_REFUSAL: &str =
    "object helper refuses to write Home sign-in files";

pub(crate) const OBJECT_HELPER_CHECKPOINT_REFUSAL: &str =
    "object helper refuses to repair the audit checkpoint";

/// Runtime alone opens the recovery archive key. The helper never reads or creates it.
#[cfg(unix)]
pub(crate) const OBJECT_HELPER_RECOVERY_KEY_REFUSAL: &str =
    "only Runtime can open the recovery archive key";

/// Runtime or the helper looked for the archive key and found none.
#[cfg(any(unix, test))]
pub(crate) const RECOVERY_ARCHIVE_KEY_MISSING: &str = "the recovery archive key is missing";

/// The archive key exists, but its mode is not owner-only.
#[cfg(unix)]
pub(crate) const RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS: &str =
    "the recovery archive key permissions are unsafe";

/// A leftover plaintext archive key sits beside the wrapped envelope.
#[cfg(unix)]
pub(crate) const RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE: &str =
    "a plaintext recovery archive key is present beside the wrapped key";

fn auth_sign_in_family(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name == "auth-state.json"
        || name == "audit-chain-required.json"
        || name == "owner-audit-required.json"
        || (name.starts_with(".auth-state.json.") && name.ends_with(".tmp"))
        || (name.starts_with(".audit-chain-required.json.") && name.ends_with(".tmp"))
        || (name.starts_with(".owner-audit-required.json.") && name.ends_with(".tmp"))
}

/// Open `path` with `O_NOFOLLOW` and `fchmod` it to `mode` when the mode
/// differs. A symlink fails the open and its target stays as it is.
#[cfg(all(test, unix))]
pub(crate) fn restrict_nofollow_mode(path: &Path, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);
    let file = options
        .open(path)
        .with_context(|| format!("failed to open {path:?} to restrict its mode"))?;
    let metadata = file.metadata()?;
    if metadata.file_type().is_symlink() {
        anyhow::bail!("refusing to change the mode of a symlink {path:?}");
    }
    restrict_open_file_mode(&file, mode)
        .with_context(|| format!("failed to restrict secret file permissions for {path:?}"))
}

#[cfg(all(test, unix))]
thread_local! {
    static SECRET_MODE_NARROWS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Exact owner-only file mode. Special bits (`0o1600`, `0o2600`, `0o4600`) fail.
#[cfg(unix)]
pub(crate) fn is_exact_private_file_mode(mode: u32) -> bool {
    mode & 0o7777 == 0o600
}

#[cfg(unix)]
fn restrict_open_file_mode(file: &File, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let current = file.metadata()?.permissions().mode() & 0o7777;
    if current == mode {
        return Ok(());
    }
    #[cfg(test)]
    SECRET_MODE_NARROWS.with(|count| count.set(count.get() + 1));
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .context("failed to restrict secret file permissions")
}

#[cfg(all(test, unix))]
#[rustfmt::skip]
pub(crate) fn set_secret_file_permissions(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);
    let file = options
        .open(path)
        .with_context(|| format!("failed to restrict secret file permissions for {path:?}"))?;
    let metadata = file.metadata()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("secret file must be a regular non-symlink file");
    }
    restrict_open_file_mode(&file, 0o600)
        .with_context(|| format!("failed to restrict secret file permissions for {path:?}"))
}

#[cfg(not(unix))]
pub(crate) fn set_secret_file_permissions(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RegularFileIdentity {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    pub(crate) mtime_secs: i64,
    pub(crate) mtime_nanos: i64,
    pub(crate) ctime_secs: i64,
    pub(crate) ctime_nanos: i64,
    pub(crate) len: u64,
    /// Sha256 of an audit activation record. Other files leave this zero.
    /// A same-length rewrite can keep the inode and the timestamps, so the
    /// activation cache has to bind the bytes as well.
    pub(crate) content_hash: [u8; 32],
}

#[cfg(unix)]
pub(crate) fn regular_file_identity_from_metadata(
    metadata: &std::fs::Metadata,
    label: &str,
) -> anyhow::Result<RegularFileIdentity> {
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("{label} must be a regular non-symlink file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(RegularFileIdentity {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mtime_secs: metadata.mtime(),
            mtime_nanos: metadata.mtime_nsec(),
            ctime_secs: metadata.ctime(),
            ctime_nanos: metadata.ctime_nsec(),
            len: metadata.len(),
            content_hash: [0; 32],
        })
    }
}

#[cfg(not(unix))]
pub(crate) fn regular_file_identity_from_metadata(
    _metadata: &std::fs::Metadata,
    _label: &str,
) -> anyhow::Result<RegularFileIdentity> {
    Err(unsupported_on_this_platform())
}

pub(crate) fn observe_optional_regular_file_identity(
    path: &Path,
    label: &str,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    #[cfg(unix)]
    if activation_record_file(path) {
        return observe_activation_record_identity(path, label);
    }
    observe_regular_file_metadata(path, label)
}

fn observe_regular_file_metadata(
    path: &Path,
    label: &str,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) if object_helper_device_key_miss(path, &err) => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {label} {path:?}"));
        }
    };
    Ok(Some(regular_file_identity_from_metadata(&metadata, label)?))
}

#[cfg(unix)]
fn activation_record_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "audit-chain-required.json")
}

#[cfg(unix)]
fn same_file_metadata(left: &RegularFileIdentity, right: &RegularFileIdentity) -> bool {
    left.dev == right.dev
        && left.ino == right.ino
        && left.mtime_secs == right.mtime_secs
        && left.mtime_nanos == right.mtime_nanos
        && left.ctime_secs == right.ctime_secs
        && left.ctime_nanos == right.ctime_nanos
        && left.len == right.len
}

/// The activation file changed between the stat and the read.
#[cfg(unix)]
#[derive(Debug)]
struct ActivationReadRace;

#[cfg(unix)]
impl std::fmt::Display for ActivationReadRace {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("audit chain activation record changed while it was read")
    }
}

#[cfg(unix)]
impl std::error::Error for ActivationReadRace {}

/// Identity of `audit-chain-required.json`, including its bytes. Metadata alone
/// misses a same-length rewrite that lands in the same timestamp, and the
/// verified auth cache would then leave the old checkpoint in place.
#[cfg(unix)]
fn observe_activation_record_identity(
    path: &Path,
    label: &str,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    for _ in 0..4 {
        let Some(mut identity) = observe_regular_file_metadata(path, label)? else {
            return Ok(None);
        };
        match activation_record_content_hash(path, label, &identity) {
            Ok(content_hash) => {
                identity.content_hash = content_hash;
                return Ok(Some(identity));
            }
            Err(error) if error.is::<ActivationReadRace>() => {}
            Err(error) => return Err(error),
        }
    }
    Err(ActivationReadRace.into())
}

#[cfg(unix)]
fn activation_record_content_hash(
    path: &Path,
    label: &str,
    expected: &RegularFileIdentity,
) -> anyhow::Result<[u8; 32]> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(ActivationReadRace.into()),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {label} {path:?}"));
        }
    };
    let opened = regular_file_identity_from_metadata(&file.metadata()?, label)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {label} {path:?}"))?;
    let after = regular_file_identity_from_metadata(&file.metadata()?, label)?;
    let current = observe_regular_file_metadata(path, label)?;
    if !same_file_metadata(&opened, expected)
        || !same_file_metadata(&opened, &after)
        || current.is_none_or(|identity| !same_file_metadata(&identity, &after))
    {
        return Err(ActivationReadRace.into());
    }
    Ok(Sha256::digest(&bytes).into())
}

#[cfg(unix)]
fn remember_activation_bytes(held: &mut RegularFileIdentity, path: &Path, bytes: &[u8]) {
    if activation_record_file(path) {
        held.content_hash = Sha256::digest(bytes).into();
    }
}

#[rustfmt::skip]
fn object_helper_device_key_miss(path: &Path, err: &std::io::Error) -> bool {
    let key = path.ends_with(Path::new("identity").join("device.key"))
        || path.file_name().is_some_and(|n| n == ".object-helper-device-key-not-used");
    elastos_identity::object_helper_process() && key
        && (err.kind() == ErrorKind::PermissionDenied || err.raw_os_error() == Some(1))
}

#[cfg(unix)]
pub(crate) fn open_auth_directory(path: &Path) -> anyhow::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("cannot open directory {}", path.display()))
}

#[cfg(unix)]
pub(crate) fn check_secret_key_metadata(
    m: &std::fs::Metadata,
    uid: libc::uid_t,
) -> anyhow::Result<u32> {
    use anyhow::ensure;
    use std::os::unix::fs::MetadataExt;
    ensure!(
        m.is_file() && m.nlink() == 1,
        "the key must be a regular file with one link"
    );
    ensure!(m.uid() == uid, "another user owns the key file");
    Ok(m.mode() & 0o7777)
}

#[cfg(unix)]
pub(crate) fn open_secret_key(path: &Path) -> anyhow::Result<File> {
    open_checked_key(path, true)
}

/// Inspect the same open descriptor used for migration, without changing it.
#[cfg(unix)]
pub(crate) fn inspect_legacy_key(path: &Path) -> anyhow::Result<()> {
    let file = open_checked_key(path, false)?;
    anyhow::ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
    Ok(())
}

#[cfg(unix)]
fn open_checked_key(path: &Path, repair: bool) -> anyhow::Result<File> {
    anyhow::ensure!(
        !elastos_identity::object_helper_process(),
        OBJECT_HELPER_RECOVERY_KEY_REFUSAL
    );
    let legacy = plaintext_archive_key_path(path);
    let remedy = || {
        format!(
            say!("server.check_ownership_of_path_and_set_permissions"),
            path = path.display()
        )
    };
    let mut options = OpenOptions::new();
    options.read(true).write(legacy && repair);
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options
        .open(path)
        .with_context(|| format!("failed to read secret key. {}", remedy()))?;
    let uid = nix::unistd::Uid::effective().as_raw();
    let inspect = || check_secret_key_metadata(&file.metadata()?, uid);
    let mode = if repair {
        inspect().with_context(remedy)?
    } else {
        inspect()?
    };
    if !repair {
        anyhow::ensure!(
            is_exact_private_file_mode(mode) || (legacy && mode == 0o644),
            RECOVERY_ARCHIVE_KEY_UNSAFE_PERMISSIONS
        );
    } else if legacy && mode == 0o644 {
        set_open_secret_file_permissions(&file).with_context(remedy)?;
        anyhow::ensure!(inspect().with_context(remedy)? == 0o600, "{}", remedy());
        tracing::warn!("Runtime restored permissions 0600 on the recovery archive key");
    } else {
        anyhow::ensure!(is_exact_private_file_mode(mode), "{}", remedy());
    }
    Ok(file)
}

/// The wrapped envelope is read-only, including during startup.
#[cfg(unix)]
pub(crate) fn open_verified_private_file(path: &Path) -> anyhow::Result<File> {
    open_checked_key(path, false)
}

#[cfg(unix)]
pub(crate) fn remove_verified_archive_key(path: &Path, expected: &[u8; 32]) -> anyhow::Result<()> {
    use std::os::unix::fs::FileExt;
    use subtle::ConstantTimeEq;
    let parent = open_auth_directory(path.parent().context("missing key directory")?)?;
    let mut file = open_secret_key(path)?;
    let m = nix::sys::stat::fstat(&file)?;
    anyhow::ensure!(m.st_size == 32, "invalid recovery archive key length");
    let mut bytes = zeroize::Zeroizing::new([0; 32]);
    file.read_exact(&mut *bytes)?;
    anyhow::ensure!(
        bool::from(expected.ct_eq(&*bytes)),
        crate::home_key_custody::OTHER_ARCHIVE_KEY
    );
    let name = path.file_name().context("missing key name")?;
    let entry = nix::sys::stat::fstatat(&parent, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW)?;
    anyhow::ensure!(
        entry.st_dev == m.st_dev && entry.st_ino == m.st_ino,
        "the recovery archive key file changed during the check"
    );
    // Remove the verified name first. A crash during erasure must not
    // leave a partial key that blocks the next unlock.
    nix::unistd::unlinkat(&parent, name, nix::unistd::UnlinkatFlags::NoRemoveDir)?;
    parent.sync_all()?;
    file.write_all_at(&[0; 32], 0)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn sync_parent_directory(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        // General atomic writes can live directly under a linked Home.
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(parent)?
            .sync_all()?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn sync_parent_directory(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[rustfmt::skip]
pub(crate) fn refuse_object_helper_recovery_key_create(
    data_dir: &Path, principal_id: &str, root: &str,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    if elastos_identity::object_helper_process() {
        anyhow::bail!(OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    }
    let _ = (data_dir, principal_id, root);
    Ok(())
}

fn plaintext_archive_key_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("recovery-archive.key"))
}

pub(crate) fn write_secret_json_atomic(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    write_secret_bytes_atomic(path, &serde_json::to_vec_pretty(value)?).map(|_| ())
}

/// Removes what a stopped write left beside this file, by its name. The caller
/// holds the lock that every writer of the folder takes.
#[cfg(unix)]
pub(crate) fn remove_files(beside: &Path, left: impl Fn(&str) -> bool) -> anyhow::Result<()> {
    let folder = beside.parent().context("missing secret state directory")?;
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        if name.to_str().is_some_and(&left) {
            std::fs::remove_file(folder.join(name))?;
            sync_parent_directory(beside)?;
        }
    }
    Ok(())
}

#[rustfmt::skip]
pub(crate) fn write_secret_bytes_atomic(
    path: &Path,
    bytes: &[u8],
) -> anyhow::Result<Option<RegularFileIdentity>> {
    anyhow::ensure!(
        !plaintext_archive_key_path(path),
        "Home requires a wrapped archive key"
    );
    if elastos_identity::object_helper_process() && auth_sign_in_family(path) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let checkpoint = name == "audit-chain-required.json"
            || (name.starts_with(".audit-chain-required.json.") && name.ends_with(".tmp"));
        anyhow::bail!(if checkpoint { OBJECT_HELPER_CHECKPOINT_REFUSAL } else { OBJECT_HELPER_AUTH_WRITE_REFUSAL });
    }
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| anyhow!("secret state path has no file name"))?;
    // Reject a linked Auth folder before creating a file and sync that same directory.
    #[cfg(unix)]
    let parent = open_auth_directory(path.parent().context("missing secret state directory")?)?;
    let temp = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        unique
    ));
    let result = (|| -> anyhow::Result<Option<RegularFileIdentity>> {
        let mut file = open_new_secret_file(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)?;
        #[cfg(unix)]
        set_open_secret_file_permissions(&file)?;
        #[cfg(not(unix))]
        set_secret_file_permissions(path)?;
        #[cfg(unix)]
        parent.sync_all()?;
        #[cfg(test)]
        run_auth_state_write_hook(path)?;
        let mut held = regular_file_identity_from_metadata(&file.metadata()?, "secret state")?;
        #[cfg(unix)]
        remember_activation_bytes(&mut held, path, bytes);
        #[cfg(not(unix))]
        {
            let _ = (&mut held, path, bytes);
        }
        Ok(
            (observe_optional_regular_file_identity(path, "secret state")? == Some(held))
                .then_some(held),
        )
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
pub(crate) type AuthStateWriteHook = Box<dyn FnOnce(&Path) -> anyhow::Result<()> + Send>;
#[cfg(test)]
pub(crate) static AUTH_STATE_WRITE_HOOKS: OnceLock<Mutex<HashMap<PathBuf, AuthStateWriteHook>>> =
    OnceLock::new();

#[cfg(test)]
fn run_auth_state_write_hook(path: &Path) -> anyhow::Result<()> {
    let hook = AUTH_STATE_WRITE_HOOKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .remove(path);
    if let Some(hook) = hook {
        hook(path)?;
    }
    Ok(())
}

/// Sets mode `0600` on a descriptor the caller already holds.
#[cfg(unix)]
pub(crate) fn set_open_secret_file_permissions(file: &File) -> anyhow::Result<()> {
    restrict_open_file_mode(file, 0o600)
}

#[cfg(all(test, unix))]
thread_local! {
    static BEFORE_LOCK_FILE_MODE: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(all(test, unix))]
fn before_lock_file_mode(path: &Path) {
    BEFORE_LOCK_FILE_MODE.with(|hook| {
        if let Some(hook) = hook.take() {
            hook(path);
        }
    });
}

#[cfg(all(test, unix))]
fn clear_lock_file_mode_hook() {
    BEFORE_LOCK_FILE_MODE.with(|hook| hook.set(None));
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        clear_lock_file_mode_hook, open_regular_lock_file, set_open_secret_file_permissions,
        BEFORE_LOCK_FILE_MODE,
    };
    use std::fs::{self, File, OpenOptions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// Home and its helpers can need the folder at the same moment. Whoever comes
    /// second finds it made, and each one goes on.
    #[test]
    fn a_folder_that_somebody_else_just_made_is_no_failure() {
        for _ in 0..200 {
            let home = tempfile::tempdir().unwrap();
            let folder = home.path().join("ElastOS/System/Auth");
            let at_once = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        at_once.wait();
                        super::ensure_regular_auth_parent(home.path(), &folder).unwrap();
                    });
                }
            });
            assert!(folder.is_dir());
        }
        // A link that somebody put there in between is still refused.
        let home = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/tmp", home.path().join("ElastOS")).unwrap();
        let folder = home.path().join("ElastOS/System");
        super::ensure_regular_auth_parent(home.path(), &folder).unwrap_err();
    }

    /// The digest stands for exactly these bytes, however often it is asked for.
    #[test]
    fn records_are_digested_once_and_again_when_one_byte_changed() {
        let sha256 =
            |records: &[u8]| -> [u8; 32] { <sha2::Sha256 as sha2::Digest>::digest(records).into() };
        let (last, digests) = (
            super::LastDigests(Default::default()),
            std::cell::Cell::new(0),
        );
        let digest = |records: &[u8]| {
            last.digest(records, |records| {
                digests.set(digests.get() + 1);
                sha256(records)
            })
        };
        let mut records = b"{\"principals\":[],\"audit_events\":[]}".repeat(8_000);
        let expected = sha256(&records);
        for _ in 0..1_000 {
            assert_eq!(digest(&records), expected);
        }
        assert_eq!(digests.get(), 1, "unchanged records are digested again");
        for place in [0, records.len() / 2, records.len() - 1] {
            records[place] ^= 1;
            assert_eq!(digest(&records), sha256(&records));
            assert_ne!(digest(&records), expected, "byte {place} does not count");
            records[place] ^= 1;
            assert_eq!(digest(&records), expected);
        }
        assert!(digests.get() <= 7, "each change is digested once");
        let shorter = &records[..records.len() - 1];
        assert_eq!(digest(shorter), sha256(shorter));
        assert_eq!(super::records_digest(&records), expected);
        // Two Homes at most are kept, whatever a process reads.
        assert_eq!(last.0.lock().unwrap().len(), 2);
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn secret_writers_refuse_a_symlinked_auth_directory() {
        let home = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let system = home.path().join("ElastOS/System");
        fs::create_dir_all(&system).unwrap();
        let auth = system.join("Auth");
        std::os::unix::fs::symlink(target.path(), &auth).unwrap();
        assert!(
            super::write_secret_bytes_atomic(&auth.join("recovery-archive.key"), &[0; 32]).is_err()
        );
        assert!(
            super::write_secret_bytes_atomic(&auth.join("recovery-archive.key.enc"), b"{}")
                .is_err()
        );
        assert!(super::write_secret_json_atomic(&auth.join("auth-state.json"), &()).is_err());
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
    }

    #[test]
    fn plaintext_archive_key_writes_are_refused_and_wrapped_writes_still_pass() {
        let home = tempfile::tempdir().unwrap();
        let auth = home.path().join("ElastOS/System/Auth");
        fs::create_dir_all(&auth).unwrap();
        for name in [
            "recovery-archive.key",
            "Recovery-Archive.KEY",
            "recovery-archive.KEY",
            "RECOVERY-ARCHIVE.key",
        ] {
            let error = super::write_secret_bytes_atomic(&auth.join(name), &[7; 32]).unwrap_err();
            assert_eq!(error.to_string(), "Home requires a wrapped archive key");
            assert!(!auth.join(name).exists());
        }
        for name in ["", ".", ".."] {
            assert!(super::write_secret_bytes_atomic(&auth.join(name), &[7; 32]).is_err());
        }
        super::write_secret_bytes_atomic(&auth.join("recovery-archive.key.enc"), b"{}").unwrap();
        assert_eq!(
            fs::read(auth.join("recovery-archive.key.enc")).unwrap(),
            b"{}"
        );
        for name in [
            "note with spaces.json",
            "Keys:🌱.json",
            "recovery-archive.keys",
            "recoveryArchive.key",
            "recovery-archive.key?",
            "recovery-archive.key#",
            "[::1]",
        ] {
            let path = auth.join(name);
            super::write_secret_bytes_atomic(&path, b"{}").unwrap();
            assert_eq!(fs::read(path).unwrap(), b"{}");
        }
        let saved = auth.join("note with spaces.json");
        let mut record = serde_json::json!({
            "recovery-archive.key": "recovery-archive.key",
            "displayName": "My Home: 🌱",
            "commit": "1".repeat(40),
            "sha256": "a".repeat(64)
        });
        for _ in 0..24 {
            record = serde_json::json!({"data": record});
        }
        super::write_secret_json_atomic(&saved, &record).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(saved).unwrap()).unwrap(),
            record
        );
        assert!(!auth.join("recovery-archive.key").exists());
    }

    fn descriptor_mode(file: &File) -> u32 {
        file.metadata().unwrap().permissions().mode() & 0o777
    }

    fn write_mode(path: &Path, bytes: &[u8], bits: u32) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    }

    fn swap_lock_path_for_victim(locked: &Path) {
        let victim = locked.with_file_name("victim");
        fs::remove_file(locked).unwrap();
        std::os::unix::fs::symlink(&victim, locked).unwrap();
    }

    struct ClearHook;
    impl Drop for ClearHook {
        fn drop(&mut self) {
            clear_lock_file_mode_hook();
        }
    }

    #[test]
    fn swapped_lock_path_does_not_change_the_target_mode() {
        let _clear = ClearHook;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth-state.json.lock");
        let victim = dir.path().join("victim");
        write_mode(&victim, b"victim", 0o644);
        write_mode(&path, b"lock", 0o644);
        BEFORE_LOCK_FILE_MODE.with(|hook| hook.set(Some(swap_lock_path_for_victim)));
        let file = open_regular_lock_file(&path, "auth state").unwrap();
        assert!(fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(mode(&victim), 0o644, "symlink target mode changed");
        assert_eq!(descriptor_mode(&file), 0o600);
    }

    #[test]
    fn open_descriptor_mode_does_not_follow_a_swapped_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        let victim = dir.path().join("victim");
        write_mode(&victim, b"victim", 0o644);
        write_mode(&path, b"secret", 0o644);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        swap_lock_path_for_victim(&path);
        set_open_secret_file_permissions(&file).unwrap();
        assert_eq!(mode(&victim), 0o644, "symlink target mode changed");
        assert_eq!(descriptor_mode(&file), 0o600);
    }

    #[test]
    fn existing_loose_lock_ends_at_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth-state.json.lock");
        write_mode(&path, b"lock", 0o666);
        open_regular_lock_file(&path, "auth state").unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn unreadable_lock_is_refused_and_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth-state.json.lock");
        write_mode(&path, b"lock", 0o000);
        let error = open_regular_lock_file(&path, "auth state").unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("failed to open"), "{text}");
        assert!(
            error.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
            }),
            "{text}"
        );
        assert_eq!(mode(&path), 0o000);
    }

    #[test]
    fn unreadable_recovery_key_is_refused_and_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ElastOS/System/Auth/recovery-archive.key");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_mode(&path, &[7u8; 32], 0o000);
        let error = super::open_secret_key(&path).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("failed to read"), "{text}");
        assert_eq!(mode(&path), 0o000);
    }

    #[test]
    fn secret_mode_changes_only_when_it_differs_and_a_symlink_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recovery-archive.key");
        let victim = dir.path().join("victim");
        write_mode(&victim, b"victim", 0o644);
        write_mode(&path, b"key", 0o644);
        super::SECRET_MODE_NARROWS.with(|count| count.set(0));
        super::set_secret_file_permissions(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(super::SECRET_MODE_NARROWS.with(|count| count.get()), 1);
        super::set_secret_file_permissions(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            super::SECRET_MODE_NARROWS.with(|count| count.get()),
            1,
            "a matching mode does not fchmod again"
        );
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        let error = super::set_secret_file_permissions(&path).unwrap_err();
        assert!(
            format!("{error:#}").contains("failed to restrict secret file permissions"),
            "{error:#}"
        );
        assert_eq!(mode(&victim), 0o644, "symlink target mode changed");
    }

    #[test]
    fn a_directory_narrows_through_the_open_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folder");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        super::restrict_nofollow_mode(&path, 0o700).unwrap();
        assert_eq!(mode(&path), 0o700);
        super::restrict_nofollow_mode(&path, 0o700).unwrap();
        assert_eq!(mode(&path), 0o700);
    }

    #[test]
    fn activation_record_identity_distinguishes_same_length_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit-chain-required.json");
        let first = vec![b'a'; 64];
        let second = vec![b'b'; 64];
        fs::write(&path, &first).unwrap();
        let old =
            super::observe_optional_regular_file_identity(&path, "audit chain activation record")
                .unwrap()
                .unwrap();
        fs::write(&path, &second).unwrap();
        let mut live =
            super::observe_optional_regular_file_identity(&path, "audit chain activation record")
                .unwrap()
                .unwrap();
        assert_ne!(old.content_hash, live.content_hash);
        assert_ne!(old.content_hash, [0; 32]);
        live.dev = old.dev;
        live.ino = old.ino;
        live.mtime_secs = old.mtime_secs;
        live.mtime_nanos = old.mtime_nanos;
        live.ctime_secs = old.ctime_secs;
        live.ctime_nanos = old.ctime_nanos;
        live.len = old.len;
        assert_ne!(old, live);
    }

    #[test]
    fn this_process_can_write_a_sign_in_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth-state.json");
        super::write_secret_bytes_atomic(&path, b"{\"ok\":true}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"ok\":true}");
        assert!(!elastos_identity::object_helper_process());
    }

    /// An auth-state mutation held in one Home leaves another Home's
    /// mutation free, and the held Home's own mutation waits for it: the
    /// writer signals that it reached its mutation, stays unfinished while
    /// the lock is held, and finishes once it is released. With one process
    /// mutex for every Home, each Home's sign-in writes queued behind every
    /// other Home's. The 60 s receives only bound a hang on the old code.
    #[test]
    fn a_held_auth_mutation_in_one_home_leaves_another_home_free() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let (held_home, free_home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let held = super::auth_state_mutation_lock(held_home.path())
            .lock()
            .unwrap();
        let mutate = |dir: std::path::PathBuf| {
            let (sent, answer) = channel();
            let (reached, reached_rx) = channel();
            let writer = std::thread::spawn(move || {
                let _ = reached.send(());
                let done = crate::auth::set_guest_registration_enabled(&dir, true, 20);
                let _ = sent.send(done.map(drop).map_err(|err| err.to_string()));
            });
            (writer, answer, reached_rx)
        };
        let (same, same_answer, same_reached) = mutate(held_home.path().to_path_buf());
        same_reached
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the held Home's writer reached its mutation");
        let (other, other_answer, _) = mutate(free_home.path().to_path_buf());
        let other_home = other_answer.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(
            same_answer.recv_timeout(std::time::Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout),
            "the held Home's mutation stays unfinished while the lock is held"
        );
        assert!(
            !held_home
                .path()
                .join("ElastOS/System/Auth/auth-state.json")
                .exists(),
            "the held Home's mutation has not run while the lock is held"
        );
        drop(held);
        other.join().unwrap();
        same.join().unwrap();
        assert_eq!(other_home, Ok(Ok(())));
        assert_eq!(
            same_answer.recv_timeout(std::time::Duration::from_secs(60)),
            Ok(Ok(()))
        );
    }

    /// One Home keeps one mutex key before and after its folder exists: the
    /// key resolves through the deepest existing ancestor, so creating the
    /// folder does not move the key, and a symlinked parent resolves to the
    /// same key as the real one. Without the stable key, the writer below
    /// runs while the lock is still held.
    #[test]
    fn home_mutex_keeps_one_key_before_and_after_folder_creation() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let real_parent = tempfile::tempdir().unwrap();
        let alias_parent = real_parent.path().join("alias-parent");
        std::os::unix::fs::symlink(real_parent.path(), &alias_parent).unwrap();
        let home_alias = alias_parent.join("new-home");
        let held = super::auth_state_mutation_lock(&home_alias).lock().unwrap();
        fs::create_dir(&home_alias).unwrap();
        assert!(
            super::auth_state_mutation_lock(&home_alias)
                .try_lock()
                .is_err(),
            "the created folder resolves to the held key"
        );
        assert!(
            super::auth_state_mutation_lock(&real_parent.path().join("new-home"))
                .try_lock()
                .is_err(),
            "the real folder resolves to the held key"
        );
        let (sent, answer) = channel();
        let writer = std::thread::spawn(move || {
            let done = crate::auth::set_guest_registration_enabled(&home_alias, true, 20);
            let _ = sent.send(done.map(drop).map_err(|err| err.to_string()));
        });
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout),
            "the writer waits while the lock is held"
        );
        drop(held);
        writer.join().unwrap();
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_secs(60)),
            Ok(Ok(()))
        );

        // A deeper uncreated suffix keeps its key across its creation too.
        let deep = alias_parent.join("a/b/home");
        let held_deep = super::auth_state_mutation_lock(&deep).lock().unwrap();
        fs::create_dir_all(&deep).unwrap();
        assert!(
            super::auth_state_mutation_lock(&deep).try_lock().is_err(),
            "the deep folder resolves to its pre-creation key"
        );
        drop(held_deep);
    }

    /// Every spelling of one Home's folder shares one mutex: a writer holding
    /// the lock through a symlink keeps another writer out through the real
    /// folder, and `dir/.` is the same folder. Comparing paths as written
    /// would call these different keys; the canonical key does not.
    #[test]
    fn symlink_and_dot_spellings_share_one_auth_mutation_mutex() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let real_home = tempfile::tempdir().unwrap();
        let alias_home = real_home.path().join("alias-home");
        std::os::unix::fs::symlink(real_home.path(), &alias_home).unwrap();
        let held = super::auth_state_mutation_lock(&alias_home).lock().unwrap();
        assert!(
            super::auth_state_mutation_lock(real_home.path())
                .try_lock()
                .is_err(),
            "the real folder resolves to the held key"
        );
        assert!(
            super::auth_state_mutation_lock(&real_home.path().join("."))
                .try_lock()
                .is_err(),
            "the dot spelling resolves to the held key"
        );
        let real_path = real_home.path().to_path_buf();
        let (sent, answer) = channel();
        let writer = std::thread::spawn(move || {
            let done = crate::auth::set_guest_registration_enabled(&real_path, true, 20);
            let _ = sent.send(done.map(drop).map_err(|err| err.to_string()));
        });
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout),
            "the writer waits while the lock is held"
        );
        drop(held);
        writer.join().unwrap();
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_secs(60)),
            Ok(Ok(()))
        );
    }

    #[test]
    fn exact_private_file_mode_rejects_special_bits_and_restrict_clears_them() {
        for mode in [0o4600, 0o2600, 0o1600, 0o640, 0o400, 0o700] {
            assert!(!super::is_exact_private_file_mode(mode), "{mode:o}");
        }
        assert!(super::is_exact_private_file_mode(0o600));
        assert!(super::is_exact_private_file_mode(0o100600));
        for start in [0o1600, 0o2600, 0o4600] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("secret");
            write_mode(&path, b"secret", start);
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            set_open_secret_file_permissions(&file).unwrap();
            assert_eq!(
                fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o7777,
                0o600,
                "started {start:o}"
            );
        }
    }
}
