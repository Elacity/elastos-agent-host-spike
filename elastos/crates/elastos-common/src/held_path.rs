//! One name inside a folder, reached through held folders and never through a link.
//!
//! [`HeldName::hold`] opens every folder on the way to a name relative to the
//! folder before it and refuses a link in any of them. Each operation then
//! acts on the last name inside the held folder, so a link put in place after
//! the check cannot send the operation somewhere else. A link as the last name
//! is never opened, listed or written through; [`HeldName::remove`] removes
//! the link itself and leaves what it points to.
//!
//! The base folder is trusted as given. The folders on the way are opened for
//! passing through only (`O_PATH`, `O_SEARCH`), so a confined helper that may
//! use just some of the folders below the base can still start there.

use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

/// What a name is, without following it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameKind {
    File,
    Folder,
    Link,
    Other,
}

/// One entry of a listed folder.
#[derive(Clone, Debug)]
pub struct HeldEntry {
    pub name: OsString,
    pub kind: NameKind,
    pub size: u64,
    /// Whole seconds since 1970, when the disk has them.
    pub modified: Option<u64>,
    /// `None` where the disk does not number its files.
    pub mark: Option<FileMark>,
}

/// Which file this is on its disk, and when it last changed. Another file with
/// this name, and any write into this one, has another mark: a program can set
/// the shown time of a file back, but not the time of that change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileMark {
    number: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileMark {
    /// Whether the last change was before `moment`.
    pub fn changed_before(&self, moment: std::time::SystemTime) -> bool {
        let (seconds, nanos) = self.changed;
        let (Ok(seconds), Ok(nanos)) = (u64::try_from(seconds), u32::try_from(nanos)) else {
            return false;
        };
        std::time::UNIX_EPOCH + std::time::Duration::new(seconds, nanos) < moment
    }

    /// Which file this is and when it was written last. A new name changes
    /// neither; every save does. Some disks count that time in whole seconds, so
    /// the size counts too.
    pub fn written(&self) -> (u64, u64, (i64, i64)) {
        (self.number, self.size, self.modified)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn made(metadata: &Metadata) -> Option<i128> {
    let made = metadata.created().ok()?;
    let made = made.duration_since(std::time::UNIX_EPOCH).ok()?;
    i128::try_from(made.as_nanos()).ok()
}

fn refused(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.to_string())
}

fn reached_through_a_link() -> io::Error {
    refused("the path goes through a link; open the real folder instead")
}

fn plain_names(relative: &Path) -> io::Result<Vec<&std::ffi::OsStr>> {
    relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(refused("the path is not plain names below its folder")),
        })
        .collect()
}

pub use platform::HeldName;

#[cfg(unix)]
mod platform {
    use super::*;
    use crate::durable_file::{name_beside, rename_new_at, rename_over_at, step, stopped};
    use crate::owned_removal::{entries, lstat_at, remove_tree, unlink_at, FileIdentity};
    use std::ffi::{CStr, CString, OsStr};
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::PermissionsExt;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    const PASS_THROUGH: libc::c_int = libc::O_PATH;
    /// `O_EXEC`, which with `O_DIRECTORY` is `O_SEARCH`.
    #[cfg(target_vendor = "apple")]
    const PASS_THROUGH: libc::c_int = 0x4000_0000;
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    const PASS_THROUGH: libc::c_int = libc::O_RDONLY;

    const FOLDER: libc::c_int = PASS_THROUGH | libc::O_DIRECTORY | libc::O_CLOEXEC;
    /// `O_NONBLOCK` keeps a pipe from holding the caller; a regular file ignores it.
    const LEAF: libc::c_int = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

    /// A name (or the base itself, as `.`) in its held folder.
    #[derive(Debug)]
    pub struct HeldName {
        folder: OwnedFd,
        name: CString,
    }

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| refused("the path holds a zero byte"))
    }

    fn open_at(folder: libc::c_int, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
        open_with(folder, name, flags, 0o666)
    }

    fn open_with(
        folder: libc::c_int,
        name: &CStr,
        flags: libc::c_int,
        mode: libc::c_uint,
    ) -> io::Result<OwnedFd> {
        let fd = unsafe { libc::openat(folder, name.as_ptr(), flags, mode) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn make_at(folder: &OwnedFd, name: &CStr) -> io::Result<()> {
        if unsafe { libc::mkdirat(folder.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn mark_of(stat: &libc::stat) -> FileMark {
        FileMark {
            number: stat.st_ino,
            size: u64::try_from(stat.st_size).unwrap_or(0),
            modified: (stat.st_mtime, stat.st_mtime_nsec),
            changed: (stat.st_ctime, stat.st_ctime_nsec),
        }
    }

    fn kind_of(stat: &libc::stat) -> NameKind {
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => NameKind::File,
            libc::S_IFDIR => NameKind::Folder,
            libc::S_IFLNK => NameKind::Link,
            _ => NameKind::Other,
        }
    }

    impl HeldName {
        /// Holds `base/relative`. A missing folder on the way is `NotFound`.
        pub fn hold(base: &Path, relative: &Path) -> io::Result<Self> {
            Self::walk(base, relative, false)
        }

        /// Like [`Self::hold`], making the missing folders on the way.
        pub fn hold_making_folders(base: &Path, relative: &Path) -> io::Result<Self> {
            Self::walk(base, relative, true)
        }

        fn walk(base: &Path, relative: &Path, make: bool) -> io::Result<Self> {
            let mut names = plain_names(relative)?;
            let name = names.pop().map_or_else(|| Ok(c".".to_owned()), c_name)?;
            let base = c_name(base.as_os_str())?;
            let mut folder = open_at(libc::AT_FDCWD, &base, FOLDER)?;
            for part in names {
                let part = c_name(part)?;
                let step = || open_at(folder.as_raw_fd(), &part, FOLDER | libc::O_NOFOLLOW);
                let next = match step() {
                    Err(error) if make && error.kind() == io::ErrorKind::NotFound => {
                        match make_at(&folder, &part) {
                            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                                return Err(error)
                            }
                            _ => step(),
                        }
                    }
                    other => other,
                };
                folder = next.map_err(|error| match lstat_at(&folder, &part) {
                    Ok(found) if kind_of(&found) == NameKind::Link => reached_through_a_link(),
                    _ => error,
                })?;
            }
            Ok(Self { folder, name })
        }

        /// `None` when nothing has this name.
        pub fn kind(&self) -> io::Result<Option<NameKind>> {
            match lstat_at(&self.folder, &self.name) {
                Ok(found) => Ok(Some(kind_of(&found))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        /// The mark of what has this name now, without following it.
        pub fn mark(&self) -> io::Result<Option<FileMark>> {
            Ok(Some(mark_of(&lstat_at(&self.folder, &self.name)?)))
        }

        /// When this was made, in nanoseconds since 1970. `None` where the disk does
        /// not know. The standard library does not ask in a Home that is built
        /// with musl, so Linux is asked here.
        pub fn made(&self) -> io::Result<Option<i128>> {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                use rustix::fs::{statx, AtFlags, StatxFlags};
                let nofollow = AtFlags::SYMLINK_NOFOLLOW;
                let found = statx(&self.folder, &self.name, nofollow, StatxFlags::BTIME)?;
                let known = found.stx_mask & StatxFlags::BTIME.bits() != 0;
                let made = found.stx_btime;
                let nanos = i128::from(made.tv_sec) * 1_000_000_000 + i128::from(made.tv_nsec);
                Ok(known.then_some(nanos))
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            Ok(super::made(&self.metadata()?))
        }

        fn leaf(&self, flags: libc::c_int) -> io::Result<File> {
            open_at(self.folder.as_raw_fd(), &self.name, flags | LEAF)
                .map(File::from)
                .map_err(|error| match self.kind() {
                    Ok(Some(NameKind::Link)) => reached_through_a_link(),
                    _ => error,
                })
        }

        pub fn metadata(&self) -> io::Result<Metadata> {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let file = self.leaf(libc::O_PATH)?;
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let file = self.leaf(libc::O_RDONLY)?;
            let metadata = file.metadata()?;
            if metadata.file_type().is_symlink() {
                return Err(reached_through_a_link());
            }
            Ok(metadata)
        }

        pub fn open(&self) -> io::Result<File> {
            self.leaf(libc::O_RDONLY)
        }

        /// This name as the disk writes it. A Mac finds `Sea.jpg` also as
        /// `sea.jpg`; elsewhere those are two names.
        pub fn name_on_disk(&self) -> io::Result<OsString> {
            if self.kind()?.is_none() {
                return Err(io::ErrorKind::NotFound.into());
            }
            #[cfg(target_vendor = "apple")]
            {
                let file = self.leaf(libc::O_RDONLY)?;
                let mut path = vec![0u8; libc::PATH_MAX as usize];
                // SAFETY: F_GETPATH writes one C string of at most PATH_MAX bytes.
                if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0
                {
                    return Err(io::Error::last_os_error());
                }
                path.truncate(path.iter().position(|byte| *byte == 0).unwrap_or(0));
                if let Some(name) = Path::new(OsStr::from_bytes(&path)).file_name() {
                    return Ok(name.to_owned());
                }
            }
            Ok(OsStr::from_bytes(self.name.as_bytes()).to_owned())
        }

        /// Opens for writing, made when it is missing: at its end with
        /// `append`, emptied without.
        pub fn open_to_write(&self, append: bool) -> io::Result<File> {
            let place = if append {
                libc::O_APPEND
            } else {
                libc::O_TRUNC
            };
            self.leaf(libc::O_WRONLY | libc::O_CREAT | place)
        }

        /// What the folder of this name holds.
        pub fn entries(&self) -> io::Result<Vec<HeldEntry>> {
            let folder = OwnedFd::from(self.leaf(libc::O_RDONLY | libc::O_DIRECTORY)?);
            let mut found = Vec::new();
            for name in entries(&folder)? {
                let stat = match lstat_at(&folder, &name) {
                    Ok(stat) => stat,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                found.push(HeldEntry {
                    kind: kind_of(&stat),
                    size: u64::try_from(stat.st_size).unwrap_or(0),
                    modified: u64::try_from(stat.st_mtime).ok(),
                    mark: Some(mark_of(&stat)),
                    name: OsString::from_vec(name.into_bytes()),
                });
            }
            Ok(found)
        }

        pub fn make_folder(&self) -> io::Result<()> {
            make_at(&self.folder, &self.name)
        }

        /// What a link says, not where it leads.
        pub fn link_text(&self) -> io::Result<PathBuf> {
            let mut text = vec![0u8; 4096];
            let read = unsafe {
                libc::readlinkat(
                    self.folder.as_raw_fd(),
                    self.name.as_ptr(),
                    text.as_mut_ptr().cast(),
                    text.len(),
                )
            };
            if read < 0 {
                return Err(io::Error::last_os_error());
            }
            let read = usize::try_from(read).unwrap_or(0);
            if read == text.len() {
                return Err(refused("the link is too long"));
            }
            text.truncate(read);
            Ok(PathBuf::from(OsString::from_vec(text)))
        }

        /// Puts this link, word for word, at `to` and takes it away here.
        /// Nothing that is at `to` already is replaced. The same link there is
        /// what an interrupted move left, and only the one here goes.
        pub fn move_link(&self, to: &HeldName) -> io::Result<()> {
            let said = self.link_text()?;
            let text = c_name(said.as_os_str())?;
            let made =
                unsafe { libc::symlinkat(text.as_ptr(), to.folder.as_raw_fd(), to.name.as_ptr()) };
            if made != 0 {
                let error = io::Error::last_os_error();
                if to.link_text().ok().as_ref() != Some(&said) {
                    return Err(error);
                }
            }
            // Something else has this name by now: it stays, and so does the link.
            if self.link_text().ok() != Some(said) {
                if made == 0 {
                    let _ = unlink_at(&to.folder, &to.name, 0);
                }
                return Err(refused("the link was replaced meanwhile"));
            }
            unlink_at(&self.folder, &self.name, 0)
        }

        /// A new file with these bytes, for its owner only, saved to the disk.
        /// It is there whole or not at all, also after a power cut.
        pub fn create_file(&self, bytes: &[u8]) -> io::Result<()> {
            self.create_noted_file(bytes, |_| Ok(()))
        }

        /// The same. `ready` runs when the bytes are saved and before they have
        /// this name, and gets the mark of the new file: the name does not change
        /// what [`FileMark::written`] says. When it fails, there is no new file.
        pub fn create_noted_file(
            &self,
            bytes: &[u8],
            ready: impl FnOnce(FileMark) -> io::Result<()>,
        ) -> io::Result<()> {
            // The rename decides. This only spares a write that cannot succeed.
            if self.kind()?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            self.publish(
                bytes,
                0o600,
                None,
                |beside| ready(mark_of(&lstat_at(&self.folder, beside)?)),
                |folder, from, to| self.alone(|| rename_new_at(folder, from, to)),
            )
        }

        /// The same bytes in place of what is there, in one step. `ready` runs
        /// when they are saved beside it.
        pub fn replace_file(&self, bytes: &[u8], ready: impl FnOnce()) -> io::Result<()> {
            let ready = |_: &CStr| {
                ready();
                Ok(())
            };
            self.publish(bytes, 0o600, None, ready, |folder, from, to| {
                self.alone(|| rename_over_at(folder, from, to))
            })
        }

        /// Like [`Self::replace_file`] for a file that keeps its rights, or a
        /// new one with the usual rights. A file that may not be written is
        /// still refused, and so is a link; a rename alone would go past that.
        /// The helper that saves this way may lock nothing in its box on Linux,
        /// so Home asks it for a person's file only while Library moves none.
        pub fn replace_whole(&self, bytes: &[u8]) -> io::Result<()> {
            let kept = match self.leaf(libc::O_WRONLY) {
                Ok(present) => Some(present.metadata()?.permissions().mode() & 0o777),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            // Closed to others from the first moment; the old rights come after that.
            let mode = if kept.is_some() { 0o600 } else { 0o666 };
            self.publish(bytes, mode, kept, |_| Ok(()), rename_over_at)
        }

        /// The way of [`crate::durable_file`], inside the held folder: a second
        /// file gets the bytes and only then the name.
        fn publish(
            &self,
            bytes: &[u8],
            mode: libc::c_uint,
            kept: Option<u32>,
            ready: impl FnOnce(&CStr) -> io::Result<()>,
            rename: impl FnOnce(BorrowedFd<'_>, &Path, &Path) -> io::Result<()>,
        ) -> io::Result<()> {
            let name = OsStr::from_bytes(self.name.as_bytes());
            let second = name_beside(name);
            let beside = c_name(&second)?;
            let done = (|| {
                let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | LEAF;
                let folder = self.folder.as_raw_fd();
                let mut file = File::from(open_with(folder, &beside, flags, mode)?);
                step()?;
                if let Some(kept) = kept {
                    file.set_permissions(std::fs::Permissions::from_mode(kept))?;
                    step()?;
                }
                io::Write::write_all(&mut file, bytes)?;
                step()?;
                file.sync_all()?;
                step()?;
                ready(&beside)?;
                rename(self.folder.as_fd(), Path::new(&second), Path::new(name))
            })();
            if let Err(error) = done {
                if !stopped(&error) {
                    let _ = unlink_at(&self.folder, &beside, 0);
                }
                return Err(error);
            }
            step()?;
            self.save_folder()
        }

        fn open_folder(&self) -> io::Result<File> {
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
            open_at(self.folder.as_raw_fd(), c".", flags).map(File::from)
        }

        fn save_folder(&self) -> io::Result<()> {
            self.open_folder()?.sync_all()
        }

        /// Home gives a name in this folder to a person's file, or takes it away
        /// as marked, only in here: one after the other, in all its processes.
        fn alone<T>(&self, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
            let folder = self.open_folder()?;
            folder.lock()?;
            let done = act();
            // A program that is just being started may still have a copy of it.
            let _ = folder.unlock();
            done
        }

        /// A folder that is there already is kept; anything else is an error.
        pub fn make_folder_if_absent(&self) -> io::Result<()> {
            match self.make_folder() {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => match self.kind()? {
                    Some(NameKind::Folder) => Ok(()),
                    Some(NameKind::Link) => Err(reached_through_a_link()),
                    _ => Err(error),
                },
                other => other,
            }
        }

        /// Removes a folder with all it holds, or the file or link itself.
        pub fn remove(&self) -> io::Result<()> {
            let found = lstat_at(&self.folder, &self.name)?;
            if kind_of(&found) == NameKind::Folder {
                return remove_tree(&self.folder, &self.name, FileIdentity::of_stat(&found));
            }
            unlink_at(&self.folder, &self.name, 0)
        }

        /// Removes this file if it is still the one with `mark`, and says
        /// whether it was. No save comes between the look and the removal, and a
        /// file that was saved here before is not touched.
        pub fn remove_as_marked(&self, mark: Option<FileMark>) -> io::Result<bool> {
            self.alone(|| {
                let found = mark_of(&lstat_at(&self.folder, &self.name)?);
                let same = mark.is_some_and(|mark| mark.written() == found.written());
                if same {
                    unlink_at(&self.folder, &self.name, 0)?;
                }
                Ok(same)
            })
        }

        pub fn remove_empty_folder(&self) -> io::Result<()> {
            unlink_at(&self.folder, &self.name, libc::AT_REMOVEDIR)
        }
    }
}

/// No held folders here: every name on the way is checked, then the path is used.
#[cfg(not(unix))]
mod platform {
    use super::*;

    #[derive(Debug)]
    pub struct HeldName {
        path: PathBuf,
    }

    impl HeldName {
        pub fn hold(base: &Path, relative: &Path) -> io::Result<Self> {
            let mut names = plain_names(relative)?;
            let name = names.pop();
            let mut path = base.to_path_buf();
            for part in names {
                path.push(part);
                if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
                    return Err(reached_through_a_link());
                }
            }
            path.extend(name);
            Ok(Self { path })
        }

        pub fn hold_making_folders(base: &Path, relative: &Path) -> io::Result<Self> {
            let names = plain_names(relative)?;
            for upto in 1..names.len() {
                let part: PathBuf = names[..upto].iter().collect();
                Self::hold(base, &part)?.make_folder_if_absent()?;
            }
            Self::hold(base, relative)
        }

        pub fn kind(&self) -> io::Result<Option<NameKind>> {
            match std::fs::symlink_metadata(&self.path) {
                Ok(metadata) => Ok(Some(kind_of(&metadata))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub fn made(&self) -> io::Result<Option<i128>> {
            Ok(super::made(&self.metadata()?))
        }

        fn not_a_link(&self) -> io::Result<&Path> {
            match self.kind()? {
                Some(NameKind::Link) => Err(reached_through_a_link()),
                _ => Ok(&self.path),
            }
        }

        pub fn mark(&self) -> io::Result<Option<FileMark>> {
            Ok(None)
        }

        pub fn metadata(&self) -> io::Result<Metadata> {
            std::fs::metadata(self.not_a_link()?)
        }

        pub fn open(&self) -> io::Result<File> {
            File::open(self.not_a_link()?)
        }

        pub fn name_on_disk(&self) -> io::Result<OsString> {
            std::fs::symlink_metadata(&self.path)?;
            let name = self.path.file_name();
            Ok(name.map(ToOwned::to_owned).unwrap_or_default())
        }

        pub fn open_to_write(&self, append: bool) -> io::Result<File> {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .append(append)
                .truncate(!append)
                .open(self.not_a_link()?)
        }

        pub fn entries(&self) -> io::Result<Vec<HeldEntry>> {
            std::fs::read_dir(self.not_a_link()?)?
                .map(|entry| {
                    let entry = entry?;
                    let metadata = entry.metadata()?;
                    Ok(HeldEntry {
                        name: entry.file_name(),
                        kind: kind_of(&metadata),
                        size: metadata.len(),
                        modified: metadata
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|since| since.as_secs()),
                        mark: None,
                    })
                })
                .collect()
        }

        pub fn make_folder(&self) -> io::Result<()> {
            std::fs::create_dir(&self.path)
        }

        pub fn link_text(&self) -> io::Result<PathBuf> {
            std::fs::read_link(&self.path)
        }

        pub fn move_link(&self, _to: &HeldName) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn create_file(&self, bytes: &[u8]) -> io::Result<()> {
            self.create_noted_file(bytes, |_| Ok(()))
        }

        pub fn create_noted_file(
            &self,
            _bytes: &[u8],
            _ready: impl FnOnce(FileMark) -> io::Result<()>,
        ) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn replace_file(&self, _bytes: &[u8], _ready: impl FnOnce()) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub fn replace_whole(&self, bytes: &[u8]) -> io::Result<()> {
            let path = self.not_a_link()?;
            match std::fs::OpenOptions::new().write(true).open(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            crate::durable_file::replace(path, bytes, None)
        }

        pub fn make_folder_if_absent(&self) -> io::Result<()> {
            match self.make_folder() {
                Err(_) if self.kind()? == Some(NameKind::Folder) => Ok(()),
                other => other,
            }
        }

        pub fn remove(&self) -> io::Result<()> {
            match self.kind()? {
                Some(NameKind::Folder) => std::fs::remove_dir_all(&self.path),
                _ => std::fs::remove_file(&self.path),
            }
        }

        pub fn remove_as_marked(&self, _mark: Option<FileMark>) -> io::Result<bool> {
            self.remove().map(|()| true)
        }

        pub fn remove_empty_folder(&self) -> io::Result<()> {
            std::fs::remove_dir(&self.path)
        }
    }

    fn kind_of(metadata: &Metadata) -> NameKind {
        let kind = metadata.file_type();
        if kind.is_symlink() {
            NameKind::Link
        } else if kind.is_dir() {
            NameKind::Folder
        } else if kind.is_file() {
            NameKind::File
        } else {
            NameKind::Other
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("mine/inner")).unwrap();
        fs::create_dir_all(home.path().join("theirs")).unwrap();
        fs::write(home.path().join("theirs/note"), b"theirs").unwrap();
        home
    }

    /// What is told before a new file has its name still fits when it has it, and
    /// when that cannot be written down, there is no file.
    #[test]
    fn a_new_file_is_known_before_it_has_its_name() {
        let home = home();
        let held = HeldName::hold(home.path(), Path::new("mine/new")).unwrap();
        let full = |_| Err(io::ErrorKind::StorageFull.into());
        let refused = held.create_noted_file(b"text", full).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::StorageFull);
        let names = fs::read_dir(home.path().join("mine")).unwrap().count();
        assert_eq!(names, 1, "only the folder `inner`");
        let mut told = None;
        let ready = |mark: FileMark| {
            assert_eq!(held.kind()?, None);
            told = Some(mark.written());
            Ok(())
        };
        held.create_noted_file(b"text", ready).unwrap();
        assert_eq!(told, held.mark().unwrap().map(|mark| mark.written()));
    }

    /// A stop between the two steps of `move_link` leaves the link at both places.
    #[test]
    fn a_moved_link_that_is_at_both_places_goes_from_the_old_one() {
        let home = home();
        let at = |place: &str| home.path().join(place);
        symlink("../theirs", at("mine/way")).unwrap();
        let old = HeldName::hold(home.path(), Path::new("mine/way")).unwrap();
        let new = HeldName::hold(home.path(), Path::new("mine/inner/way")).unwrap();
        symlink("elsewhere", at("mine/inner/way")).unwrap();
        let refused = old.move_link(&new).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        let says = |place: &str| fs::read_link(at(place)).unwrap();
        assert_eq!(says("mine/way"), Path::new("../theirs"));
        assert_eq!(says("mine/inner/way"), Path::new("elsewhere"));
        fs::remove_file(at("mine/inner/way")).unwrap();
        symlink("../theirs", at("mine/inner/way")).unwrap();
        old.move_link(&new).unwrap();
        assert!(fs::symlink_metadata(at("mine/way")).is_err());
        assert_eq!(says("mine/inner/way"), Path::new("../theirs"));
    }

    /// Whether "NOTE" is there too is up to the disk. If it is, it is "Note".
    #[test]
    fn a_name_is_told_as_the_disk_writes_it() {
        let home = home();
        fs::write(home.path().join("mine/Note"), b"").unwrap();
        let mut told = 0;
        for asked in ["mine/Note", "mine/NOTE", "MINE/note"] {
            if home.path().join(asked).exists() {
                let held = HeldName::hold(home.path(), Path::new(asked)).unwrap();
                assert_eq!(held.name_on_disk().unwrap(), "Note", "{asked}");
                told += 1;
            }
        }
        assert!(told > 0);
        let missing = HeldName::hold(home.path(), Path::new("mine/new")).unwrap();
        let missing = missing.name_on_disk().unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_link_on_the_way_or_at_the_end_is_refused_and_removal_takes_the_link_only() {
        let home = home();
        symlink("../theirs", home.path().join("mine/way")).unwrap();
        symlink("../theirs/note", home.path().join("mine/end")).unwrap();
        for refused in [
            HeldName::hold(home.path(), Path::new("mine/way/note")).map(|_| ()),
            HeldName::hold_making_folders(home.path(), Path::new("mine/way/new/x")).map(|_| ()),
        ] {
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        let end = HeldName::hold(home.path(), Path::new("mine/end")).unwrap();
        assert_eq!(end.kind().unwrap(), Some(NameKind::Link));
        for refused in [
            end.open().map(|_| ()),
            end.metadata().map(|_| ()),
            end.open_to_write(false).map(|_| ()),
            end.open_to_write(true).map(|_| ()),
        ] {
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        let way = HeldName::hold(home.path(), Path::new("mine/way")).unwrap();
        assert_eq!(
            way.entries().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(way.make_folder_if_absent().is_err());
        way.remove().unwrap();
        end.remove().unwrap();
        assert!(fs::symlink_metadata(home.path().join("mine/way")).is_err());
        assert_eq!(
            fs::read(home.path().join("theirs/note")).unwrap(),
            b"theirs"
        );
    }

    #[test]
    fn a_folder_exchanged_for_a_link_after_the_check_does_not_move_the_operation() {
        let home = home();
        fs::write(home.path().join("mine/inner/note"), b"mine").unwrap();
        let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
        fs::rename(home.path().join("mine/inner"), home.path().join("mine/old")).unwrap();
        symlink("../theirs", home.path().join("mine/inner")).unwrap();
        io::Write::write_all(&mut held.open_to_write(false).unwrap(), b"written").unwrap();
        assert_eq!(
            fs::read(home.path().join("mine/old/note")).unwrap(),
            b"written"
        );
        held.remove().unwrap();
        assert_eq!(
            fs::read(home.path().join("theirs/note")).unwrap(),
            b"theirs"
        );
        assert!(fs::symlink_metadata(home.path().join("mine/old/note")).is_err());
    }

    /// Library tells a folder from a later one with its name by this, also in a
    /// Home that is built with musl. What comes into the folder does not change it.
    #[test]
    fn a_later_folder_with_the_same_name_was_made_later() {
        let home = home();
        let held = HeldName::hold(home.path(), Path::new("mine/tour")).unwrap();
        held.make_folder().unwrap();
        let first = held.made().unwrap().expect("this disk knows it");
        // Some disks count the time of a change in steps of a few milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(home.path().join("mine/tour/note"), b"new").unwrap();
        assert_eq!(held.made().unwrap(), Some(first));
        held.remove().unwrap();
        held.make_folder().unwrap();
        assert_ne!(held.made().unwrap(), Some(first));
    }

    /// A save between the look and the removal stays, under its own name.
    #[test]
    fn a_file_that_was_saved_again_is_not_removed_with_the_old_mark() {
        let home = home();
        let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
        held.create_file(b"old").unwrap();
        let old = held.mark().unwrap();
        held.replace_file(b"new", || ()).unwrap();
        let new = held.mark().unwrap();
        // Some disks count the time of a change in steps of a few milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!held.remove_as_marked(old).unwrap());
        assert_eq!(held.mark().unwrap(), new, "it was moved aside");
        let folder = home.path().join("mine/inner");
        assert_eq!(fs::read(folder.join("note")).unwrap(), b"new");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        assert!(held.remove_as_marked(held.mark().unwrap()).unwrap());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        let gone = held.remove_as_marked(old).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    }

    /// A disk that counts in whole seconds shows the same time for two writes into
    /// one file. The size still tells them apart.
    #[test]
    fn a_file_that_grew_within_one_step_of_the_clock_is_not_removed() {
        let home = home();
        let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
        held.create_file(b"old").unwrap();
        let old = held.mark().unwrap();
        let mut file = held.open_to_write(true).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        io::Write::write_all(&mut file, b" and new").unwrap();
        file.set_modified(time).unwrap();
        assert_eq!(
            held.mark().unwrap().unwrap().modified,
            old.unwrap().modified
        );
        assert!(!held.remove_as_marked(old).unwrap());
        let note = fs::read(home.path().join("mine/inner/note")).unwrap();
        assert_eq!(note, b"old and new");
    }

    /// Somebody else in Home is between the look at a file and the next step. A
    /// removal and a save both wait for that.
    #[test]
    fn a_removal_and_a_save_wait_for_whoever_is_at_work_in_the_folder() {
        for removes in [true, false] {
            let home = home();
            let path = home.path().join("mine/inner/note");
            let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
            held.create_file(b"old").unwrap();
            let old = held.mark().unwrap();
            let at_work = File::open(path.parent().unwrap()).unwrap();
            at_work.lock().unwrap();
            let (tell, told) = std::sync::mpsc::channel();
            let waits = std::thread::spawn(move || {
                let removed = match removes {
                    true => held.remove_as_marked(old).unwrap(),
                    false => held.replace_file(b"new", || ()).is_err(),
                };
                let _ = tell.send(());
                removed
            });
            let waited = told.recv_timeout(std::time::Duration::from_millis(300));
            assert!(waited.is_err(), "removes {removes}: it did not wait");
            fs::write(&path, b"theirs").unwrap();
            drop(at_work);
            assert!(!waits.join().unwrap());
            let last: &[u8] = if removes { b"theirs" } else { b"new" };
            assert_eq!(fs::read(&path).unwrap(), last);
        }
    }

    /// The helper that saves the files of apps is refused a lock in its box on
    /// Linux. So it never asks for one.
    #[test]
    fn a_file_of_an_app_is_saved_without_a_lock() {
        let home = home();
        let at_work = File::open(home.path().join("mine/inner")).unwrap();
        at_work.lock().unwrap();
        let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            held.replace_whole(b"old").unwrap();
            held.replace_whole(b"new").unwrap();
            let _ = tell.send(());
        });
        let saved = told.recv_timeout(std::time::Duration::from_secs(10));
        assert!(saved.is_ok(), "it waits for a lock");
        let note = fs::read(home.path().join("mine/inner/note")).unwrap();
        assert_eq!(note, b"new");
    }

    /// Every way to save a name in a held folder, stopped after each of its steps.
    #[test]
    fn a_stop_during_a_save_leaves_the_old_or_the_new_file_and_nothing_cut() {
        type Save = fn(&HeldName) -> io::Result<()>;
        let ways: [(Option<&[u8]>, Save, u32); 4] = [
            (None, |held| held.create_file(b"new bytes"), 4),
            (
                Some(b"old"),
                |held| held.replace_file(b"new bytes", || ()),
                4,
            ),
            (Some(b"old"), |held| held.replace_whole(b"new bytes"), 5),
            (None, |held| held.replace_whole(b"new bytes"), 4),
        ];
        for (old, save, all) in ways {
            for steps in 0.. {
                let home = home();
                let path = home.path().join("mine/inner/note");
                if let Some(old) = old {
                    fs::write(&path, old).unwrap();
                }
                let held = HeldName::hold(home.path(), Path::new("mine/inner/note")).unwrap();
                let done = crate::durable_file::stop_after(steps, || save(&held));
                let now = fs::read(&path).ok();
                if let Some(done) = done {
                    done.unwrap();
                    assert_eq!(now.unwrap(), b"new bytes");
                    assert_eq!(steps, all);
                    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
                    break;
                }
                assert!(
                    now.as_deref() == old || now.as_deref() == Some(b"new bytes"),
                    "step {steps}: {now:?}"
                );
                crate::durable_file::remove_leftovers(path.parent().unwrap()).unwrap();
                let left = fs::read_dir(path.parent().unwrap()).unwrap().count();
                assert_eq!(left, usize::from(now.is_some()), "step {steps}");
            }
        }
    }

    #[test]
    fn a_save_takes_a_name_of_every_length_keeps_rights_and_goes_through_no_link() {
        use std::os::unix::fs::PermissionsExt;
        let home = home();
        let folder = home.path().join("mine/inner");
        for length in [1, 200, 201, 255] {
            let name = PathBuf::from("mine/inner").join("n".repeat(length));
            let held = HeldName::hold(home.path(), &name).unwrap();
            held.create_file(b"first").unwrap();
            let refused = held.create_file(b"again").unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
            held.replace_file(b"second", || ()).unwrap();
            fs::set_permissions(home.path().join(&name), fs::Permissions::from_mode(0o640))
                .unwrap();
            held.replace_whole(b"third").unwrap();
            let path = home.path().join(&name);
            assert_eq!(fs::read(&path).unwrap(), b"third");
            let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(), 0o640);
            held.replace_file(b"fourth", || ()).unwrap();
            assert_eq!(mode(), 0o600);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
            assert!(held.replace_whole(b"refused").is_err());
            assert_eq!(fs::read(&path).unwrap(), b"fourth");
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 4);
        symlink("../../theirs/note", folder.join("end")).unwrap();
        let end = HeldName::hold(home.path(), Path::new("mine/inner/end")).unwrap();
        let refused = end.replace_whole(b"through").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert!(end.create_file(b"through").is_err());
        assert_eq!(
            fs::read(home.path().join("theirs/note")).unwrap(),
            b"theirs"
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 5);
    }

    #[test]
    fn plain_folders_and_files_work_and_the_base_itself_can_be_listed() {
        let home = home();
        let made = HeldName::hold_making_folders(home.path(), Path::new("mine/a/b/c")).unwrap();
        made.make_folder().unwrap();
        made.make_folder_if_absent().unwrap();
        assert!(home.path().join("mine/a/b/c").is_dir());
        let base = HeldName::hold(home.path(), Path::new("")).unwrap();
        let mut names: Vec<_> = base
            .entries()
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        names.sort();
        assert_eq!(names, ["mine", "theirs"]);
        assert!(base.metadata().unwrap().is_dir());
        for bad in ["../theirs", "/etc"] {
            assert!(
                HeldName::hold(home.path(), Path::new(bad)).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            HeldName::hold(home.path(), Path::new("none/x"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}
