//! Locked, RAM-only 256-bit enclave key (`mmap` + `mlock` + `zeroize`).

use super::EnclaveError;

/// Length in bytes of an ephemeral enclave encryption key.
pub const ENCLAVE_KEY_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnclaveKeyId(String);
impl EnclaveKeyId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
pub use imp::EnclaveKey;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use std::fmt;
    use std::ptr::{null_mut, NonNull};
    use std::sync::atomic::{compiler_fence, Ordering};

    use libc::{c_void, MAP_ANON, MAP_FAILED, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use sha2::{Digest as _, Sha256};
    use subtle::ConstantTimeEq as _;
    use zeroize::Zeroize as _;

    use super::{EnclaveError, EnclaveKeyId, ENCLAVE_KEY_BYTES};

    const KEY_ID_BYTES: usize = 16;
    const KEY_ID_PREFIX: &[u8] = b"elastos.enclave.key-id.v1\0";
    const _: () = assert!(!std::mem::needs_drop::<Sha256>());
    #[cfg(target_os = "macos")]
    const VM_INHERIT_NONE: libc::c_int = 2;
    #[cfg(target_os = "macos")]
    extern "C" {
        fn minherit(addr: *mut c_void, len: libc::size_t, inherit: libc::c_int) -> libc::c_int;
    }

    /// Ephemeral 256-bit key pinned in one dedicated `mlock`ed page and wiped on drop.
    pub struct EnclaveKey {
        ptr: NonNull<u8>,
        page_size: usize,
        id: [u8; KEY_ID_BYTES],
    }
    // SAFETY: The value owns its private mapping. Moving it moves that ownership.
    unsafe impl Send for EnclaveKey {}
    // SAFETY: Shared use only reads the key. The id is fixed. Drop takes `&mut self`.
    unsafe impl Sync for EnclaveKey {}

    impl EnclaveKey {
        pub fn generate() -> Result<Self, EnclaveError> {
            Self::generate_with_locker(os_mlock, fill_random)
        }
        pub fn key_id(&self) -> EnclaveKeyId {
            EnclaveKeyId(hex::encode(self.id))
        }
        pub fn locked_bytes(&self) -> usize {
            self.page_size
        }
        pub(crate) fn with_key_bytes<R>(&self, f: impl FnOnce(&[u8; 32]) -> R) -> R {
            // SAFETY: `self.ptr` is a live page. The first 32 bytes were initialized.
            f(unsafe { &*self.ptr.as_ptr().cast::<[u8; 32]>() })
        }
        fn generate_with_locker(
            locker: impl FnOnce(*const c_void, usize) -> std::io::Result<()>,
            fill: impl FnOnce(&mut [u8; ENCLAVE_KEY_BYTES]) -> Result<(), EnclaveError>,
        ) -> Result<Self, EnclaveError> {
            let page_size = page_size()?;
            let ptr = map_page(page_size)?;
            let raw = ptr.as_ptr().cast::<c_void>();
            if let Err(err) = locker(raw, page_size) {
                let detail = err.to_string();
                unmap_owned(raw, page_size)?;
                return Err(EnclaveError::MemoryLockFailed { detail });
            }
            let mut key = Self {
                ptr,
                page_size,
                id: [0; KEY_ID_BYTES],
            };
            // SAFETY: new writable page. The store initializes the key slot before a reference.
            unsafe { std::ptr::write_bytes(key.ptr.as_ptr(), 0, ENCLAVE_KEY_BYTES) };
            deny_inheritance(raw, page_size)?;
            {
                // SAFETY: the store above initialized these 32 bytes. This borrow
                // ends before `with_key_bytes` reads the same slot.
                let buf = unsafe { &mut *key.ptr.as_ptr().cast::<[u8; ENCLAVE_KEY_BYTES]>() };
                fill(buf)?;
                reject_all_zero(buf)?;
            }
            key.id = key.with_key_bytes(commitment);
            Ok(key)
        }
    }
    impl fmt::Debug for EnclaveKey {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("EnclaveKey")
                .field("key_id", &self.key_id())
                .field("locked_bytes", &self.page_size)
                .finish()
        }
    }
    impl Drop for EnclaveKey {
        fn drop(&mut self) {
            let p = self.ptr.as_ptr();
            // SAFETY: the key slot was initialized, and no reference outlives this wipe.
            unsafe { std::slice::from_raw_parts_mut(p, ENCLAVE_KEY_BYTES) }.zeroize();
            compiler_fence(Ordering::SeqCst);
            #[cfg(test)]
            note_key_wiped(p);
            // SAFETY: this key owns the locked mapping, and the wipe has finished.
            unsafe {
                let _ = libc::munlock(p.cast(), self.page_size);
            }
            let _ = unmap_owned(p.cast(), self.page_size);
        }
    }
    fn reject_all_zero(buf: &[u8; ENCLAVE_KEY_BYTES]) -> Result<(), EnclaveError> {
        if bool::from(buf.ct_eq(&[0u8; ENCLAVE_KEY_BYTES])) {
            Err(EnclaveError::KeyEntropyInvalid)
        } else {
            Ok(())
        }
    }
    fn os_err() -> String {
        std::io::Error::last_os_error().to_string()
    }
    fn fill_random(buf: &mut [u8; ENCLAVE_KEY_BYTES]) -> Result<(), EnclaveError> {
        getrandom::getrandom(buf)
            .map_err(|err| EnclaveError::OsCallFailed("getrandom", err.to_string()))
    }
    fn os_mlock(ptr: *const c_void, len: usize) -> std::io::Result<()> {
        // SAFETY: `ptr` is a live private anonymous mapping of `len` bytes.
        if unsafe { libc::mlock(ptr, len) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    fn page_size() -> Result<usize, EnclaveError> {
        // SAFETY: `sysconf(_SC_PAGESIZE)` takes no pointer and is thread-safe.
        let raw = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(raw)
            .ok()
            .filter(|&n| n >= ENCLAVE_KEY_BYTES && n.is_power_of_two())
            .ok_or_else(|| EnclaveError::OsCallFailed("sysconf", os_err()))
    }
    fn map_page(page_size: usize) -> Result<NonNull<u8>, EnclaveError> {
        // SAFETY: private anonymous map, null hint, fd -1. It touches no caller memory.
        let raw = unsafe {
            libc::mmap(
                null_mut(),
                page_size,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        let ptr = NonNull::new(raw.cast::<u8>())
            .filter(|_| raw != MAP_FAILED)
            .ok_or_else(|| EnclaveError::OsCallFailed("mmap", os_err()))?;
        #[cfg(test)]
        LAST_MAP.with(|cell| cell.set(Some((ptr.as_ptr() as usize, page_size))));
        Ok(ptr)
    }
    fn unmap_owned(ptr: *mut c_void, len: usize) -> Result<(), EnclaveError> {
        // SAFETY: `ptr` and `len` identify a mapping the caller still owns.
        let rc = unsafe { libc::munmap(ptr, len) };
        #[cfg(test)]
        LAST_UNMAP.with(|cell| cell.set(Some((ptr as usize, len, rc))));
        if rc == 0 {
            Ok(())
        } else {
            Err(EnclaveError::OsCallFailed("munmap", os_err()))
        }
    }
    fn deny_inheritance(ptr: *mut c_void, len: usize) -> Result<(), EnclaveError> {
        #[cfg(target_os = "linux")]
        for (advice, op) in [
            (libc::MADV_DONTFORK, "madvise(MADV_DONTFORK)"),
            (libc::MADV_DONTDUMP, "madvise(MADV_DONTDUMP)"),
            (libc::MADV_WIPEONFORK, "madvise(MADV_WIPEONFORK)"),
        ] {
            // SAFETY: `ptr` is a live page-aligned mapping of `len` bytes.
            if unsafe { libc::madvise(ptr, len, advice) } != 0 {
                return Err(EnclaveError::OsCallFailed(op, os_err()));
            }
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: `ptr` is a live page-aligned mapping of `len` bytes.
            if unsafe { minherit(ptr, len, VM_INHERIT_NONE) } != 0 {
                return Err(EnclaveError::OsCallFailed(
                    "minherit(VM_INHERIT_NONE)",
                    os_err(),
                ));
            }
        }
        Ok(())
    }
    fn commitment(key: &[u8; ENCLAVE_KEY_BYTES]) -> [u8; KEY_ID_BYTES] {
        let mut hasher = Sha256::new();
        hasher.update(KEY_ID_PREFIX);
        hasher.update(key);
        let digest = hasher.finalize_reset();
        wipe_hasher(&mut hasher);
        let mut id = [0u8; KEY_ID_BYTES];
        id.copy_from_slice(&digest[..KEY_ID_BYTES]);
        id
    }
    fn wipe_hasher(hasher: &mut Sha256) {
        let n = std::mem::size_of::<Sha256>();
        let bytes = (hasher as *mut Sha256).cast::<u8>();
        // SAFETY: `hasher` is live and has no destructor. Each store writes one byte
        // and does not read.
        unsafe {
            for i in 0..n {
                bytes.add(i).write_volatile(0);
            }
        }
        compiler_fence(Ordering::SeqCst);
        #[cfg(test)]
        note_hasher_wiped(bytes, n);
    }
    #[cfg(test)]
    fn note_key_wiped(ptr: *const u8) {
        let mut acc = 0u8;
        // SAFETY: the key slot is still mapped. Drop's wipe stored every byte.
        unsafe {
            for i in 0..ENCLAVE_KEY_BYTES {
                acc |= ptr.add(i).read_volatile();
            }
        }
        PRE_ZERO.with(|cell| cell.set(Some(acc == 0)));
    }
    #[cfg(test)]
    fn note_hasher_wiped(bytes: *const u8, n: usize) {
        let mut acc = 0u8;
        // SAFETY: `bytes` points at the hasher `wipe_hasher` just stored. The read
        // does not form a reference.
        unsafe {
            for i in 0..n {
                acc |= bytes.add(i).read_volatile();
            }
        }
        WIPED.with(|cell| cell.set(Some(acc == 0)));
    }
    #[cfg(test)]
    use std::cell::Cell;
    #[cfg(test)]
    thread_local! {
        static LAST_MAP: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
        static LAST_UNMAP: Cell<Option<(usize, usize, i32)>> = const { Cell::new(None) };
        static PRE_ZERO: Cell<Option<bool>> = const { Cell::new(None) };
        static WIPED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    #[cfg(test)]
    mod tests {
        use std::sync::Mutex;

        use super::*;

        static KEY_TEST_LOCK: Mutex<()> = Mutex::new(());
        fn lock() -> std::sync::MutexGuard<'static, ()> {
            KEY_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
        }
        fn gen() -> EnclaveKey {
            EnclaveKey::generate().unwrap()
        }
        fn clear_records() {
            LAST_MAP.with(|cell| cell.set(None));
            LAST_UNMAP.with(|cell| cell.set(None));
        }
        fn recorded_release() -> bool {
            matches!(
                (LAST_MAP.with(|cell| cell.get()), LAST_UNMAP.with(|cell| cell.get())),
                (Some((addr, len)), Some((got, got_len, 0))) if addr == got && len == got_len
            )
        }
        /// Child exit: `0` page absent, `2` page present, `3` query failed.
        fn child_probe(addr: usize, len: usize) -> i32 {
            #[cfg(target_os = "linux")]
            {
                let mut vec = 0u8;
                // SAFETY: `vec` is live. Linux `mincore` returns ENOMEM for an unmapped
                // range and does not load through `addr`. Errno is this thread's.
                let (rc, err) = unsafe {
                    let rc = libc::mincore(addr as *mut libc::c_void, len, &mut vec);
                    (rc, *libc::__errno_location())
                };
                if rc == 0 {
                    2
                } else if err == libc::ENOMEM {
                    0
                } else {
                    3
                }
            }
            #[cfg(target_os = "macos")]
            {
                let _ = len;
                // SAFETY: flavor 9 is `VM_REGION_BASIC_INFO_64` and the buffer is 9 ints.
                // The call does not load through `addr`. `mach_task_self_` is this task's port.
                unsafe {
                    let mut start = addr as u64;
                    let mut size = 0u64;
                    let mut info = [0i32; 9];
                    let mut count = 9u32;
                    let mut object = 0u32;
                    let kr = mach_vm_region(
                        mach_task_self_,
                        &mut start,
                        &mut size,
                        9,
                        info.as_mut_ptr(),
                        &mut count,
                        &mut object,
                    );
                    if kr == libc::KERN_INVALID_ADDRESS {
                        0
                    } else if kr != libc::KERN_SUCCESS {
                        3
                    } else {
                        let start = start as usize;
                        let end = start.saturating_add(size as usize);
                        if addr >= start && addr < end {
                            2
                        } else {
                            0
                        }
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        extern "C" {
            static mach_task_self_: libc::mach_port_t;
            fn mach_vm_region(
                target_task: libc::mach_port_t,
                address: *mut u64,
                size: *mut u64,
                flavor: libc::c_int,
                info: *mut libc::c_int,
                info_cnt: *mut libc::mach_msg_type_number_t,
                object_name: *mut libc::mach_port_t,
            ) -> libc::kern_return_t;
        }
        #[test]
        fn mlock_failure_refuses_key_creation() {
            let _g = lock();
            clear_records();
            let fail = |_: *const libc::c_void, _: usize| {
                Err(std::io::Error::from_raw_os_error(libc::ENOMEM))
            };
            let err = EnclaveKey::generate_with_locker(fail, fill_random).unwrap_err();
            assert!(
                recorded_release(),
                "failed lock did not release the mapping"
            );
            assert!(matches!(err, EnclaveError::MemoryLockFailed { .. }));
            let msg = err.to_string();
            assert!(msg.contains("memory-lock limit") && msg.contains("RLIMIT_MEMLOCK"));
            assert_eq!(
                reject_all_zero(&[0; 32]),
                Err(EnclaveError::KeyEntropyInvalid)
            );
            clear_records();
            let zero = EnclaveKey::generate_with_locker(os_mlock, |buf| {
                buf.fill(0);
                Ok(())
            })
            .unwrap_err();
            assert_eq!(zero, EnclaveError::KeyEntropyInvalid);
            assert!(zero.to_string().contains("generated key was zero"));
            assert!(recorded_release(), "zero key left its mapping behind");
        }
        #[test]
        fn drop_zeroizes_key_bytes_before_unmap() {
            let _g = lock();
            PRE_ZERO.with(|cell| cell.set(None));
            let key = gen();
            assert!(key.with_key_bytes(|bytes| !bool::from(bytes.ct_eq(&[0u8; 32]))));
            // SAFETY: last byte of the live initialized key slot.
            unsafe {
                key.ptr
                    .as_ptr()
                    .add(ENCLAVE_KEY_BYTES - 1)
                    .write_volatile(0xA5)
            };
            drop(key);
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some(true));
            let res = std::panic::catch_unwind(|| {
                let key = gen();
                // SAFETY: last byte of the live initialized key slot.
                unsafe {
                    key.ptr
                        .as_ptr()
                        .add(ENCLAVE_KEY_BYTES - 1)
                        .write_volatile(0xA5)
                };
                panic!("unwind");
            });
            assert!(res.is_err());
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some(true));
        }
        #[test]
        fn debug_and_key_id_never_leak_raw_key() {
            fn assert_send_sync<T: Send + Sync>() {}
            assert_send_sync::<EnclaveKey>();
            let _g = lock();
            WIPED.with(|cell| cell.set(None));
            let (a, b) = (gen(), gen());
            assert_eq!(WIPED.with(|cell| cell.get()), Some(true));
            let id_a = a.key_id();
            let debug = format!("{a:?}");
            let expect_id = a.with_key_bytes(|bytes| {
                let mut hasher = Sha256::new();
                hasher.update(b"elastos.enclave.key-id.v1\0");
                hasher.update(bytes);
                let digest = hasher.finalize_reset();
                wipe_hasher(&mut hasher);
                let raw = hex::encode(bytes);
                let id_hex = hex::encode(&digest[..KEY_ID_BYTES]);
                assert!(!id_hex.contains(&raw[..KEY_ID_BYTES * 2]));
                assert!(!id_hex.contains(&raw[KEY_ID_BYTES * 2..]));
                assert!(!debug.contains(&raw[..KEY_ID_BYTES * 2]));
                assert!(!debug.contains(&raw[KEY_ID_BYTES * 2..]));
                assert!(!debug.contains(&raw));
                id_hex
            });
            assert_eq!(id_a.as_str(), expect_id);
            assert_ne!(id_a, b.key_id());
            let expect = format!(
                "EnclaveKey {{ key_id: {id_a:?}, locked_bytes: {} }}",
                a.locked_bytes()
            );
            assert_eq!(debug, expect);
        }
        #[test]
        fn forked_child_does_not_inherit_the_key_page() {
            let _g = lock();
            let key = gen();
            let addr = key.ptr.as_ptr() as usize;
            let len = key.page_size;
            // SAFETY: `fork` copies this thread. The child only queries the map, then `_exit`s.
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                let code = child_probe(addr, len);
                // SAFETY: `_exit` ends the child without running destructors.
                unsafe { libc::_exit(code) };
            }
            assert!(pid > 0, "fork failed");
            let mut status = 0;
            // SAFETY: `status` is a live local for `pid`.
            let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
            assert_eq!(waited, pid);
            assert!(libc::WIFEXITED(status), "child status {status:#x}");
            assert_eq!(libc::WEXITSTATUS(status), 0, "child still had the key page");
            assert!(key.with_key_bytes(|bytes| !bool::from(bytes.ct_eq(&[0u8; 32]))));
            assert_eq!(key.key_id().as_str().len(), KEY_ID_BYTES * 2);
        }
        #[cfg(target_os = "linux")]
        fn vm_flags(addr: usize) -> String {
            let text = std::fs::read_to_string("/proc/self/smaps").unwrap();
            let mut own = false;
            for line in text.lines() {
                if let Some(flags) = line.strip_prefix("VmFlags:") {
                    if own {
                        return flags.to_string();
                    }
                } else if let Some((start, rest)) = line.split_once('-') {
                    let Some((end, _)) = rest.split_once(' ') else {
                        continue;
                    };
                    let (Ok(start), Ok(end)) = (
                        usize::from_str_radix(start, 16),
                        usize::from_str_radix(end, 16),
                    ) else {
                        continue;
                    };
                    own = addr >= start && addr < end;
                }
            }
            String::new()
        }
        #[cfg(target_os = "linux")]
        #[test]
        fn key_page_is_counted_in_vmlck() {
            fn vmlck() -> usize {
                let text = std::fs::read_to_string("/proc/self/status").unwrap();
                let line = text
                    .lines()
                    .find(|line| line.starts_with("VmLck:"))
                    .unwrap();
                line["VmLck:".len()..]
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap()
            }
            let _g = lock();
            let before = vmlck();
            let (a, b) = (gen(), gen());
            for key in [&a, &b] {
                let flags = vm_flags(key.ptr.as_ptr() as usize);
                for flag in ["dc", "dd", "wf"] {
                    assert!(
                        flags.split_whitespace().any(|word| word == flag),
                        "{flag} missing from {flags}"
                    );
                }
            }
            let id_b = b.key_id();
            let kb = a.locked_bytes() / 1024;
            let both = vmlck();
            assert!(both >= before + 2 * kb);
            drop(a);
            let one = vmlck();
            assert!(one >= before + kb && one <= both - kb);
            assert_eq!(b.key_id(), id_b);
            drop(b);
            assert_eq!(vmlck(), before);
        }
    }
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_os = "linux", target_os = "macos"))
))]
mod imp {
    use std::fmt;

    use super::{EnclaveError, EnclaveKeyId};

    enum Never {}
    pub struct EnclaveKey(Never);
    impl EnclaveKey {
        pub fn generate() -> Result<Self, EnclaveError> {
            Err(EnclaveError::UnsupportedPlatform)
        }
        pub fn key_id(&self) -> EnclaveKeyId {
            self.with_key_bytes(|_| match self.0 {})
        }
        pub fn locked_bytes(&self) -> usize {
            match self.0 {}
        }
        pub(crate) fn with_key_bytes<R>(&self, _f: impl FnOnce(&[u8; 32]) -> R) -> R {
            match self.0 {}
        }
    }
    impl fmt::Debug for EnclaveKey {
        fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.0 {}
        }
    }
    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_key_creation() {
        let err = EnclaveKey::generate().unwrap_err();
        assert_eq!(err, EnclaveError::UnsupportedPlatform);
        assert!(err.to_string().contains("unsupported OS"));
    }
}
