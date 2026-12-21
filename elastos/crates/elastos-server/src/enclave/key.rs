//! Locked, RAM-only 256-bit enclave key (`mmap` + `mlock` + `zeroize`).
//!
//! The key's only long-lived storage is the locked page, which `Drop` wipes.
//! One SHA-256 computation of the key id can leave transient copies in the
//! `sha2` crate's internal compression buffer on the stack and in CPU
//! registers. No library-level hash can rule those copies out. That residual
//! risk is accepted: this module does not rewrite SHA-256 and does not zero
//! the stack. One AES-256-GCM operation can leave transient copies on the
//! ordinary stack, in CPU registers, and in `aes-gcm` library buffers. No
//! library-level cipher can rule those copies out. That residual risk is
//! accepted: this module does not rewrite AES-256-GCM and does not zero
//! the stack.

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
pub(super) mod imp {
    use std::fmt;
    use std::mem::MaybeUninit;
    use std::ptr::{null_mut, NonNull};
    use std::sync::atomic::{compiler_fence, AtomicU64, Ordering};

    use aes_gcm::{Aes256Gcm, KeyInit};
    use libc::{c_void, MAP_ANON, MAP_FAILED, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use sha2::{Digest as _, Sha256};
    use subtle::ConstantTimeEq as _;
    use zeroize::Zeroize as _;

    use super::{EnclaveError, EnclaveKeyId, ENCLAVE_KEY_BYTES};

    const KEY_ID_BYTES: usize = 16;
    const KEY_ID_PREFIX: &[u8] = b"elastos.enclave.key-id.v1\0";
    #[repr(C)]
    struct KeyMaterial {
        key: [u8; ENCLAVE_KEY_BYTES],
        hasher: MaybeUninit<Sha256>,
    }
    const _: () = assert!(!std::mem::needs_drop::<Sha256>());
    const _: () = assert!(std::mem::offset_of!(KeyMaterial, key) == 0);
    const _: () = assert!(std::mem::offset_of!(KeyMaterial, hasher) >= ENCLAVE_KEY_BYTES);
    const _: () = assert!(std::mem::size_of::<KeyMaterial>() <= 4096);
    const _: () = assert!(KEY_ID_PREFIX.len() + ENCLAVE_KEY_BYTES < 64);
    #[cfg(target_os = "macos")]
    const VM_INHERIT_NONE: libc::c_int = 2;
    #[cfg(target_os = "macos")]
    extern "C" {
        fn minherit(addr: *mut c_void, len: libc::size_t, inherit: libc::c_int) -> libc::c_int;
    }

    // Own the operation's cipher until the callback returns or unwinds. Wipe
    // its storage after the library destructor runs, including any padding.
    struct CipherSlot(MaybeUninit<Aes256Gcm>);
    impl CipherSlot {
        fn new(source: &aes_gcm::Key<Aes256Gcm>) -> Self {
            #[cfg(test)]
            CIPHER_SOURCE.with(|cell| cell.set(Some(source.as_ptr() as usize)));
            Self(MaybeUninit::new(Aes256Gcm::new(source)))
        }
    }
    impl Drop for CipherSlot {
        fn drop(&mut self) {
            // SAFETY: new initializes the only cipher. Its borrow has ended.
            unsafe { self.0.assume_init_drop() };
            std::slice::from_mut(&mut self.0).zeroize();
            #[cfg(test)]
            {
                let ptr = self.0.as_ptr().cast::<u8>();
                // SAFETY: slice zeroization just wrote every byte of this live slot.
                let zero = (0..std::mem::size_of::<Aes256Gcm>())
                    .all(|i| unsafe { ptr.add(i).read_volatile() } == 0);
                WIPED_CIPHER.with(|cell| cell.set(zero.then_some(ptr as usize)));
            }
        }
    }

    /// Ephemeral 256-bit key pinned in one dedicated `mlock`ed page and wiped on drop.
    pub struct EnclaveKey {
        ptr: NonNull<u8>,
        page_size: usize,
        id: [u8; KEY_ID_BYTES],
        pub(in crate::enclave) writes: AtomicU64,
    }
    // SAFETY: The value owns its private mapping. Moving it moves that ownership.
    unsafe impl Send for EnclaveKey {}
    // SAFETY: Shared use only reads the key bytes. The id is fixed. The file-store
    // write counter is atomic. Drop takes `&mut self`.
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
            // SAFETY: `self.ptr` is a live page. The first 32 bytes are
            // `KeyMaterial`'s key field and were initialized. The callback
            // cannot store the reference.
            f(unsafe { &*self.ptr.as_ptr().cast::<[u8; 32]>() })
        }
        pub(crate) fn with_cipher<R>(&self, use_cipher: impl FnOnce(&Aes256Gcm) -> R) -> R {
            self.with_key_bytes(|bytes| {
                // `into` reinterprets the locked key. It does not copy those bytes.
                let slot = CipherSlot::new(bytes.into());
                // SAFETY: new initialized the cipher and the slot outlives this borrow.
                use_cipher(unsafe { slot.0.assume_init_ref() })
            })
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
                writes: AtomicU64::new(0),
            };
            // SAFETY: new writable page. This initializes `KeyMaterial` before a
            // reference. The key is that struct's first field.
            unsafe {
                std::ptr::write_bytes(key.ptr.as_ptr(), 0, std::mem::size_of::<KeyMaterial>());
            }
            deny_inheritance(raw, page_size)?;
            {
                // SAFETY: the store above initialized these 32 bytes. This borrow
                // ends before `commitment` reads the same slot.
                let buf = unsafe { &mut *key.ptr.as_ptr().cast::<[u8; ENCLAVE_KEY_BYTES]>() };
                fill(buf)?;
                reject_all_zero(buf)?;
            }
            let page = key.ptr.as_ptr();
            key.id = key.with_key_bytes(|bytes| commitment(page, bytes));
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
            let n = self.page_size;
            // SAFETY: this key owns the mapped region of `n` bytes. No reference
            // into the page is live. The slice type is `MaybeUninit<u8>`, which
            // has no value invariant, so the wipe does not require the bytes to
            // be initialized and does not form a `Sha256` reference. `zeroize`
            // writes every byte with volatile stores. The fence keeps those
            // stores ahead of `munlock`.
            unsafe { std::slice::from_raw_parts_mut(p.cast::<MaybeUninit<u8>>(), n) }.zeroize();
            compiler_fence(Ordering::SeqCst);
            #[cfg(test)]
            note_key_wiped(p, n);
            // SAFETY: this key owns the locked mapping, and the wipe has finished.
            unsafe {
                let _ = libc::munlock(p.cast(), n);
            }
            let _ = unmap_owned(p.cast(), n);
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
        // Record the exact destination passed to the OS, without copying key bytes.
        #[cfg(test)]
        note_entropy_dest(buf);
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
            .filter(|&n| n >= std::mem::size_of::<KeyMaterial>() && n.is_power_of_two())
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
    /// # Safety
    ///
    /// `page` must be a live mapping that contains `KeyMaterial`.
    unsafe fn hasher_slot(page: *mut u8) -> *mut MaybeUninit<Sha256> {
        // SAFETY: the caller passes a live `KeyMaterial`. The field offset stays
        // inside that object, so `add` does not leave it, and it does not load or store.
        unsafe { page.add(std::mem::offset_of!(KeyMaterial, hasher)).cast() }
    }
    fn commitment(page: *mut u8, key: &[u8; ENCLAVE_KEY_BYTES]) -> [u8; KEY_ID_BYTES] {
        let mut id = [0u8; KEY_ID_BYTES];
        // SAFETY: `page` is the locked mapping. `page_size` accepts it only when
        // it is at least `size_of::<KeyMaterial>()` and a power of two, so the
        // pointer is aligned for that struct. `key` is that struct's first 32
        // bytes. `hasher_slot` names the hasher field and does not borrow `key`;
        // the const asserts above keep the two from overlapping. The prefix and
        // the key fit in one SHA-256 block, so `update` copies them into that
        // field's block buffer in the locked page. `finalize_reset` still runs
        // `sha2` compression, which can hold the block in its internal stack
        // buffer and in CPU registers. No library-level hash can rule those
        // copies out. They are an accepted residual risk: the key's only
        // long-lived storage is this locked page, which `wipe_hasher` and
        // `Drop` wipe. This function does not rewrite SHA-256 and does not
        // zero the stack.
        // `assume_init_mut` is borrowed only in the inner block. That borrow
        // ends before `wipe_hasher`. `Sha256` has no destructor, so ending the
        // borrow without `Drop` leaks nothing.
        unsafe {
            let slot = &mut *hasher_slot(page);
            slot.write(Sha256::new());
            {
                let hasher = slot.assume_init_mut();
                hasher.update(KEY_ID_PREFIX);
                hasher.update(key);
                id.copy_from_slice(&hasher.finalize_reset()[..KEY_ID_BYTES]);
            }
            wipe_hasher(slot);
        }
        id
    }
    fn wipe_hasher(slot: &mut MaybeUninit<Sha256>) {
        let n = std::mem::size_of::<Sha256>();
        let bytes = slot.as_mut_ptr().cast::<u8>();
        compiler_fence(Ordering::SeqCst);
        // SAFETY: `slot` is the hasher field in the locked page, and the
        // `&mut Sha256` borrow has ended. `Sha256` has no destructor
        // (`needs_drop` is false above), so skipping `Drop` leaks nothing.
        // `as_mut_ptr` does not form a `Sha256` reference. Each volatile store
        // writes one byte, including padding, and does not read. The all-zero
        // pattern is therefore not behind a live `&mut Sha256`.
        // `MaybeUninit<Sha256>` may hold any bit pattern, including zero.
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
    fn note_key_wiped(ptr: *const u8, len: usize) {
        let mut acc = 0u8;
        let mut seen = 0usize;
        // SAFETY: the mapping is still live. Drop's wipe stored every byte.
        // The read does not form a reference.
        unsafe {
            for i in 0..len {
                acc |= ptr.add(i).read_volatile();
                seen += 1;
            }
        }
        PRE_ZERO.with(|cell| cell.set(Some((seen, acc == 0))));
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
        static PRE_ZERO: Cell<Option<(usize, bool)>> = const { Cell::new(None) };
        static WIPED: Cell<Option<bool>> = const { Cell::new(None) };
        static CIPHER_SOURCE: Cell<Option<usize>> = const { Cell::new(None) };
        static WIPED_CIPHER: Cell<Option<usize>> = const { Cell::new(None) };
        static ENTROPY_BYTES: std::cell::RefCell<Vec<usize>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    #[cfg(test)]
    fn clear_entropy_dest() {
        ENTROPY_BYTES.with(|cell| cell.borrow_mut().clear());
    }
    #[cfg(test)]
    fn note_entropy_dest(dest: &[u8]) {
        let start = dest.as_ptr() as usize;
        ENTROPY_BYTES.with(|cell| {
            let mut bytes = cell.borrow_mut();
            bytes.clear();
            bytes.extend(start..start + dest.len());
        });
    }
    #[cfg(test)]
    fn entropy_byte_addrs() -> Vec<usize> {
        ENTROPY_BYTES.with(|cell| cell.borrow().clone())
    }

    #[cfg(test)]
    pub(crate) mod tests {
        use std::sync::Mutex;

        use super::*;

        pub(crate) static KEY_TEST_LOCK: Mutex<()> = Mutex::new(());
        pub(crate) fn cipher_source() -> Option<usize> {
            CIPHER_SOURCE.with(|cell| cell.take())
        }
        pub(crate) fn wiped_cipher() -> Option<usize> {
            WIPED_CIPHER.with(|cell| cell.take())
        }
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
                // SAFETY: Darwin checks the aligned range in the kernel. Only a
                // hole returns ENOMEM. Read this thread's errno on failure.
                unsafe {
                    match libc::msync(addr as *mut c_void, len, libc::MS_ASYNC) {
                        0 => 2,
                        -1 if *libc::__error() == libc::ENOMEM => 0,
                        _ => 3,
                    }
                }
            }
        }
        #[test]
        fn mlock_failure_refuses_key_creation() {
            let _g = lock();
            clear_records();
            let fail = |_: *const libc::c_void, _: usize| {
                Err(std::io::Error::from_raw_os_error(libc::ENOMEM))
            };
            let mut filled = false;
            let err = EnclaveKey::generate_with_locker(fail, |buf| {
                filled = true;
                fill_random(buf)
            })
            .unwrap_err();
            assert!(!filled, "key bytes were written without a locked page");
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
            PRE_ZERO.with(|cell| cell.set(None));
            let zero = EnclaveKey::generate_with_locker(os_mlock, |buf| {
                buf.fill(0);
                Ok(())
            })
            .unwrap_err();
            assert_eq!(zero, EnclaveError::KeyEntropyInvalid);
            assert!(zero.to_string().contains("generated key was zero"));
            assert!(recorded_release(), "zero key left its mapping behind");
            let page = LAST_MAP.with(|cell| cell.get()).expect("mmap recorded").1;
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some((page, true)));
        }
        #[test]
        fn entropy_failure_unmaps_the_locked_page() {
            let _g = lock();
            clear_records();
            PRE_ZERO.with(|cell| cell.set(None));
            let err = EnclaveKey::generate_with_locker(os_mlock, |buf| {
                buf.fill(0xA5);
                Err(EnclaveError::OsCallFailed(
                    "getrandom",
                    "injected entropy failure".to_string(),
                ))
            })
            .unwrap_err();
            assert_eq!(
                err,
                EnclaveError::OsCallFailed("getrandom", "injected entropy failure".to_string())
            );
            assert!(
                recorded_release(),
                "entropy failure left its mapping behind"
            );
            let page = LAST_MAP.with(|cell| cell.get()).expect("mmap recorded").1;
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some((page, true)));
        }
        fn poison_page(key: &EnclaveKey) {
            // SAFETY: both offsets lie in the live mapping. The stores make a
            // short wipe visible to the drop hook.
            unsafe {
                let p = key.ptr.as_ptr();
                p.add(ENCLAVE_KEY_BYTES - 1).write_volatile(0xA5);
                p.add(key.page_size - 1).write_volatile(0xA5);
            }
        }
        fn write_hex(src: &[u8], dst: &mut [u8]) {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for (i, byte) in src.iter().copied().enumerate() {
                dst[i * 2] = HEX[usize::from(byte >> 4)];
                dst[i * 2 + 1] = HEX[usize::from(byte & 0xf)];
            }
        }
        fn not_in(haystack: &[u8], needle: &[u8]) -> bool {
            haystack
                .windows(needle.len())
                .all(|window| window != needle)
        }
        #[test]
        fn key_bytes_are_constructed_only_in_the_locked_page() {
            let _g = lock();
            clear_records();
            clear_entropy_dest();
            let key = gen();
            let entropy = entropy_byte_addrs();
            let (mapped, len) = LAST_MAP.with(|cell| cell.get()).expect("mmap recorded");
            assert_eq!(
                entropy.len(),
                ENCLAVE_KEY_BYTES,
                "entropy destination was not the whole key"
            );
            let filled = entropy[0];
            assert_eq!(
                filled, mapped,
                "entropy destination starts outside the locked page"
            );
            assert!(filled + ENCLAVE_KEY_BYTES <= mapped + len);
            // SAFETY: `sysconf(_SC_PAGESIZE)` takes no pointer and is thread-safe.
            let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap();
            assert_eq!(len, page, "one key locks one page");
            assert_eq!(key.locked_bytes(), page);
            for (offset, addr) in entropy.iter().enumerate() {
                assert!(
                    *addr >= mapped && *addr < mapped + len,
                    "entropy byte lies outside the locked page"
                );
                assert_eq!(*addr, filled + offset);
            }
            key.with_key_bytes(|bytes| {
                assert_eq!(bytes.as_ptr() as usize, filled);
                assert_eq!(bytes.len(), entropy.len());
            });
        }
        #[test]
        fn drop_zeroizes_key_bytes_before_unmap() {
            let _g = lock();
            PRE_ZERO.with(|cell| cell.set(None));
            let key = gen();
            assert!(key.with_key_bytes(|bytes| !bool::from(bytes.ct_eq(&[0u8; 32]))));
            let page = key.page_size;
            poison_page(&key);
            drop(key);
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some((page, true)));
            let res = std::panic::catch_unwind(|| {
                let key = gen();
                poison_page(&key);
                panic!("unwind");
            });
            assert!(res.is_err());
            assert_eq!(PRE_ZERO.with(|cell| cell.take()), Some((page, true)));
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
            let page = a.ptr.as_ptr();
            let expect_id = a.with_key_bytes(|bytes| {
                let mut id = [0u8; KEY_ID_BYTES];
                let mut raw = [0u8; ENCLAVE_KEY_BYTES * 2];
                // SAFETY: `page` is this key's locked mapping and was copied
                // before this shared borrow. `bytes` covers only the first 32
                // bytes. The hasher field starts at or after byte 32, so it
                // does not overlap `bytes`. `assume_init_mut` ends before
                // `wipe_hasher`. The wipe stores through `MaybeUninit` and
                // does not leave a `&mut Sha256` over zeroed bytes. `Sha256`
                // has no destructor.
                unsafe {
                    let slot = &mut *hasher_slot(page);
                    slot.write(Sha256::new());
                    {
                        let hasher = slot.assume_init_mut();
                        hasher.update(b"elastos.enclave.key-id.v1\0");
                        hasher.update(bytes);
                        id.copy_from_slice(&hasher.finalize_reset()[..KEY_ID_BYTES]);
                    }
                    wipe_hasher(slot);
                }
                write_hex(bytes, &mut raw);
                let id_hex = hex::encode(id);
                let id_head = not_in(id_hex.as_bytes(), &raw[..KEY_ID_BYTES * 2]);
                let id_tail = not_in(id_hex.as_bytes(), &raw[KEY_ID_BYTES * 2..]);
                let debug_head = not_in(debug.as_bytes(), &raw[..KEY_ID_BYTES * 2]);
                let debug_tail = not_in(debug.as_bytes(), &raw[KEY_ID_BYTES * 2..]);
                let debug_all = not_in(debug.as_bytes(), &raw);
                zeroize::Zeroize::zeroize(&mut raw);
                zeroize::Zeroize::zeroize(&mut id);
                assert!(id_head);
                assert!(id_tail);
                assert!(debug_head);
                assert!(debug_tail);
                assert!(debug_all);
                id_hex
            });
            assert_eq!(WIPED.with(|cell| cell.get()), Some(true));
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
            assert_eq!(child_probe(addr, len), 2, "probe missed the parent's page");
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
        // macOS lock evidence is a known gap (Linux tests verify real locking).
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
