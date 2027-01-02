//! Identity files below the operator-selected, trusted Runtime data root.
//! Unix uses descriptor-bound paths. Windows refuses identity files until owner,
//! no-follow, and handle identity exist. The stable identity lock orders key
//! creation and credential mutations. Callers must release it before taking an
//! auth-state lock, or acquire auth before identity.

#[cfg(unix)]
use anyhow::Context;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::{collections::VecDeque, sync::Mutex};

#[cfg(unix)]
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::fs::{MetadataExt, OpenOptionsExt},
};

#[cfg(unix)]
pub(super) struct IdentityFiles {
    root: File,
    directory: File,
    _lock: File,
}

#[cfg(not(unix))]
pub(super) use portable::IdentityFiles;

/// Which file or folder this is and when it last changed. A new, renamed or
/// removed entry changes the times of its folder.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    file: (u64, u64, u64),
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
impl Stamp {
    fn of(found: &std::fs::Metadata) -> Self {
        Self {
            file: (found.dev(), found.ino(), found.size()),
            modified: (found.mtime(), found.mtime_nsec()),
            changed: (found.ctime(), found.ctime_nsec()),
        }
    }
}

/// The identity folder, its key and its credentials.
#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct Entries([Option<Stamp>; 3]);

#[cfg(unix)]
impl Entries {
    fn settled(&self) -> bool {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_secs() as i64);
        #[cfg(test)]
        let now = now + LATER.with(std::cell::Cell::get);
        self.0
            .iter()
            .flatten()
            .all(|stamp| stamp.changed.0 + 2 < now)
    }
}

/// What this process has forced to the disk, for the few Homes it serves.
#[cfg(unix)]
static FORCED: Mutex<VecDeque<Entries>> = Mutex::new(VecDeque::new());
#[cfg(unix)]
const FORCED_FOLDERS: usize = 8;

#[cfg(all(test, unix))]
thread_local! {
    static FORCED_SAVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Seconds that a test's clock is ahead of the files it has just made.
    static LATER: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

#[cfg(unix)]
impl IdentityFiles {
    pub(super) fn open(data_dir: &Path) -> anyhow::Result<Self> {
        Self::open_mode(data_dir, true)?.context("identity directory is missing")
    }

    pub(super) fn open_existing(data_dir: &Path) -> anyhow::Result<Self> {
        Self::open_existing_optional(data_dir)?.context("identity directory is missing")
    }

    /// Only the first directory opens may report an absent identity. Once the
    /// directory is open, lock and attachment failures belong to an existing
    /// identity and propagate to the caller.
    pub(super) fn open_existing_optional(data_dir: &Path) -> anyhow::Result<Option<Self>> {
        Self::open_mode(data_dir, false)
    }

    fn open_mode(data_dir: &Path, create: bool) -> anyhow::Result<Option<Self>> {
        if super::object_helper_process() {
            anyhow::bail!("the object helper does not open identity/");
        }
        if create {
            std::fs::create_dir_all(data_dir)?;
        }
        let root = match File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(data_dir)
        {
            Ok(root) => root,
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        validate_data_root(&root.metadata()?)?;
        if create {
            if unsafe { libc::mkdirat(root.as_raw_fd(), c"identity".as_ptr(), 0o700) } != 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error.into());
                }
            } else {
                root.sync_all()?;
            }
        }
        let directory = match open_at(&root, c"identity", libc::O_RDONLY | libc::O_DIRECTORY) {
            Ok(directory) => directory,
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        validate_owner(&directory.metadata()?)?;
        let lock = match open_at(
            &directory,
            c"identity.lock",
            libc::O_RDWR
                | if create {
                    libc::O_CREAT | libc::O_EXCL
                } else {
                    0
                },
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                open_at(&directory, c"identity.lock", libc::O_RDWR)
                    .context("open existing identity lock")?
            }
            Err(error) => return Err(error).context("create identity lock"),
        };
        validate_file(&lock)?;
        lock.lock()?;
        let files = Self {
            root,
            directory,
            _lock: lock,
        };
        files.ensure_lock_attached()?;
        Ok(Some(files))
    }

    fn ensure_lock_attached(&self) -> anyhow::Result<()> {
        self.ensure_attached()?;
        // A replaced lock must not create two independent writer groups.
        let current = open_at(&self.directory, c"identity.lock", libc::O_RDWR)?;
        if !same_file(&current, &self._lock)? {
            anyhow::bail!("identity lock changed while being acquired");
        }
        Ok(())
    }

    fn ensure_attached(&self) -> anyhow::Result<()> {
        let current = open_at(&self.root, c"identity", libc::O_RDONLY | libc::O_DIRECTORY)?;
        if !same_file(&current, &self.directory)? {
            anyhow::bail!("identity directory changed during persistence");
        }
        validate_owner(&current.metadata()?)
    }

    pub(super) fn sync(&self) -> anyhow::Result<()> {
        self.ensure_attached()?;
        #[cfg(test)]
        FORCED_SAVES.with(|saves| saves.set(saves.get() + 1));
        self.directory
            .sync_all()
            .map_err(|_| anyhow::anyhow!("identity replacement durability indeterminate"))?;
        Ok(())
    }

    /// The same, unless this process has already forced this very folder with
    /// these very files to the disk. Everything that Home signs reads the key,
    /// a dozen times for one opening of an app, and each time it waited for
    /// the disk to save a folder in which nothing had changed.
    pub(super) fn sync_changes(&self) -> anyhow::Result<()> {
        let found = self.entries()?;
        if FORCED.lock().is_ok_and(|forced| forced.contains(&found)) {
            return self.ensure_attached();
        }
        self.sync()?;
        // A file system can give two changes of one moment the same time. What
        // changed just now is forced again until it is clearly older.
        if found.settled() && self.entries()? == found {
            if let Ok(mut forced) = FORCED.lock() {
                forced.push_back(found);
                if forced.len() > FORCED_FOLDERS {
                    forced.pop_front();
                }
            }
        }
        Ok(())
    }

    fn entries(&self) -> anyhow::Result<Entries> {
        let stamp = |name| match open_at(&self.directory, name, libc::O_RDONLY | libc::O_NONBLOCK) {
            Ok(file) => file.metadata().map(|found| Some(Stamp::of(&found))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
        Ok(Entries([
            Some(Stamp::of(&self.directory.metadata()?)),
            stamp(c"device.key")?,
            stamp(c"credentials.json")?,
        ]))
    }

    pub(super) fn read(&self, name: &std::ffi::CStr) -> anyhow::Result<Option<Vec<u8>>> {
        self.ensure_attached()?;
        let mut file = match open_at(&self.directory, name, libc::O_RDONLY | libc::O_NONBLOCK) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        validate_file(&file)?;
        if name == c"device.key" && file.metadata()?.mode() & 0o077 != 0 {
            anyhow::bail!("identity device.key must be owner-only");
        }
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        if name == c"device.key" {
            file.take(33).read_to_end(&mut bytes)?;
        } else {
            file.read_to_end(&mut bytes)?;
        }
        self.ensure_attached()?;
        Ok(Some(std::mem::take(&mut *bytes)))
    }

    /// Before rename, errors preserve the old file. After rename, errors mean
    /// durability is indeterminate; the caller must reload, never roll back.
    pub(super) fn replace(
        &self,
        name: &std::ffi::CStr,
        bytes: &[u8],
        #[cfg(test)] fault: Option<SaveFault>,
    ) -> anyhow::Result<()> {
        self.ensure_attached()?;
        // Validate the existing destination without following it.
        if let Some(bytes) = self.read(name)? {
            let _bytes = zeroize::Zeroizing::new(bytes);
        }
        let temp = std::ffi::CString::new(format!(".identity-{}.tmp", uuid::Uuid::new_v4()))?;
        let mut file = open_at(
            &self.directory,
            &temp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            #[cfg(test)]
            if fault == Some(SaveFault::BeforeReplace) {
                anyhow::bail!("injected pre-replacement failure");
            }
            self.ensure_attached()?;
            if unsafe {
                libc::renameat(
                    self.directory.as_raw_fd(),
                    temp.as_ptr(),
                    self.directory.as_raw_fd(),
                    name.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            #[cfg(test)]
            if fault == Some(SaveFault::AfterReplace) {
                anyhow::bail!("identity replacement durability indeterminate (injected)");
            }
            self.directory
                .sync_all()
                .map_err(|_| anyhow::anyhow!("identity replacement durability indeterminate"))?;
            self.ensure_attached().map_err(|_| {
                anyhow::anyhow!("identity replacement durability indeterminate: directory changed")
            })?;
            Ok(())
        })();
        // Only this operation's exclusively created temporary name is removed.
        if result.is_err() {
            unsafe {
                libc::unlinkat(self.directory.as_raw_fd(), temp.as_ptr(), 0);
            }
        }
        result
    }
}

/// `device.key` with the checks of [`IdentityFiles::read`] and without its lock.
#[cfg(unix)]
pub(super) fn read_device_key_without_lock(
    data_dir: &Path,
) -> anyhow::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
    let root = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(data_dir)?;
    validate_data_root(&root.metadata()?)?;
    let directory = open_at(&root, c"identity", libc::O_RDONLY | libc::O_DIRECTORY)?;
    validate_owner(&directory.metadata()?)?;
    let file = match open_at(&directory, c"device.key", libc::O_RDONLY | libc::O_NONBLOCK) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    validate_file(&file)?;
    if file.metadata()?.mode() & 0o077 != 0 {
        anyhow::bail!("identity device.key must be owner-only");
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(33));
    file.take(33).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SaveFault {
    BeforeReplace,
    AfterReplace,
}

// Unix tests keep this path adapter. Windows refuses open, read, replace, and
// sync: the adapter has no owner-only mode, no-follow open, or parent sync.
#[cfg(any(not(unix), test))]
mod portable {
    #[cfg(test)]
    use super::SaveFault;
    #[cfg(unix)]
    use std::io::{Read, Write};
    #[cfg(unix)]
    use std::path::PathBuf;
    use std::{ffi::CStr, fs::File, path::Path};

    pub(crate) struct IdentityFiles {
        #[cfg(unix)]
        directory: PathBuf,
        _lock: File,
    }

    impl IdentityFiles {
        pub(crate) fn open(data_dir: &Path) -> anyhow::Result<Self> {
            Self::open_mode(data_dir, true)
        }

        pub(crate) fn open_existing(data_dir: &Path) -> anyhow::Result<Self> {
            Self::open_mode(data_dir, false)
        }

        #[cfg(not(unix))]
        pub(crate) fn open_existing_optional(_data_dir: &Path) -> anyhow::Result<Option<Self>> {
            Err(unsupported_identity_files())
        }

        #[cfg(unix)]
        fn open_mode(data_dir: &Path, create: bool) -> anyhow::Result<Self> {
            let directory = data_dir.join("identity");
            if create {
                std::fs::create_dir_all(&directory)?;
            }
            let path = directory.join("identity.lock");
            let lock = match File::options()
                .create_new(create)
                .read(true)
                .write(true)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    File::options().read(true).write(true).open(&path)?
                }
                Err(error) => return Err(error.into()),
            };
            lock.lock()?;
            Ok(Self {
                directory,
                _lock: lock,
            })
        }

        #[cfg(unix)]
        pub(crate) fn read(&self, name: &CStr) -> anyhow::Result<Option<Vec<u8>>> {
            let mut file = match File::open(self.directory.join(name.to_str()?)) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let mut bytes = zeroize::Zeroizing::new(Vec::new());
            if name == c"device.key" {
                file.take(33).read_to_end(&mut bytes)?;
            } else {
                file.read_to_end(&mut bytes)?;
            }
            Ok(Some(std::mem::take(&mut *bytes)))
        }

        #[cfg(unix)]
        pub(crate) fn sync(&self) -> anyhow::Result<()> {
            // std does not expose a portable parent-directory sync operation.
            std::fs::metadata(&self.directory)?;
            Ok(())
        }

        #[cfg(unix)]
        pub(crate) fn replace(
            &self,
            name: &CStr,
            bytes: &[u8],
            #[cfg(test)] fault: Option<SaveFault>,
        ) -> anyhow::Result<()> {
            let temp = self
                .directory
                .join(format!(".identity-{}.tmp", uuid::Uuid::new_v4()));
            let mut file = File::options().create_new(true).write(true).open(&temp)?;
            let result = (|| {
                file.write_all(bytes)?;
                file.sync_all()?;
                drop(file);
                #[cfg(test)]
                if fault == Some(SaveFault::BeforeReplace) {
                    anyhow::bail!("injected pre-replacement failure");
                }
                std::fs::rename(&temp, self.directory.join(name.to_str()?))?;
                #[cfg(test)]
                if fault == Some(SaveFault::AfterReplace) {
                    anyhow::bail!("identity replacement durability indeterminate (injected)");
                }
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&temp);
            }
            result
        }

        #[cfg(not(unix))]
        fn open_mode(_data_dir: &Path, _create: bool) -> anyhow::Result<Self> {
            Err(unsupported_identity_files())
        }

        #[cfg(not(unix))]
        pub(crate) fn read(&self, _name: &CStr) -> anyhow::Result<Option<Vec<u8>>> {
            Err(unsupported_identity_files())
        }

        #[cfg(not(unix))]
        pub(crate) fn sync_changes(&self) -> anyhow::Result<()> {
            self.sync()
        }

        #[cfg(not(unix))]
        pub(crate) fn sync(&self) -> anyhow::Result<()> {
            Err(unsupported_identity_files())
        }

        #[cfg(not(unix))]
        pub(crate) fn replace(
            &self,
            _name: &CStr,
            _bytes: &[u8],
            #[cfg(test)] _fault: Option<SaveFault>,
        ) -> anyhow::Result<()> {
            Err(unsupported_identity_files())
        }
    }

    #[cfg(not(unix))]
    fn unsupported_identity_files() -> anyhow::Error {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported on this platform",
        )
        .into()
    }

    #[cfg(unix)]
    #[test]
    fn portable_existing_reader_requires_state_without_creating_it() {
        let root = tempfile::tempdir().unwrap();
        assert!(IdentityFiles::open_existing(root.path()).is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        let files = IdentityFiles::open(root.path()).unwrap();
        files.replace(c"device.key", &[7; 32], None).unwrap();
        drop(files);
        let files = IdentityFiles::open_existing(root.path()).unwrap();
        assert_eq!(files.read(c"device.key").unwrap().unwrap(), vec![7; 32]);
        drop(files);
        let lock = root.path().join("identity/identity.lock");
        std::fs::remove_file(&lock).unwrap();
        assert!(IdentityFiles::open_existing(root.path()).is_err());
        assert!(!lock.exists());
    }

    #[cfg(unix)]
    #[test]
    fn portable_adapter_locks_and_replaces_without_changing_format() {
        let root = tempfile::tempdir().unwrap();
        let files = IdentityFiles::open(root.path()).unwrap();
        let other = File::options()
            .read(true)
            .write(true)
            .open(root.path().join("identity/identity.lock"))
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        files.replace(c"credentials.json", b"old", None).unwrap();
        assert!(files
            .replace(c"credentials.json", b"new", Some(SaveFault::BeforeReplace))
            .is_err());
        assert_eq!(files.read(c"credentials.json").unwrap().unwrap(), b"old");
        assert!(files
            .replace(c"credentials.json", b"new", Some(SaveFault::AfterReplace))
            .is_err());
        assert_eq!(files.read(c"credentials.json").unwrap().unwrap(), b"new");
        files.replace(c"device.key", &[7; 64], None).unwrap();
        assert_eq!(files.read(c"device.key").unwrap().unwrap().len(), 33);
        files.sync().unwrap();
        assert!(std::fs::read_dir(root.path().join("identity"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")));
        drop(files);
        other.try_lock().unwrap();
    }

    #[cfg(not(unix))]
    #[test]
    fn windows_identity_files_refuse_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let Err(opened) = IdentityFiles::open(root.path()) else {
            panic!("identity files opened on a platform without owner checks");
        };
        assert_eq!(
            opened
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(std::io::ErrorKind::Unsupported)
        );
        assert!(opened.to_string().contains("unsupported on this platform"));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);

        let Err(optional) = IdentityFiles::open_existing_optional(root.path()) else {
            panic!("optional identity files opened on a platform without owner checks");
        };
        assert_eq!(
            optional
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(std::io::ErrorKind::Unsupported)
        );

        let files = IdentityFiles {
            _lock: File::create(root.path().join("lock")).unwrap(),
        };
        for err in [
            files.read(c"device.key").unwrap_err(),
            files.replace(c"device.key", &[7; 32], None).unwrap_err(),
            files.sync().unwrap_err(),
        ] {
            assert!(
                err.to_string().contains("unsupported on this platform"),
                "{err}"
            );
        }
        assert!(!root.path().join("identity").exists());
        assert!(!root.path().join("device.key").exists());
    }
}

#[cfg(unix)]
fn open_at(directory: &File, name: &std::ffi::CStr, flags: libc::c_int) -> std::io::Result<File> {
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn validate_owner(metadata: &std::fs::Metadata) -> anyhow::Result<()> {
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
        anyhow::bail!("identity path must be owned by the Runtime user and not writable by others");
    }
    Ok(())
}

/// The data root keeps its owner's group permissions (Ubuntu umask 002), as the
/// installation writer admits it; the identity folder and files stay strict.
#[cfg(unix)]
fn validate_data_root(metadata: &std::fs::Metadata) -> anyhow::Result<()> {
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o002 != 0 {
        anyhow::bail!(
            "identity data root must be owned by the Runtime user and not world-writable"
        );
    }
    Ok(())
}

#[cfg(unix)]
fn validate_file(file: &File) -> anyhow::Result<()> {
    let metadata = file.metadata()?;
    validate_owner(&metadata)?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        anyhow::bail!("identity file must be regular with one link");
    }
    Ok(())
}

#[cfg(unix)]
fn same_file(left: &File, right: &File) -> std::io::Result<bool> {
    let left = left.metadata()?;
    let right = right.metadata()?;
    Ok(left.dev() == right.dev() && left.ino() == right.ino())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn existing_did_rechecks_fail_closed_after_directory_or_lock_removal() {
        for remove_directory in [false, true] {
            let root = tempfile::tempdir().unwrap();
            drop(IdentityFiles::open(root.path()).unwrap());
            let files = IdentityFiles::open_existing_optional(root.path())
                .unwrap()
                .unwrap();
            std::fs::remove_file(root.path().join("identity/identity.lock")).unwrap();
            if remove_directory {
                std::fs::remove_dir(root.path().join("identity")).unwrap();
            }
            let error = files.ensure_lock_attached().unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::NotFound
            );
        }
    }

    #[test]
    fn fresh_identity_lock_creation_is_safe_with_concurrent_openers() {
        let root = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    let files = IdentityFiles::open(root.path()).unwrap();
                    assert!(files.read(c"device.key").unwrap().is_none());
                });
            }
        });
        assert_eq!(
            std::fs::read_dir(root.path().join("identity"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn identity_files_are_private_and_parent_or_file_redirection_is_rejected() {
        for name in [
            "identity",
            "device.key",
            "credentials.json",
            "identity.lock",
        ] {
            let root = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let sentinel = outside.path().join("sentinel");
            std::fs::write(&sentinel, b"preserved").unwrap();
            if name == "identity" {
                symlink(outside.path(), root.path().join(name)).unwrap();
                assert!(IdentityFiles::open(root.path()).is_err());
            } else {
                drop(IdentityFiles::open(root.path()).unwrap());
                let target = root.path().join("identity").join(name);
                if target.exists() {
                    std::fs::remove_file(&target).unwrap();
                }
                symlink(&sentinel, &target).unwrap();
                if name == "identity.lock" {
                    assert!(IdentityFiles::open(root.path()).is_err());
                } else {
                    let files = IdentityFiles::open(root.path()).unwrap();
                    let name = std::ffi::CString::new(name).unwrap();
                    assert!(files.read(&name).is_err());
                    assert!(files.replace(&name, b"replacement", None).is_err());
                }
            }
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserved");
        }
        let root = tempfile::tempdir().unwrap();
        let files = IdentityFiles::open(root.path()).unwrap();
        files.replace(c"device.key", &[7; 32], None).unwrap();
        files
            .replace(c"credentials.json", b"encrypted fixture", None)
            .unwrap();
        for name in ["device.key", "credentials.json", "identity.lock"] {
            let mode = std::fs::metadata(root.path().join("identity").join(name))
                .unwrap()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(files.directory.metadata().unwrap().mode() & 0o777, 0o700);
        files.replace(c"device.key", &[7; 64], None).unwrap();
        assert_eq!(files.read(c"device.key").unwrap().unwrap().len(), 33);
    }

    #[test]
    fn identity_descriptor_refuses_replaced_parent_without_touching_redirect() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let files = IdentityFiles::open(root.path()).unwrap();
        files.replace(c"credentials.json", b"old", None).unwrap();
        std::fs::rename(root.path().join("identity"), root.path().join("retained")).unwrap();
        symlink(outside.path(), root.path().join("identity")).unwrap();
        assert!(files.replace(c"credentials.json", b"new", None).is_err());
        assert!(files.read(c"credentials.json").is_err());
        assert_eq!(
            std::fs::read(root.path().join("retained/credentials.json")).unwrap(),
            b"old"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn identity_files_reject_hard_links_non_files_and_unsafe_permissions() {
        let root = tempfile::tempdir().unwrap();
        let files = IdentityFiles::open(root.path()).unwrap();
        let target = root.path().join("identity/credentials.json");
        files.replace(c"credentials.json", b"old", None).unwrap();
        let link = root.path().join("alias");
        std::fs::hard_link(&target, &link).unwrap();
        assert!(files.replace(c"credentials.json", b"new", None).is_err());
        assert_eq!(std::fs::read(&link).unwrap(), b"old");
        std::fs::remove_file(&link).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(files.read(c"credentials.json").is_err());
        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert!(files.read(c"credentials.json").is_err());
        std::fs::set_permissions(
            root.path().join("identity"),
            std::fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        assert!(files.read(c"device.key").is_err());
        assert!(IdentityFiles::open(root.path()).is_err());
    }

    #[test]
    fn identity_accepts_group_writable_data_root_and_keeps_identity_folder_strict() {
        let root = tempfile::tempdir().unwrap();
        let set = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        set(root.path(), 0o770);
        drop(IdentityFiles::open(root.path()).unwrap());
        IdentityFiles::open_existing(root.path()).unwrap();
        set(&root.path().join("identity"), 0o770);
        assert!(IdentityFiles::open_existing(root.path()).is_err());
        set(&root.path().join("identity"), 0o700);
        set(root.path(), 0o777);
        assert!(IdentityFiles::open_existing(root.path()).is_err());
        set(root.path(), 0o700);
    }

    /// Home reads its key for everything it signs. Reading it waits for the
    /// disk only while the folder holds something that this process has not
    /// forced there yet.
    #[test]
    fn a_folder_that_did_not_change_is_forced_to_the_disk_once() {
        let root = tempfile::tempdir().unwrap();
        let saves = |loads: usize| {
            let before = FORCED_SAVES.with(std::cell::Cell::get);
            let keys: Vec<_> = (0..loads)
                .map(|_| crate::store::load_or_create_device_key(root.path()).unwrap())
                .collect();
            assert!(keys.iter().all(|key| key == &keys[0]));
            (FORCED_SAVES.with(std::cell::Cell::get) - before, *keys[0])
        };
        // The first load makes the key, which has a forced save of its own.
        // Files of this very moment could change once more without a trace.
        let (forced, key) = saves(5);
        assert_eq!(forced, 4);
        LATER.with(|later| later.set(10));
        assert_eq!(saves(20), (1, key));

        // Whatever changes in the folder is forced again: the credentials, and
        // a key that another program put there.
        let files = IdentityFiles::open(root.path()).unwrap();
        let credentials = root.path().join("identity/credentials.json");
        let sealed = crate::store::encrypt_data(&key, b"{}").unwrap();
        files.replace(c"credentials.json", &sealed, None).unwrap();
        drop(files);
        assert_eq!(saves(20), (1, key));
        std::fs::remove_file(credentials).unwrap();
        assert_eq!(saves(20), (1, key));
        let other = root.path().join("identity/other.key");
        std::fs::write(&other, [9; 32]).unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::rename(&other, root.path().join("identity/device.key")).unwrap();
        assert_eq!(saves(20), (1, [9; 32]));
        LATER.with(|later| later.set(0));
        assert_eq!(saves(3), (0, [9; 32]));
    }

    #[test]
    fn identity_key_replacement_faults_leave_complete_old_or_new_bytes() {
        for fault in [SaveFault::BeforeReplace, SaveFault::AfterReplace] {
            let root = tempfile::tempdir().unwrap();
            let files = IdentityFiles::open(root.path()).unwrap();
            assert!(files.replace(c"device.key", &[7; 32], Some(fault)).is_err());
            let key = files.read(c"device.key").unwrap();
            assert_eq!(
                key,
                if fault == SaveFault::BeforeReplace {
                    None
                } else {
                    Some(vec![7; 32])
                }
            );
            assert!(std::fs::read_dir(root.path().join("identity"))
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")));
        }
    }
}
