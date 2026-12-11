//! Wasm test adapter. The fixture ABI is not a package or Runtime interface.

use alloc::{format, string::String, vec::Vec};
use elastos_module_record::load_signed_wasm_dependencies;

fn run(root: &[u8], trust: &str, helper: &[u8], mode: u32) -> String {
    let mut supplied = Vec::new();
    supplied.push((String::from("side"), b"side-v1".to_vec()));
    if mode != 1 {
        supplied.push((String::from("helper"), helper.to_vec()));
    }
    if mode == 4 {
        supplied.reverse();
    }
    if mode == 2 {
        supplied.push((String::from("spare"), b"extra".to_vec()));
    }
    if mode == 3 {
        supplied.push((String::from("helper"), helper.to_vec()));
    }
    match load_signed_wasm_dependencies(root, supplied, &[trust]) {
        Ok(verified) => match verified.get("helper") {
            Some(bytes) => use_helper(bytes),
            None => String::from("fixture has no helper pin"),
        },
        Err(error) => format!("refused: {error}"),
    }
}

fn use_helper(bytes: &[u8]) -> String {
    let marker: u32 = bytes.iter().map(|&byte| u32::from(byte)).sum();
    format!("ran helper: {marker}")
}

/// Run a fixture case and write its result into the caller's output buffer.
///
/// # Safety
///
/// Every input pointer must be readable for its length. The output pointer
/// must be writable for its capacity and must not overlap any input.
#[no_mangle]
pub unsafe extern "C" fn elastos_module_record_guest_load_fixture(
    root: *const u8,
    root_len: usize,
    trust: *const u8,
    trust_len: usize,
    helper: *const u8,
    helper_len: usize,
    mode: u32,
    output: *mut u8,
    capacity: usize,
) -> usize {
    let root = unsafe { core::slice::from_raw_parts(root, root_len) };
    let trust = unsafe { core::slice::from_raw_parts(trust, trust_len) };
    let helper = unsafe { core::slice::from_raw_parts(helper, helper_len) };
    let Ok(trust) = core::str::from_utf8(trust) else {
        return 0;
    };
    let result = run(root, trust, helper, mode);
    if result.len() > capacity {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(result.as_ptr(), output, result.len()) };
    result.len()
}
