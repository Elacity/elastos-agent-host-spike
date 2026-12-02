//! Secret auth-state files and the lock files beside them.

use std::fs::File;
use std::path::Path;

#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use std::io::{ErrorKind, Write};

use anyhow::{anyhow, Context};
use serde::Serialize;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Per-Home mutexes for one process: one map of them per caller. The map
/// keeps one entry per distinct Home the process opens, for the life of the
/// process, like the other per-Home state maps.
pub(crate) type HomeMutexes = OnceLock<Mutex<HashMap<PathBuf, &'static Mutex<()>>>>;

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
                std::fs::create_dir(&current)
                    .with_context(|| format!("failed to create auth state path {current:?}"))?;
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
        // makes it, the helper locks the Auth folder, which Runtime never locks.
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

/// The recovery key is read. Creating it is the unfenced gateway's write.
#[cfg(unix)]
pub(crate) const OBJECT_HELPER_RECOVERY_KEY_REFUSAL: &str =
    "object helper refuses to create the recovery archive key";

fn auth_sign_in_family(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name == "auth-state.json"
        || name == "audit-chain-required.json"
        || (name.starts_with(".auth-state.json.") && name.ends_with(".tmp"))
        || (name.starts_with(".audit-chain-required.json.") && name.ends_with(".tmp"))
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

#[cfg(unix)]
fn restrict_open_file_mode(file: &File, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let current = file.metadata()?.permissions().mode() & 0o777;
    if current == mode {
        return Ok(());
    }
    #[cfg(test)]
    SECRET_MODE_NARROWS.with(|count| count.set(count.get() + 1));
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .context("failed to restrict secret file permissions")
}

#[cfg(unix)]
#[rustfmt::skip]
pub(crate) fn set_secret_file_permissions(path: &Path) -> anyhow::Result<()> {
    if elastos_identity::object_helper_process() && path.file_name().is_some_and(|n| n == "recovery-archive.key") { return Ok(()); }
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

#[rustfmt::skip]
fn object_helper_device_key_miss(path: &Path, err: &std::io::Error) -> bool {
    let key = path.ends_with(Path::new("identity").join("device.key"))
        || path.file_name().is_some_and(|n| n == ".object-helper-device-key-not-used");
    elastos_identity::object_helper_process() && key
        && (err.kind() == ErrorKind::PermissionDenied || err.raw_os_error() == Some(1))
}

/// Metadata stamp and SHA-256 content hash of `identity/device.key`.
///
/// The verified auth-state cache and audit baseline compare both the file
/// metadata (including Unix ctime) and the content digest, so a same-tick
/// in-place rewrite of `device.key` cannot keep a cached verification result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeviceKeyFileIdentity {
    pub(crate) file: RegularFileIdentity,
    pub(crate) content_hash: [u8; 32],
}

/// Observe `identity/device.key` metadata and hash its bytes under the caller's
/// existing auth-state / audit-activation lock.
pub(crate) fn observe_runtime_device_key_file_identity(
    data_dir: &Path,
) -> anyhow::Result<Option<DeviceKeyFileIdentity>> {
    let path = elastos_identity::device_key_path(data_dir);
    let Some(before) = observe_optional_regular_file_identity(&path, "runtime device key")? else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        observe_runtime_device_key_file_identity_unix(&path, before)
    }
    #[cfg(not(unix))]
    {
        let _ = before;
        Err(unsupported_on_this_platform())
    }
}

#[cfg(unix)]
fn observe_runtime_device_key_file_identity_unix(
    path: &Path,
    before: RegularFileIdentity,
) -> anyhow::Result<Option<DeviceKeyFileIdentity>> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    if elastos_identity::object_helper_process() {
        return Ok(None);
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            anyhow::bail!("runtime device key changed concurrently during readback");
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read runtime device key {path:?}"));
        }
    };
    let opened = regular_file_identity_from_metadata(&file.metadata()?, "runtime device key")?;
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(33));
    (&mut file)
        .take(33)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read runtime device key {path:?}"))?;
    let after = regular_file_identity_from_metadata(&file.metadata()?, "runtime device key")?;
    if before != opened
        || opened != after
        || observe_optional_regular_file_identity(path, "runtime device key")? != Some(after)
    {
        anyhow::bail!("runtime device key changed concurrently during readback");
    }
    let content_hash = Sha256::digest(bytes.as_slice()).into();
    Ok(Some(DeviceKeyFileIdentity {
        file: after,
        content_hash,
    }))
}

#[cfg(unix)]
pub(crate) fn sync_parent_directory(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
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
    if elastos_identity::object_helper_process()
        && !data_dir.join("ElastOS/System/Auth/recovery-archive.key").is_file()
        && crate::auth::load_principal_root_protection(data_dir, principal_id, root)?.is_some()
    { anyhow::bail!(OBJECT_HELPER_RECOVERY_KEY_REFUSAL); }
    let _ = (data_dir, principal_id, root);
    Ok(())
}

pub(crate) fn write_secret_json_atomic(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    write_secret_bytes_atomic(path, &serde_json::to_vec_pretty(value)?).map(|_| ())
}

#[rustfmt::skip]
pub(crate) fn write_secret_bytes_atomic(
    path: &Path,
    bytes: &[u8],
) -> anyhow::Result<Option<RegularFileIdentity>> {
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
        sync_parent_directory(path)?;
        #[cfg(test)]
        run_auth_state_write_hook(path)?;
        let held = regular_file_identity_from_metadata(&file.metadata()?, "secret state")?;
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

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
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
        let error = crate::auth::load_or_create_recovery_archive_key(dir.path()).unwrap_err();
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
}
