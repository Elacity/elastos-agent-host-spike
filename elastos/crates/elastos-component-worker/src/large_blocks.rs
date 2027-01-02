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

/// Memory for a process that only compiles and then ends. Each thread keeps
/// the blocks it frees for its next ones, so the threads seldom wait for each
/// other or ask the system for more.
mod kept {
    use std::alloc::Layout;
    use std::cell::Cell;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// The addresses set aside at once, when the rooms before are full. Pages are
    /// only taken as they are used.
    pub(super) const ROOM: usize = 32 << 20;
    /// Beyond so many rooms the allocators from before answer.
    pub(super) const ROOMS: usize = 32;
    /// What a thread takes at once.
    pub(super) const PIECE: usize = 2 << 20;
    /// The largest block kept here.
    const MOST: usize = 1 << 20;
    /// Two sizes for each doubling, from 16 bytes to MOST.
    const SIZES: usize = 34;

    static ON: AtomicBool = AtomicBool::new(false);
    /// Where each room starts. A room that is not there yet starts at 0.
    static STARTS: [AtomicUsize; ROOMS] = [const { AtomicUsize::new(0) }; ROOMS];
    /// The pieces given to threads. It never goes beyond what the rooms hold.
    pub(super) static USED: AtomicUsize = AtomicUsize::new(0);

    struct Thread {
        free: [Cell<*mut u8>; SIZES],
        at: Cell<usize>,
        end: Cell<usize>,
    }

    thread_local! {
        static HERE: Thread = const {
            Thread {
                free: [const { Cell::new(null_mut()) }; SIZES],
                at: Cell::new(0),
                end: Cell::new(0),
            }
        };
    }

    pub(super) fn begin() {
        ON.store(true, Ordering::Release);
    }

    pub(super) fn on() -> bool {
        ON.load(Ordering::Acquire)
    }

    pub(super) fn owns(block: *mut u8) -> bool {
        // Whoever holds a block also sees the room that it came from.
        let rooms = USED.load(Ordering::Relaxed).div_ceil(ROOM / PIECE);
        STARTS[..rooms].iter().any(|start| {
            let start = start.load(Ordering::Relaxed);
            start != 0 && (block as usize).wrapping_sub(start) < ROOM
        })
    }

    /// Where the room starts, or 0 when the system has no addresses for it.
    fn room(place: &AtomicUsize) -> usize {
        let start = place.load(Ordering::Acquire);
        if start != 0 {
            return start;
        }
        // SAFETY: a new private mapping at an address the system picks.
        let room = unsafe {
            libc::mmap(
                null_mut(),
                ROOM,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if room == libc::MAP_FAILED {
            return 0;
        }
        match place.compare_exchange(0, room as usize, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => room as usize,
            Err(theirs) => {
                // SAFETY: another thread was first, and nobody has seen this room.
                unsafe { libc::munmap(room, ROOM) };
                theirs
            }
        }
    }

    /// The size class of a layout and the bytes of that class.
    pub(super) fn class(layout: Layout) -> Option<(usize, usize)> {
        let wanted = layout.size().max(layout.align()).max(16);
        if wanted > MOST {
            return None;
        }
        let half = 1usize << ((wanted - 1).ilog2() - 1);
        let bytes = wanted.next_multiple_of(half);
        let index = (half.trailing_zeros() as usize - 2) * 2 + (bytes / half - 3);
        Some((index, bytes))
    }

    /// A piece that nobody else gets, or 0 when there is none.
    pub(super) fn take() -> usize {
        let next = |used| (used < ROOMS * (ROOM / PIECE)).then_some(used + 1);
        let Ok(piece) = USED.fetch_update(Ordering::Relaxed, Ordering::Relaxed, next) else {
            return 0;
        };
        match room(&STARTS[piece / (ROOM / PIECE)]) {
            0 => 0,
            start => start + piece % (ROOM / PIECE) * PIECE,
        }
    }

    pub(super) fn alloc(layout: Layout) -> *mut u8 {
        let Some((index, bytes)) = class(layout) else {
            return null_mut();
        };
        let align = layout.align().max(16);
        HERE.with(|here| {
            let free = here.free[index].get();
            if !free.is_null() && (free as usize).is_multiple_of(align) {
                // SAFETY: a free block holds the address of the next one.
                here.free[index].set(unsafe { free.cast::<*mut u8>().read() });
                return free;
            }
            let mut at = here.at.get().next_multiple_of(align);
            if at + bytes > here.end.get() {
                let piece = take();
                if piece == 0 {
                    return null_mut();
                }
                here.end.set(piece + PIECE);
                at = piece.next_multiple_of(align);
                if at + bytes > here.end.get() {
                    here.at.set(piece);
                    return null_mut();
                }
            }
            here.at.set(at + bytes);
            at as *mut u8
        })
    }

    /// # Safety
    /// `block` came from `alloc` with `layout` and is given up.
    pub(super) unsafe fn dealloc(block: *mut u8, layout: Layout) {
        if let Some((index, _)) = class(layout) {
            HERE.with(|here| {
                // SAFETY: every block holds at least 16 bytes and is aligned to 16.
                unsafe { block.cast::<*mut u8>().write(here.free[index].get()) };
                here.free[index].set(block);
            });
        }
    }
}

/// From now on this process keeps freed blocks for its own threads.
pub fn keep_for_compiling() {
    kept::begin();
}

/// Whether a new block lies in the memory that a compiling process keeps.
#[cfg(test)]
pub fn keeps() -> bool {
    let mut bytes = Vec::<u8>::with_capacity(64);
    kept::owns(bytes.as_mut_ptr())
}

// SAFETY: a block inside `kept` is one that `kept` handed out. A block that
// `mapped` accepts is a private mapping of its own, at least `size` long and
// page aligned, so no other block overlaps it. Every other block is the system
// allocator's, with its own guarantees. Nothing here panics or allocates.
unsafe impl GlobalAlloc for LargeBlocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if kept::on() {
            let block = kept::alloc(layout);
            if !block.is_null() {
                return block;
            }
        }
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
        if kept::on() {
            let block = kept::alloc(layout);
            if !block.is_null() {
                // SAFETY: `block` holds `layout.size()` bytes.
                unsafe { block.write_bytes(0, layout.size()) };
                return block;
            }
        }
        if mapped(layout) {
            // SAFETY: as in `alloc`. The system hands out a new mapping zeroed.
            let block = unsafe { self.alloc(layout) };
            if kept::owns(block) {
                // SAFETY: `block` holds `layout.size()` bytes.
                unsafe { block.write_bytes(0, layout.size()) };
            }
            block
        } else {
            // SAFETY: the caller's promises about `layout` are passed on.
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if kept::owns(block) {
            // SAFETY: `kept` handed out this block with this layout.
            unsafe { kept::dealloc(block, layout) };
            return;
        }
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
        if kept::owns(block) {
            if kept::class(layout) == kept::class(new) {
                return block;
            }
        } else if !mapped(layout) && !mapped(new) && !kept::on() {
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
    use elastos_common::test_fixtures::alone;
    use std::alloc::{alloc, alloc_zeroed, dealloc, realloc};

    fn filled(size: usize) -> Vec<u8> {
        (0..size).map(|at| at as u8).collect()
    }

    /// The tests of a worker that runs an app hold only while nothing is kept.
    fn nothing_was_kept() {
        assert!(!kept::on(), "another test began to keep blocks here");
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
        nothing_was_kept();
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
        nothing_was_kept();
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
        nothing_was_kept();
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
    fn each_kept_size_holds_what_was_asked_for() {
        let layout = |size, align| Layout::from_size_align(size, align).unwrap();
        assert_eq!(kept::class(layout(1, 1)), Some((1, 16)));
        assert_eq!(kept::class(layout(17, 8)), Some((2, 24)));
        assert_eq!(kept::class(layout(25, 8)), Some((3, 32)));
        assert_eq!(kept::class(layout(8, 64)), Some((5, 64)));
        assert_eq!(kept::class(layout(1 << 20, 8)), Some((33, 1 << 20)));
        assert_eq!(kept::class(layout((1 << 20) + 1, 8)), None);
        let mut classes = std::collections::BTreeMap::new();
        for size in (1..=1 << 20).step_by(7) {
            let (index, bytes) = kept::class(layout(size, 8)).unwrap();
            assert!(bytes >= size && index < 34, "{size}");
            assert_eq!(*classes.entry(index).or_insert(bytes), bytes, "{size}");
        }
    }

    #[test]
    fn a_compiling_process_keeps_its_freed_blocks() {
        // Keeping lasts for the life of a process, so this runs in one of its own.
        if !alone(module_path!(), "a_compiling_process_keeps_its_freed_blocks") {
            return;
        }
        let before = filled(100);
        keep_for_compiling();
        let layout = Layout::from_size_align(300, 8).unwrap();
        // SAFETY: each block is used within its layout and freed once.
        unsafe {
            let first = alloc(layout);
            assert!(kept::owns(first));
            first.write_bytes(0xff, 300);
            dealloc(first, layout);
            let again = alloc_zeroed(layout);
            assert_eq!(again, first, "the freed block was not used again");
            assert!((0..300).all(|at| *again.add(at) == 0));
            let grown = realloc(again, layout, 310);
            assert_eq!(grown, again);
            let moved = realloc(grown, Layout::from_size_align(310, 8).unwrap(), 5000);
            assert!(kept::owns(moved));
            dealloc(moved, Layout::from_size_align(5000, 8).unwrap());

            let aligned = Layout::from_size_align(100, 4096).unwrap();
            let block = alloc(aligned);
            assert_eq!(block as usize % 4096, 0);
            dealloc(block, aligned);

            let huge = Layout::from_size_align(3 << 20, 8).unwrap();
            let block = alloc_zeroed(huge);
            assert!(!kept::owns(block) && *block == 0);
            dealloc(block, huge);
        }
        let mut before = before;
        before.extend(filled(1000));
        assert_eq!(before[..100], filled(100));
        assert!(kept::owns(before.as_mut_ptr()));
    }

    #[test]
    fn a_compiling_process_takes_addresses_only_as_it_needs_them() {
        if !alone(
            module_path!(),
            "a_compiling_process_takes_addresses_only_as_it_needs_them",
        ) {
            return;
        }
        // So little is left that one large room at the start would take it all.
        #[cfg(target_os = "linux")]
        {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let size = status.lines().find_map(|line| line.strip_prefix("VmSize:"));
            let size = size.unwrap().trim().trim_end_matches(" kB");
            let most = (size.parse::<u64>().unwrap() << 10) + (1 << 30) + (2 << 20);
            let limit = libc::rlimit {
                rlim_cur: most,
                rlim_max: most,
            };
            // SAFETY: `limit` is a valid record, and this process is the test's own.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) }, 0);
        }
        keep_for_compiling();
        assert!(keeps());
        let huge = filled(3 << 20);
        assert_eq!(huge, filled(3 << 20));
        let in_one_room = kept::ROOM / kept::PIECE;
        assert!((1..=in_one_room).contains(&kept::USED.load(std::sync::atomic::Ordering::Relaxed)));
    }

    #[test]
    fn no_piece_is_given_twice_and_the_old_allocators_answer_after_the_last() {
        if !alone(
            module_path!(),
            "no_piece_is_given_twice_and_the_old_allocators_answer_after_the_last",
        ) {
            return;
        }
        keep_for_compiling();
        assert!(keeps());
        let all = kept::ROOMS * (kept::ROOM / kept::PIECE);
        let takers = || (0..all / 2).map(|_| kept::take()).collect::<Vec<_>>();
        let mut pieces = std::thread::scope(|scope| {
            let threads = [(); 4].map(|_| scope.spawn(takers));
            threads.map(|thread| thread.join().unwrap()).concat()
        });
        pieces.retain(|piece| *piece != 0);
        assert!(pieces.iter().all(|piece| kept::owns(*piece as *mut u8)));
        pieces.sort_unstable();
        let apart = |two: &[usize]| two[1] - two[0] >= kept::PIECE;
        assert!(pieces.windows(2).all(apart), "a piece was given twice");
        assert!(pieces.len() > all / 2 && pieces.len() < all);
        assert_eq!(kept::take(), 0);
        assert_eq!(kept::USED.load(std::sync::atomic::Ordering::Relaxed), all);

        // This thread uses up the piece that it had. Then others answer.
        let mut blocks: Vec<Vec<u8>> = (0..64).map(|_| filled(100 << 10)).collect();
        assert!(!kept::owns(blocks[63].as_mut_ptr()));
        assert!(blocks.iter().all(|block| *block == filled(100 << 10)));
        blocks.truncate(1);
        assert_eq!(blocks[0], filled(100 << 10));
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
        nothing_was_kept();
    }
}
