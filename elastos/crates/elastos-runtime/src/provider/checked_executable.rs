//! An executable pinned by the caller's verified release metadata.
use super::RestartFailure;
use elastos_common::ProviderAuthority;
use sha2::{Digest, Sha256};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::io::{Seek, SeekFrom};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::fd::{AsRawFd as _, FromRawFd as _};
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileExt as _;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::fs::PermissionsExt as _;
use std::{
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct PreparedExecutable {
    #[cfg(target_os = "linux")]
    file: std::fs::File,
    /// The verified bytes start with `#!`. Only a script needs its descriptor
    /// after exec, because its interpreter reopens `/proc/self/fd/N`.
    #[cfg(target_os = "linux")]
    script: bool,
    /// Owns the private executable copy or the Linux engine library staging.
    /// The provider bridge keeps these paths until the child is reaped, so a
    /// running child can still resolve its executable copy and libraries.
    /// The bridge keeps the lock until it reaps the provider. The lock is
    /// close-on-exec so the provider and its descendants receive no access to it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _private_dir: Option<tempfile::TempDir>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _liveness_lock: Option<std::fs::File>,
    /// The copy this start shares with others, and what it was at its check.
    #[cfg(target_os = "macos")]
    shared: Option<(std::sync::Arc<HeldCopy>, CopyState)>,
    exec_path: PathBuf,
}

/// One private copy that every start of the same program uses, because macOS
/// examines each new file for a long time and the same file only once. Its
/// bytes are checked again before every start. It goes with its last owner:
/// this value, or a program still running from it.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct CheckedCopy(std::sync::Mutex<Option<std::sync::Arc<HeldCopy>>>);

#[cfg(target_os = "macos")]
#[derive(Debug)]
struct HeldCopy {
    made: PreparedExecutable,
    digest: [u8; 32],
    file: std::fs::File,
    /// Set when it changed while a program started. No start uses it again.
    refused: std::sync::atomic::AtomicBool,
}

/// The size and last change of the copy. A write, a link or a new permission
/// changes the second. A program of this same user that mapped the file for
/// writing before is the exception; macOS checks the signed pages it runs.
#[cfg(target_os = "macos")]
type CopyState = (u64, i64, i64);

#[cfg(target_os = "macos")]
impl HeldCopy {
    fn state(&self) -> Result<CopyState, String> {
        let m = self
            .file
            .metadata()
            .map_err(|e| format!("it cannot be inspected: {e}"))?;
        Ok((m.size(), m.ctime(), m.ctime_nsec()))
    }

    /// The state is read before the bytes, so that a change during the check,
    /// or between the check and the start, shows when it is compared.
    fn check(&self) -> Result<CopyState, String> {
        if self.refused.load(std::sync::atomic::Ordering::Acquire) {
            return Err("it changed while a program started".into());
        }
        let state = self.state()?;
        let named = std::fs::symlink_metadata(self.made.exec_path())
            .map_err(|e| format!("it cannot be inspected: {e}"))?;
        let held = self.file.metadata().map_err(|e| e.to_string())?;
        if (named.dev(), named.ino()) != (held.dev(), held.ino())
            || held.nlink() != 1
            || held.uid() != unsafe { libc::geteuid() }
            || held.mode() & 0o7777 != 0o500
        {
            return Err(
                "another file is in its place, or it has another name or permission".into(),
            );
        }
        for folder in self.made.exec_path().ancestors().skip(1).take(2) {
            let m = std::fs::symlink_metadata(folder).map_err(|e| e.to_string())?;
            if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o7777 != 0o700 {
                return Err("its folder is a link or open to others".into());
            }
        }
        let mut file = &self.file;
        let digest = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| digest_of(&mut file))
            .map_err(|e| format!("it cannot be read: {e}"))?;
        if digest != self.digest {
            return Err("its bytes changed".into());
        }
        Ok(state)
    }
}

/// SHA-256 of what is left of a file, in bounded reads. Every start and every
/// app reads whole programs through this, so it uses the processor's own
/// instructions, also on ARM.
#[cfg(unix)]
pub(super) fn digest_of(file: &mut dyn std::io::Read) -> std::io::Result<[u8; 32]> {
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 64 * 1024]);
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hash.finalize().into()),
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(target_os = "macos")]
impl CheckedCopy {
    /// Home ends. The copy goes now, or with the last program that runs from it.
    pub fn end(&self) {
        self.0.lock().unwrap_or_else(|err| err.into_inner()).take();
    }

    /// The kept copy when it is still the checked program, else a new one made
    /// from the installed program, which is checked for it as for every copy.
    fn at_start(&self, program: &CheckedExecutable) -> Result<PreparedExecutable, String> {
        if !program.companions.is_empty() {
            return Err("a program with companions has no shared copy".into());
        }
        // Two starts at once: the second waits, then checks what the first made.
        let mut kept = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(held) = kept.as_ref().filter(|held| held.digest == program.digest) {
            match held.check() {
                Ok(state) => return Ok(PreparedExecutable::sharing(held, state)),
                Err(why) => tracing::warn!(
                    "Home's private copy of {} was refused: {why}. A new copy is made from the installed program",
                    program.path.display()
                ),
            }
        }
        *kept = None;
        let mut alone = program.duplicate();
        alone.one_copy = None;
        let made = alone.verify_at_spawn()?;
        let file = std::fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(made.exec_path())
            .map_err(|e| format!("provider executable copy cannot be opened: {e}"))?;
        let held = std::sync::Arc::new(HeldCopy {
            file,
            made,
            digest: program.digest,
            refused: Default::default(),
        });
        let state = held
            .check()
            .map_err(|why| format!("Home's new private copy of the program was refused: {why}"))?;
        *kept = Some(held.clone());
        Ok(PreparedExecutable::sharing(&held, state))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
const COPY_PREFIX: &str = "elastos-provider-";
#[cfg(any(target_os = "macos", target_os = "linux"))]
const COPY_LOCK: &str = ".copy-live.lock";
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn copy_root(data_dir: &Path) -> PathBuf {
    data_dir.join("provider-copies")
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn private_copy_root(data_dir: &Path, create: bool) -> Result<Option<PathBuf>, String> {
    if create {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("provider copy Home cannot be created: {e}"))?;
    }
    // A symlinked data directory is the real directory it names. The owner
    // and mode checks apply to that directory, not to the symlink inode.
    // Like installed-release admission, permit the owner's group on the Home
    // root (Ubuntu umask 002); provider-copies remains owner-only.
    let data_dir = &std::fs::canonicalize(data_dir)
        .map_err(|e| format!("provider copy Home cannot be inspected: {e}"))?;
    let home = std::fs::symlink_metadata(data_dir)
        .map_err(|e| format!("provider copy Home cannot be inspected: {e}"))?;
    if !home.is_dir()
        || home.uid() != unsafe { libc::geteuid() }
        || home.permissions().mode() & 0o7002 != 0
    {
        return Err("provider copy Home has unsafe ownership or permissions".into());
    }
    let root = copy_root(data_dir);
    if create {
        use std::os::unix::fs::DirBuilderExt as _;
        match std::fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!(
                    "provider copy directory cannot be created: {error}"
                ))
            }
        }
    }
    let metadata = match std::fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "provider copy directory cannot be inspected: {error}"
            ))
        }
    };
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o777 != 0o700
    {
        return Err("provider copy directory has unsafe ownership or permissions".into());
    }
    Ok(Some(root))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn create_copy_lock(directory: &Path) -> Result<std::fs::File, String> {
    create_liveness_lock(directory, "provider copy")
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn create_ipc_liveness_lock(directory: &Path) -> Result<std::fs::File, String> {
    create_liveness_lock(directory, "IPC")
}

// Launch takes IPC before copy, recovery takes the host lock first. Within
// each entry both take directory then marker (0 ms each, no retries).
// The directory protects the gap between open and flock. A crash in that
// gap releases it and leaves a normal 0600 marker for the next sweep.
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct DirectoryLock(std::fs::File);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        // Release even when a concurrent fork inherited the descriptor.
        if let Err(error) = self.0.unlock() {
            tracing::warn!("directory lock cannot be released: {error}");
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn lock_directory(path: &Path) -> std::io::Result<DirectoryLock> {
    let dir = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    dir.try_lock()?;
    Ok(DirectoryLock(dir))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn create_liveness_lock(directory: &Path, kind: &str) -> Result<std::fs::File, String> {
    let guard =
        lock_directory(directory).map_err(|e| format!("{kind} directory cannot be locked: {e}"))?;
    // Linux mkdir can inherit setgid even with 0700. Use the locked descriptor.
    guard
        .0
        .set_permissions(std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{kind} directory permissions cannot be set: {e}"))?;
    let file = open_marker(directory).map_err(|e| format!("{kind} lock cannot be created: {e}"))?;
    // A provider's standard streams can replace descriptors below three.
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(format!(
            "{kind} lock descriptor cannot be held: {}",
            std::io::Error::last_os_error()
        ));
    }
    let held = unsafe { std::fs::File::from_raw_fd(fd) };
    if unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        return Err(format!(
            "{kind} lock cannot be held: {}",
            std::io::Error::last_os_error()
        ));
    }
    held.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{kind} lock permissions cannot be set: {e}"))?;
    Ok(held)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open_marker(directory: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(directory.join(COPY_LOCK))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn remove_copy_contents(
    entries: impl IntoIterator<Item = std::io::Result<std::fs::DirEntry>>,
) -> std::io::Result<()> {
    for entry in entries {
        let entry = entry?;
        // A failed removal must leave the lock available for the next recovery.
        if entry.file_name() == COPY_LOCK {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Empty a folder that a boxed engine wrote in: folders without mode bits, as deep as it
/// likes. A folder inside a folder is first moved to the top, so two handles are enough
/// for any depth and the work grows only with the number of entries. Every step goes
/// through a handle and never through a link: what a link names is not the engine's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn empty_folder(path: &Path) {
    use super::bridge::{list_entries, lstat_at, open_directory, open_directory_at};
    use std::{ffi::CStr, os::fd::OwnedFd, os::unix::ffi::OsStrExt as _};
    // A real folder, opened for its owner. `None` is anything else, a link among it.
    let open = |above: &OwnedFd, name: &CStr| {
        let seen = lstat_at(above, name).ok()?;
        (seen.st_mode & libc::S_IFMT == libc::S_IFDIR).then_some(())?;
        let (fd, no_link) = (above.as_raw_fd(), libc::AT_SYMLINK_NOFOLLOW);
        // SAFETY: the handle and the name outlive the call.
        unsafe { libc::fchmodat(fd, name.as_ptr(), 0o700, no_link) };
        open_directory_at(above, name).ok()
    };
    // SAFETY: the handle and the name outlive the call.
    let remove = |above: &OwnedFd, name: &CStr, kind| unsafe {
        libc::unlinkat(above.as_raw_fd(), name.as_ptr(), kind)
    };
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let name = std::ffi::CString::new(name.as_bytes());
    let (Ok(above), Ok(name)) = (open_directory(above), name) else {
        return;
    };
    let Some(top) = open(&above, &name) else {
        return;
    };
    let (mut waiting, mut room) = (list_entries(&top).unwrap_or_default(), 100_000_u32);
    let moved = uuid::Uuid::new_v4();
    while let Some(name) = waiting.pop() {
        let Some(folder) = open(&top, &name) else {
            remove(&top, &name, 0);
            continue;
        };
        for inner in list_entries(&folder).unwrap_or_default() {
            room -= 1;
            if room == 0 {
                return;
            }
            if open(&folder, &inner).is_none() {
                remove(&folder, &inner, 0);
                continue;
            }
            let up = std::ffi::CString::new(format!("{moved}-{room}")).unwrap_or_default();
            let (from, to) = (folder.as_raw_fd(), top.as_raw_fd());
            // SAFETY: both handles and both names outlive the call.
            if unsafe { libc::renameat(from, inner.as_ptr(), to, up.as_ptr()) } == 0 {
                waiting.push(up);
            }
        }
        remove(&top, &name, libc::AT_REMOVEDIR);
    }
}

/// Sweep both shared roots even for a new Home or an unavailable copy root.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn recover_verified_copies(data_dir: &Path) -> Result<(), String> {
    recover_ipc(Path::new("/tmp"), "engine-bind-");
    // The sockets of the AI helper, in either place that `broker_ipc_root` takes.
    recover_ipc(Path::new("/tmp"), "em-");
    recover_ipc(&std::env::temp_dir(), "em-");
    if let Some(mac) = elastos_common::local_engine::graphics::this_mac() {
        recover_ipc(&mac.cache, super::engine_graphics::PREFIX);
    }
    if let Some(root) = private_copy_root(data_dir, false)? {
        recover_directories(&root, COPY_PREFIX)
            .map_err(|e| format!("provider copy directory cannot be listed: {e}"))?;
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn recover_ipc(root: &Path, prefix: &str) {
    if let Err(error) = root
        .canonicalize()
        .and_then(|root| recover_directories(&root, prefix))
    {
        tracing::warn!(prefix, "IPC directory recovery skipped: {error}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn recover_directories(root: &Path, prefix: &str) -> std::io::Result<()> {
    let entries = std::fs::read_dir(root)?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!("recovery entry cannot be read: {error}");
                continue;
            }
        };
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(prefix)) else {
            continue;
        };
        if suffix.len() != 6 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                tracing::warn!(path = %path.display(), "recovery directory cannot be inspected: {error}");
                continue;
            }
        };
        if !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.permissions().mode() & 0o7777 != 0o700
        {
            continue;
        }
        let lock_path = path.join(COPY_LOCK);
        let lock_meta = match std::fs::symlink_metadata(&lock_path) {
            Ok(meta)
                if meta.is_file()
                    && meta.uid() == unsafe { libc::geteuid() }
                    && meta.permissions().mode() & 0o7777 == 0o600 =>
            {
                meta
            }
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(path = %lock_path.display(), "liveness lock cannot be inspected: {error}");
                continue;
            }
        };
        // Inspect the marker first so recovery cannot get ahead of its creator.
        let _guard = match lock_directory(&path) {
            Ok(guard) => guard,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(error) => {
                tracing::warn!(path = %path.display(), "recovery directory cannot be locked: {error}");
                continue;
            }
        };
        let lock = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(path = %lock_path.display(), "liveness lock cannot be opened: {error}");
                continue;
            }
        };
        match lock.metadata() {
            Ok(meta) if (meta.dev(), meta.ino()) == (lock_meta.dev(), lock_meta.ino()) => {}
            Ok(_) => continue,
            Err(error) => {
                tracing::warn!(path = %lock_path.display(), "liveness lock changed: {error}");
                continue;
            }
        };
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::WouldBlock {
                tracing::warn!(path = %lock_path.display(), "liveness lock cannot be taken: {error}");
            }
            continue;
        }
        let removed = remove_if_unchanged(&path, &metadata, &lock_meta);
        if let Err(error) = removed {
            tracing::warn!(path = %path.display(), "recovery directory cannot be removed: {error}");
        }
        // A concurrent fork can inherit this descriptor before exec. Release
        // its shared lock now so a failed removal can be retried immediately.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) } < 0 {
            tracing::warn!(path = %lock_path.display(), "liveness lock cannot be released: {}", std::io::Error::last_os_error());
        }
    }
    Ok(())
}

// Recheck both names under the lock. Even a skipped candidate returns to
// LOCK_UN in the caller if another thread forked in the meantime.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn remove_if_unchanged(
    path: &Path,
    directory: &std::fs::Metadata,
    marker: &std::fs::Metadata,
) -> std::io::Result<()> {
    let identity = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.uid(), m.mode());
    let lock_path = path.join(COPY_LOCK);
    if identity(&std::fs::symlink_metadata(&lock_path)?) != identity(marker)
        || identity(&std::fs::symlink_metadata(path)?) != identity(directory)
    {
        return Ok(());
    }
    empty_folder(&path.join(super::engine_plan::Graphics::FOLDER));
    remove_copy_contents(std::fs::read_dir(path)?)?;
    std::fs::remove_file(lock_path)?;
    std::fs::remove_dir(path)
}

/// A private copy that macOS still checks stays, with its lock, until the answer.
#[cfg(target_os = "macos")]
impl Drop for PreparedExecutable {
    fn drop(&mut self) {
        if let Some(dir) = self._private_dir.take() {
            let folder = dir.path().to_path_buf();
            let held = (dir, self._liveness_lock.take());
            elastos_common::first_check::remove_after_check(&folder, held);
        }
    }
}

impl PreparedExecutable {
    /// Whether the provider still needs files of its private directory after
    /// exec: its own copy on macOS, and its companions on either system.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn has_private_dir(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.shared.is_some() {
            return true;
        }
        self._private_dir.is_some()
    }

    #[cfg(target_os = "macos")]
    fn sharing(held: &std::sync::Arc<HeldCopy>, state: CopyState) -> Self {
        Self {
            _private_dir: None,
            _liveness_lock: None,
            exec_path: held.made.exec_path.clone(),
            shared: Some((held.clone(), state)),
        }
    }

    /// A shared copy starts by its file number, `/.vol/<device>/<file>`. No
    /// rename of the copy or of a folder above it puts another program there.
    /// The sandbox still names it by `exec_path`, and so allows no start while
    /// another folder is in the place of one above it.
    #[cfg(all(target_os = "macos", any(test, not(elastos_unsupported_os_check))))]
    pub(super) fn start_path(&self) -> Result<PathBuf, String> {
        let Some((held, _)) = &self.shared else {
            return std::fs::canonicalize(&self.exec_path).map_err(|e| e.to_string());
        };
        let file = held.file.metadata().map_err(|e| e.to_string())?;
        Ok(format!("/.vol/{}/{}", file.dev(), file.ino()).into())
    }

    /// The bytes of a shared copy could change after its check and before the
    /// start. Ask this once the program runs and before it is given anything:
    /// an unchanged file is what started.
    #[cfg(target_os = "macos")]
    pub(super) fn confirm_started(&self) -> Result<(), String> {
        let Some((held, checked)) = &self.shared else {
            return Ok(());
        };
        if held.state().as_ref() == Ok(checked) {
            return Ok(());
        }
        held.refused
            .store(true, std::sync::atomic::Ordering::Release);
        Err("Home's private copy of the program changed while it started. Try again".into())
    }

    /// Keep the verified file (and private copy) alive with the command through exec.
    /// Call before adding other pre-exec actions. The command must use exec_path().
    /// Keep the returned owner alongside the child until it is reaped.
    pub fn bind_command(
        self,
        command: &mut std::process::Command,
    ) -> Result<std::sync::Arc<Self>, String> {
        use std::os::unix::process::CommandExt as _;
        if command.get_program() != self.exec_path().as_os_str() {
            return Err("checked executable command path differs".into());
        }
        let owner = std::sync::Arc::new(self);
        let held = std::sync::Arc::clone(&owner);
        unsafe {
            command.pre_exec(move || {
                #[cfg(target_os = "linux")]
                if held.script && libc::fcntl(held.fd(), libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Capture the owner on every host, including macOS.
                let _hold = &held;
                Ok(())
            });
        }
        Ok(owner)
    }

    /// Hold private library copies while executing the verified installed inode.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(super) fn attach_private_staging_dir(
        &mut self,
        data_dir: &Path,
    ) -> Result<PathBuf, String> {
        let root = private_copy_root(data_dir, true)?.unwrap();
        let private_dir = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir_in(&root)
            .map_err(|error| error.to_string())?;
        std::fs::set_permissions(private_dir.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
        let lock = create_copy_lock(private_dir.path())?;
        let path = std::fs::canonicalize(private_dir.path()).map_err(|error| error.to_string())?;
        self._private_dir = Some(private_dir);
        self._liveness_lock = Some(lock);
        Ok(path)
    }

    pub fn exec_path(&self) -> &Path {
        &self.exec_path
    }

    #[cfg(target_os = "linux")]
    pub(super) fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    #[cfg(target_os = "linux")]
    pub fn configure_command(&self, command: &mut tokio::process::Command) {
        use std::os::unix::process::CommandExt as _;
        // The kernel loads a native executable from /proc/self/fd/N before
        // close-on-exec runs, so an ELF provider inherits no extra descriptor.
        if !self.script {
            return;
        }
        let fd = self.fd();
        // A script interpreter reopens /proc/self/fd/N after exec, so the
        // child's descriptor must survive exec. The parent retains CLOEXEC.
        unsafe {
            command.as_std_mut().pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

/// The program at the pinned path is not the one the release names.
pub(super) const CHANGED_PROGRAM: &str =
    "provider executable differs from verified release checksum";

type ChainRestartCheck =
    fn(&Path, &Path, &ProviderAuthority) -> Result<CheckedExecutable, RestartFailure>;

/// The release owner supplies the signed component checksum. Runtime checks it
/// again immediately before each provider process starts.
pub struct CheckedExecutable {
    path: PathBuf,
    digest: [u8; 32],
    refusal: Option<String>,
    companions: Vec<(&'static str, CheckedExecutable)>,
    home_data_dir: Option<PathBuf>,
    chain_restart_check: Option<ChainRestartCheck>,
    /// An approved bundle provider sets this, and so does a provider with
    /// companions. On Linux that executable is copied into a private slot even
    /// when the staged file is executable.
    /// Every other provider leaves it unset and keeps the verified inode.
    private_copy_required: bool,
    #[cfg(target_os = "macos")]
    one_copy: Option<std::sync::Arc<CheckedCopy>>,
}

impl CheckedExecutable {
    pub fn pinned(path: &Path, checksum: &str) -> Result<Self, String> {
        let hex = checksum.strip_prefix("sha256:").unwrap_or("");
        let bytes = hex::decode(hex)
            .map_err(|_| "provider executable has an invalid SHA-256 release pin")?;
        let digest: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "provider executable has an invalid SHA-256 release pin")?;
        Ok(Self {
            path: path.to_path_buf(),
            digest,
            refusal: None,
            companions: Vec::new(),
            home_data_dir: None,
            chain_restart_check: None,
            private_copy_required: false,
            #[cfg(target_os = "macos")]
            one_copy: None,
        })
    }

    pub fn refused(path: &Path, reason: String) -> Self {
        Self {
            path: path.to_path_buf(),
            digest: [0; 32],
            refusal: Some(reason),
            companions: Vec::new(),
            home_data_dir: None,
            chain_restart_check: None,
            private_copy_required: false,
            #[cfg(target_os = "macos")]
            one_copy: None,
        }
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) fn home_data_dir(&self) -> Result<&Path, String> {
        self.home_data_dir
            .as_deref()
            .ok_or_else(|| "child watcher refused: Home data directory unavailable".into())
    }

    /// Bind the verified provider's private copy to the Home it serves.
    pub fn with_home_data_dir(mut self, data_dir: &Path) -> Self {
        self.home_data_dir = Some(data_dir.to_path_buf());
        self
    }

    /// The release owner admits the current chain capsule on each replacement.
    pub fn with_chain_restart_check(mut self, check: ChainRestartCheck) -> Self {
        self.chain_restart_check = Some(check);
        self
    }

    /// A replacement can keep the original executable or stop. A newly
    /// signed executable needs a new start with its own authority.
    pub fn recheck_chain_restart(
        &self,
        data: &Path,
        authority: &ProviderAuthority,
    ) -> Result<(), RestartFailure> {
        let refuse = |reason: &str| Err(RestartFailure::Final(reason.into()));
        let Some(check) = self.chain_restart_check else {
            return refuse("chain restart requires release admission");
        };
        // The resolver holds the canonical Home, but a pin can name it through a symlink.
        let resolve_home = |path: Option<&Path>| {
            path.ok_or_else(|| RestartFailure::Final("chain restart requires a Home".into()))?
                .canonicalize()
                .map_err(|e| RestartFailure::Retry(format!("chain restart cannot open Home: {e}")))
        };
        let home = resolve_home(Some(data))?;
        if resolve_home(self.home_data_dir.as_deref())? != home {
            return refuse("chain restart Home differs from the original Home");
        }
        let current = check(&home, &self.path, authority)?;
        if let Some(reason) = current.refusal {
            return refuse(&reason);
        }
        if current.path != self.path
            || resolve_home(current.home_data_dir.as_deref())? != home
            || current.digest != self.digest
        {
            return refuse("chain restart executable differs from the original pin");
        }
        Ok(())
    }

    /// Copy this executable into its private slot even when the file is
    /// already executable. An approved bundle provider asks for this, so a
    /// same-uid chmod cannot fexecve the live inode. Other providers leave
    /// the flag unset and keep the verified inode on Linux.
    pub fn require_private_copy(mut self) -> Self {
        self.private_copy_required = true;
        self
    }

    /// Start from the one copy that `copy` keeps, not from a new one each time.
    #[cfg(target_os = "macos")]
    pub fn with_checked_copy(mut self, copy: &std::sync::Arc<CheckedCopy>) -> Self {
        self.one_copy = Some(copy.clone());
        self
    }

    /// Names a program the provider starts itself, by the name it looks for
    /// beside its own executable. Runtime checks the program against its own
    /// release pin at each provider start and copies the checked bytes beside
    /// the provider's private copy. A refused or changed program refuses the
    /// provider, so the provider never starts a program Runtime did not check.
    pub fn with_companion(mut self, name: &'static str, program: CheckedExecutable) -> Self {
        self.companions.push((name, program));
        // The provider finds its companions in the private copy's directory.
        self.private_copy_required = true;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A second owned pin with the same path, digest, and Home. Chain restart
    /// keeps this beside the running bridge and passes it to the same start.
    pub(super) fn duplicate(&self) -> Self {
        Self {
            path: self.path.clone(),
            digest: self.digest,
            refusal: self.refusal.clone(),
            companions: self
                .companions
                .iter()
                .map(|(name, program)| (*name, program.duplicate()))
                .collect(),
            home_data_dir: self.home_data_dir.clone(),
            chain_restart_check: self.chain_restart_check,
            private_copy_required: self.private_copy_required,
            #[cfg(target_os = "macos")]
            one_copy: self.one_copy.clone(),
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_prepared(
        file: std::fs::File,
        private_dir: Option<tempfile::TempDir>,
        liveness_lock: Option<std::fs::File>,
    ) -> Result<PreparedExecutable, String> {
        // VM commands reserve 3..5 for disk leases. Keep the executable
        // descriptor above that range when their pre_exec actions install it.
        let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 64) };
        if fd < 0 {
            return Err(format!(
                "provider executable descriptor cannot be held: {}",
                std::io::Error::last_os_error()
            ));
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let mut magic = [0; 2];
        let read = file
            .read_at(&mut magic, 0)
            .map_err(|e| format!("provider executable cannot be read: {e}"))?;
        Ok(PreparedExecutable {
            file,
            script: read == 2 && magic == *b"#!",
            exec_path: format!("/proc/self/fd/{fd}").into(),
            _private_dir: private_dir,
            _liveness_lock: liveness_lock,
        })
    }

    pub(super) async fn verify_at_spawn_blocking(&self) -> Result<PreparedExecutable, String> {
        let executable = self.duplicate();
        tokio::task::spawn_blocking(move || executable.verify_at_spawn())
            .await
            .map_err(|_| "provider executable verification worker failed".to_string())?
    }

    /// The checked copies of the programs that this provider starts itself.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn companion_copies(
        &self,
        prepared: &PreparedExecutable,
    ) -> Result<Vec<(&'static str, PathBuf)>, String> {
        let Some(dir) = prepared._private_dir.as_ref() else {
            return Ok(Vec::new());
        };
        let dir = std::fs::canonicalize(dir.path()).map_err(|error| error.to_string())?;
        let copy = |(name, _): &(&'static str, Self)| (*name, dir.join(name));
        Ok(self.companions.iter().map(copy).collect())
    }

    pub(super) fn check_admission(&self) -> Result<(), String> {
        if let Some(reason) = &self.refusal {
            return Err(reason.clone());
        }
        Ok(())
    }

    /// Open the pinned file without following a link, and return it only when
    /// the bytes read from it have the pinned digest.
    fn open_verified(&self) -> Result<std::fs::File, String> {
        self.check_admission()?;
        let before = std::fs::symlink_metadata(&self.path)
            .map_err(|e| format!("provider executable cannot be inspected: {e}"))?;
        if before.file_type().is_symlink() {
            return Err("provider executable symlink is refused".into());
        }
        if !before.is_file() {
            return Err("provider executable is not a regular file".into());
        }
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.path)
            .map_err(|e| format!("provider executable cannot be opened: {e}"))?;
        let opened = file
            .metadata()
            .map_err(|e| format!("provider executable cannot be inspected: {e}"))?;
        let digest =
            digest_of(&mut file).map_err(|e| format!("provider executable cannot be read: {e}"))?;
        let after = std::fs::symlink_metadata(&self.path)
            .map_err(|e| format!("provider executable changed during verification: {e}"))?;
        if (after.dev(), after.ino(), after.len()) != (opened.dev(), opened.ino(), opened.len()) {
            return Err("provider executable changed during verification".into());
        }
        if digest != self.digest {
            return Err(CHANGED_PROGRAM.into());
        }
        Ok(file)
    }

    /// Copy the open, verified file to `dest` in a private directory, seal it
    /// and check the copy's own bytes. Returns the sealed copy, open to read.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn sealed_copy(&self, file: &mut std::fs::File, dest: &Path) -> Result<std::fs::File, String> {
        let mut copy = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest)
            .map_err(|e| format!("provider executable copy cannot be created: {e}"))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("provider executable cannot be reread: {e}"))?;
        elastos_common::program_copy::copy_program(file, &mut copy)
            .map_err(|e| format!("provider executable cannot be copied: {e}"))?;
        copy.sync_all()
            .map_err(|e| format!("provider executable copy cannot be synced: {e}"))?;
        copy.set_permissions(std::fs::Permissions::from_mode(0o500))
            .map_err(|e| format!("provider executable copy cannot be sealed: {e}"))?;
        drop(copy);
        let mut copy = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(dest)
            .map_err(|e| format!("provider executable copy cannot be reopened: {e}"))?;
        let digest = digest_of(&mut copy)
            .map_err(|e| format!("provider executable copy cannot be read: {e}"))?;
        if digest != self.digest {
            return Err("provider executable copy differs from verified release checksum".into());
        }
        Ok(copy)
    }

    pub fn verify_at_spawn(&self) -> Result<PreparedExecutable, String> {
        pause_verification(&self.path);
        let mut file = self.open_verified()?;
        // An approved bundle asks for a private copy even when its slot is
        // already executable, so a same-uid chmod cannot fexecve the live
        // inode. Every other Linux provider keeps the verified inode and
        // lets the kernel enforce its execute permissions.
        #[cfg(target_os = "linux")]
        if !self.private_copy_required {
            return Self::linux_prepared(file, None, None);
        }
        #[cfg(target_os = "macos")]
        if let Some(one) = &self.one_copy {
            return one.at_start(self);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let data_dir = self
                .home_data_dir
                .as_ref()
                .ok_or("provider executable copy requires a Home data directory")?;
            let root = private_copy_root(data_dir, true)?.unwrap();
            let private_dir = tempfile::Builder::new()
                .prefix(COPY_PREFIX)
                .tempdir_in(&root)
                .map_err(|e| format!("provider executable copy cannot be created: {e}"))?;
            std::fs::set_permissions(private_dir.path(), std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("provider executable copy cannot be made private: {e}"))?;
            let liveness_lock = create_copy_lock(private_dir.path())?;
            let exec_path = private_dir.path().join("provider");
            let copy = self.sealed_copy(&mut file, &exec_path)?;
            for (name, program) in &self.companions {
                let mut parts = Path::new(name).components();
                if !matches!(
                    (parts.next(), parts.next()),
                    (Some(std::path::Component::Normal(_)), None)
                ) {
                    return Err("provider companion name is invalid".into());
                }
                let refused = |error| format!("{name} was refused: {error}");
                let mut file = program.open_verified().map_err(refused)?;
                program
                    .sealed_copy(&mut file, &private_dir.path().join(name))
                    .map_err(refused)?;
            }
            #[cfg(target_os = "linux")]
            {
                Self::linux_prepared(copy, Some(private_dir), Some(liveness_lock))
            }
            #[cfg(target_os = "macos")]
            {
                drop(copy);
                let programs = self.companions.iter().map(|(name, _)| *name);
                let programs = programs.chain(["provider"]);
                elastos_common::first_check::let_macos_check(
                    programs.map(|name| private_dir.path().join(name)),
                );
                Ok(PreparedExecutable {
                    _private_dir: Some(private_dir),
                    _liveness_lock: Some(liveness_lock),
                    shared: None,
                    exec_path,
                })
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Err("provider executable execution is unsupported on this OS".into())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod macos_recovery_tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn ipc_permission_failure_leaves_no_marker_and_releases_directory() {
        let dir = tempfile::tempdir().unwrap();
        let handle = std::fs::File::open(dir.path()).unwrap();
        let flags = |bits| unsafe { libc::fchflags(handle.as_raw_fd(), bits) };
        assert_eq!(flags(libc::UF_IMMUTABLE), 0);
        let result = create_ipc_liveness_lock(dir.path());
        assert_eq!(flags(0), 0);
        let denied = std::io::Error::from_raw_os_error(libc::EPERM);
        assert_eq!(
            result.unwrap_err(),
            format!("IPC directory permissions cannot be set: {denied}")
        );
        assert!(!dir.path().join(COPY_LOCK).exists());
        create_ipc_liveness_lock(dir.path()).unwrap();
    }

    #[test]
    fn ipc_lock_clears_inherited_directory_bits() {
        use std::fs::{set_permissions, Permissions};
        let root = tempfile::tempdir().unwrap();
        #[cfg(target_os = "linux")]
        set_permissions(root.path(), Permissions::from_mode(0o2770)).unwrap();
        let dir = tempfile::Builder::new()
            .prefix("em-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(root.path())
            .unwrap();
        // macOS can clear setgid on chmod. Use its sticky bit instead.
        #[cfg(target_os = "macos")]
        set_permissions(dir.path(), Permissions::from_mode(0o1700)).unwrap();
        let mode = dir.path().metadata().unwrap().mode() & 0o7777;
        assert_eq!(
            mode,
            if cfg!(target_os = "linux") {
                0o2700
            } else {
                0o1700
            }
        );
        let _owner = create_ipc_liveness_lock(dir.path()).unwrap();
        assert_eq!(dir.path().metadata().unwrap().mode() & 0o7777, 0o700);
    }

    #[test]
    fn interrupted_marker_creation_is_recoverable_before_first_flock() {
        let root = tempfile::tempdir().unwrap();
        for prefix in ["em-", "engine-bind-", COPY_PREFIX] {
            let dir = root.path().join(format!("{prefix}Ab1234"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            let marker = open_marker(&dir).unwrap();
            assert_eq!(marker.metadata().unwrap().mode() & 0o7777, 0o600);
            drop(marker);
            recover_directories(root.path(), prefix).unwrap();
            assert!(!dir.exists(), "interrupted creation left {prefix} behind");
        }
    }

    #[test]
    fn recovery_skips_a_marker_while_its_creator_holds_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("em-a1B2c3");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        create_stale_copy_lock(&dir);
        let guard = std::fs::File::open(&dir).unwrap();
        guard.try_lock().unwrap();
        recover_directories(root.path(), "em-").unwrap();
        assert!(dir.join(COPY_LOCK).exists());
        guard.unlock().unwrap();
        recover_directories(root.path(), "em-").unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn ipc_lock_leaves_busy_and_symlinked_directories_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("em-Ab1234");
        let alias = root.path().join("em-9AbC12");
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        let guard = std::fs::File::open(&dir).unwrap();
        guard.try_lock().unwrap();
        for path in [&dir, &alias] {
            guard
                .set_permissions(std::fs::Permissions::from_mode(0o1700))
                .unwrap();
            let expected = lock_directory(path).err().unwrap();
            if path == &alias {
                assert!(matches!(
                    expected.raw_os_error(),
                    Some(libc::ELOOP | libc::ENOTDIR)
                ));
            }
            assert_eq!(
                create_ipc_liveness_lock(path).unwrap_err(),
                format!("IPC directory cannot be locked: {expected}")
            );
            assert_eq!(guard.metadata().unwrap().mode() & 0o7777, 0o1700);
            assert!(!dir.join(COPY_LOCK).exists());
        }
        guard.unlock().unwrap();
    }

    #[test]
    fn busy_directory_refuses_creation_before_writing_a_marker() {
        let dir = tempfile::tempdir().unwrap();
        let guard = std::fs::File::open(dir.path()).unwrap();
        guard.try_lock().unwrap();
        for kind in ["IPC", "provider copy"] {
            assert_eq!(
                create_liveness_lock(dir.path(), kind).unwrap_err(),
                format!(
                    "{kind} directory cannot be locked: {}",
                    std::io::Error::from(std::fs::TryLockError::WouldBlock)
                )
            );
            assert!(!dir.path().join(COPY_LOCK).exists());
        }
        guard.unlock().unwrap();
    }

    fn create_stale_copy_lock(directory: &Path) {
        let lock = create_copy_lock(directory).unwrap();
        // Forking sibling tests can inherit the descriptor before it closes.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn provider_exec_closes_copy_lock_descriptor() {
        use elastos_common::test_process::TestCommand as _;
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("fd-probe.c");
        let binary = home.path().join("fd-probe");
        std::fs::write(
            &source,
            r#"#include <fcntl.h>
#include <sys/stat.h>
int main(void) {
    for (int fd = 3; fd < 256; fd++) {
        struct stat info;
        if (fcntl(fd, F_GETFD) >= 0 && fstat(fd, &info) == 0 && S_ISREG(info.st_mode))
            return 1;
    }
    return 0;
}
"#,
        )
        .unwrap();
        assert!(std::process::Command::new("/usr/bin/clang")
            .args(["-O2", "-Wall", "-Wextra", "-o"])
            .arg(&binary)
            .arg(&source)
            .test_status()
            .unwrap()
            .success());
        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(std::fs::read(&binary).unwrap()))
        );
        let prepared = CheckedExecutable::pinned(&binary, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .verify_at_spawn()
            .unwrap();
        let status = tokio::time::timeout(
            elastos_common::test_process::LIMIT,
            tokio::process::Command::new(prepared.exec_path())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .unwrap_or_else(|_| panic!("provider descriptor probe timed out"))
        .unwrap();
        assert!(status.success(), "provider received a regular descriptor");
    }

    /// Home may end a provider right after its start and remove its copy. macOS
    /// must have checked the copy, and the programs beside it, before that.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_provider_from_its_private_copy_is_not_held_at_its_start() {
        use elastos_common::first_check::{new_program, starts_held};
        let home = tempfile::tempdir().unwrap();
        let [provider, tool] = ["provider-1", "tool"].map(|name| home.path().join(name));
        new_program(&provider);
        new_program(&tool);
        let prepared = CheckedExecutable::for_test(&provider)
            .with_companion("tool", CheckedExecutable::for_test(&tool))
            .verify_at_spawn()
            .unwrap();
        let copy = |name: &str| prepared.exec_path().with_file_name(name);
        let mut held = vec!["provider", "tool"];
        held.retain(|name| starts_held(&mut std::process::Command::new(copy(name))));
        assert!(held.is_empty(), "macOS still had to check {held:?}");
    }

    /// When macOS has not answered its check, the provider's copy stays with
    /// its lock until that answer has come.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_provider_copy_that_macos_still_checks_stays_until_the_answer() {
        let home = tempfile::tempdir().unwrap();
        let provider = home.path().join("provider-1");
        std::fs::write(&provider, [0xcf, 0xfa, 0xed, 0xfe]).unwrap();
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o700)).unwrap();
        let checked = CheckedExecutable::for_test(&provider);
        let (prepared, slow) =
            elastos_common::first_check::slow_check(|| checked.verify_at_spawn());
        let prepared = prepared.unwrap();
        let copy = prepared.exec_path().to_path_buf();
        drop(prepared);
        assert!(copy.exists(), "the copy went while macOS checked it");
        recover_verified_copies(home.path()).unwrap();
        assert!(copy.exists(), "the copy was removed while macOS checked it");
        drop(slow);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while copy.parent().unwrap().exists() {
            assert!(std::time::Instant::now() < deadline, "the copy stayed");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn owner_keeps_copy_lock_until_provider_is_reaped() {
        let home = tempfile::tempdir().unwrap();
        let binary = home.path().join("provider");
        std::fs::write(&binary, b"#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(std::fs::read(&binary).unwrap()))
        );
        let prepared = CheckedExecutable::pinned(&binary, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .verify_at_spawn()
            .unwrap();
        let flags = unsafe {
            libc::fcntl(
                prepared._liveness_lock.as_ref().unwrap().as_raw_fd(),
                libc::F_GETFD,
            )
        };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        let mut child = tokio::process::Command::new(prepared.exec_path())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        recover_verified_copies(home.path()).unwrap();
        assert!(
            prepared.exec_path().exists(),
            "the owner holds the live copy"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), child.kill())
            .await
            .expect("the provider is killed and reaped within the bound")
            .unwrap();
        recover_verified_copies(home.path()).unwrap();
        assert!(
            prepared.exec_path().exists(),
            "the owner keeps the copy lock through the provider's reap"
        );
        let mut prepared = prepared;
        let _private_dir = prepared._private_dir.take();
        let _liveness_lock = prepared._liveness_lock.take();
        let exec_path = prepared.exec_path.clone();
        drop(prepared);
        // A killed owner leaves a stale directory for the next recovery.
        std::mem::forget(_private_dir);
        drop(_liveness_lock);
        // A sibling test can fork without exec while the owner holds its
        // CLOEXEC lock. Wait for the last inherited handle to close before
        // attempting recovery, even though this provider is already reaped.
        let lock = std::fs::File::open(exec_path.parent().unwrap().join(COPY_LOCK)).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    break;
                }
                let error = std::io::Error::last_os_error();
                assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock, "{error}");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("sibling test children release inherited copy locks within the bound");
        // A concurrent fork can inherit this probe too. Unlock explicitly so
        // that its inherited handles cannot delay the recovery being tested.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
        drop(lock);
        recover_verified_copies(home.path()).unwrap();
        assert!(!exec_path.exists(), "the reaped provider left a stale copy");
        assert!(
            !exec_path.parent().unwrap().exists(),
            "the stale directory goes"
        );
    }

    #[test]
    fn ipc_recovery_keeps_replaced_directory_or_marker() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("em-AbC123");
        std::fs::create_dir(&path).unwrap();
        let held = create_ipc_liveness_lock(&path).unwrap();
        let directory = path.metadata().unwrap();
        let marker = held.metadata().unwrap();
        let old = root.path().join("old");
        std::fs::rename(&path, &old).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::rename(old.join(COPY_LOCK), path.join(COPY_LOCK)).unwrap();
        remove_if_unchanged(&path, &directory, &marker).unwrap();
        assert!(path.join(COPY_LOCK).exists());
        std::fs::remove_file(path.join(COPY_LOCK)).unwrap();
        create_stale_copy_lock(&path);
        remove_if_unchanged(&path, &path.metadata().unwrap(), &marker).unwrap();
        assert!(path.join(COPY_LOCK).exists());
    }

    #[test]
    fn ipc_recovery_requires_exact_names_modes_and_real_files() {
        use std::fs::{set_permissions, Permissions};
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("Home: 🌱");
        std::fs::create_dir(&root).unwrap();
        let make = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir(&path).unwrap();
            set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
            create_stale_copy_lock(&path);
            path
        };
        let keep = [
            "EM-ABC123",
            "eM-aBc456",
            "ems-abc123",
            "emDir-Ab1234",
            "em-",
            "em-.",
            "em-..",
            "em-abcde",
            "em-1234567",
            "em-abc#12",
            "em-?12345",
            "em-a::123",
            "em-ä1234",
            "engine-bind-Ab1234",
        ]
        .map(make);
        let public = make("em-Ab1234");
        set_permissions(&public, Permissions::from_mode(0o750)).unwrap();
        let sticky = make("em-Ab1235");
        set_permissions(&sticky, Permissions::from_mode(0o1700)).unwrap();
        let loose = make("em-Ab1236");
        set_permissions(loose.join(COPY_LOCK), Permissions::from_mode(0o640)).unwrap();
        let special = make("em-Ab1237");
        set_permissions(special.join(COPY_LOCK), Permissions::from_mode(0o1600)).unwrap();
        let missing = make("em-Ab1238");
        std::fs::remove_file(missing.join(COPY_LOCK)).unwrap();
        let linked = make("em-Ab1239");
        std::fs::remove_file(linked.join(COPY_LOCK)).unwrap();
        symlink(public.join(COPY_LOCK), linked.join(COPY_LOCK)).unwrap();
        let target = make("target");
        let alias = root.join("em-Link12");
        symlink(&target, &alias).unwrap();
        let orphan = make("em-aB9Z01");
        symlink(&target, orphan.join("socket")).unwrap();
        let root_link = home.path().join("alias");
        symlink(&root, &root_link).unwrap();
        recover_ipc(&root_link, "em-");
        assert!(!orphan.exists());
        assert!(alias.is_symlink() && target.join(COPY_LOCK).exists());
        assert!(linked.join(COPY_LOCK).is_symlink() && missing.is_dir());
        for path in keep.into_iter().chain([public, sticky, loose, special]) {
            assert!(path.join(COPY_LOCK).exists(), "{}", path.display());
        }
    }

    #[test]
    fn ipc_recovery_is_independent_of_an_unsafe_copy_root() {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(home.path(), copy_root(home.path())).unwrap();
        let bind = tempfile::Builder::new()
            .prefix("engine-bind-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let broker = tempfile::Builder::new()
            .prefix("em-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        for dir in [&bind, &broker] {
            let held = create_ipc_liveness_lock(dir.path()).unwrap();
            held.unlock().unwrap();
        }
        assert_eq!(
            recover_verified_copies(home.path()).unwrap_err(),
            "provider copy directory has unsafe ownership or permissions"
        );
        assert!(!bind.path().exists(), "orphan engine directory survived");
        assert!(!broker.path().exists(), "orphan broker directory survived");
    }

    #[test]
    fn checked_executable_recovery_removes_only_owned_copies() {
        let home = tempfile::tempdir().unwrap();
        let root = private_copy_root(home.path(), true).unwrap().unwrap();
        let stale = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir_in(&root)
            .unwrap();
        let stale_path = stale.path().to_path_buf();
        std::fs::set_permissions(&stale_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        create_stale_copy_lock(&stale_path);
        let target = home.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, stale_path.join("external")).unwrap();
        std::mem::forget(stale);
        let foreign = root.join("other-provider-ABCDEF");
        std::fs::create_dir(&foreign).unwrap();
        let link = root.join("elastos-provider-ABCDEF");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let linked_lock = root.join("elastos-provider-LOCK12");
        std::fs::create_dir(&linked_lock).unwrap();
        std::fs::set_permissions(&linked_lock, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&target, linked_lock.join(COPY_LOCK)).unwrap();

        recover_verified_copies(home.path()).unwrap();
        assert!(!stale_path.exists(), "{}", stale_path.display());
        assert!(foreign.exists());
        assert!(link.exists());
        assert!(linked_lock.exists());
        assert!(target.exists());
    }

    #[test]
    fn checked_executable_recovery_refuses_unsafe_root() {
        let home = tempfile::tempdir().unwrap();
        let root = private_copy_root(home.path(), true).unwrap().unwrap();
        let copy = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir_in(&root)
            .unwrap();
        let copy_path = copy.path().to_path_buf();
        std::fs::set_permissions(&copy_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        create_stale_copy_lock(&copy_path);
        std::mem::forget(copy);
        // The caller warns and continues when this root is unsafe.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(recover_verified_copies(home.path()).is_err());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        recover_verified_copies(home.path()).unwrap();
        assert!(!copy_path.exists(), "{}", copy_path.display());
    }

    #[test]
    fn checked_executable_recovery_continues_after_undeletable_copy() {
        let home = tempfile::tempdir().unwrap();
        let root = private_copy_root(home.path(), true).unwrap().unwrap();
        let blocked = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir_in(&root)
            .unwrap();
        let blocked_path = blocked.path().to_path_buf();
        std::fs::set_permissions(&blocked_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        create_stale_copy_lock(&blocked_path);
        let original_lock = blocked_path.join(COPY_LOCK).metadata().unwrap();
        let inner = blocked_path.join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("file"), b"held").unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::mem::forget(blocked);
        let removable = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir_in(&root)
            .unwrap();
        let removable_path = removable.path().to_path_buf();
        std::fs::set_permissions(&removable_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        create_stale_copy_lock(&removable_path);
        std::mem::forget(removable);

        // Filesystem iteration order differs between macOS and Linux. Force
        // the lock first: deleting it before the blocked child loses the only
        // lock that lets a later recovery safely retry this directory.
        let mut entries = std::fs::read_dir(&blocked_path)
            .unwrap()
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        entries.sort_by_key(|entry| entry.file_name() != COPY_LOCK);
        assert_eq!(entries.first().unwrap().file_name(), COPY_LOCK);
        assert_eq!(
            remove_copy_contents(entries.into_iter().map(Ok))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(blocked_path.join(COPY_LOCK).is_file());
        assert!(inner.join("file").is_file());
        recover_verified_copies(home.path()).unwrap();
        assert!(blocked_path.exists());
        let retained_lock = blocked_path.join(COPY_LOCK).metadata().unwrap();
        assert_eq!(
            (original_lock.dev(), original_lock.ino()),
            (retained_lock.dev(), retained_lock.ino())
        );
        assert!(inner.join("file").is_file());
        assert!(!removable_path.exists());
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o700)).unwrap();
        recover_verified_copies(home.path()).unwrap();
        assert!(!blocked_path.exists());
    }
}

impl std::ops::Deref for CheckedExecutable {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.path()
    }
}

#[cfg(test)]
impl CheckedExecutable {
    pub(super) fn for_test(path: &Path) -> Self {
        let bytes = std::fs::read(path).unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            digest: Sha256::digest(bytes).into(),
            refusal: None,
            companions: Vec::new(),
            home_data_dir: path.parent().map(Path::to_path_buf),
            chain_restart_check: None,
            private_copy_required: false,
            #[cfg(target_os = "macos")]
            one_copy: None,
        }
    }
}

#[cfg(test)]
type VerifyGate = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
);
#[cfg(test)]
static VERIFY_GATES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, VerifyGate>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(super) struct ArmedVerifyGate(PathBuf);

#[cfg(test)]
impl Drop for ArmedVerifyGate {
    fn drop(&mut self) {
        VERIFY_GATES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&self.0);
    }
}

#[cfg(test)]
pub(super) fn arm_verify_gate(
    path: &Path,
) -> (
    ArmedVerifyGate,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::SyncSender<()>,
) {
    let (entered, receiver) = std::sync::mpsc::sync_channel(1);
    let (release, waiter) = std::sync::mpsc::sync_channel(1);
    VERIFY_GATES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(
            path.to_path_buf(),
            (entered, std::sync::Arc::new(std::sync::Mutex::new(waiter))),
        );
    (ArmedVerifyGate(path.to_path_buf()), receiver, release)
}

/// A watcher on an OS thread releases the file step even if the executor stalls.
#[cfg(test)]
pub(super) async fn assert_verification_progress<F: std::future::Future>(
    path: &Path,
    work: F,
    progress: impl FnOnce(),
) -> F::Output {
    let (_armed, entered, release) = arm_verify_gate(path);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (progress_tx, progress_rx) = std::sync::mpsc::channel();
    let watcher = std::thread::spawn(move || {
        let reached = entered
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok();
        let _ = ready_tx.send(());
        let progressed = progress_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok();
        let _ = release.send(());
        reached && progressed
    });
    let (result, ()) = tokio::join!(work, async {
        ready_rx.await.unwrap();
        progress();
        let _ = progress_tx.send(());
    });
    assert!(
        watcher.join().unwrap(),
        "sibling must progress during file verification"
    );
    result
}

#[cfg(test)]
fn pause_verification(path: &Path) {
    let gate = VERIFY_GATES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(path)
        .cloned();
    if let Some((entered, release)) = gate {
        let _ = entered.send(());
        release
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("bounded verification release");
    }
}

#[cfg(not(test))]
fn pause_verification(_path: &Path) {}

#[cfg(all(test, target_os = "linux"))]
mod tests {

    use super::*;

    #[test]
    fn only_a_script_keeps_its_descriptor_across_exec() {
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("script");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();
        let native = temp.path().join("native");
        std::fs::copy("/bin/true", &native).unwrap();
        let script = CheckedExecutable::for_test(&script)
            .verify_at_spawn()
            .unwrap();
        let native = CheckedExecutable::for_test(&native)
            .verify_at_spawn()
            .unwrap();
        assert!(
            script.script,
            "a #! script needs /proc/self/fd/N after exec"
        );
        assert!(!native.script, "an ELF provider keeps FD_CLOEXEC");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod symlink_home_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_symlinked_data_directory_uses_the_real_directory() {
        let held = tempfile::tempdir().unwrap();
        let real = held.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = held.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let root = private_copy_root(&link, true).unwrap().unwrap();
        assert_eq!(
            root,
            std::fs::canonicalize(&real)
                .unwrap()
                .join("provider-copies")
        );
        let meta = std::fs::symlink_metadata(&root).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o777)).unwrap();
        let error = private_copy_root(&link, false).unwrap_err();
        assert!(error.contains("unsafe ownership or permissions"), "{error}");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod readonly_linux_tests {
    use super::*;
    #[test]
    fn readonly_staged_executable_uses_locked_executable_copy() {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let slot = home.path().join("entry");
        let bytes = b"#!/bin/sh\nexit 0\n";
        std::fs::write(&slot, bytes).unwrap();
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o444)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let prepared = CheckedExecutable::pinned(&slot, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .require_private_copy()
            .verify_at_spawn()
            .unwrap();
        assert_eq!(prepared.file.metadata().unwrap().mode() & 0o777, 0o500);
        assert!(prepared._liveness_lock.is_some());
        let directory = prepared._private_dir.as_ref().unwrap().path().to_path_buf();
        assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(slot.metadata().unwrap().mode() & 0o777, 0o444);
        drop(prepared);
        assert!(!directory.exists());
    }

    #[test]
    fn executable_staged_slot_uses_the_explicitly_required_private_copy() {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let slot = home.path().join("entry");
        let bytes = b"#!/bin/sh\nexit 0\n";
        std::fs::write(&slot, bytes).unwrap();
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o755)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let prepared = CheckedExecutable::pinned(&slot, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .require_private_copy()
            .verify_at_spawn()
            .unwrap();
        assert_eq!(prepared.file.metadata().unwrap().mode() & 0o777, 0o500);
        assert!(
            prepared._private_dir.is_some(),
            "an executable slot skipped the private copy"
        );
        assert!(prepared._liveness_lock.is_some());
        assert_ne!(
            prepared.file.metadata().unwrap().ino(),
            slot.metadata().unwrap().ino(),
            "a chmodded slot was executed in place"
        );
        assert_eq!(slot.metadata().unwrap().mode() & 0o777, 0o755);
    }

    #[test]
    fn locked_private_copy_survives_recovery_until_the_lock_is_released() {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let slot = home.path().join("entry");
        let bytes = b"#!/bin/sh\nexit 0\n";
        std::fs::write(&slot, bytes).unwrap();
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o444)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let prepared = CheckedExecutable::pinned(&slot, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .require_private_copy()
            .verify_at_spawn()
            .unwrap();
        assert_eq!(prepared.file.metadata().unwrap().mode() & 0o777, 0o500);
        let directory = prepared._private_dir.as_ref().unwrap().path().to_path_buf();
        recover_verified_copies(home.path()).unwrap();
        assert!(
            directory.exists(),
            "recovery leaves the copy directory while its lock is held"
        );
        assert!(
            directory.join("provider").exists(),
            "recovery leaves the private executable while its lock is held"
        );
        assert!(
            directory.join(COPY_LOCK).exists(),
            "recovery leaves the copy lock while it is held"
        );
        let PreparedExecutable {
            file: _file,
            script: _script,
            _private_dir,
            _liveness_lock,
            exec_path: _,
        } = prepared;
        std::mem::forget(_private_dir);
        // Forked sibling tests can inherit this open file description. Unlock
        // it explicitly so their handles cannot extend the lock's lifetime.
        let lock = _liveness_lock.unwrap();
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
        drop(lock);
        recover_verified_copies(home.path()).unwrap();
        assert!(
            !directory.exists(),
            "recovery removes the copy after the lock and directory owner are gone"
        );
    }

    #[test]
    fn executable_with_a_home_keeps_the_verified_inode() {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let slot = home.path().join("entry");
        let bytes = std::fs::read("/bin/true").unwrap();
        std::fs::write(&slot, &bytes).unwrap();
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o755)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        let prepared = CheckedExecutable::pinned(&slot, &checksum)
            .unwrap()
            .with_home_data_dir(home.path())
            .verify_at_spawn()
            .unwrap();
        assert!(
            prepared._private_dir.is_none(),
            "a Home copied an executable that did not ask for a private slot"
        );
        assert_eq!(
            prepared.file.metadata().unwrap().ino(),
            slot.metadata().unwrap().ino(),
            "the verified inode was replaced"
        );
    }

    // Linux-only: native providers retain chmod -x and fail at kernel exec.
    #[test]
    fn non_executable_native_provider_keeps_inode_and_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let slot = home.path().join("entry");
        let bytes = std::fs::read("/bin/true").unwrap();
        let checksum = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        for mode in [0o644, 0o444] {
            std::fs::write(&slot, &bytes).unwrap();
            std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(mode)).unwrap();
            let prepared = CheckedExecutable::pinned(&slot, &checksum)
                .unwrap()
                .with_home_data_dir(home.path())
                .verify_at_spawn()
                .unwrap();
            assert!(prepared._private_dir.is_none(), "mode {mode:o} was copied");
            assert_eq!(
                prepared.file.metadata().unwrap().ino(),
                slot.metadata().unwrap().ino()
            );
            assert_eq!(prepared.file.metadata().unwrap().mode() & 0o777, mode);
            let error = std::process::Command::new(prepared.exec_path())
                .spawn()
                .expect_err("the kernel refuses a native provider with execute bits cleared");
            assert_eq!(error.raw_os_error(), Some(libc::EACCES), "mode {mode:o}");
            assert!(!copy_root(home.path()).exists());
            // Replace the read-only fixture before the next mode.
            std::fs::remove_file(&slot).unwrap();
        }
    }

    #[test]
    fn foreign_executable_is_the_verified_inode() {
        let prepared = CheckedExecutable::for_test(Path::new("/bin/true"))
            .verify_at_spawn()
            .expect("an executable outside a Home is the verified inode");
        assert!(prepared._private_dir.is_none());
    }
}

#[cfg(test)]
mod copy_gate {
    #[test]
    fn linux_copy_follows_the_bundle_flag_not_the_home() {
        let text = include_str!("checked_executable.rs")
            .split_once("\n#[cfg(test)]")
            .unwrap()
            .0;
        let gate = ["home_data_dir", ".is_none()"].concat();
        assert!(
            !text.contains(&gate),
            "a Home data directory copied every executable provider"
        );
        assert!(
            text.lines()
                .any(|line| line.trim() == ["if !self.private_copy_required", " {"].concat()),
            "Linux keeps every native provider inode unless the bundle flag is set"
        );
    }
}

/// A signal in the middle of a read does not refuse a start; every other fault does.
#[cfg(all(test, unix))]
#[test]
fn an_interrupted_read_is_tried_again() {
    use std::io::{Error, ErrorKind};
    let mut answers = vec![
        Ok(0),
        Err(ErrorKind::Interrupted),
        Ok(2),
        Err(ErrorKind::Interrupted),
        Ok(1),
    ];
    struct Answers<'a>(&'a mut Vec<Result<usize, ErrorKind>>);
    impl std::io::Read for Answers<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            let count = self.0.pop().unwrap().map_err(Error::from)?;
            bytes[..count].fill(b'a');
            Ok(count)
        }
    }
    let digest = digest_of(&mut Answers(&mut answers)).unwrap();
    assert_eq!(digest[..], Sha256::digest(b"aaa")[..]);
    assert!(answers.is_empty());
    answers = vec![Err(ErrorKind::PermissionDenied), Ok(1)];
    let fault = digest_of(&mut Answers(&mut answers)).unwrap_err();
    assert_eq!(fault.kind(), ErrorKind::PermissionDenied);
}

#[cfg(test)]
mod executor_tests {
    #[tokio::test(flavor = "current_thread")]
    async fn verification_leaves_the_executor_free() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("unused");
        let executable = super::CheckedExecutable::refused(&path, "test refusal".into());
        assert!(super::assert_verification_progress(
            &path,
            executable.verify_at_spawn_blocking(),
            || {}
        )
        .await
        .is_err());
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod copy_program_tests {
    #[test]
    fn a_program_that_changes_while_it_is_copied_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let mut program = vec![7; (2 << 20) + 1];
        let digest = <sha2::Sha256 as sha2::Digest>::digest(&program);
        let path = home.path().join("program");
        std::fs::write(&path, &program).unwrap();
        let checked = format!("sha256:{}", hex::encode(digest));
        let checked = super::CheckedExecutable::pinned(&path, &checked).unwrap();
        let mut held = std::fs::File::open(&path).unwrap();
        let copy = home.path().join("copy");
        checked.sealed_copy(&mut held, &copy).unwrap();
        assert!(std::fs::read(&copy).unwrap() == program);
        // One byte in the last piece, after the check and before the copy.
        *program.last_mut().unwrap() = 8;
        std::fs::write(&path, &program).unwrap();
        let why = checked.sealed_copy(&mut held, &home.path().join("changed"));
        let why = why.unwrap_err();
        assert!(why.contains("differs from verified release"), "{why}");
    }
}

/// One private copy for every start: what each start checks, and what follows.
#[cfg(all(test, target_os = "macos"))]
mod one_copy_tests {
    use super::*;
    use elastos_common::test_process::TestCommand as _;
    use std::sync::Arc;

    struct Home {
        dir: tempfile::TempDir,
        copy: Arc<CheckedCopy>,
        checked: CheckedExecutable,
    }

    /// A Home with one installed program, which answers with this exit code.
    fn home(code: u8) -> Home {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("worker");
        compile(&program, code);
        let copy = Arc::<CheckedCopy>::default();
        let checked = CheckedExecutable::for_test(&program).with_checked_copy(&copy);
        Home { dir, copy, checked }
    }

    fn compile(program: &Path, code: u8) {
        let source = program.with_extension("c");
        std::fs::write(&source, format!("int main(void) {{ return {code}; }}")).unwrap();
        let built = std::process::Command::new("cc")
            .arg("-o")
            .args([program, &source])
            .test_status();
        assert!(built.unwrap().success());
    }

    impl Home {
        fn start(&self) -> PreparedExecutable {
            self.checked.verify_at_spawn().unwrap()
        }

        fn copies(&self) -> usize {
            std::fs::read_dir(copy_root(self.dir.path()))
                .unwrap()
                .count()
        }

        /// The next start left the refused copy alone and made a good one.
        fn starts_anew_after(&self, spoiled: PathBuf, what: &str) {
            let next = self.start();
            assert_ne!(next.exec_path(), spoiled, "{what}: the copy was used again");
            assert_eq!(run(&next), 7, "{what}");
            next.confirm_started().unwrap();
            assert_eq!(self.copies(), 1, "{what}: the refused copy is still there");
            assert_eq!(self.start().exec_path(), next.exec_path(), "{what}");
        }
    }

    fn run(prepared: &PreparedExecutable) -> i32 {
        let ended = std::process::Command::new(prepared.start_path().unwrap()).test_status();
        ended.unwrap().code().unwrap_or(-1)
    }

    fn mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn every_start_uses_the_one_copy_and_it_ends_with_its_last_user() {
        let home = home(7);
        let first = home.start();
        assert_eq!(run(&first), 7);
        first.confirm_started().unwrap();
        let second = home.start();
        assert_eq!(run(&second), 7);
        first.confirm_started().unwrap();
        second.confirm_started().unwrap();
        assert_eq!(first.exec_path(), second.exec_path());
        assert_eq!(home.copies(), 1);
        // No recovery takes it while this Home lives.
        recover_verified_copies(home.dir.path()).unwrap();
        assert!(first.has_private_dir() && first.exec_path().exists());
        // The Home ends, though something still holds its record of the copy.
        home.copy.end();
        drop(first);
        assert!(second.exec_path().exists(), "a program still runs from it");
        let path = second.exec_path().to_path_buf();
        drop(second);
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn a_copy_that_changed_between_two_starts_is_made_anew() {
        type Spoil = fn(&Path, &Path);
        let spoils: [(&str, Spoil); 9] = [
            ("other bytes", |copy, _| {
                let mut bytes = std::fs::read(copy).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                mode(copy, 0o700);
                std::fs::write(copy, bytes).unwrap();
                mode(copy, 0o500);
            }),
            ("another file with the same bytes", |copy, home| {
                let other = home.join("other");
                std::fs::copy(copy, &other).unwrap();
                std::fs::rename(other, copy).unwrap();
            }),
            ("a link to the installed program", |copy, home| {
                std::fs::remove_file(copy).unwrap();
                std::os::unix::fs::symlink(home.join("worker"), copy).unwrap();
            }),
            ("a link to the copy itself, moved away", |copy, home| {
                std::fs::rename(copy, home.join("moved")).unwrap();
                std::os::unix::fs::symlink(home.join("moved"), copy).unwrap();
            }),
            ("a second name", |copy, home| {
                std::fs::hard_link(copy, home.join("second")).unwrap();
            }),
            ("open to writing", |copy, _| mode(copy, 0o700)),
            ("its folder is a link", |copy, home| {
                let folder = copy.parent().unwrap();
                std::fs::rename(folder, home.join("moved")).unwrap();
                std::os::unix::fs::symlink(home.join("moved"), folder).unwrap();
            }),
            ("its folder is open to others", |copy, _| {
                mode(copy.parent().unwrap(), 0o755)
            }),
            ("deleted", |copy, _| std::fs::remove_file(copy).unwrap()),
        ];
        for (what, spoil) in spoils {
            let home = home(7);
            let copy = home.start().exec_path().to_path_buf();
            spoil(&copy, home.dir.path());
            home.starts_anew_after(copy, what);
        }
    }

    /// The program was checked, then the copy changed, then macOS started it by
    /// its path. Bytes that are back in place do not hide that.
    #[test]
    fn a_change_between_the_check_and_the_start_is_noticed() {
        type Spoil = fn(&Path, &Path);
        let spoils: [(&str, Spoil); 3] = [
            ("written", |copy, _| {
                let bytes = std::fs::read(copy).unwrap();
                mode(copy, 0o700);
                std::fs::write(copy, bytes).unwrap();
                mode(copy, 0o500);
            }),
            ("swapped and back", |copy, home| {
                std::fs::rename(copy, home.join("kept")).unwrap();
                std::fs::copy(home.join("worker"), copy).unwrap();
                std::fs::rename(home.join("kept"), copy).unwrap();
            }),
            ("deleted", |copy, _| std::fs::remove_file(copy).unwrap()),
        ];
        for (what, spoil) in spoils {
            let home = home(7);
            let prepared = home.start();
            spoil(prepared.exec_path(), home.dir.path());
            let refused = prepared.confirm_started().unwrap_err();
            assert!(refused.contains("changed while it started"), "{refused}");
            let copy = prepared.exec_path().to_path_buf();
            drop(prepared);
            home.starts_anew_after(copy, what);
        }
    }

    /// Whatever takes the place of the copy or of a folder above it, at any
    /// moment of a start: the checked file starts, or nothing does.
    #[test]
    fn a_program_put_in_the_place_of_the_copy_never_starts() {
        let home = home(7);
        let other = home.dir.path().join("other");
        compile(&other, 9);
        let prepared = home.start();
        let copy = prepared.exec_path().to_path_buf();
        let folder = copy.parent().unwrap();
        for place in [&*copy, folder, folder.parent().unwrap()] {
            let away = home.dir.path().join("away");
            std::fs::rename(place, &away).unwrap();
            std::fs::create_dir_all(folder).unwrap();
            std::fs::copy(&other, &copy).unwrap();
            let named = std::process::Command::new(&copy).test_status().unwrap();
            assert_eq!(named.code(), Some(9), "the other program is in place");
            assert_eq!(run(&prepared), 7, "{}", place.display());
            if place.is_dir() {
                std::fs::remove_dir_all(place).unwrap();
            } else {
                std::fs::remove_file(place).unwrap();
            }
            std::fs::rename(&away, place).unwrap();
        }
    }

    /// No new copy is made there either, so nothing starts until it is put right.
    #[test]
    fn nothing_starts_while_the_folder_of_all_copies_is_not_private() {
        let home = home(7);
        let copy = home.start().exec_path().to_path_buf();
        let all = copy_root(home.dir.path());
        let all = all.canonicalize().unwrap();
        mode(&all, 0o755);
        home.checked.verify_at_spawn().unwrap_err();
        mode(&all, 0o700);
        let next = home.start().exec_path().to_path_buf();
        assert_ne!(next, copy);
        let moved = home.dir.path().join("moved");
        std::fs::rename(&all, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &all).unwrap();
        home.checked.verify_at_spawn().unwrap_err();
    }

    /// A shared copy is checked alone, so a program that brings others is refused.
    #[test]
    fn a_program_with_companions_has_no_shared_copy() {
        let home = home(7);
        let program = home.dir.path().join("worker");
        let beside = CheckedExecutable::for_test(&program);
        let both = home.checked.duplicate().with_companion("beside", beside);
        let refused = both.verify_at_spawn().unwrap_err();
        assert_eq!(refused, "a program with companions has no shared copy");
        assert!(!copy_root(home.dir.path()).exists());
    }

    #[test]
    fn two_starts_at_once_share_one_copy() {
        let home = home(7);
        let together = std::sync::Barrier::new(8);
        let started = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        together.wait();
                        home.start()
                    })
                })
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(home.copies(), 1);
        for prepared in &started {
            assert_eq!(prepared.exec_path(), started[0].exec_path());
            prepared.confirm_started().unwrap();
        }
    }

    /// The copy is no way round the installed program: both are checked.
    #[test]
    fn a_good_copy_does_not_start_when_the_installed_program_changed() {
        let home = home(7);
        assert_eq!(run(&home.start()), 7);
        let program = home.dir.path().join("worker");
        compile(&program, 9);
        let refused = home.checked.verify_at_spawn().unwrap_err();
        assert!(refused.contains("differs from verified release checksum"));
        // The next release signs the new program. The old copy is not used.
        let next = CheckedExecutable::for_test(&program).with_checked_copy(&home.copy);
        assert_eq!(run(&next.verify_at_spawn().unwrap()), 9);
        assert_eq!(home.copies(), 1);
    }

    #[test]
    fn the_copy_a_crashed_home_left_is_removed_and_nothing_else() {
        let home = home(7);
        let path = home.start().exec_path().to_path_buf();
        let left = path.parent().unwrap();
        // A crash ends the lock and runs no cleanup.
        {
            let kept = home.copy.0.lock().unwrap();
            let lock = kept.as_ref().unwrap().made._liveness_lock.as_ref().unwrap();
            assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
        }
        let other = copy_root(home.dir.path()).join("elastos-provider-notes");
        std::fs::create_dir(&other).unwrap();
        recover_verified_copies(home.dir.path()).unwrap();
        assert!(!left.exists() && other.exists());
    }
}
