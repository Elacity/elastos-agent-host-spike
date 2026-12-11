//! Bump allocator for the parser module.
//!
//! The host grows memory and writes the archive above the module's initial
//! pages before `parse`. The first allocation starts at that grown end, so
//! the bump never reuses the archive or the output region.

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PAGE: usize = 65_536;

static READY: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Bump;

#[global_allocator]
static ALLOC: Bump = Bump;

fn bump_next() -> usize {
    if READY.load(Ordering::Relaxed) {
        return NEXT.load(Ordering::Relaxed);
    }
    let base = core::arch::wasm32::memory_size(0).saturating_mul(PAGE);
    NEXT.store(base, Ordering::Relaxed);
    READY.store(true, Ordering::Relaxed);
    base
}

fn grow_to(end: usize) -> bool {
    let have = core::arch::wasm32::memory_size(0).saturating_mul(PAGE);
    if end <= have {
        return true;
    }
    let extra = end.saturating_sub(have).div_ceil(PAGE);
    let grown = core::arch::wasm32::memory_grow(0, extra);
    grown != usize::MAX
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    let mask = align.checked_sub(1)?;
    Some(value.checked_add(mask)? & !mask)
}

unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(1);
        let Some(start) = align_up(bump_next(), layout.align()) else {
            return core::ptr::null_mut();
        };
        let Some(end) = start.checked_add(size) else {
            return core::ptr::null_mut();
        };
        if !grow_to(end) {
            return core::ptr::null_mut();
        }
        NEXT.store(end, Ordering::Relaxed);
        start as *mut u8
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}
