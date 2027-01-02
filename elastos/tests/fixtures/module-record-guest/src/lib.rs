//! Guest fixture that links the shared `elastos.module.v1` verifier.
//!
//! The host test and the `wasm32-unknown-unknown` cdylib both call
//! [`elastos_module_record::verify_signed_wasm`]. Signing stays in
//! `elastos-componentize`; `signed-demo.wasm.txt` is its output, and the
//! componentize test `signed_guest_fixture_is_what_componentize_signs` keeps
//! the two in step.

#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]

#[cfg(all(target_arch = "wasm32", not(test)))]
extern crate alloc;

mod load_fixture;

use elastos_module_record::{
    verify_signed_wasm, ModuleDependency, ModuleRecordError, VerifiedModuleRecord,
};

/// The capsule loader's call into the one verifier.
pub fn guest_verify_signed_wasm(
    wasm: &[u8],
    dependencies: &[ModuleDependency<'_>],
    trusted_creator_dids: &[&str],
) -> Result<VerifiedModuleRecord, ModuleRecordError> {
    verify_signed_wasm(wasm, dependencies, trusted_creator_dids)
}

fn error_code(error: ModuleRecordError) -> i32 {
    match error {
        ModuleRecordError::OversizeRecord => 1,
        ModuleRecordError::RecordTooDeep => 2,
        ModuleRecordError::DuplicateKey => 3,
        ModuleRecordError::RecordRefused => 4,
        ModuleRecordError::TooManyDependencies => 5,
        ModuleRecordError::UnknownField => 6,
        ModuleRecordError::BadSchema => 7,
        ModuleRecordError::BadName => 8,
        ModuleRecordError::DuplicateDependency => 9,
        ModuleRecordError::NoncanonicalHex => 10,
        ModuleRecordError::NoncanonicalJson => 11,
        ModuleRecordError::NoncanonicalDid => 12,
        ModuleRecordError::EmptyTrustedCreatorSet => 13,
        ModuleRecordError::BlankTrustedCreator => 14,
        ModuleRecordError::NoncanonicalTrustedCreator => 15,
        ModuleRecordError::UntrustedCreator => 16,
        ModuleRecordError::BadSignature => 17,
        ModuleRecordError::ModuleHashMismatch => 18,
        ModuleRecordError::DependencyListMismatch => 19,
        ModuleRecordError::NotWasm => 20,
        ModuleRecordError::MissingRecordSection => 21,
        ModuleRecordError::DuplicateRecordSection => 22,
        ModuleRecordError::OtherName => 23,
    }
}

/// Wasm export: verify signed WASM that pins no dependencies against one
/// trusted creator DID. Returns 0 on success, else the refusal's code.
///
/// # Safety
///
/// Each pointer must be readable for its length, or null.
#[no_mangle]
pub unsafe extern "C" fn elastos_module_record_guest_verify(
    wasm: *const u8,
    wasm_len: usize,
    trusted_did: *const u8,
    trusted_did_len: usize,
) -> i32 {
    if wasm.is_null() || trusted_did.is_null() {
        return error_code(ModuleRecordError::RecordRefused);
    }
    let wasm = unsafe { core::slice::from_raw_parts(wasm, wasm_len) };
    let did = unsafe { core::slice::from_raw_parts(trusted_did, trusted_did_len) };
    let Ok(did) = core::str::from_utf8(did) else {
        return error_code(ModuleRecordError::NoncanonicalTrustedCreator);
    };
    match guest_verify_signed_wasm(wasm, &[], &[did]) {
        Ok(_) => 0,
        Err(error) => error_code(error),
    }
}

#[cfg(any(target_arch = "wasm32", test))]
mod wasm_runtime {
    use core::alloc::{GlobalAlloc, Layout};
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[repr(C)]
    struct Bump<const N: usize> {
        heap: UnsafeCell<[u8; N]>,
        offset: AtomicUsize,
    }

    // The bump offset is atomic. Each successful allocation owns a disjoint range.
    unsafe impl<const N: usize> Sync for Bump<N> {}

    unsafe impl<const N: usize> GlobalAlloc for Bump<N> {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let base = self.heap.get().cast::<u8>();
            let align = layout.align();
            let size = layout.size();
            let mut current = self.offset.load(Ordering::Relaxed);
            loop {
                let padding = base.wrapping_add(current).align_offset(align);
                let Some(aligned) = current.checked_add(padding) else {
                    return core::ptr::null_mut();
                };
                let Some(next) = aligned.checked_add(size) else {
                    return core::ptr::null_mut();
                };
                if next > N {
                    return core::ptr::null_mut();
                }
                match self.offset.compare_exchange_weak(
                    current,
                    next,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        return unsafe { base.add(aligned) };
                    }
                    Err(observed) => current = observed,
                }
            }
        }

        unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
    }

    #[cfg(all(target_arch = "wasm32", not(test)))]
    #[global_allocator]
    static ALLOCATOR: Bump<{ 256 * 1024 }> = Bump {
        heap: UnsafeCell::new([0; 256 * 1024]),
        offset: AtomicUsize::new(0),
    };

    #[cfg(all(target_arch = "wasm32", not(test)))]
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
        core::arch::wasm32::unreachable()
    }

    #[test]
    fn bump_aligns_a_misaligned_heap_address() {
        #[repr(C, align(64))]
        struct Misaligned {
            prefix: [u8; core::mem::align_of::<Bump<128>>()],
            bump: Bump<128>,
        }

        let holder = Misaligned {
            prefix: [0; core::mem::align_of::<Bump<128>>()],
            bump: Bump {
                heap: UnsafeCell::new([0; 128]),
                offset: AtomicUsize::new(0),
            },
        };
        let bump = &holder.bump;
        let base = bump.heap.get().cast::<u8>();
        let layout = Layout::from_size_align(16, 64).unwrap();
        assert!(base.align_offset(layout.align()) != 0);
        let allocated = unsafe { bump.alloc(layout) };
        assert!(!allocated.is_null());
        assert!(allocated.align_offset(layout.align()) == 0);
        assert_eq!(
            allocated.addr(),
            base.addr() + base.align_offset(layout.align())
        );
        assert!(unsafe { bump.alloc(layout) }.is_null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The creator of `signed-demo.wasm.txt`: componentize's test seed `[7; 32]`.
    const FIXTURE_DID: &str = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z";
    const FIXTURE_HEX: &str = include_str!("../signed-demo.wasm.txt");

    fn fixture() -> Vec<u8> {
        let text = FIXTURE_HEX.trim().as_bytes();
        text.chunks(2)
            .map(|pair| u8::from_str_radix(core::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn refused(wasm: &[u8], words: &str) {
        let error = guest_verify_signed_wasm(wasm, &[], &[FIXTURE_DID]).unwrap_err();
        assert_eq!(error.to_string(), words);
    }

    #[test]
    fn guest_verifies_a_componentize_signed_module_and_refuses_one_changed_byte() {
        let wasm = fixture();
        let verified = guest_verify_signed_wasm(&wasm, &[], &[FIXTURE_DID]).unwrap();
        assert_eq!(verified.name, "demo");
        assert_eq!(verified.creator_did, FIXTURE_DID);

        let mut module = wasm.clone();
        module[7] ^= 0x01;
        refused(&module, "module hash mismatch");

        let marker = b"\"name\":\"demo\"";
        let at = wasm
            .windows(marker.len())
            .position(|window| window == marker)
            .unwrap();
        let mut record = wasm.clone();
        record[at + marker.len() - 2] = b'p';
        refused(&record, "bad signature");

        let pinned = [ModuleDependency {
            name: "left",
            bytes: b"left-bytes",
        }];
        let error = guest_verify_signed_wasm(&wasm, &pinned, &[FIXTURE_DID]).unwrap_err();
        assert_eq!(error.to_string(), "dependency list mismatch");
        refused(&wasm[..8], "missing module record section");
    }

    #[test]
    fn guest_export_returns_codes_from_the_shared_verifier() {
        let wasm = fixture();
        let call = |wasm: &[u8], did: &[u8]| unsafe {
            elastos_module_record_guest_verify(wasm.as_ptr(), wasm.len(), did.as_ptr(), did.len())
        };
        assert_eq!(call(&wasm, FIXTURE_DID.as_bytes()), 0);
        let mut module = wasm.clone();
        module[7] ^= 0x01;
        assert_eq!(
            call(&module, FIXTURE_DID.as_bytes()),
            error_code(ModuleRecordError::ModuleHashMismatch)
        );
        assert_eq!(
            call(&wasm, b"did:key:not-a-key"),
            error_code(ModuleRecordError::NoncanonicalTrustedCreator)
        );
        assert_eq!(
            call(&wasm, b""),
            error_code(ModuleRecordError::BlankTrustedCreator)
        );
        assert_eq!(
            call(b"not wasm", FIXTURE_DID.as_bytes()),
            error_code(ModuleRecordError::NotWasm)
        );
    }
}
