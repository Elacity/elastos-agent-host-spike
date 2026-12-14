//! Locked, RAM-only 256-bit enclave key primitive (`mmap` + `mlock` + `zeroize`).

use super::EnclaveError;

/// Length in bytes of an ephemeral enclave encryption key (AES-256).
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
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(super) mod imp {
    use aes_gcm::{Aes256Gcm, KeyInit};
    use std::fmt;
    use std::mem::MaybeUninit;
    use std::ptr::{null_mut, NonNull};
    use std::sync::atomic::AtomicU64;

    use libc::{c_void, MAP_ANON, MAP_FAILED, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use sha2::{Digest as _, Sha256};
    use subtle::ConstantTimeEq as _;
    use zeroize::Zeroize as _;

    use super::{EnclaveError, EnclaveKeyId, ENCLAVE_KEY_BYTES};

    const STACK: usize = 128 * 1024;
    const KEY_ID_BYTES: usize = 16;
    const KEY_ID_PREFIX: &[u8] = b"elastos.enclave.key-id.v1\0";
    #[cfg(target_os = "macos")]
    const VM_INHERIT_NONE: libc::c_int = 2;
    #[cfg(target_os = "macos")]
    extern "C" {
        fn minherit(addr: *mut c_void, len: libc::size_t, inherit: libc::c_int) -> libc::c_int;
    }

    /// Ephemeral key and guarded cipher stack in one private, locked mapping.
    pub struct EnclaveKey {
        ptr: NonNull<u8>,
        mapping_len: usize,
        stack_lock: std::sync::Mutex<()>,
        pub(in crate::enclave) writes: AtomicU64,
    }
    // SAFETY: Uniquely owns its private anonymous mapping. The stack is wiped before reuse.
    unsafe impl Send for EnclaveKey {}
    // SAFETY: After generation the key is read-only. on_stack serializes all scratch use.
    unsafe impl Sync for EnclaveKey {}

    impl EnclaveKey {
        pub fn generate() -> Result<Self, EnclaveError> {
            Self::generate_with_locker(os_mlock, fill_os_entropy)
        }
        pub fn key_id(&self) -> EnclaveKeyId {
            self.with_key_bytes(|bytes| {
                assert_eq!(bytes.len(), ENCLAVE_KEY_BYTES);
                let digest = Sha256::new()
                    .chain_update(KEY_ID_PREFIX)
                    .chain_update(bytes)
                    .finalize();
                EnclaveKeyId(hex::encode(&digest[..KEY_ID_BYTES]))
            })
        }
        pub fn locked_bytes(&self) -> usize {
            self.mapping_len
        }
        pub(crate) fn with_key_bytes<R>(&self, f: impl FnOnce(&[u8; 32]) -> R) -> R {
            // SAFETY: The first page holds the initialized key, disjoint from the stack.
            self.on_stack(|| f(unsafe { &*self.ptr.as_ptr().cast::<[u8; 32]>() }))
        }
        // Layout: key | inaccessible guard | locked stack including cipher.
        // Enter before reading any key bytes. Even spills in RustCrypto stay in the mapping.
        fn on_stack<R>(&self, f: impl FnOnce() -> R) -> R {
            let _guard = self.stack_lock.lock().unwrap_or_else(|e| e.into_inner());
            let base = self.ptr.as_ptr().wrapping_add(self.mapping_len - STACK);
            let top = base.wrapping_add(STACK);
            let (mut job, mut result) = (Some(f), None);
            use std::panic::{catch_unwind, AssertUnwindSafe};
            let mut invoke = || result = Some(catch_unwind(AssertUnwindSafe(job.take().unwrap())));
            // A trait-object reference is not a C type. Pass its address as a thin pointer.
            extern "C" fn run(job: *mut c_void) {
                // SAFETY: `job` points at the live `call` fat pointer for this `on_stack`.
                let call = unsafe { &mut *job.cast::<&mut dyn FnMut()>() };
                call();
            }
            let mut call: &mut dyn FnMut() = &mut invoke;
            // SAFETY: The private stack is locked, guarded below and 16-byte aligned.
            // Save SP in a callee-saved register and publish that register as the CFA
            // while SP points at `top`, so a backtrace unwinds onto this frame instead
            // of past the mapping. Restore SP and the previous CFA before returning.
            // run catches unwinds inside its C boundary. The operand borrows `call`
            // for the whole asm so the pointer stays valid.
            unsafe {
                #[cfg(target_arch = "aarch64")]
                std::arch::asm!(
                    "mov x20, sp",
                    ".cfi_remember_state",
                    ".cfi_def_cfa_register x20",
                    "mov sp, x1",
                    "blr x2",
                    "mov sp, x20",
                    ".cfi_restore_state",
                    in("x0") std::ptr::from_mut(&mut call).cast::<c_void>(),
                    in("x1") top,
                    in("x2") run as *const (),
                    out("x20") _,
                    clobber_abi("C"),
                );
                #[cfg(target_arch = "x86_64")]
                std::arch::asm!(
                    "mov r12, rsp",
                    ".cfi_remember_state",
                    ".cfi_def_cfa_register r12",
                    "mov rsp, rsi",
                    "call rdx",
                    "mov rsp, r12",
                    ".cfi_restore_state",
                    in("rdi") std::ptr::from_mut(&mut call).cast::<c_void>(),
                    in("rsi") top,
                    in("rdx") run as *const (),
                    out("r12") _,
                    clobber_abi("C"),
                );
                std::slice::from_raw_parts_mut(base.cast::<MaybeUninit<u8>>(), STACK).zeroize();
            }
            result
                .unwrap()
                .unwrap_or_else(|p| std::panic::resume_unwind(p))
        }
        pub(crate) fn with_cipher<R>(&self, use_cipher: impl FnOnce(&Aes256Gcm) -> R) -> R {
            self.with_key_bytes(|bytes| {
                let cipher = Aes256Gcm::new(bytes.into());
                #[cfg(test)]
                CIPHER.with(|c| c.set((bytes.as_ptr(), std::ptr::addr_of!(cipher) as usize)));
                use_cipher(&cipher)
            })
        }
        #[cfg(test)]
        pub(crate) fn check_wipe(&mut self) {
            let (src, at) = CIPHER.with(|c| c.take());
            let end = self.ptr.as_ptr().wrapping_add(self.mapping_len);
            let start = end.wrapping_sub(STACK);
            assert_eq!(src, self.ptr.as_ptr().cast_const());
            assert!((start as usize..=end as usize - size_of::<Aes256Gcm>()).contains(&at));
            // SAFETY: the mapping is exclusively held. on_stack initialized every byte,
            // including any padding, after the last use and before resuming a panic.
            let stack = unsafe { std::slice::from_raw_parts(start, STACK) };
            assert!(stack.iter().all(|&b| b == 0));
        }
        fn generate_with_locker(
            locker: impl FnOnce(*const c_void, usize) -> std::io::Result<()>,
            fill: impl FnOnce(*mut u8) -> Result<(), EnclaveError>,
        ) -> Result<Self, EnclaveError> {
            // SAFETY: `sysconf(_SC_PAGESIZE)` takes no pointers and is thread-safe.
            let raw_sz = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            let guard = usize::try_from(raw_sz)
                .ok()
                .filter(|&n| n >= ENCLAVE_KEY_BYTES && n.is_power_of_two())
                .ok_or_else(|| EnclaveError::OsCallFailed("sysconf", os_err()))?;
            let mapping_len = guard * 2 + STACK;
            let (prot, flags) = (PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON);
            // SAFETY: Private anonymous mmap with null hint and fd -1 touches no caller memory.
            let raw = unsafe { libc::mmap(null_mut(), mapping_len, prot, flags, -1, 0) };
            let ptr = NonNull::new(raw.cast::<u8>())
                .filter(|_| raw != MAP_FAILED)
                .ok_or_else(|| EnclaveError::OsCallFailed("mmap", os_err()))?;
            let raw_ptr = ptr.as_ptr().cast::<c_void>();
            remember_mapping(raw_ptr, mapping_len);
            if let Err(err) = locker(raw_ptr, mapping_len) {
                let detail = err.to_string();
                // SAFETY: `raw_ptr` and `mapping_len` match the `mmap` call above.
                if unsafe { libc::munmap(raw_ptr, mapping_len) } != 0 {
                    return Err(EnclaveError::OsCallFailed("munmap", os_err()));
                }
                #[cfg(test)]
                RELEASED.with(|cell| cell.set(Some((raw_ptr as usize, mapping_len))));
                return Err(EnclaveError::MemoryLockFailed { detail });
            }
            let key = Self {
                ptr,
                mapping_len,
                stack_lock: std::sync::Mutex::new(()),
                writes: AtomicU64::new(0),
            };
            #[cfg(target_os = "linux")]
            for (adv, op) in [
                (libc::MADV_DONTFORK, "madvise(MADV_DONTFORK)"),
                (libc::MADV_DONTDUMP, "madvise(MADV_DONTDUMP)"),
                (libc::MADV_WIPEONFORK, "madvise(MADV_WIPEONFORK)"),
            ] {
                // SAFETY: `raw_ptr` is a live page-aligned anonymous mapping of `mapping_len` bytes.
                if unsafe { libc::madvise(raw_ptr, mapping_len, adv) } != 0 {
                    return Err(EnclaveError::OsCallFailed(op, os_err()));
                }
            }
            #[cfg(target_os = "macos")]
            {
                // SAFETY: `raw_ptr` is a live page-aligned anonymous mapping of `mapping_len` bytes.
                if unsafe { minherit(raw_ptr, mapping_len, VM_INHERIT_NONE) } != 0 {
                    return Err(EnclaveError::OsCallFailed(
                        "minherit(VM_INHERIT_NONE)",
                        os_err(),
                    ));
                }
            }
            // SAFETY: reserve the second page between the key and the downward-growing stack.
            if unsafe { libc::mprotect(raw_ptr.add(guard), guard, libc::PROT_NONE) } != 0 {
                return Err(EnclaveError::OsCallFailed("stack guard", os_err()));
            }
            key.on_stack(|| fill(key.ptr.as_ptr()))?;
            Ok(key)
        }
    }
    fn fill_os_entropy(dest: *mut u8) -> Result<(), EnclaveError> {
        // SAFETY: `generate_with_locker` calls this only after `mlock` (and the
        // platform advice) has succeeded. `dest` is the first 32 bytes of that
        // locked page, so the key is born there and nowhere else.
        let buf = unsafe { &mut *dest.cast::<[u8; ENCLAVE_KEY_BYTES]>() };
        #[cfg(test)]
        KEY_FILL_ADDR.with(|cell| cell.set(Some(buf.as_ptr() as usize)));
        getrandom::getrandom(buf)
            .map_err(|e| EnclaveError::OsCallFailed("getrandom", e.to_string()))?;
        reject_all_zero(buf)
    }
    impl fmt::Debug for EnclaveKey {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("EnclaveKey")
                .field("key_id", &self.key_id())
                .field("locked_bytes", &self.mapping_len)
                .finish()
        }
    }
    impl Drop for EnclaveKey {
        fn drop(&mut self) {
            let p = self.ptr.as_ptr();
            let guard = (self.mapping_len - STACK) / 2;
            // SAFETY: the key page and scratch suffix are writable. Skip the untouched guard.
            unsafe {
                std::slice::from_raw_parts_mut(p.cast::<MaybeUninit<u8>>(), guard).zeroize();
                std::slice::from_raw_parts_mut(p.add(2 * guard).cast::<MaybeUninit<u8>>(), STACK)
                    .zeroize();
            }
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
            observe_pre_unmap(p);
            // SAFETY: Every `EnclaveKey` owns a dedicated `mlock`ed mapping; no refs survive.
            unsafe {
                let _ = libc::munlock(p.cast(), self.mapping_len);
                let _ = libc::munmap(p.cast(), self.mapping_len);
            }
            #[cfg(test)]
            RELEASED.with(|cell| cell.set(Some((p as usize, self.mapping_len))));
        }
    }
    fn reject_all_zero(buf: &[u8; ENCLAVE_KEY_BYTES]) -> Result<(), EnclaveError> {
        if bool::from(buf.ct_eq(&[0u8; ENCLAVE_KEY_BYTES])) {
            return Err(EnclaveError::KeyEntropyInvalid);
        }
        Ok(())
    }
    fn os_err() -> String {
        std::io::Error::last_os_error().to_string()
    }
    fn os_mlock(ptr: *const c_void, len: usize) -> std::io::Result<()> {
        // SAFETY: `ptr` points to a live private anonymous mapping of `len` bytes.
        (unsafe { libc::mlock(ptr, len) } == 0)
            .then_some(())
            .ok_or_else(std::io::Error::last_os_error)
    }
    #[cfg(test)]
    thread_local! {
        static CIPHER: std::cell::Cell<(*const u8, usize)> = const { std::cell::Cell::new((null_mut(), 0)) };
        static RELEASED: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
        static LAST_PRE_UNMAP_ZERO: std::cell::Cell<Option<bool>> =
            const { std::cell::Cell::new(None) };
        static LAST_MAPPING: std::cell::Cell<Option<(usize, usize)>> =
            const { std::cell::Cell::new(None) };
        static KEY_FILL_ADDR: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
    #[cfg(test)]
    fn remember_mapping(ptr: *mut c_void, len: usize) {
        LAST_MAPPING.with(|cell| cell.set(Some((ptr as usize, len))));
    }
    #[cfg(not(test))]
    fn remember_mapping(_ptr: *mut c_void, _len: usize) {}
    #[cfg(test)]
    fn observe_pre_unmap(ptr: *const u8) {
        let mut acc = 0u8;
        for i in 0..ENCLAVE_KEY_BYTES {
            // SAFETY: `ptr` is the live key page, still mapped.
            acc |= unsafe { ptr.add(i).read_volatile() };
        }
        LAST_PRE_UNMAP_ZERO.with(|cell| cell.set(Some(acc == 0)));
    }
    #[cfg(not(test))]
    fn observe_pre_unmap(_ptr: *const u8) {}

    #[cfg(test)]
    pub(crate) mod tests {
        use std::sync::Mutex;

        use super::*;

        pub(crate) static KEY_TEST_LOCK: Mutex<()> = Mutex::new(());
        fn gen() -> EnclaveKey {
            EnclaveKey::generate().unwrap()
        }
        fn errno_now() -> i32 {
            // SAFETY: libc returns this thread's errno cell.
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location()
            }
            #[cfg(target_os = "macos")]
            // SAFETY: libc returns this thread's errno cell.
            unsafe {
                *libc::__error()
            }
        }
        fn released(addr: usize, len: usize) -> bool {
            // SAFETY: `addr` and `len` name the recorded page. A live page accepts PROT_READ.
            let rc = unsafe { libc::mprotect(addr as *mut libc::c_void, len, libc::PROT_READ) };
            rc != 0 && errno_now() == libc::ENOMEM
        }
        #[test]
        fn mlock_failure_refuses_key_creation() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            LAST_MAPPING.with(|cell| cell.set(None));
            RELEASED.with(|cell| cell.set(None));
            let fail = |_, _| Err(std::io::Error::from_raw_os_error(libc::ENOMEM));
            let mut filled = false;
            let err = EnclaveKey::generate_with_locker(fail, |_| {
                filled = true;
                Ok(())
            })
            .unwrap_err();
            assert!(!filled, "key bytes were written without a locked page");
            let (addr, len) = LAST_MAPPING.with(|cell| cell.get()).expect("mmap recorded");
            // Verify munmap directly. Another thread can already have reused this address.
            assert_eq!(RELEASED.with(|cell| cell.take()), Some((addr, len)));
            assert!(matches!(err, EnclaveError::MemoryLockFailed { .. }));
            let msg = err.to_string();
            assert!(msg.contains("memory-lock limit") && msg.contains("RLIMIT_MEMLOCK"));
        }
        #[test]
        fn entropy_failure_unmaps_the_locked_page() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            LAST_MAPPING.with(|cell| cell.set(None));
            RELEASED.with(|cell| cell.set(None));
            LAST_PRE_UNMAP_ZERO.with(|cell| cell.set(None));
            let err = EnclaveKey::generate_with_locker(
                |_, _| Ok(()),
                |dest| {
                    // SAFETY: `dest` is the key slot in the mapping just locked above.
                    let buf = unsafe { &mut *dest.cast::<[u8; ENCLAVE_KEY_BYTES]>() };
                    *buf = [0; ENCLAVE_KEY_BYTES];
                    reject_all_zero(buf)
                },
            )
            .unwrap_err();
            assert_eq!(err, EnclaveError::KeyEntropyInvalid);
            let mapped = LAST_MAPPING.with(|cell| cell.get()).expect("mmap recorded");
            assert_eq!(RELEASED.with(|cell| cell.take()), Some(mapped));
            assert_eq!(LAST_PRE_UNMAP_ZERO.with(|cell| cell.take()), Some(true));
        }
        #[test]
        fn key_bytes_are_constructed_only_in_the_locked_page() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            LAST_MAPPING.with(|cell| cell.set(None));
            KEY_FILL_ADDR.with(|cell| cell.set(None));
            let key = gen();
            let filled = KEY_FILL_ADDR
                .with(|cell| cell.get())
                .expect("key was filled");
            let (mapped, len) = LAST_MAPPING.with(|cell| cell.get()).expect("mmap recorded");
            assert_eq!(
                filled, mapped,
                "key bytes were written outside the locked page"
            );
            assert!(filled + ENCLAVE_KEY_BYTES <= mapped + len);
            key.with_key_bytes(|bytes| {
                assert_eq!(bytes.as_ptr() as usize, filled);
            });
        }
        #[test]
        fn drop_zeroizes_key_bytes_before_unmap() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            LAST_PRE_UNMAP_ZERO.with(|cell| cell.set(None));
            let key = gen();
            assert!(key.with_key_bytes(|bytes| !bool::from(bytes.ct_eq(&[0u8; 32]))));
            drop(key);
            assert_eq!(LAST_PRE_UNMAP_ZERO.with(|cell| cell.take()), Some(true));
            let res = std::panic::catch_unwind(|| {
                let _k = gen();
                panic!("unwind");
            });
            assert!(res.is_err());
            assert_eq!(LAST_PRE_UNMAP_ZERO.with(|cell| cell.take()), Some(true));
        }
        #[test]
        fn debug_and_key_id_never_leak_raw_key() {
            fn assert_send_sync<T: Send + Sync>() {}
            assert_send_sync::<EnclaveKey>();
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let (a, b) = (gen(), gen());
            let id_a = a.key_id();
            let debug = format!("{a:?}");
            let expect = format!(
                "EnclaveKey {{ key_id: {id_a:?}, locked_bytes: {} }}",
                a.locked_bytes()
            );
            assert!(debug == expect, "debug form");
            assert_ne!(id_a, b.key_id());
        }
        #[test]
        fn forked_child_does_not_inherit_the_key_page() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let key = gen();
            let addr = key.ptr.as_ptr() as usize;
            // SAFETY: the child probes only the mapping and exits without running destructors.
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                // SAFETY: _exit takes only the status. Probe via the OS without dereferencing.
                unsafe { libc::_exit(i32::from(!released(addr, key.mapping_len))) }
            }
            assert!(pid > 0);
            let mut status = 0;
            // SAFETY: `status` is a live local.
            let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
            assert_eq!(waited, pid);
            assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
            assert_eq!(key.key_id().as_str().len(), KEY_ID_BYTES * 2);
        }
        #[cfg(target_os = "linux")]
        #[test]
        fn key_page_is_counted_in_vmlck() {
            let vmlck = || -> usize {
                let s = std::fs::read_to_string("/proc/self/status").unwrap();
                let l = s.lines().find(|l| l.starts_with("VmLck:")).unwrap();
                let tok = l["VmLck:".len()..].split_whitespace().next().unwrap();
                tok.parse().unwrap()
            };
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let before = vmlck();
            let (a, b) = (gen(), gen());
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
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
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
