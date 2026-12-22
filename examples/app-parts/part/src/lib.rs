//! The part: a core module with no imports. Its app sends it bytes and gets
//! bytes back. It has no files, no clock and no access to Home.
//!
//! A part exports `memory`, `alloc(len) -> pointer` and
//! `run(pointer, len) -> (pointer << 32) | len`. Each call runs in fresh memory.
#![cfg_attr(target_arch = "wasm32", no_std)]

const PREFIX: &[u8] = b"The part read: ";
const ROOM: usize = 4096;

struct Buffers(core::cell::UnsafeCell<[u8; ROOM * 2]>);
// A part runs one call on one thread.
unsafe impl Sync for Buffers {}
static BUFFERS: Buffers = Buffers(core::cell::UnsafeCell::new([0; ROOM * 2]));

/// Where the Runtime writes the input. Too long an input ends this call.
#[no_mangle]
pub extern "C" fn alloc(len: u32) -> u32 {
    assert!(len as usize <= ROOM - PREFIX.len());
    BUFFERS.0.get() as u32
}

#[no_mangle]
pub extern "C" fn run(_input: u32, len: u32) -> u64 {
    // SAFETY: the Runtime makes one call at a time and `alloc` bounded `len`.
    let (input, output) = unsafe { &mut *BUFFERS.0.get() }.split_at_mut(ROOM);
    let end = PREFIX.len() + len as usize;
    output[..PREFIX.len()].copy_from_slice(PREFIX);
    output[PREFIX.len()..end].copy_from_slice(&input[..len as usize]);
    (output.as_ptr() as u64) << 32 | end as u64
}

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn stop(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}
