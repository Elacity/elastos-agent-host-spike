//! Gives back memory that a resting process of Home no longer needs.
//!
//! A start touches much of the program's own code and frees much of what it
//! asked for. Linux keeps those pages of the program in the process, and the
//! system's allocator keeps freed memory for later. When this process has been
//! quiet for a moment, both go back to the system. The code comes back from
//! the program's file when it runs again.
//!
//! This is for Linux. On a Mac the allocator gives nothing back when it is asked
//! (seen on macOS 27.2), and the program's own code does not count there.

use std::sync::OnceLock;
use std::time::Duration;

/// How often this process looks at how much work it did.
const LOOK: Duration = Duration::from_secs(1);
/// A look in which the process worked at most this long is a quiet one.
const QUIET: Duration = Duration::from_millis(40);
/// So many quiet looks in a row make a rest.
const REST: u32 = 2;
/// After a rest, this much work has to be done before the next one counts.
const AGAIN: Duration = Duration::from_millis(100);

/// Whether the thread that watches could start.
static WATCHING: OnceLock<bool> = OnceLock::new();

/// From now on this process gives memory back whenever it comes to rest.
pub fn watch() {
    WATCHING.get_or_init(|| {
        std::thread::Builder::new()
            .name("rest".into())
            .stack_size(256 * 1024)
            .spawn(follow)
            .is_ok()
    });
}

/// Whether this process gives memory back when it rests.
#[cfg(test)]
pub(crate) fn watching() -> bool {
    WATCHING.get() == Some(&true)
}

fn follow() {
    let Some(mut before) = system::worked() else {
        return;
    };
    let mut rest = Rest::default();
    loop {
        std::thread::sleep(LOOK);
        let Some(now) = system::worked() else {
            return;
        };
        if rest.look(now.saturating_sub(before)) {
            system::give_back();
        }
        before = system::worked().unwrap_or(now);
    }
}

/// What the looks at this process have shown.
#[derive(Default)]
struct Rest {
    quiet: u32,
    /// The work since the last rest, while the next one waits for enough of it.
    since: Option<Duration>,
}

impl Rest {
    /// Takes the work of one look and says whether to give memory back now.
    fn look(&mut self, work: Duration) -> bool {
        if let Some(since) = self.since {
            let since = since + work;
            self.since = (since < AGAIN).then_some(since);
            return false;
        }
        if work > QUIET {
            self.quiet = 0;
            return false;
        }
        self.quiet += 1;
        if self.quiet < REST {
            return false;
        }
        self.quiet = 0;
        self.since = Some(Duration::ZERO);
        true
    }
}

mod system {
    use std::ffi::{c_int, c_void};
    use std::time::Duration;

    /// The processor time of this process so far.
    pub(super) fn worked() -> Option<Duration> {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        // A program's name can hold spaces and parentheses.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
        let user: u64 = fields.next()?.parse().ok()?;
        let kernel: u64 = fields.next()?.parse().ok()?;
        // SAFETY: sysconf takes a plain number.
        let ticks = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
        Some(Duration::from_millis((user + kernel) * 1000 / ticks.max(1)))
    }

    pub(super) fn give_back() {
        #[cfg(target_env = "gnu")]
        // SAFETY: malloc_trim takes a plain number.
        unsafe {
            libc::malloc_trim(0);
        }
        for (start, length) in program() {
            // SAFETY: `program` names only whole pages of this program's own
            // file that were never writable, so the system reads the same
            // bytes from the file again.
            unsafe { libc::madvise(start as *mut c_void, length, libc::MADV_DONTNEED) };
        }
    }

    /// The parts of this program that are its file as it is: code and constants.
    pub(super) fn program() -> Vec<(usize, usize)> {
        let mut found: Vec<(usize, usize)> = Vec::new();
        // SAFETY: `collect` gets the pointer to `found`, which lives through the call.
        unsafe { libc::dl_iterate_phdr(Some(collect), (&raw mut found).cast()) };
        found
    }

    unsafe extern "C" fn collect(
        info: *mut libc::dl_phdr_info,
        _: libc::size_t,
        data: *mut c_void,
    ) -> c_int {
        // SAFETY: the system gives a valid record, and `data` is `found`.
        let (info, found) = unsafe { (&*info, &mut *data.cast::<Vec<(usize, usize)>>()) };
        if info.dlpi_phdr.is_null() {
            return 0;
        }
        // SAFETY: the record holds `dlpi_phnum` headers at `dlpi_phdr`.
        let headers =
            unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
        // The base is a difference, so for some programs the sum wraps around.
        let place = |address| (info.dlpi_addr as usize).wrapping_add(address as usize);
        let here = program as fn() -> Vec<(usize, usize)> as usize;
        let own = headers.iter().any(|header| {
            header.p_type == libc::PT_LOAD
                && here.wrapping_sub(place(header.p_vaddr)) < header.p_memsz as usize
        });
        if !own {
            return 0;
        }
        // SAFETY: sysconf takes a plain number.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        for header in headers {
            if header.p_type == libc::PT_LOAD
                && header.p_flags & libc::PF_W == 0
                && header.p_filesz == header.p_memsz
            {
                let place = place(header.p_vaddr);
                let start = place.next_multiple_of(page);
                let end = (place + header.p_filesz as usize) / page * page;
                if end > start {
                    found.push((start, end - start));
                }
            }
        }
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_goes_back_once_after_work_and_a_quiet_moment() {
        let ms = Duration::from_millis;
        let mut rest = Rest::default();
        let looks = [500, 0, 300, 10, 10, 0, 0, 0, 60, 0, 0, 50, 0, 0, 0];
        let given: Vec<bool> = looks.iter().map(|work| rest.look(ms(*work))).collect();
        let at: Vec<usize> = (0..looks.len()).filter(|at| given[*at]).collect();
        assert_eq!(at, [4, 13]);
    }

    #[test]
    fn the_work_of_this_process_is_read() {
        let before = system::worked().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while system::worked().unwrap() <= before {
            assert!(std::time::Instant::now() < end, "no work was seen");
            std::hint::black_box((0..100_000u64).sum::<u64>());
        }
    }

    #[test]
    fn only_the_unchanging_parts_of_the_program_go_back() {
        use std::os::unix::fs::FileExt as _;
        static CONSTANT: [u8; 1 << 20] = [7; 1 << 20];
        static CHANGING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
        CHANGING.store(9, std::sync::atomic::Ordering::Relaxed);
        let parts = system::program();
        let inside = |at: usize| {
            parts
                .iter()
                .any(|(start, length)| (*start..start + length).contains(&at))
        };
        let constant = std::hint::black_box(&CONSTANT).as_ptr() as usize + (1 << 19);
        assert!(
            inside(constant),
            "the constants of the program are not named"
        );
        assert!(
            !inside(CHANGING.as_ptr() as usize),
            "a changing part is named"
        );

        // SAFETY: sysconf takes a plain number.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        let pages = std::fs::File::open("/proc/self/pagemap").unwrap();
        let resident = || {
            let mut entry = [0; 8];
            pages
                .read_exact_at(&mut entry, (constant / page * 8) as u64)
                .unwrap();
            u64::from_ne_bytes(entry) >> 63 == 1
        };
        // SAFETY: `constant` is an address inside CONSTANT.
        let read = || unsafe { (constant as *const u8).read_volatile() };
        assert_eq!(read(), 7);
        assert!(resident(), "the page that was read is not there");
        system::give_back();
        assert!(!resident(), "the page of the program stayed");
        assert_eq!(CHANGING.load(std::sync::atomic::Ordering::Relaxed), 9);
        assert_eq!(read(), 7);
    }

    /// The memory in MiB that `/proc/self/status` names so.
    fn held(name: &str) -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let size = line.unwrap().trim_start_matches(':').trim();
        size.trim_end_matches(" kB").parse::<u64>().unwrap() >> 10
    }

    /// The whole way: from the start of the watch to what the system sees.
    #[test]
    fn a_process_that_is_watched_holds_less_once_it_rests() {
        // The other tests of this process never let it rest.
        if !elastos_common::test_fixtures::alone(
            module_path!(),
            "a_process_that_is_watched_holds_less_once_it_rests",
        ) {
            return;
        }
        // As a start does, this touches much of the program, up to 64 MiB of it.
        let pages = system::program()
            .into_iter()
            .flat_map(|(start, length)| (start..start + length).step_by(4096))
            .take(16 << 10);
        for page in pages {
            // SAFETY: `program` names mapped parts of this program that anybody can read.
            std::hint::black_box(unsafe { (page as *const u8).read_volatile() });
        }
        // Every 64th block stays in use, so the freed ones lie between them.
        let mut blocks: Vec<Vec<u8>> = (0..64 << 10).map(|_| vec![7; 1000]).collect();
        let mut place = 0;
        blocks.retain(|_| {
            place += 1;
            place % 64 == 0
        });
        let (freed, code) = (held("RssAnon"), held("RssFile"));
        assert!(freed >= 48, "the allocator kept only {freed} MiB");
        assert!(code >= 16, "only {code} MiB of the program are there");

        assert!(!watching());
        watch();
        assert!(watching(), "the watch did not start");
        let given = || {
            // Only the GNU allocator gives freed memory back when asked.
            let freed_too = cfg!(not(target_env = "gnu")) || held("RssAnon") + 32 <= freed;
            freed_too && held("RssFile") <= code / 2
        };
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while !given() {
            let (freed, code) = (held("RssAnon"), held("RssFile"));
            let now = std::time::Instant::now();
            assert!(now < end, "at rest {freed} and {code} MiB are still held");
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(blocks
            .iter()
            .all(|block| block.iter().all(|byte| *byte == 7)));
    }
}
