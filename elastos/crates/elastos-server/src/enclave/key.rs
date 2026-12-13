//! Locked, RAM-only 256-bit enclave key primitive (`mmap` + `mlock` + `zeroize`).

use std::fmt;

use super::EnclaveError;

/// Length in bytes of an ephemeral enclave encryption key (AES-256).
pub const ENCLAVE_KEY_BYTES: usize = 32;
/// Hex commitment to the first 16 bytes of `SHA-256("elastos.enclave.key-id.v1\0" || key)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnclaveKeyId(String);
impl EnclaveKeyId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for EnclaveKeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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

    use libc::{c_void, MAP_ANON, MAP_FAILED, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use sha2::{Digest as _, Sha256};
    use subtle::ConstantTimeEq as _;
    use zeroize::Zeroize as _;

    use super::{EnclaveError, EnclaveKeyId, ENCLAVE_KEY_BYTES};

    const KEY_ID_BYTES: usize = 16;

    /// Ephemeral 256-bit key pinned in one dedicated `mlock`ed page and wiped on drop.
    pub struct EnclaveKey {
        ptr: NonNull<u8>,
        page_size: usize,
    }
    // SAFETY: Uniquely owns its private anonymous mapping; live reads are immutable.
    unsafe impl Send for EnclaveKey {}
    // SAFETY: Shared references only perform immutable reads of the key bytes.
    unsafe impl Sync for EnclaveKey {}

    impl EnclaveKey {
        pub fn generate() -> Result<Self, EnclaveError> {
            Self::generate_with_locker(os_mlock)
        }
        pub fn key_id(&self) -> EnclaveKeyId {
            self.with_key_bytes(|bytes| {
                let mut h = Sha256::new();
                h.update(b"elastos.enclave.key-id.v1\0");
                h.update(bytes);
                EnclaveKeyId(hex::encode(&h.finalize()[..KEY_ID_BYTES]))
            })
        }
        pub fn locked_bytes(&self) -> usize {
            self.page_size
        }
        pub(crate) fn with_key_bytes<R>(&self, f: impl FnOnce(&[u8; 32]) -> R) -> R {
            // SAFETY: `self.ptr` is a live page of `self.page_size >= ENCLAVE_KEY_BYTES`.
            f(unsafe { &*self.ptr.as_ptr().cast::<[u8; 32]>() })
        }
        fn generate_with_locker(
            locker: impl FnOnce(*const c_void, usize) -> std::io::Result<()>,
        ) -> Result<Self, EnclaveError> {
            // SAFETY: `sysconf(_SC_PAGESIZE)` takes no pointers and is thread-safe.
            let raw_sz = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            let page_size = usize::try_from(raw_sz)
                .ok()
                .filter(|&n| n >= ENCLAVE_KEY_BYTES && n.is_power_of_two())
                .ok_or_else(|| EnclaveError::OsCallFailed("sysconf", os_err()))?;
            let (prot, flags) = (PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON);
            // SAFETY: Private anonymous mmap with null hint and fd -1 touches no caller memory.
            let raw = unsafe { libc::mmap(null_mut(), page_size, prot, flags, -1, 0) };
            let ptr = NonNull::new(raw.cast::<u8>())
                .filter(|_| raw != MAP_FAILED)
                .ok_or_else(|| EnclaveError::OsCallFailed("mmap", os_err()))?;
            let raw_ptr = ptr.as_ptr().cast::<c_void>();
            if let Err(err) = locker(raw_ptr, page_size) {
                // SAFETY: `raw_ptr` and `page_size` match the `mmap` call above.
                let _ = unsafe { libc::munmap(raw_ptr, page_size) };
                let detail = err.to_string();
                return Err(EnclaveError::MemoryLockFailed { detail });
            }
            let key = Self { ptr, page_size };
            #[cfg(target_os = "linux")]
            for (adv, op) in [
                (libc::MADV_DONTDUMP, "madvise(MADV_DONTDUMP)"),
                (libc::MADV_WIPEONFORK, "madvise(MADV_WIPEONFORK)"),
            ] {
                // SAFETY: `raw_ptr` is a live page-aligned anonymous mapping of `page_size` bytes.
                if unsafe { libc::madvise(raw_ptr, page_size, adv) } != 0 {
                    return Err(EnclaveError::OsCallFailed(op, os_err()));
                }
            }
            // SAFETY: `key.ptr` is a live writable page of `page_size >= ENCLAVE_KEY_BYTES`.
            let buf = unsafe { &mut *key.ptr.as_ptr().cast::<[u8; ENCLAVE_KEY_BYTES]>() };
            getrandom::getrandom(buf)
                .map_err(|e| EnclaveError::OsCallFailed("getrandom", e.to_string()))?;
            reject_all_zero(buf)?;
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
            // SAFETY: `p` is a live writable page of `self.page_size` bytes until munmap.
            unsafe { std::slice::from_raw_parts_mut(p, self.page_size) }.zeroize();
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
            observe_pre_unmap(p);
            // SAFETY: Every `EnclaveKey` owns a dedicated `mlock`ed `mmap` page; no refs survive.
            unsafe {
                let _ = libc::munlock(p.cast(), self.page_size);
                let _ = libc::munmap(p.cast(), self.page_size);
            }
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
        static LAST_PRE_UNMAP: std::cell::Cell<Option<[u8; ENCLAVE_KEY_BYTES]>> =
            const { std::cell::Cell::new(None) };
    }
    #[cfg(test)]
    fn observe_pre_unmap(ptr: *const u8) {
        // SAFETY: Called in `Drop` before `munmap` on a live page of `>= ENCLAVE_KEY_BYTES`.
        let seen = unsafe { std::ptr::read_volatile(ptr.cast::<[u8; ENCLAVE_KEY_BYTES]>()) };
        LAST_PRE_UNMAP.with(|cell| cell.set(Some(seen)));
    }
    #[cfg(not(test))]
    fn observe_pre_unmap(_ptr: *const u8) {}

    #[cfg(test)]
    mod tests {
        use std::sync::Mutex;

        use super::*;

        static KEY_TEST_LOCK: Mutex<()> = Mutex::new(());
        fn gen() -> EnclaveKey {
            EnclaveKey::generate().unwrap()
        }
        #[test]
        fn mlock_failure_refuses_key_creation() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let fail = |_, _| Err(std::io::Error::from_raw_os_error(libc::ENOMEM));
            let err = EnclaveKey::generate_with_locker(fail).unwrap_err();
            assert!(matches!(err, EnclaveError::MemoryLockFailed { .. }));
            let msg = err.to_string();
            assert!(msg.contains("memory-lock limit") && msg.contains("RLIMIT_MEMLOCK"));
            assert_eq!(
                reject_all_zero(&[0; 32]),
                Err(EnclaveError::KeyEntropyInvalid)
            );
        }
        #[test]
        fn drop_zeroizes_key_bytes_before_unmap() {
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            LAST_PRE_UNMAP.with(|c| c.set(None));
            let key = gen();
            assert_ne!(key.with_key_bytes(|b| *b), [0u8; 32]);
            drop(key);
            assert_eq!(LAST_PRE_UNMAP.with(|c| c.take()), Some([0u8; 32]));
            let res = std::panic::catch_unwind(|| {
                let _k = gen();
                panic!("unwind");
            });
            assert!(res.is_err());
            assert_eq!(LAST_PRE_UNMAP.with(|c| c.take()), Some([0u8; 32]));
        }
        #[test]
        fn debug_and_key_id_never_leak_raw_key() {
            fn assert_send_sync<T: Send + Sync>() {}
            assert_send_sync::<EnclaveKey>();
            let _g = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let (a, b) = (gen(), gen());
            let raw_hex = a.with_key_bytes(|k| hex::encode(k));
            let (debug, key_id) = (format!("{a:?}"), a.key_id());
            assert!(debug.contains("EnclaveKey") && debug.contains(key_id.as_str()));
            assert_eq!(key_id.as_str().len(), KEY_ID_BYTES * 2);
            assert_ne!(key_id.as_str(), raw_hex);
            assert_ne!(key_id, b.key_id());
            for chunk in raw_hex.as_bytes().chunks(16) {
                let s = std::str::from_utf8(chunk).unwrap();
                assert!(!debug.contains(s) && !key_id.as_str().contains(s));
            }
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
            let (kb, b_bytes) = (a.locked_bytes() / 1024, b.with_key_bytes(|k| *k));
            let both = vmlck();
            assert!(both >= before + 2 * kb);
            drop(a);
            let one = vmlck();
            assert!(one >= before + kb && one <= both - kb);
            assert_eq!(b.with_key_bytes(|k| *k), b_bytes);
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
