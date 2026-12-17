//! Exclusive ownership of ephemeral enclave slots and their shutdown receipts.
use super::{
    wipe::WipeReport, EnclaveError as E, EnclaveId, EnclaveKey, EnclaveKeyId,
    EnclaveRelPath as Rel, EnclaveStore,
};
use disk::{Root, SlotDisk};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, RwLock};
use zeroize::Zeroizing;

pub const MAX_ACTIVE_ENCLAVES: usize = 16;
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
    Wiped(ShutdownReceipt),
    WipeFailed(String),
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

pub struct EnclaveManager {
    root: Root,
    slots: Mutex<BTreeMap<EnclaveId, Arc<EnclaveSlot>>>,
    active: AtomicUsize,
}
impl EnclaveManager {
    pub fn new(data_dir: &Path) -> Res<Self> {
        Ok(Self {
            root: Root::open(data_dir)?,
            slots: Mutex::default(),
            active: AtomicUsize::new(0),
        })
    }
    pub fn create_enclave(&self, id: EnclaveId) -> Res<EnclaveHandle> {
        // Hold the reservation through publication. Only successful wipes return capacity.
        let mut slots = self.slots.lock().map_err(|_| E::Closed)?;
        if slots.contains_key(&id) {
            return Err(E::UnsafeSlot("duplicate enclave id"));
        }
        if self.active.load(SeqCst) >= MAX_ACTIVE_ENCLAVES {
            return Err(E::LimitExceeded("active enclaves".into()));
        }
        let key = EnclaveKey::generate()?;
        let (store, disk) = self.root.create(&id)?;
        let slot = Arc::new(EnclaveSlot {
            key_id: key.key_id(),
            closing: AtomicBool::new(false),
            state: RwLock::new(SlotState::Active { key, store, disk }),
        });
        self.active.fetch_add(1, SeqCst);
        slots.insert(id, slot.clone());
        Ok(EnclaveHandle {
            slot,
            #[cfg(test)]
            pause: None,
        })
    }
    pub fn shutdown_enclave(&self, id: &EnclaveId) -> Res<ShutdownReceipt> {
        use SlotState::*;
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = slots.get(id).ok_or(E::NotFound)?.clone();
        slot.closing.store(true, SeqCst);
        drop(slots);
        let mut state = slot.state.write().unwrap_or_else(|e| e.into_inner());
        match &*state {
            Wiped(receipt) => return Ok(receipt.clone()),
            WipeFailed(reason) => return Err(E::OsCallFailed("wipe", reason.clone())),
            Active { .. } => (),
        }
        let interrupted = WipeFailed("shutdown interrupted".into());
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
        *state = match &result {
            Ok(receipt) => {
                self.active.fetch_sub(1, SeqCst);
                Wiped(receipt.clone())
            }
            Err(e) => WipeFailed(e.to_string()),
        };
        drop(state);
        tracing::info!(enclave_id = %id, key_id = slot.key_id.as_str(),
            files_wiped = report.files_wiped, bytes_overwritten = report.bytes_overwritten,
            anomaly = report.anomaly, status = if result.is_ok() { "wiped" } else { "failed" },
            "enclave shutdown");
        result
    }
    pub fn shutdown_all(&self) -> Vec<(EnclaveId, Res<ShutdownReceipt>)> {
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        for slot in slots.values() {
            slot.closing.store(true, SeqCst);
        }
        let ids: Vec<_> = slots.keys().cloned().collect();
        drop(slots);
        ids.iter()
            .map(|id| (id.clone(), self.shutdown_enclave(id)))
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
mod disk {
    use super::*;
    use crate::enclave::{store::ENCLAVE_LOCK_FILE_NAME as LOCK, wipe::*};
    use nix::errno::Errno;
    use nix::fcntl::{fcntl, openat, FcntlArg::F_DUPFD_CLOEXEC, OFlag as F, AT_FDCWD};
    use nix::sys::stat::{fstat, fstatat, mkdirat, Mode};
    use nix::unistd::{
        geteuid, unlinkat,
        UnlinkatFlags::{NoRemoveDir, RemoveDir},
    };
    use std::os::fd::AsFd;
    use std::{
        ffi::CString,
        fs::File,
        os::fd::{FromRawFd, OwnedFd},
    };
    const SAFE: F = F::O_NOFOLLOW.union(F::O_CLOEXEC);
    pub(super) struct Root(OwnedFd);
    pub(super) struct SlotDisk {
        fd: OwnedFd,
        slot_id: FileIdentity,
        lock_file: File,
    }
    fn io(e: std::io::Error) -> E {
        E::OsCallFailed("enclave slot", e.to_string())
    }
    fn private(fd: impl AsFd, mode: libc::mode_t) -> Res<()> {
        let s = fstat(fd)?;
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
            let s = fstat(&home)?;
            if s.st_uid != geteuid().as_raw() || s.st_mode & 0o7002 != 0 {
                return Err(E::UnsafeSlot("unsafe Home"));
            }
            match mkdirat(&home, "enclaves", Mode::S_IRWXU) {
                Ok(()) | Err(Errno::EEXIST) => (),
                Err(e) => return Err(e.into()),
            }
            let root = openat(&home, "enclaves", flags, Mode::empty())?;
            private(&root, 0o700)?;
            Ok(Self(root))
        }
        pub(super) fn create(&self, id: &EnclaveId) -> Res<(EnclaveStore, SlotDisk)> {
            private(&self.0, 0o700)?;
            let name = id.as_str();
            mkdirat(&self.0, name, Mode::S_IRWXU)?;
            let dir = openat(&self.0, name, SAFE | F::O_DIRECTORY, Mode::empty()).map(File::from);
            let result = dir
                .as_ref()
                .map_err(|e| E::from(*e))
                .and_then(|fd| self.activate(id, fd));
            if result.is_err() {
                if let Ok(fd) = &dir {
                    same(&self.0, name, fd)?;
                }
                unlinkat(&self.0, name, RemoveDir)?;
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
            private(fd, 0o700)?;
            let slot_id = FileIdentity::of(&fd.metadata().map_err(io)?);
            let flags = SAFE | F::O_RDWR | F::O_CREAT | F::O_EXCL;
            let file = openat(fd, LOCK, flags, Mode::from_bits_truncate(0o600))?;
            let result: Res<_> = (|| {
                private(&file, 0o600)?;
                let dup = fcntl(&file, F_DUPFD_CLOEXEC(3))?;
                // SAFETY: fcntl returned a fresh descriptor owned by this File.
                let lock_file = unsafe { File::from_raw_fd(dup) };
                lock_file.try_lock().map_err(|e| io(e.into()))?;
                // Resolve the pinned inode, even if its original path changes.
                #[cfg(target_os = "linux")]
                let path = format!("/proc/self/fd/{}/.", std::os::fd::AsRawFd::as_raw_fd(fd));
                #[cfg(target_os = "macos")]
                let path = format!("/.vol/{}/{}", slot_id.device, slot_id.inode);
                let store = EnclaveStore::open(id.clone(), Path::new(&path))?;
                same(fd, LOCK, &file)?;
                same(&self.0, id.as_str(), fd)?;
                Ok((store, lock_file))
            })();
            if result.is_err() {
                same(fd, LOCK, &file)?;
                unlinkat(fd, LOCK, NoRemoveDir)?;
            }
            result.map(|(store, lock_file)| (store, slot_id, lock_file))
        }
    }
    impl SlotDisk {
        pub(super) fn wipe(self, root: &Root, id: &EnclaveId, report: &mut WipeReport) -> Res<()> {
            *report =
                wipe_enclave_slot_contents(&self.fd, self.slot_id, LOCK).inspect_err(|_| {
                    let _ = self.lock_file.unlock();
                })?;
            let name = CString::new(id.as_str()).map_err(|_| E::InvalidEnclaveId)?;
            let lock = c".enclave-live.lock";
            finalize_and_verify_slot_removal(&root.0, self.fd, &name, lock, self.lock_file)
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
    use std::{fs::File, io::ErrorKind, sync::mpsc, time::Duration};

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
