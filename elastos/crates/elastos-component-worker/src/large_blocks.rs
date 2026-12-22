//! Large blocks go back to the system the moment they are freed.
//!
//! Compiling an app needs far more memory than running it. The system's own
//! allocators keep what the compiler freed, so the worker held it for as long
//! as the app ran: 28 MiB on a Mac with Documents, of which 9 were in use.
use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::null_mut;

/// From this size a block has pages of its own. Smaller ones stay with the
/// system's allocator, which is faster for them.
const LARGE: usize = 16 * 1024;
/// Every supported system maps memory at least this aligned.
const PAGE: usize = 4096;

pub struct LargeBlocks;

/// The one rule that says who owns a block. It reads only the layout, and a
/// caller frees a block with the layout it was allocated with, so the two
/// owners never see each other's blocks.
fn mapped(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

// SAFETY: a block that `mapped` accepts is a private mapping of its own, at
// least `size` long and page aligned, so no other block overlaps it. Every
// other block is the system allocator's, with its own guarantees. Nothing here
// panics or allocates.
unsafe impl GlobalAlloc for LargeBlocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !mapped(layout) {
            // SAFETY: the caller's promises about `layout` are passed on.
            return unsafe { System.alloc(layout) };
        }
        // SAFETY: a new private mapping, at an address the system picks,
        // touches no memory in use. The size is not zero.
        let block = unsafe {
            libc::mmap(
                null_mut(),
                layout.size(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if block == libc::MAP_FAILED {
            null_mut()
        } else {
            block.cast()
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if mapped(layout) {
            // SAFETY: as in `alloc`. The system hands out a new mapping zeroed.
            unsafe { self.alloc(layout) }
        } else {
            // SAFETY: the caller's promises about `layout` are passed on.
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if mapped(layout) {
            // SAFETY: `alloc` mapped exactly this block with this size, and the
            // caller gives it up. Both calls round the size up to whole pages.
            unsafe { libc::munmap(block.cast(), layout.size()) };
        } else {
            // SAFETY: `mapped` refused this layout in `alloc` as well, so the
            // block is the system allocator's.
            unsafe { System.dealloc(block, layout) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller promises that `size`, rounded up to the
        // alignment, does not overflow.
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !mapped(layout) && !mapped(new) {
            // SAFETY: the system allocator owns the block before and after.
            return unsafe { System.realloc(block, layout, size) };
        }
        // SAFETY: `new` is a valid layout of the size the caller asked for.
        let moved = unsafe { self.alloc(new) };
        if !moved.is_null() {
            // SAFETY: both blocks hold at least this many bytes and are two
            // different live blocks. The old one is freed once, by its owner.
            unsafe {
                std::ptr::copy_nonoverlapping(block, moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    // These tests run on the allocator itself: it is this program's own.
    use super::*;
    use std::alloc::{alloc, alloc_zeroed, dealloc, realloc};

    fn filled(size: usize) -> Vec<u8> {
        (0..size).map(|at| at as u8).collect()
    }

    #[test]
    fn a_block_keeps_its_bytes_while_it_grows_and_shrinks_across_the_limit() {
        for align in [1, 64, PAGE, 4 * PAGE] {
            let layout = |size| Layout::from_size_align(size, align).unwrap();
            let steps = [
                1,
                LARGE - 1,
                LARGE,
                LARGE + 1,
                40 * LARGE,
                LARGE,
                LARGE - 1,
                64,
                3 * LARGE,
            ];
            unsafe {
                let mut size = 1;
                let mut block = alloc(layout(size));
                *block = 0;
                for next in steps {
                    block = realloc(block, layout(size), next);
                    assert!(!block.is_null());
                    assert_eq!(block as usize % align, 0, "{align} {next}");
                    for at in 0..size.min(next) {
                        assert_eq!(*block.add(at), at as u8, "{align} {size} {next}");
                    }
                    for at in 0..next {
                        *block.add(at) = at as u8;
                    }
                    size = next;
                }
                dealloc(block, layout(size));
            }
        }
    }

    #[test]
    fn a_block_with_a_large_alignment_gets_it() {
        for align in [PAGE, 2 * PAGE, 64 * 1024, 1 << 20] {
            let layout = Layout::from_size_align(2 * LARGE, align).unwrap();
            assert_eq!(mapped(layout), align == PAGE);
            unsafe {
                let block = alloc(layout);
                assert!(!block.is_null());
                assert_eq!(block as usize % align, 0);
                block.write_bytes(7, layout.size());
                dealloc(block, layout);
            }
        }
    }

    #[test]
    fn zeroed_blocks_are_zero_after_reuse() {
        for size in [LARGE / 2, LARGE, 5 * LARGE] {
            let layout = Layout::from_size_align(size, 8).unwrap();
            for _ in 0..50 {
                unsafe {
                    let block = alloc_zeroed(layout);
                    assert!((0..size).all(|at| *block.add(at) == 0), "{size}");
                    block.write_bytes(0xff, size);
                    dealloc(block, layout);
                }
            }
        }
    }

    #[test]
    fn a_vector_may_shrink_to_nothing_and_grow_again() {
        let mut bytes = filled(3 * LARGE);
        bytes.clear();
        bytes.shrink_to_fit();
        assert_eq!(bytes.capacity(), 0);
        assert!(Vec::<[u8; 0]>::with_capacity(LARGE).is_empty());
        bytes.extend(filled(2 * LARGE));
        assert_eq!(bytes, filled(2 * LARGE));
    }

    #[test]
    fn a_size_nobody_can_map_is_an_error_and_not_a_crash() {
        let mut bytes = Vec::<u8>::new();
        assert!(bytes.try_reserve_exact(isize::MAX as usize - PAGE).is_err());
        bytes.push(1);
        assert_eq!(bytes, [1]);
    }

    #[test]
    fn threads_free_each_others_blocks() {
        let (send, receive) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::scope(|scope| {
            for seed in 0..8usize {
                let send = send.clone();
                scope.spawn(move || {
                    for round in 0..400 {
                        let size = (seed * 7919 + round * 911) % (4 * LARGE) + 1;
                        send.send(filled(size)).unwrap();
                    }
                });
            }
            drop(send);
            for bytes in receive {
                assert_eq!(bytes, filled(bytes.len()));
            }
        });
    }
}
