//! Exclusive ownership of ephemeral enclave slots and their shutdown receipts.
use super::{
    wipe::WipeReport, EnclaveError as E, EnclaveId, EnclaveKey, EnclaveKeyId,
    EnclaveRelPath as Rel, EnclaveStore,
};
use disk::{Root, SlotDisk};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, RwLock};
use zeroize::Zeroizing;

pub const MAX_ACTIVE_ENCLAVES: usize = 16;
const MAX_SHUTDOWN_RESULTS: usize = 256;
type Res<T> = Result<T, E>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownReceipt {
    pub enclave_id: EnclaveId,
    pub key_id: EnclaveKeyId,
    pub files_wiped: usize,
    pub bytes_overwritten: u64,
}
enum SlotState {
    Active {
        key: EnclaveKey,
        store: EnclaveStore,
        disk: SlotDisk,
    },
    Finished(Res<ShutdownReceipt>),
}
struct EnclaveSlot {
    key_id: EnclaveKeyId,
    closing: AtomicBool,
    state: RwLock<SlotState>,
}
#[derive(Clone)]
pub struct EnclaveHandle {
    slot: Arc<EnclaveSlot>,
    #[cfg(test)]
    pause: Option<Arc<std::sync::Barrier>>,
}
impl EnclaveHandle {
    fn access<T>(&self, run: impl FnOnce(&EnclaveStore, &EnclaveKey) -> Res<T>) -> Res<T> {
        // RwLock gives no priority guarantee to a waiting writer.
        if self.slot.closing.load(SeqCst) {
            return Err(E::Closed);
        }
        let state = self.slot.state.read().map_err(|_| E::Closed)?;
        match &*state {
            SlotState::Active { key, store, .. } if !self.slot.closing.load(SeqCst) => {
                run(store, key)
            }
            _ => Err(E::Closed),
        }
    }
    pub fn read_file(&self, path: &Rel) -> Res<Zeroizing<Vec<u8>>> {
        self.access(|s, k| s.read_file(k, path))
    }
    pub fn write_file(&self, path: &Rel, data: &[u8]) -> Res<()> {
        self.access(|s, k| {
            #[cfg(test)]
            if let Some(b) = &self.pause {
                b.wait();
                b.wait();
            }
            s.write_file(k, path, data)
        })
    }
    pub fn remove_file(&self, path: &Rel) -> Res<()> {
        self.access(|s, _| s.remove_file(path))
    }
    pub fn list_files(&self) -> Res<Vec<Rel>> {
        self.access(|s, _| s.list_files())
    }
}

#[derive(Default)]
struct Slots {
    closed: bool,
    live: BTreeMap<EnclaveId, Arc<EnclaveSlot>>,
    retired: BTreeMap<EnclaveId, Res<ShutdownReceipt>>,
    order: VecDeque<EnclaveId>,
    // Failed wipes still consume capacity, even after their result expires.
    failed: usize,
}
impl Slots {
    fn retire(&mut self, id: &EnclaveId, result: Res<ShutdownReceipt>) {
        self.live.remove(id);
        if result.is_err() {
            self.failed += 1;
        }
        if self.order.len() == MAX_SHUTDOWN_RESULTS {
            let oldest = self.order.pop_front().expect("full shutdown history");
            self.retired.remove(&oldest);
        }
        self.order.push_back(id.clone());
        self.retired.insert(id.clone(), result);
    }
}

pub struct EnclaveManager {
    root: Root,
    slots: Mutex<Slots>,
}
impl EnclaveManager {
    pub fn new(data_dir: &Path) -> Res<Self> {
        Ok(Self {
            root: Root::open(data_dir)?,
            slots: Mutex::default(),
        })
    }
    pub fn create_enclave(&self, id: EnclaveId) -> Res<EnclaveHandle> {
        // Hold the reservation through publication. Only successful wipes return capacity.
        let mut slots = self.slots.lock().map_err(|_| E::Closed)?;
        if slots.closed {
            return Err(E::Closed);
        }
        if slots.live.contains_key(&id) || slots.retired.contains_key(&id) {
            return Err(E::UnsafeSlot("duplicate enclave id"));
        }
        if slots.live.len() + slots.failed >= MAX_ACTIVE_ENCLAVES {
            return Err(E::LimitExceeded("active enclaves".into()));
        }
        let key = EnclaveKey::generate()?;
        let (store, disk) = self.root.create(&id)?;
        let slot = Arc::new(EnclaveSlot {
            key_id: key.key_id(),
            closing: AtomicBool::new(false),
            state: RwLock::new(SlotState::Active { key, store, disk }),
        });
        slots.live.insert(id, slot.clone());
        Ok(EnclaveHandle {
            slot,
            #[cfg(test)]
            pause: None,
        })
    }
    /// Repeated calls return the original result while it is among the latest
    /// 256 shutdowns. After eviction the ID is available for a new slot.
    pub fn shutdown_enclave(&self, id: &EnclaveId) -> Res<ShutdownReceipt> {
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = slots.live.get(id).cloned() else {
            return slots.retired.get(id).cloned().unwrap_or(Err(E::NotFound));
        };
        slot.closing.store(true, SeqCst);
        drop(slots);
        self.shutdown_slot(id, &slot)
    }

    // Always release the table lock before waiting for a slot's writer.
    fn shutdown_slot(&self, id: &EnclaveId, slot: &EnclaveSlot) -> Res<ShutdownReceipt> {
        use SlotState::*;
        let mut state = slot.state.write().unwrap_or_else(|e| e.into_inner());
        if let Finished(result) = &*state {
            return result.clone();
        }
        let interrupted = Finished(Err(E::OsCallFailed("wipe", "shutdown interrupted".into())));
        let Active { key, store, disk } = std::mem::replace(&mut *state, interrupted) else {
            unreachable!()
        };
        drop(key);
        drop(store);
        let mut report = WipeReport::default();
        let result = disk.wipe(&self.root, id, &mut report);
        let result = result.map(|()| ShutdownReceipt {
            enclave_id: id.clone(),
            key_id: slot.key_id.clone(),
            files_wiped: report.files_wiped,
            bytes_overwritten: report.bytes_overwritten,
        });
        *state = Finished(result.clone());
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retire(id, result.clone());
        drop(state);
        tracing::info!(enclave_id = %id, key_id = slot.key_id.as_str(),
            files_wiped = report.files_wiped, bytes_overwritten = report.bytes_overwritten,
            anomaly = report.anomaly, status = if result.is_ok() { "wiped" } else { "failed" },
            "enclave shutdown");
        result
    }
    /// Permanently close admission and wipe every slot published before closure.
    pub fn shutdown_all(&self) -> Vec<(EnclaveId, Res<ShutdownReceipt>)> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.closed = true;
        let live = slots.live.clone();
        for slot in live.values() {
            slot.closing.store(true, SeqCst);
        }
        drop(slots);
        live.into_iter()
            .map(|(id, slot)| {
                let result = self.shutdown_slot(&id, &slot);
                (id, result)
            })
            .collect()
    }
}
impl Drop for EnclaveManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(super) mod disk {
    use super::*;
    use crate::enclave::{store::ENCLAVE_LOCK_FILE_NAME as LOCK, wipe::*};
    use nix::errno::Errno;
    use nix::fcntl::{fcntl, openat, FcntlArg::F_DUPFD_CLOEXEC, OFlag as F, AT_FDCWD};
    use nix::sys::stat::{fstat, fstatat, mkdirat, FileStat, Mode};
    use nix::unistd::{
        geteuid, unlinkat,
        UnlinkatFlags::{NoRemoveDir, RemoveDir},
    };
    use std::os::fd::AsFd;
    use std::sync::OnceLock;
    use std::{
        ffi::CString,
        fs::File,
        os::fd::{FromRawFd, OwnedFd},
    };
    const SAFE: F = F::O_NOFOLLOW.union(F::O_CLOEXEC);
    pub(super) struct Root {
        home: OwnedFd,
        fd: OnceLock<OwnedFd>,
        #[cfg(test)]
        pub(super) before_store: Option<Box<dyn Fn() -> Res<()> + Send + Sync>>,
    }
    pub(super) struct SlotDisk {
        fd: OwnedFd,
        slot_id: FileIdentity,
        lock_file: File,
    }
    fn io(e: std::io::Error) -> E {
        E::OsCallFailed("enclave slot", e.to_string())
    }
    fn check_home(s: FileStat) -> Res<()> {
        if s.st_uid != geteuid().as_raw() || s.st_mode & 0o7002 != 0 {
            return Err(E::UnsafeSlot("unsafe Home"));
        }
        Ok(())
    }
    fn private(s: FileStat, mode: libc::mode_t) -> Res<()> {
        if s.st_uid != geteuid().as_raw() || s.st_mode & 0o7777 != mode {
            return Err(E::UnsafeSlot("require private owner and mode"));
        }
        Ok(())
    }
    fn same(parent: impl AsFd, name: &str, fd: impl AsFd) -> Res<()> {
        let entry = fstatat(parent, name, nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW)?;
        let pinned = fstat(fd)?;
        if (entry.st_dev, entry.st_ino) != (pinned.st_dev, pinned.st_ino) {
            return Err(E::UnsafeSlot("entry changed"));
        }
        Ok(())
    }
    pub(in crate::enclave) fn recovery_root(data: &Path) -> Res<Option<OwnedFd>> {
        Ok(Root::open(data)?.fd.into_inner())
    }
    fn open_enclaves(home: &OwnedFd) -> Res<OwnedFd> {
        let fd = openat(home, "enclaves", SAFE | F::O_DIRECTORY, Mode::empty())?;
        private(fstat(&fd)?, 0o700)?;
        Ok(fd)
    }
    impl Root {
        pub(super) fn open(data: &Path) -> Res<Self> {
            let data = data.canonicalize().map_err(io)?;
            for dir in data.ancestors() {
                if !(cfg!(target_os = "macos") && dir == Path::new("/Users"))
                    && dir.file_name().is_some_and(|n| {
                        n.eq_ignore_ascii_case("Users") || n.eq_ignore_ascii_case("UsersAI")
                    })
                {
                    return Err(E::UnsafeSlot("require Home data root"));
                }
            }
            let flags = SAFE | F::O_DIRECTORY;
            let home = openat(AT_FDCWD, &data, flags, Mode::empty())?;
            check_home(fstat(&home)?)?;
            let fd = match open_enclaves(&home) {
                Ok(root) => OnceLock::from(root),
                Err(E::NotFound) => OnceLock::new(),
                Err(e) => return Err(e),
            };
            Ok(Self {
                home,
                fd,
                #[cfg(test)]
                before_store: None,
            })
        }
        fn pinned(&self) -> Res<&OwnedFd> {
            self.fd.get().ok_or(E::NotFound)
        }
        pub(super) fn create(&self, id: &EnclaveId) -> Res<(EnclaveStore, SlotDisk)> {
            check_home(fstat(&self.home)?)?;
            // Creation holds the slots lock. Pin only a successfully opened root
            // so a failed first attempt can be retried.
            if self.fd.get().is_none() {
                match mkdirat(&self.home, "enclaves", Mode::S_IRWXU) {
                    Ok(()) | Err(Errno::EEXIST) => (),
                    Err(e) => return Err(e.into()),
                }
                let root = open_enclaves(&self.home)?;
                self.fd.get_or_init(|| root);
            }
            let root = self.pinned()?;
            private(fstat(root)?, 0o700)?;
            let name = id.as_str();
            mkdirat(root, name, Mode::S_IRWXU)?;
            let dir = openat(root, name, SAFE | F::O_DIRECTORY, Mode::empty()).map(File::from);
            self.finish_create(id, dir)
        }
        fn finish_create(
            &self,
            id: &EnclaveId,
            dir: nix::Result<File>,
        ) -> Res<(EnclaveStore, SlotDisk)> {
            let name = id.as_str();
            let result = dir
                .as_ref()
                .map_err(|e| E::from(*e))
                .and_then(|fd| self.activate(id, fd));
            // Only the pinned entry is ours to remove. Keep the original error.
            if let Ok(fd) = &dir {
                let root = self.pinned()?;
                if result.is_err() && same(root, name, fd).is_ok() {
                    let _ = unlinkat(root, name, RemoveDir);
                }
            }
            let (store, slot_id, lock_file) = result?;
            let disk = SlotDisk {
                fd: dir?.into(),
                slot_id,
                lock_file,
            };
            Ok((store, disk))
        }
        fn activate(&self, id: &EnclaveId, fd: &File) -> Res<(EnclaveStore, FileIdentity, File)> {
            private(fstat(fd)?, 0o700)?;
            let slot_id = FileIdentity::of(&fd.metadata().map_err(io)?);
            let flags = SAFE | F::O_RDWR | F::O_CREAT | F::O_EXCL;
            let file = openat(fd, LOCK, flags, Mode::from_bits_truncate(0o600))?;
            let result: Res<_> = (|| {
                private(fstat(&file)?, 0o600)?;
                let dup = fcntl(&file, F_DUPFD_CLOEXEC(3))?;
                // SAFETY: fcntl returned a fresh descriptor owned by this File.
                let lock_file = unsafe { File::from_raw_fd(dup) };
                lock_file.try_lock().map_err(|e| io(e.into()))?;
                // Resolve the pinned inode, even if its original path changes.
                #[cfg(target_os = "linux")]
                let path = format!("/proc/self/fd/{}/.", std::os::fd::AsRawFd::as_raw_fd(fd));
                #[cfg(target_os = "macos")]
                let path = format!("/.vol/{}/{}", slot_id.device, slot_id.inode);
                #[cfg(test)]
                if let Some(hook) = &self.before_store {
                    hook()?;
                }
                let store = EnclaveStore::open(id.clone(), Path::new(&path))?;
                same(fd, LOCK, &file)?;
                same(self.pinned()?, id.as_str(), fd)?;
                Ok((store, lock_file))
            })();
            if result.is_err() && same(fd, LOCK, &file).is_ok() {
                let _ = unlinkat(fd, LOCK, NoRemoveDir);
            }
            result.map(|(store, lock_file)| (store, slot_id, lock_file))
        }
    }
    #[cfg(test)]
    #[test]
    fn foreign_owner_refused_even_with_private_mode() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let mut stat = fstat(File::open(home.path())?)?;
        stat.st_mode = libc::S_IFDIR | 0o700;
        // Model a different owner without requiring chown privileges.
        stat.st_uid = geteuid().as_raw().wrapping_add(1);
        assert_eq!(check_home(stat), Err(E::UnsafeSlot("unsafe Home")));
        assert_eq!(
            private(stat, 0o700),
            Err(E::UnsafeSlot("require private owner and mode"))
        );
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn failed_open_preserves_unpinned_directory() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = Root::open(home.path())?;
        let slot = home.path().join("enclaves/unopened");
        std::fs::create_dir_all(&slot)?;
        let result = root.finish_create(&EnclaveId::parse("unopened")?, Err(Errno::EACCES));
        assert_eq!(result.err(), Some(E::from(Errno::EACCES)));
        assert!(slot.is_dir());
        Ok(())
    }

    impl SlotDisk {
        pub(super) fn wipe(self, root: &Root, id: &EnclaveId, report: &mut WipeReport) -> Res<()> {
            *report =
                wipe_enclave_slot_contents(&self.fd, self.slot_id, LOCK).inspect_err(|_| {
                    let _ = self.lock_file.unlock();
                })?;
            let name = CString::new(id.as_str()).map_err(|_| E::InvalidEnclaveId)?;
            let lock = c".enclave-live.lock";
            finalize_and_verify_slot_removal(root.pinned()?, self.fd, &name, lock, self.lock_file)
        }
    }
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
    not(any(target_os = "linux", target_os = "macos"))
))]
mod disk {
    use super::*;
    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_manager() {
        assert!(matches!(
            EnclaveManager::new(Path::new(".")),
            Err(E::UnsupportedPlatform)
        ));
    }
    pub(super) struct Root;
    pub(super) struct SlotDisk;
    impl Root {
        pub(super) fn open(_: &Path) -> Res<Self> {
            Err(E::UnsupportedPlatform)
        }
        pub(super) fn create(&self, _: &EnclaveId) -> Res<(EnclaveStore, SlotDisk)> {
            Err(E::UnsupportedPlatform)
        }
    }
    impl SlotDisk {
        pub(super) fn wipe(self, _: &Root, _: &EnclaveId, _: &mut WipeReport) -> Res<()> {
            Err(E::UnsupportedPlatform)
        }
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
    use crate::enclave::{key::imp::tests::KEY_TEST_LOCK, store::ENCLAVE_LOCK_FILE_NAME};
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::{fs::File, io::ErrorKind, sync::mpsc, time::Duration};

    #[test]
    fn refuses_homes_in_principal_trees() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for tree in ["Users", "UsersAI", "uSeRs", "uSeRsAi"] {
            let home = dir.path().join(tree).join("person/home");
            std::fs::create_dir_all(&home)?;
            assert!(
                matches!(
                    EnclaveManager::new(&home),
                    Err(E::UnsafeSlot("require Home data root"))
                ),
                "{tree}"
            );
            assert!(!home.join("enclaves").try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn refuses_unsafe_home_mode() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o777))?;
        assert!(matches!(
            EnclaveManager::new(home.path()),
            Err(E::UnsafeSlot("unsafe Home"))
        ));
        assert!(!home.path().join("enclaves").try_exists()?);
        Ok(())
    }

    #[test]
    fn first_create_rechecks_home_mode() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o777))?;
        assert!(matches!(
            manager.create_enclave(EnclaveId::parse("late")?),
            Err(E::UnsafeSlot("unsafe Home"))
        ));
        assert!(!home.path().join("enclaves").try_exists()?);
        Ok(())
    }

    #[test]
    fn requires_private_root_at_open_and_create() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let lazy = EnclaveManager::new(home.path())?;
        let root = home.path().join("enclaves");
        std::fs::create_dir(&root)?;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        let manager = EnclaveManager::new(home.path())?;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755))?;
        assert!(matches!(
            EnclaveManager::new(home.path()),
            Err(E::UnsafeSlot("require private owner and mode"))
        ));
        for instance in [&manager, &lazy] {
            assert!(matches!(
                instance.create_enclave(EnclaveId::parse("unsafe")?),
                Err(E::UnsafeSlot("require private owner and mode"))
            ));
        }
        assert!(!root.join("unsafe").try_exists()?);
        Ok(())
    }

    #[test]
    fn refuses_symlinked_enclaves_root() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let target = tempfile::tempdir()?;
        std::fs::set_permissions(target.path(), std::fs::Permissions::from_mode(0o700))?;
        symlink(target.path(), home.path().join("enclaves"))?;
        assert!(matches!(
            EnclaveManager::new(home.path()),
            Err(E::UnsafeSlot("invalid path component"))
        ));
        Ok(())
    }

    #[test]
    fn activation_failure_rolls_back_and_allows_retry() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let mut manager = EnclaveManager::new(home.path())?;
        let id = EnclaveId::parse("retry")?;
        manager.root.before_store = Some(Box::new(|| Err(E::KeyEntropyInvalid)));
        assert!(matches!(
            manager.create_enclave(id.clone()),
            Err(E::KeyEntropyInvalid)
        ));
        assert!(!home.path().join("enclaves/retry").try_exists()?);
        assert_eq!(manager.shutdown_enclave(&id), Err(E::NotFound));
        manager.root.before_store = None;
        manager.create_enclave(id.clone())?;
        manager.shutdown_enclave(&id)?;
        Ok(())
    }

    #[test]
    fn rollback_preserves_activation_error_and_replacement() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let mut manager = EnclaveManager::new(home.path())?;
        for name in ["lock-changed", "occupied", "replaced"] {
            let path = home.path().join("enclaves").join(name);
            let slot = path.clone();
            manager.root.before_store = Some(Box::new(move || {
                if name == "lock-changed" {
                    let lock = slot.join(ENCLAVE_LOCK_FILE_NAME);
                    std::fs::remove_file(&lock).unwrap();
                    std::fs::write(lock, b"replacement").unwrap();
                } else if name == "occupied" {
                    std::fs::create_dir(slot.join("child")).unwrap();
                } else {
                    std::fs::rename(&slot, slot.with_file_name("moved")).unwrap();
                    std::fs::create_dir(&slot).unwrap();
                }
                Err(E::KeyEntropyInvalid)
            }));
            assert!(matches!(
                manager.create_enclave(EnclaveId::parse(name)?),
                Err(E::KeyEntropyInvalid)
            ));
            assert!(path.is_dir());
            if name == "lock-changed" {
                assert_eq!(
                    std::fs::read(path.join(ENCLAVE_LOCK_FILE_NAME))?,
                    b"replacement"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn shutdown_releases_slots_and_replays_both_outcomes() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        for name in ["good", "bad"] {
            let id = EnclaveId::parse(name)?;
            let handle = manager.create_enclave(id.clone())?;
            let slot = Arc::downgrade(&handle.slot);
            drop(handle);
            if name == "bad" {
                std::fs::rename(home.path().join("enclaves/bad"), home.path().join("moved"))?;
            }
            let result = manager.shutdown_enclave(&id);
            assert_eq!(result.is_ok(), name == "good");
            assert!(slot.upgrade().is_none());
            assert_eq!(manager.shutdown_enclave(&id), result);
            assert!(matches!(
                manager.create_enclave(id),
                Err(E::UnsafeSlot("duplicate enclave id"))
            ));
        }
        assert!(manager.shutdown_all().is_empty());
        Ok(())
    }

    #[test]
    fn shutdown_history_evicts_oldest_across_success_and_failure() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        let first = EnclaveId::parse("z-first")?;
        let stale = manager.create_enclave(first.clone())?;
        let receipt = manager.shutdown_enclave(&first)?;
        let failed = EnclaveId::parse("y-failed")?;
        manager.create_enclave(failed.clone())?;
        std::fs::rename(
            home.path().join("enclaves/y-failed"),
            home.path().join("moved"),
        )?;
        std::fs::create_dir(home.path().join("enclaves/y-failed"))?;
        let failure = manager.shutdown_enclave(&failed);
        assert!(matches!(failure, Err(E::UnsafeSlot(_))));
        for i in 0..254 {
            let id = EnclaveId::parse(&format!("slot{i}"))?;
            manager.create_enclave(id.clone())?;
            manager.shutdown_enclave(&id)?;
        }
        assert_eq!(manager.shutdown_enclave(&first)?, receipt);
        let next = EnclaveId::parse("next")?;
        manager.create_enclave(next.clone())?;
        let newest = manager.shutdown_enclave(&next)?;
        assert_eq!(manager.shutdown_enclave(&first), Err(E::NotFound));
        assert_eq!(manager.shutdown_enclave(&failed), failure);
        manager.create_enclave(first.clone())?;
        assert_eq!(stale.list_files(), Err(E::Closed));
        assert_ne!(manager.shutdown_enclave(&first)?.key_id, receipt.key_id);
        assert_eq!(manager.shutdown_enclave(&failed), Err(E::NotFound));
        assert_eq!(manager.shutdown_enclave(&next)?, newest);
        for i in 1..MAX_ACTIVE_ENCLAVES {
            manager.create_enclave(EnclaveId::parse(&format!("live{i}"))?)?;
        }
        assert!(matches!(
            manager.create_enclave(EnclaveId::parse("over")?),
            Err(E::LimitExceeded(_))
        ));
        Ok(())
    }

    #[test]
    fn shutdown_all_refuses_later_creation() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        assert!(manager.shutdown_all().is_empty());
        assert!(matches!(
            manager.create_enclave(EnclaveId::parse("late")?),
            Err(E::Closed)
        ));
        Ok(())
    }

    #[test]
    fn creation_during_shutdown_cannot_escape_the_wipe() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        let handle = manager.create_enclave(EnclaveId::parse("busy")?)?;
        // Hold shutdown at the first wipe, after it has selected the live slots.
        let busy = handle.slot.state.read().unwrap();
        let late = EnclaveId::parse("late")?;
        std::thread::scope(|scope| {
            let stop = scope.spawn(|| manager.shutdown_all());
            while !handle.slot.closing.load(SeqCst) && !stop.is_finished() {
                std::thread::yield_now();
            }
            let result = manager.create_enclave(late);
            drop(busy);
            let results = stop.join().unwrap();
            assert!(matches!(result, Err(E::Closed)));
            assert_eq!(results.len(), 1);
            assert!(results[0].1.is_ok());
        });
        assert_eq!(handle.list_files(), Err(E::Closed));
        assert_eq!(std::fs::read_dir(home.path().join("enclaves"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn shutdown_waits_for_inflight_write_and_leaves_zero_files() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        let id = EnclaveId::parse("busy")?;
        let mut handle = manager.create_enclave(id.clone())?;
        let slot = home.path().join("enclaves/busy");
        let path = Rel::parse("d/x")?;
        let gate = Arc::new(std::sync::Barrier::new(2));
        handle.pause = Some(gate.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| handle.write_file(&path, b"pending"));
            gate.wait();
            let stop = scope.spawn(|| {
                let result = manager.shutdown_enclave(&id);
                tx.send(()).unwrap();
                result
            });
            while !handle.slot.closing.load(SeqCst) && !stop.is_finished() {
                std::thread::yield_now();
            }
            let early = rx.recv_timeout(Duration::from_millis(50));
            gate.wait();
            assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
            writer.join().unwrap().unwrap();
            assert_eq!(stop.join().unwrap().unwrap().files_wiped, 1);
        });
        assert_eq!(slot.metadata().unwrap_err().kind(), ErrorKind::NotFound);
        handle.pause = None;
        assert_eq!(handle.write_file(&path, b"late"), Err(E::Closed));
        Ok(())
    }

    #[test]
    fn live_enclave_holds_exclusive_liveness_flock() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        let id = EnclaveId::parse("live")?;
        let handle = manager.create_enclave(id.clone())?;
        assert!(manager.create_enclave(id.clone()).is_err());
        let slot = home.path().join("enclaves/live");
        let file = File::open(slot.join(ENCLAVE_LOCK_FILE_NAME));
        let attempt = file.and_then(crate::host_lock::FileLock::try_exclusive);
        assert_eq!(attempt.unwrap_err().kind(), ErrorKind::WouldBlock);
        let path = Rel::parse("test")?;
        handle.write_file(&path, b"test")?;
        assert_eq!(handle.read_file(&path)?.as_slice(), b"test");
        handle.remove_file(&path)?;
        let receipt = manager.shutdown_enclave(&id)?;
        assert_eq!(receipt, manager.shutdown_enclave(&id)?);
        assert_eq!(handle.list_files(), Err(E::Closed));
        assert_eq!(slot.metadata().unwrap_err().kind(), ErrorKind::NotFound);
        Ok(())
    }

    #[test]
    fn active_enclave_limit_is_enforced() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        for i in 0..MAX_ACTIVE_ENCLAVES {
            manager.create_enclave(EnclaveId::parse(&format!("slot{i}"))?)?;
        }
        let next = EnclaveId::parse("extra")?;
        assert!(matches!(
            manager.create_enclave(next.clone()),
            Err(E::LimitExceeded(_))
        ));
        assert!(!home.path().join("enclaves/extra").try_exists()?);
        manager.shutdown_enclave(&EnclaveId::parse("slot0")?)?;
        let spare = manager.create_enclave(next)?;
        drop(manager);
        assert_eq!(spare.list_files(), Err(E::Closed));
        assert_eq!(std::fs::read_dir(home.path().join("enclaves"))?.count(), 0);
        Ok(())
    }
    #[test]
    fn failed_wipe_stays_closed_and_shutdown_all_continues() -> anyhow::Result<()> {
        let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir()?;
        let manager = EnclaveManager::new(home.path())?;
        let id = EnclaveId::parse("bad")?;
        let bad = manager.create_enclave(id.clone())?;
        manager.create_enclave(EnclaveId::parse("good")?)?;
        std::fs::rename(home.path().join("enclaves/bad"), home.path().join("moved"))?;
        let results = manager.shutdown_all();
        assert!(results[0].1.is_err() && results[1].1.is_ok());
        assert!(manager.shutdown_enclave(&id).is_err());
        assert_eq!(bad.list_files(), Err(E::Closed));
        Ok(())
    }
}
