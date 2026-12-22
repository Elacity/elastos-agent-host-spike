//! Sweep abandoned slots under the Home host lock. Each live owner holds its own flock.
use super::EnclaveError as E;
pub use imp::recover_abandoned_enclaves;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(super) use imp::recover_slot;
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecoverySummary {
    pub recovered_slots: usize,
    pub skipped_live: usize,
    pub removed_strays: usize,
    pub failed_entries: usize,
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    not(any(target_os = "linux", target_os = "macos"))
))]
mod imp {
    use super::*;
    pub fn recover_abandoned_enclaves(_: &Path) -> Result<RecoverySummary, E> {
        Err(E::UnsupportedPlatform)
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use super::*;
    use crate::enclave::{store::ENCLAVE_LOCK_FILE_NAME as LOCK, wipe::*};
    use nix::errno::Errno;
    use nix::fcntl::{openat, AtFlags, OFlag as F};
    use nix::sys::stat::{fstat, fstatat, FileStat, Mode};
    use nix::unistd::{fsync, geteuid, UnlinkatFlags::NoRemoveDir};
    use std::collections::HashSet;
    use std::ffi::{CStr, CString};
    use std::fs::{File, TryLockError};
    use std::os::fd::OwnedFd;

    const SAFE: F = F::O_NOFOLLOW.union(F::O_CLOEXEC);
    const DIR: F = SAFE.union(F::O_RDONLY).union(F::O_DIRECTORY);
    const NOFOLLOW: AtFlags = AtFlags::AT_SYMLINK_NOFOLLOW;
    const LIVE: &CStr = c".enclave-live.lock";
    type Res<T> = Result<T, E>;

    fn verify(expected: &FileStat, actual: FileStat) -> Res<()> {
        if actual.st_uid != geteuid().as_raw()
            || (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino)
        {
            return Err(E::UnsafeSlot("entry changed or has another owner"));
        }
        Ok(())
    }

    fn try_claim_slot(slot: &OwnedFd) -> Res<Option<File>> {
        let flags = SAFE | F::O_RDWR;
        let fd = match fstatat(slot, LIVE, NOFOLLOW) {
            Ok(s) => {
                if s.st_mode & libc::S_IFMT != libc::S_IFREG || s.st_nlink != 1 {
                    return Err(E::UnsafeSlot("expected a private live lock"));
                }
                let fd = openat(slot, LIVE, flags, Mode::empty())?;
                verify(&s, fstat(&fd)?)?;
                fd
            }
            // A crash can precede lock creation or follow its removal. The finalizer
            // needs a locked file. O_EXCL leaves a concurrent creator's lock alone.
            Err(Errno::ENOENT) => openat(
                slot,
                LIVE,
                flags | F::O_CREAT | F::O_EXCL,
                Mode::S_IRUSR | Mode::S_IWUSR,
            )?,
            Err(e) => return Err(e.into()),
        };
        let file = File::from(fd);
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(E::OsCallFailed("live lock", e.to_string())),
        }
    }

    fn recover(
        root: &OwnedFd,
        name: &CStr,
        expected: Option<FileIdentity>,
        summary: &mut RecoverySummary,
    ) -> Res<()> {
        let entry = fstatat(root, name, NOFOLLOW)?;
        #[cfg(target_os = "macos")]
        let device = entry.st_dev as u64;
        #[cfg(target_os = "linux")]
        let device = entry.st_dev;
        let id = FileIdentity {
            device,
            inode: entry.st_ino,
        };
        let folder = entry.st_mode & libc::S_IFMT == libc::S_IFDIR;
        if expected.is_some_and(|slot| slot != id || !folder) {
            return Err(E::UnsafeSlot("entry changed"));
        }
        if !folder {
            verify(&entry, fstatat(root, name, NOFOLLOW)?)?;
            crate::enclave::wipe::unlink_name(root, name, NoRemoveDir)?;
            fsync(root)?;
            summary.removed_strays += 1;
            return Ok(());
        }
        let slot = openat(root, name, DIR, Mode::empty())?;
        verify(&entry, fstat(&slot)?)?;
        let Some(lock) = try_claim_slot(&slot)? else {
            summary.skipped_live += 1;
            return Ok(());
        };
        let wipe = || {
            verify(&entry, fstatat(root, name, NOFOLLOW)?)?;
            verify(&fstat(&lock)?, fstatat(&slot, LIVE, NOFOLLOW)?)?;
            wipe_enclave_slot_contents(&slot, id, LOCK)
        };
        wipe().inspect_err(|_| {
            let _ = lock.unlock();
        })?;
        finalize_and_verify_slot_removal(root, slot, name, LIVE, lock)?;
        summary.recovered_slots += 1;
        Ok(())
    }

    /// Wipe one slot of this Home that nobody holds any more, if the folder of
    /// that name still is this very slot.
    pub(in crate::enclave) fn recover_slot(
        root: &OwnedFd,
        id: &crate::enclave::EnclaveId,
        slot: FileIdentity,
    ) -> Res<()> {
        let name = CString::new(id.as_str()).map_err(|_| E::InvalidEnclaveId)?;
        let mut summary = RecoverySummary::default();
        recover(root, &name, Some(slot), &mut summary)?;
        match summary.recovered_slots {
            1 => Ok(()),
            _ => Err(E::WipeVerificationFailed),
        }
    }

    /// One closed root read. The wipe cap stays on slot directories. The root
    /// keeps reading past that cap, and entries that remain are not read again.
    fn root_batch(root: &OwnedFd, skip: &HashSet<Vec<u8>>) -> Res<Vec<CString>> {
        let listed = openat(root, c".", DIR, Mode::empty())?;
        let mut names = Vec::new();
        let limit = crate::enclave::store::MAX_ENCLAVE_FILES + 16;
        for entry in nix::dir::Dir::from_fd(listed)? {
            let entry = entry?;
            let name = entry.file_name();
            let bytes = name.to_bytes();
            if matches!(bytes, b"." | b"..") || skip.contains(bytes) {
                continue;
            }
            names.push(name.to_owned());
            if names.len() == limit {
                break;
            }
        }
        Ok(names)
    }

    /// Run under the Home host lock. Root errors stop the sweep. Each slot
    /// failure leaves the other entries eligible for recovery.
    pub fn recover_abandoned_enclaves(data_dir: &Path) -> Res<RecoverySummary> {
        let mut summary = RecoverySummary::default();
        let Some(root) = crate::enclave::manager::disk::recovery_root(data_dir)? else {
            return Ok(summary);
        };
        let mut retained = HashSet::new();
        loop {
            let names = root_batch(&root, &retained)?;
            if names.is_empty() {
                break;
            }
            for name in names {
                let key = name.as_bytes().to_vec();
                let keep = match recover(&root, &name, None, &mut summary) {
                    Ok(()) => !matches!(
                        fstatat(&root, name.as_c_str(), NOFOLLOW),
                        Err(Errno::ENOENT)
                    ),
                    Err(error) => {
                        tracing::warn!("enclave entry recovery failed: {error}");
                        summary.failed_entries += 1;
                        true
                    }
                };
                if keep {
                    retained.insert(key);
                }
            }
        }
        tracing::info!(?summary, "enclave recovery complete");
        Ok(summary)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::enclave::{key::imp::tests::KEY_TEST_LOCK, start_host_enclaves, EnclaveId};
        use crate::host_lock::acquire_host_process_lock;
        use std::{
            fs,
            os::unix::fs::{symlink, PermissionsExt},
        };

        #[test]
        fn idle_home_never_creates_enclave_storage() -> anyhow::Result<()> {
            let home = tempfile::tempdir()?;
            let _host = acquire_host_process_lock(home.path(), "serve", "fixture")?;
            let enclaves = start_host_enclaves(home.path()).unwrap();
            let root = home.path().join("enclaves");
            assert!(!root.try_exists()?);
            drop(enclaves);
            assert!(!root.try_exists()?);
            Ok(())
        }

        fn check_refusal(home: &Path, expected: E) -> anyhow::Result<()> {
            let root = home.join("enclaves");
            let keep = root.join("partial/data");
            fs::create_dir_all(root.join("partial"))?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            fs::write(&keep, b"untouched")?;
            assert_eq!(recover_abandoned_enclaves(home), Err(expected));
            assert_eq!(fs::read(keep)?, b"untouched");
            Ok(())
        }

        #[test]
        fn recovery_refuses_unsafe_home_mode() -> anyhow::Result<()> {
            let home = tempfile::tempdir()?;
            fs::set_permissions(home.path(), fs::Permissions::from_mode(0o777))?;
            check_refusal(home.path(), E::UnsafeSlot("unsafe Home"))
        }

        #[test]
        fn recovery_refuses_principal_homes() -> anyhow::Result<()> {
            let dir = tempfile::tempdir()?;
            for tree in ["Users", "UsersAI", "uSeRs", "uSeRsAi"] {
                let home = dir.path().join(tree).join("person/home");
                check_refusal(&home, E::UnsafeSlot("require Home data root"))?;
            }
            Ok(())
        }

        #[test]
        fn absent_or_unsafe_root_preserves_home_and_allows_start() -> anyhow::Result<()> {
            let home = tempfile::tempdir()?;
            let root = home.path().join("enclaves");
            assert_eq!(
                recover_abandoned_enclaves(home.path())?,
                RecoverySummary::default()
            );
            assert!(!root.try_exists()?);
            let outside = tempfile::tempdir()?;
            let keep = outside.path().join("keep");
            fs::write(&keep, b"untouched")?;
            fs::set_permissions(outside.path(), fs::Permissions::from_mode(0o700))?;
            symlink(outside.path(), &root)?;
            assert!(recover_abandoned_enclaves(home.path()).is_err());
            fs::rename(&root, home.path().join("link"))?;
            fs::create_dir(&root)?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
            fs::write(root.join("keep"), b"private")?;
            assert!(recover_abandoned_enclaves(home.path()).is_err());
            let _host = acquire_host_process_lock(home.path(), "gateway", "fixture")?;
            assert_eq!(fs::read(root.join("keep"))?, b"private");
            assert_eq!(fs::read(keep)?, b"untouched");
            Ok(())
        }

        #[test]
        fn recovery_wipes_every_abandoned_slot_listed_in_the_root() -> anyhow::Result<()> {
            let home = tempfile::tempdir()?;
            let root = home.path().join("enclaves");
            fs::create_dir(&root)?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            for index in 0..180 {
                let slot = root.join(format!("s{index:04}"));
                fs::create_dir(&slot)?;
                fs::write(slot.join("blob"), b"ciphertext")?;
            }
            let summary = recover_abandoned_enclaves(home.path())?;
            assert_eq!(summary.recovered_slots, 180, "{summary:?}");
            assert_eq!(summary.failed_entries, 0, "{summary:?}");
            assert_eq!(summary.skipped_live, 0, "{summary:?}");
            assert_eq!(fs::read_dir(&root)?.count(), 0);
            Ok(())
        }

        #[test]
        fn recovery_wipes_abandoned_slots_when_the_root_listing_exceeds_the_wipe_cap(
        ) -> anyhow::Result<()> {
            use crate::enclave::store::MAX_ENCLAVE_FILES;
            let home = tempfile::tempdir()?;
            let root = home.path().join("enclaves");
            fs::create_dir(&root)?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            // One past the wipe listing cap: recovery must still clean slots.
            for index in 0..(MAX_ENCLAVE_FILES + 16) {
                fs::write(root.join(format!("stray{index:04}")), b"x")?;
            }
            let slot = root.join("abandoned");
            fs::create_dir(&slot)?;
            fs::write(slot.join("blob"), b"ciphertext")?;
            let summary = recover_abandoned_enclaves(home.path())?;
            assert_eq!(summary.recovered_slots, 1, "{summary:?}");
            assert_eq!(summary.failed_entries, 0, "{summary:?}");
            assert_eq!(
                summary.removed_strays,
                MAX_ENCLAVE_FILES + 16,
                "{summary:?}"
            );
            assert_eq!(fs::read_dir(&root)?.count(), 0);
            Ok(())
        }

        #[test]
        fn recovery_wipes_the_abandoned_slot_past_damaged_entries_that_fill_the_listing(
        ) -> anyhow::Result<()> {
            use crate::enclave::store::MAX_ENCLAVE_FILES;
            let home = tempfile::tempdir()?;
            let outside = home.path().join("outside");
            fs::write(&outside, b"untouched")?;
            let root = home.path().join("enclaves");
            fs::create_dir(&root)?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            let limit = MAX_ENCLAVE_FILES + 16;
            for index in 0..limit {
                let damaged = root.join(format!("d{index:04}"));
                fs::create_dir(&damaged)?;
                symlink(&outside, damaged.join(LOCK))?;
            }
            let slot = root.join("abandoned");
            fs::create_dir(&slot)?;
            fs::write(slot.join("blob"), b"ciphertext")?;
            let summary = recover_abandoned_enclaves(home.path())?;
            assert_eq!(summary.recovered_slots, 1, "{summary:?}");
            assert_eq!(summary.failed_entries, limit, "{summary:?}");
            assert_eq!(summary.skipped_live, 0, "{summary:?}");
            assert!(!slot.try_exists()?);
            assert_eq!(fs::read(&outside)?, b"untouched");
            assert!(root.join("d0000").join(LOCK).is_symlink());
            assert_eq!(fs::read_dir(&root)?.count(), limit);
            Ok(())
        }

        #[test]
        fn sweep_isolates_damage_and_host_shutdown_closes_shared_slots() -> anyhow::Result<()> {
            let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let home = tempfile::tempdir()?;
            let _host = acquire_host_process_lock(home.path(), "serve", "fixture")?;
            let enclaves = start_host_enclaves(home.path()).unwrap();
            let manager = enclaves.manager.clone();
            let handle = manager.create_enclave(EnclaveId::parse("live")?)?;
            let root = home.path().join("enclaves");
            let keep = home.path().join("keep");
            fs::write(&keep, b"untouched")?;
            fs::create_dir(root.join("damaged"))?;
            symlink(&keep, root.join("damaged").join(LOCK))?;
            symlink(&keep, root.join("link"))?;
            fs::write(root.join("stray"), b"stray")?;
            fs::create_dir(root.join("partial"))?;
            fs::write(root.join("partial/data"), b"partial")?;
            let held = File::open(root.join("partial/data"))?;
            let summary = recover_abandoned_enclaves(home.path())?;
            assert_eq!(summary.recovered_slots, 1);
            assert_eq!(summary.failed_entries, 1);
            assert_eq!(summary.removed_strays, 2);
            assert_eq!(summary.skipped_live, 1);
            assert_eq!(held.metadata()?.len(), 0);
            assert_eq!(fs::read(keep)?, b"untouched");
            assert!(root.join("damaged").join(LOCK).is_symlink());
            assert!(handle.list_files()?.is_empty());
            drop(enclaves);
            assert_eq!(handle.list_files(), Err(E::Closed));
            assert!(matches!(
                manager.create_enclave(EnclaveId::parse("after-drop")?),
                Err(E::Closed)
            ));
            assert_eq!(fs::read_dir(root)?.count(), 1);
            Ok(())
        }
    }
}
