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
    use nix::unistd::UnlinkatFlags::{self, NoRemoveDir, RemoveDir};
    use nix::unistd::{fsync, ftruncate, geteuid, unlinkat};
    use std::ffi::CString;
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
        confirm_zeros_when_readable(file, len);
        ftruncate(file, 0)?;
        fsync(file)?;
        Ok(len)
    }

    // The zero check is test-only. A write-only descriptor returns EBADF, and a
    // later unit may pass the live lock that way. A readable descriptor is
    // checked in 64 KiB chunks so the check does not allocate the whole file.
    #[cfg(test)]
    fn confirm_zeros_when_readable(file: &File, len: u64) {
        let mut buf = vec![1u8; 64 * 1024];
        let mut at = 0u64;
        while at < len {
            let n = ((len - at) as usize).min(buf.len());
            match file.read_exact_at(&mut buf[..n], at) {
                Ok(()) => assert!(buf[..n].iter().all(|byte| *byte == 0)),
                Err(error) if at == 0 && error.raw_os_error() == Some(libc::EBADF) => return,
                Err(error) => panic!("pre-truncate zero check failed: {error}"),
            }
            at += n as u64;
        }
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
    // Reopen "." for an independent directory offset, including on the verification pass.
    fn entries(dir: &OwnedFd) -> nix::Result<nix::dir::Dir> {
        nix::dir::Dir::from_fd(open(dir, c".", F::O_RDONLY | F::O_DIRECTORY)?)
    }
    /// Names from one closed listing. The cap refuses a directory this wipe cannot finish.
    pub(crate) fn snapshot_directory_names(dir: &OwnedFd) -> Res<Vec<std::ffi::CString>> {
        let mut names = Vec::new();
        for entry in Listing::open(dir)? {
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
    #[cfg(test)]
    thread_local! {
        static OPEN_DIR_STREAMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static UNLINKED_DURING_READDIR: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }
    #[cfg(test)]
    struct OpenDirStream;
    #[cfg(test)]
    impl OpenDirStream {
        fn new() -> Self {
            OPEN_DIR_STREAMS.with(|open| open.set(open.get() + 1));
            Self
        }
    }
    #[cfg(test)]
    impl Drop for OpenDirStream {
        fn drop(&mut self) {
            OPEN_DIR_STREAMS.with(|open| open.set(open.get() - 1));
        }
    }
    #[cfg(test)]
    pub(super) fn take_unlinked_during_readdir() -> bool {
        UNLINKED_DURING_READDIR.with(|flag| flag.replace(false))
    }
    fn remove_name(dir: &OwnedFd, name: &CStr, flags: UnlinkatFlags) -> Res<()> {
        #[cfg(test)]
        if OPEN_DIR_STREAMS.with(|open| open.get() > 0) {
            UNLINKED_DURING_READDIR.with(|flag| flag.set(true));
        }
        Ok(unlink_name(dir, name, flags)?)
    }
    // POSIX leaves later readdir results unspecified after unlink. Read at most
    // this many names, drop that stream, then wipe those names.
    const BATCH: usize = 64;
    fn batch(dir: &OwnedFd) -> Res<Vec<CString>> {
        let mut names = Vec::new();
        let mut listing = Listing::open(dir)?;
        #[cfg(test)]
        let open = OpenDirStream::new();
        while names.len() < BATCH {
            let Some(entry) = listing.next() else {
                break;
            };
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            names.push(name.to_owned());
        }
        drop(listing);
        #[cfg(test)]
        drop(open);
        Ok(names)
    }
    fn walk(dir: &OwnedFd, depth: usize, report: &mut WipeReport) -> Res<()> {
        let _ = snapshot_directory_names(dir)?;
        loop {
            let names = batch(dir)?;
            let mut removed = false;
            for name in &names {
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
                remove_name(dir, name, flags)?;
                removed = true;
            }
            if !removed {
                break;
            }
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
        for entry in entries(slot_fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if !matches!(name, b"." | b"..") && name != LOCK.as_bytes() {
                return Err(Failed);
            }
        }
        Ok(report)
    }

    #[cfg(test)]
    thread_local! {
        pub(super) static RECREATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(in crate::enclave) static FAIL_LAST_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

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
            #[cfg(test)]
            if FAIL_LAST_SYNC.replace(false) {
                return Err(E::RemovalUnconfirmed);
            }
            fsync(root_fd).map_err(|_| E::RemovalUnconfirmed)
        })();
        // A concurrently spawned child can retain this description until exec.
        let unlocked = lock_file.unlock().map_err(io);
        drop(lock_file);
        remove?;
        unlocked.map_err(|_| E::RemovalUnconfirmed)?;
        #[cfg(test)]
        if RECREATE.replace(false) {
            nix::unistd::symlinkat(c"missing", root_fd, slot_name)?;
        }
        match fstatat(root_fd, slot_name, NOFOLLOW) {
            Err(Errno::ENOENT) => Ok(()),
            Ok(_) => Err(Failed),
            Err(_) => Err(E::RemovalUnconfirmed),
        }
    }

    /// Ask the disk once more to confirm a slot this Home has removed.
    pub(crate) fn confirm_removal(root_fd: &OwnedFd, slot_name: &CStr) -> Res<()> {
        match fstatat(root_fd, slot_name, NOFOLLOW) {
            Err(Errno::ENOENT) => fsync(root_fd).map_err(|_| E::RemovalUnconfirmed),
            Ok(_) => Err(Failed),
            Err(_) => Err(E::RemovalUnconfirmed),
        }
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(super) use imp::FAIL_LAST_SYNC;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) use imp::{confirm_removal, unlink_name};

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

    #[cfg(test)]
    fn refused_fd() -> OwnedFd {
        tempfile::tempfile().unwrap().into()
    }

    #[cfg(test)]
    fn refused_identity() -> FileIdentity {
        #[cfg(unix)]
        {
            FileIdentity {
                device: 0,
                inode: 0,
            }
        }
        #[cfg(not(unix))]
        {
            (0, 0)
        }
    }

    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_wipe_enclave_slot_contents() {
        let root = refused_fd();
        let err = wipe_enclave_slot_contents(&root, refused_identity(), ".enclave-live.lock")
            .unwrap_err();
        assert_eq!(err, E::UnsupportedPlatform);
        assert!(err.to_string().contains("unsupported OS"));
    }

    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_finalize_and_verify_slot_removal() {
        let err = finalize_and_verify_slot_removal(
            &refused_fd(),
            refused_fd(),
            c"a",
            c".enclave-live.lock",
            tempfile::tempfile().unwrap(),
        )
        .unwrap_err();
        assert_eq!(err, E::UnsupportedPlatform);
        assert!(err.to_string().contains("unsupported OS"));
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
    use crate::enclave::store::{ENCLAVE_LOCK_FILE_NAME as LOCK, MAX_ENCLAVE_DIR_DEPTH};
    use crate::enclave::{
        key::imp::tests::KEY_TEST_LOCK, EnclaveId, EnclaveKey, EnclaveRelPath, EnclaveStore,
    };
    use std::fs;
    use std::io::{Read, Write};
    use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt};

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

    // 320 names in the slot, 65 in one child, and 80 in a grandchild. Each of
    // those directories is larger than one 64-name batch.
    #[test]
    fn wipe_removes_several_hundred_files_and_nested_directories() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let slot_path = tmp.path().join("a");
        let mut files = 1usize;
        let mut bytes = fs::metadata(slot_path.join("d/x"))?.len();
        for n in 0..320 {
            fs::write(slot_path.join(format!("f{n:04}")), [1])?;
            files += 1;
            bytes += 1;
        }
        let wide = slot_path.join("wide");
        fs::create_dir(&wide)?;
        for n in 0..65 {
            fs::write(wide.join(format!("w{n:04}")), [2, 2])?;
            files += 1;
            bytes += 2;
        }
        let nested = slot_path.join("nest/deep");
        fs::create_dir_all(&nested)?;
        for n in 0..80 {
            fs::write(nested.join(format!("n{n:04}")), [3, 3, 3])?;
            files += 1;
            bytes += 3;
        }
        fs::create_dir(slot_path.join("empty"))?;
        let _ = imp::take_unlinked_during_readdir();
        let report = wipe_enclave_slot_contents(&fd, id, LOCK)?;
        assert!(
            !imp::take_unlinked_during_readdir(),
            "a name was unlinked while its directory stream was still open"
        );
        assert_eq!(report.files_wiped, files);
        assert_eq!(report.bytes_overwritten, bytes);
        assert!(!report.anomaly);
        finish(&root, fd, lock)?;
        let err = fs::symlink_metadata(&slot_path).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
        Ok(())
    }

    #[test]
    fn wipe_refuses_mismatched_expected_slot_id() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let wrong = FileIdentity {
            device: id.device.wrapping_add(1),
            inode: id.inode.wrapping_add(1),
        };
        let err = wipe_enclave_slot_contents(&fd, wrong, LOCK).unwrap_err();
        assert_eq!(err, E::UnsafeSlot("private entry identity changed"));
        assert!(!fs::read(tmp.path().join("a/d/x"))?.is_empty());
        drop((root, fd, lock));
        Ok(())
    }

    #[test]
    fn wipe_refuses_non_directory_slot_fd() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, slot_fd, _id, lock) = slot(tmp.path())?;
        let path = tmp.path().join("a/d/x");
        let before = fs::read(&path)?;
        let file = File::open(&path)?;
        let file_id = FileIdentity::of(&file.metadata()?);
        let err = wipe_enclave_slot_contents(&file.into(), file_id, LOCK).unwrap_err();
        assert_eq!(err, E::UnsafeSlot("private entry identity changed"));
        assert_eq!(fs::read(&path)?, before);
        drop((root, slot_fd, lock));
        Ok(())
    }

    #[test]
    fn wipe_refuses_hardlinked_file_and_keeps_outside_bytes() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let inside = tmp.path().join("a/linked");
        let outside = tmp.path().join("outside");
        fs::write(&inside, b"keep-outside")?;
        fs::hard_link(&inside, &outside)?;
        assert!(fs::metadata(&inside)?.nlink() >= 2);
        let err = wipe_enclave_slot_contents(&fd, id, LOCK).unwrap_err();
        assert_eq!(err, E::UnsafeSlot("private entry identity changed"));
        assert_eq!(fs::read(&inside)?, b"keep-outside");
        assert_eq!(fs::read(&outside)?, b"keep-outside");
        drop((root, fd, lock));
        Ok(())
    }

    #[test]
    fn wipe_refuses_directory_at_max_enclave_depth() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let mut deep = tmp.path().join("a");
        for index in 0..=MAX_ENCLAVE_DIR_DEPTH {
            deep.push(format!("n{index}"));
            fs::create_dir(&deep)?;
        }
        fs::write(deep.join("secret"), b"stay")?;
        let err = wipe_enclave_slot_contents(&fd, id, LOCK).unwrap_err();
        assert_eq!(err, E::InvalidPath);
        assert_eq!(fs::read(deep.join("secret"))?, b"stay");
        drop((root, fd, lock));
        Ok(())
    }

    #[test]
    fn wipe_overwrites_a_file_at_max_enclave_depth() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        let slot_path = tmp.path().join("a");
        let mut dir = slot_path.clone();
        for index in 0..MAX_ENCLAVE_DIR_DEPTH {
            dir.push(format!("n{index}"));
            fs::create_dir(&dir)?;
        }
        let leaf = dir.join("leaf");
        fs::write(&leaf, b"deep")?;
        let leaf_len = fs::metadata(&leaf)?.len();
        let stored_len = fs::metadata(slot_path.join("d/x"))?.len();
        let report = wipe_enclave_slot_contents(&fd, id, LOCK)?;
        assert_eq!(report.files_wiped, 2);
        assert_eq!(report.bytes_overwritten, leaf_len + stored_len);
        assert!(!report.anomaly);
        assert!(!leaf.exists());
        assert!(!slot_path.join("n0").exists());
        assert!(slot_path.join(LOCK).is_file());
        drop((root, fd, lock));
        Ok(())
    }

    #[test]
    fn finalize_refuses_mismatched_slot_name() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, _id, lock) = slot(tmp.path())?;
        fs::create_dir(tmp.path().join("b"))?;
        let lock_path = tmp.path().join("a").join(LOCK);
        let err = finalize_and_verify_slot_removal(&root, fd, c"b", c".enclave-live.lock", lock)
            .unwrap_err();
        assert_eq!(err, E::UnsafeSlot("private entry identity changed"));
        assert_eq!(fs::read(&lock_path)?, b"live");
        assert!(tmp.path().join("a").is_dir());
        assert!(tmp.path().join("b").is_dir());
        Ok(())
    }

    #[test]
    fn finalize_refuses_mismatched_lock_file() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, _id, lock) = slot(tmp.path())?;
        let decoy_path = tmp.path().join("decoy");
        let mut decoy = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&decoy_path)?;
        decoy.write_all(b"keep-decoy")?;
        let err = finalize_and_verify_slot_removal(&root, fd, c"a", c".enclave-live.lock", decoy)
            .unwrap_err();
        assert_eq!(err, E::UnsafeSlot("private entry identity changed"));
        assert_eq!(fs::read(&decoy_path)?, b"keep-decoy");
        assert_eq!(fs::read(tmp.path().join("a").join(LOCK))?, b"live");
        assert!(tmp.path().join("a/d/x").is_file());
        drop(lock);
        Ok(())
    }

    #[test]
    fn finalize_unlocks_lock_while_cloned_description_stays_open() -> anyhow::Result<()> {
        for fail_before_unlink in [false, true] {
            let tmp = tempfile::tempdir()?;
            let (root, fd, id, lock) = slot(tmp.path())?;
            let lock_path = tmp.path().join("a").join(LOCK);
            if fail_before_unlink {
                fs::create_dir(tmp.path().join("b"))?;
            } else {
                wipe_enclave_slot_contents(&fd, id, LOCK)?;
            }
            let inherited = lock.try_clone()?;
            let separate = File::open(&lock_path)?;
            assert!(
                matches!(separate.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
                "held lock blocks a separate description"
            );
            let result = if fail_before_unlink {
                finalize_and_verify_slot_removal(&root, fd, c"b", c".enclave-live.lock", lock)
            } else {
                finish(&root, fd, lock)
            };
            if fail_before_unlink {
                assert_eq!(result, Err(E::UnsafeSlot("private entry identity changed")));
                assert_eq!(fs::read(&lock_path)?, b"live");
                assert!(tmp.path().join("a").is_dir());
            } else {
                result?;
                let err = fs::symlink_metadata(tmp.path().join("a")).unwrap_err();
                assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
            }
            separate
                .try_lock()
                .expect("unlock frees the lock while a clone stays open");
            drop(inherited);
        }
        Ok(())
    }

    #[test]
    fn finalize_write_only_lock_file_checks_zeros_without_panic() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, fd, id, lock) = slot(tmp.path())?;
        wipe_enclave_slot_contents(&fd, id, LOCK)?;
        let lock_path = tmp.path().join("a").join(LOCK);
        let mut reader = File::open(&lock_path)?;
        let mut before = [0u8; 4];
        assert_eq!(reader.read(&mut before)?, 4);
        assert_eq!(&before, b"live");
        let write_only = fs::OpenOptions::new().write(true).open(&lock_path)?;
        finish(&root, fd, write_only)?;
        assert_eq!(reader.metadata()?.len(), 0);
        drop(lock);
        Ok(())
    }
}
