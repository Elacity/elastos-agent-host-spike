//! Descriptor-pinned cleanup shared by enclave shutdown and recovery.
use super::EnclaveError as E;
#[cfg(unix)]
pub use elastos_common::owned_removal::FileIdentity;
pub use imp::{finalize_and_verify_slot_removal, wipe_enclave_slot_contents};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::{ffi::CStr, fs::File};
type Res<T> = Result<T, E>;

#[derive(Debug, Default)]
pub struct WipeReport {
    pub files_wiped: usize,
    pub bytes_overwritten: u64,
    pub anomaly: bool,
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use super::*;
    use crate::enclave::store::{
        ENCLAVE_LOCK_FILE_NAME as LOCK, MAX_ENCLAVE_DIR_DEPTH, MAX_ENCLAVE_FILES,
    };
    use nix::errno::Errno;
    use nix::fcntl::{openat, AtFlags, OFlag as F};
    use nix::sys::stat::{fstat, fstatat, FileStat, Mode};
    use nix::unistd::UnlinkatFlags::{NoRemoveDir, RemoveDir};
    use nix::unistd::{fsync, ftruncate, geteuid, unlinkat};
    use std::os::unix::fs::FileExt;
    use E::WipeVerificationFailed as Failed;

    const NOFOLLOW: AtFlags = AtFlags::AT_SYMLINK_NOFOLLOW;
    fn identity(s: &FileStat) -> FileIdentity {
        #[cfg(target_os = "macos")]
        let device = s.st_dev as u64;
        #[cfg(target_os = "linux")]
        let device = s.st_dev;
        let inode = s.st_ino;
        FileIdentity { device, inode }
    }
    fn verify(s: &FileStat, id: FileIdentity, kind: libc::mode_t) -> Res<()> {
        let private = kind != libc::S_IFREG || s.st_nlink == 1;
        let owned = s.st_uid == geteuid().as_raw() && private;
        (owned && s.st_mode & libc::S_IFMT == kind && identity(s) == id)
            .then_some(())
            .ok_or(E::UnsafeSlot("private entry identity changed"))
    }
    pub(super) fn open(dir: &OwnedFd, name: &CStr, flags: F) -> nix::Result<OwnedFd> {
        let flags = flags | F::O_NOFOLLOW | F::O_CLOEXEC;
        openat(dir, name, flags, Mode::empty())
    }
    fn io(e: std::io::Error) -> E {
        E::OsCallFailed("enclave wipe", e.to_string())
    }
    fn overwrite(file: &File, id: FileIdentity) -> Res<u64> {
        const ZEROS: &[u8] = &[0; 64 * 1024];
        let s = fstat(file)?;
        verify(&s, id, libc::S_IFREG)?;
        let len = u64::try_from(s.st_size).map_err(|_| Failed)?;
        let mut offset = 0;
        while offset < len {
            let n = ZEROS.len().min((len - offset) as usize);
            file.write_all_at(&ZEROS[..n], offset).map_err(io)?;
            offset += n as u64;
        }
        fsync(file)?;
        if fstat(file)?.st_size != s.st_size {
            return Err(Failed);
        }
        #[cfg(test)]
        {
            let mut bytes = vec![1; len as usize];
            file.read_exact_at(&mut bytes, 0).unwrap();
            assert!(bytes.iter().all(|&b| b == 0));
        }
        ftruncate(file, 0)?;
        fsync(file)?;
        Ok(len)
    }

    // A live `readdir` stream. Unlink runs only after this value is dropped.
    struct Listing {
        iter: nix::dir::OwningIter,
    }
    #[cfg(test)]
    std::thread_local! {
        static OPEN_LISTINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    impl Listing {
        fn open(dir: &OwnedFd) -> nix::Result<Self> {
            let listing = Self {
                iter: nix::dir::Dir::from_fd(open(dir, c".", F::O_RDONLY | F::O_DIRECTORY)?)?
                    .into_iter(),
            };
            #[cfg(test)]
            OPEN_LISTINGS.with(|open| open.set(open.get() + 1));
            Ok(listing)
        }
    }
    impl Iterator for Listing {
        type Item = nix::Result<nix::dir::Entry>;
        fn next(&mut self) -> Option<Self::Item> {
            self.iter.next()
        }
    }
    impl Drop for Listing {
        fn drop(&mut self) {
            #[cfg(test)]
            OPEN_LISTINGS.with(|open| open.set(open.get() - 1));
        }
    }
    pub(crate) fn unlink_name(
        dir: &OwnedFd,
        name: &CStr,
        flags: nix::unistd::UnlinkatFlags,
    ) -> nix::Result<()> {
        #[cfg(test)]
        OPEN_LISTINGS.with(|open| {
            assert_eq!(open.get(), 0, "unlink while a directory listing is open");
        });
        unlinkat(dir, name, flags)
    }
    fn entries(dir: &OwnedFd) -> nix::Result<Listing> {
        Listing::open(dir)
    }
    /// Names from one closed listing. The cap refuses a directory this wipe cannot finish.
    pub(crate) fn snapshot_directory_names(dir: &OwnedFd) -> Res<Vec<std::ffi::CString>> {
        let mut names = Vec::new();
        for entry in entries(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            if names.len() == MAX_ENCLAVE_FILES + 16 {
                return Err(E::LimitExceeded("directory entries".into()));
            }
            names.push(name.to_owned());
        }
        Ok(names)
    }
    fn walk(dir: &OwnedFd, depth: usize, report: &mut WipeReport) -> Res<()> {
        for name in snapshot_directory_names(dir)? {
            let name = name.as_c_str();
            let s = fstatat(dir, name, NOFOLLOW)?;
            let id = identity(&s);
            if depth == 0 && name.to_bytes() == LOCK.as_bytes() {
                verify(&s, id, libc::S_IFREG)?;
                continue;
            }
            let flags = match s.st_mode & libc::S_IFMT {
                libc::S_IFREG => {
                    let file = File::from(open(dir, name, F::O_RDWR)?);
                    report.bytes_overwritten += overwrite(&file, id)?;
                    report.files_wiped += 1;
                    NoRemoveDir
                }
                libc::S_IFDIR if depth == MAX_ENCLAVE_DIR_DEPTH => return Err(E::InvalidPath),
                libc::S_IFDIR => {
                    let child = open(dir, name, F::O_RDONLY | F::O_DIRECTORY)?;
                    verify(&fstat(&child)?, id, libc::S_IFDIR)?;
                    walk(&child, depth + 1, report)?;
                    RemoveDir
                }
                _ => {
                    report.anomaly = true;
                    NoRemoveDir
                }
            };
            if identity(&fstatat(dir, name, NOFOLLOW)?) != id {
                return Err(Failed);
            }
            unlink_name(dir, name, flags)?;
        }
        Ok(fsync(dir)?)
    }

    /// The caller fences store access and holds the exclusive live lock through finalization.
    pub fn wipe_enclave_slot_contents(
        slot_fd: &OwnedFd,
        expected_slot_id: FileIdentity,
        skip_lock_name: &str,
    ) -> Res<WipeReport> {
        if skip_lock_name != LOCK {
            return Err(E::InvalidPath);
        }
        verify(&fstat(slot_fd)?, expected_slot_id, libc::S_IFDIR)?;
        let mut report = WipeReport::default();
        walk(slot_fd, 0, &mut report)?;
        for name in snapshot_directory_names(slot_fd)? {
            if name.to_bytes() != LOCK.as_bytes() {
                return Err(Failed);
            }
        }
        Ok(report)
    }

    #[cfg(test)]
    thread_local! { pub(super) static RECREATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

    pub fn finalize_and_verify_slot_removal(
        root_fd: &OwnedFd,
        slot_fd: OwnedFd,
        slot_name: &CStr,
        lock_name: &CStr,
        lock_file: File,
    ) -> Res<()> {
        let remove = (|| -> Res<()> {
            let name = slot_name.to_bytes();
            let invalid = matches!(name, b"" | b"." | b"..") || name.contains(&b'/');
            if invalid || lock_name.to_bytes() != LOCK.as_bytes() {
                return Err(E::InvalidPath);
            }
            let id = identity(&fstat(&slot_fd)?);
            verify(&fstatat(root_fd, slot_name, NOFOLLOW)?, id, libc::S_IFDIR)?;
            let lock_id = identity(&fstatat(&slot_fd, lock_name, NOFOLLOW)?);
            overwrite(&lock_file, lock_id)?;
            let lock = fstatat(&slot_fd, lock_name, NOFOLLOW)?;
            verify(&lock, lock_id, libc::S_IFREG)?;
            unlink_name(&slot_fd, lock_name, NoRemoveDir)?;
            fsync(&slot_fd)?;
            verify(&fstatat(root_fd, slot_name, NOFOLLOW)?, id, libc::S_IFDIR)?;
            drop(slot_fd);
            match unlink_name(root_fd, slot_name, RemoveDir) {
                Err(Errno::ENOTEMPTY | Errno::EEXIST) => return Err(Failed),
                result => result?,
            }
            Ok(fsync(root_fd)?)
        })();
        // A concurrently spawned child can retain this description until exec.
        let unlocked = lock_file.unlock().map_err(io);
        drop(lock_file);
        remove.and(unlocked)?;
        #[cfg(test)]
        if RECREATE.replace(false) {
            nix::unistd::symlinkat(c"missing", root_fd, slot_name)?;
        }
        match fstatat(root_fd, slot_name, NOFOLLOW) {
            Err(Errno::ENOENT) => Ok(()),
            Ok(_) => Err(Failed),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) use imp::{snapshot_directory_names, unlink_name};

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    not(any(target_os = "linux", target_os = "macos"))
))]
mod imp {
    use super::*;
    #[cfg(not(unix))]
    type OwnedFd = File;
    #[cfg(not(unix))]
    type FileIdentity = (u64, u64);
    pub fn wipe_enclave_slot_contents(_: &OwnedFd, _: FileIdentity, _: &str) -> Res<WipeReport> {
        Err(E::UnsupportedPlatform)
    }
    pub fn finalize_and_verify_slot_removal(
        _: &OwnedFd,
        _: OwnedFd,
        _: &CStr,
        _: &CStr,
        _: File,
    ) -> Res<()> {
        Err(E::UnsupportedPlatform)
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
mod tests {
    use super::*;
    use crate::enclave::store::ENCLAVE_LOCK_FILE_NAME as LOCK;
    use crate::enclave::{
        key::imp::tests::KEY_TEST_LOCK, EnclaveId, EnclaveKey, EnclaveRelPath, EnclaveStore,
    };
    use std::fs;
    use std::io::{Read, Write};
    use std::os::unix::fs::{symlink, DirBuilderExt};

    fn slot(root: &std::path::Path) -> anyhow::Result<(OwnedFd, OwnedFd, FileIdentity, File)> {
        let path = root.join("a");
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let mut lock = File::create_new(path.join(LOCK))?;
        lock.try_lock()?;
        lock.write_all(b"live")?;
        let store = EnclaveStore::open(EnclaveId::parse("a")?, &path)?;
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let key = EnclaveKey::generate()?;
        store.write_file(&key, &EnclaveRelPath::parse("d/x")?, &[1; 65537])?;
        let fd = File::open(path)?;
        let id = FileIdentity::of(&fd.metadata()?);
        Ok((File::open(root)?.into(), fd.into(), id, lock))
    }
    fn finish(root: &OwnedFd, fd: OwnedFd, lock: File) -> Res<()> {
        finalize_and_verify_slot_removal(root, fd, c"a", c".enclave-live.lock", lock)
    }

    #[test]
    fn wipe_overwrites_file_bytes_with_zeros_before_unlink() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let mut held = File::open(tmp.path().join("a/d/x"))?;
        let len = held.metadata()?.len();
        let report = wipe_enclave_slot_contents(&fd, id, LOCK)?;
        finish(&root, fd, lock.try_clone()?)?;
        assert_eq!(held.read(&mut [0])?, 0);
        assert_eq!(held.metadata()?.len(), 0);
        assert_eq!(lock.metadata()?.len(), 0);
        assert_eq!((report.files_wiped, report.bytes_overwritten), (1, len));
        assert!(!report.anomaly);
        let err = fs::symlink_metadata(tmp.path().join("a")).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
        Ok(())
    }

    #[test]
    fn wipe_does_not_follow_symlink_outside_slot() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let outside = tmp.path().join("sentinel");
        fs::write(&outside, b"keep")?;
        symlink(&outside, tmp.path().join("a/link"))?;
        assert!(imp::open(&fd, c"link", nix::fcntl::OFlag::O_RDWR).is_err());
        let report = wipe_enclave_slot_contents(&fd, id, LOCK)?;
        finish(&root, fd, lock)?;
        assert_eq!(fs::read(outside)?, b"keep");
        let err = fs::symlink_metadata(tmp.path().join("a")).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
        assert!(report.anomaly);
        Ok(())
    }

    #[test]
    fn wipe_removes_every_file_listed_in_one_directory() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let dir = tmp.path().join("a");
        for index in 0..180 {
            fs::write(dir.join(format!("f{index:04}")), b"x")?;
        }
        let report = wipe_enclave_slot_contents(&fd, id, LOCK)?;
        finish(&root, fd, lock)?;
        assert!(report.files_wiped >= 180, "{report:?}");
        let err = fs::symlink_metadata(&dir).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
        Ok(())
    }

    #[test]
    fn wipe_verification_fails_honestly_when_slot_cannot_be_removed() -> anyhow::Result<()> {
        for recreate in [false, true] {
            let tmp = tempfile::tempdir()?;
            let (root, fd, id, lock) = slot(tmp.path())?;
            wipe_enclave_slot_contents(&fd, id, LOCK)?;
            if recreate {
                imp::RECREATE.set(true);
            } else {
                fs::write(tmp.path().join("a/late"), b"residual")?;
            }
            assert_eq!(finish(&root, fd, lock), Err(E::WipeVerificationFailed));
        }
        Ok(())
    }
}
