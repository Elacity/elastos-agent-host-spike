//! One kept SHA-256 per program file, so an app launch does not read Home's
//! own program (over 100 MB) again each time it checks the signed release.
//!
//! What this keeps is a file's hash, never a verdict. Every caller still
//! compares it with the signed release it has just read and verified.
//!
//! A kept hash answers only for an open file whose device, inode, size, mode,
//! owner, modified time and status-change time are all what they were when the
//! bytes were read. A program cannot set the status-change time, so writing,
//! replacing or re-permitting the file, or restoring its modified time, makes
//! the next check read every byte again.
//!
//! The gap, in plain words: a program of the same user that already has the
//! file mapped for writing could change bytes before those times move. Home may
//! then briefly report "installation matches" for its own program. The changed
//! bytes are still refused at every start: `VerifiedExecutable::prepare` hashes
//! the bytes it is about to run and never reads what is kept here.
//!
//! Setup, update, Undo and repair do not use this. The first check in every
//! process reads the whole file, and nothing is written to disk.

use std::fs::File;
use std::io::{Read, Seek};
use std::os::unix::fs::MetadataExt;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// A change this recent could share a clock tick with one still to come.
const SETTLED: Duration = Duration::from_secs(2);
/// The installed program and the copy that is running.
const KEPT: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    owner: u32,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileState {
    fn of(file: &File) -> std::io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            mode: meta.mode(),
            owner: meta.uid(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    /// Whether a later write must show in these values. A missing value, a
    /// status-change time without a fraction (a file system that counts whole
    /// seconds), and one that is recent or ahead of the clock all say no. A
    /// whole modified time says nothing: archives and copies set it that way.
    fn shows_every_change(&self, now: SystemTime) -> bool {
        let known = self.device != 0
            && self.inode != 0
            && self.size != 0
            && self.modified.0 > 0
            && self.changed.0 > 0;
        let fine = self.changed.1 > 0;
        let changed = SystemTime::UNIX_EPOCH
            + Duration::new(self.changed.0.max(0) as u64, self.changed.1.max(0) as u32);
        known && fine && now.duration_since(changed).is_ok_and(|age| age >= SETTLED)
    }
}

/// Only file systems of this machine that keep a fine status-change time. A
/// shared or unknown one may report old values, so its files are always read.
#[cfg(target_os = "linux")]
fn keeps_change_times(file: &File) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the file owns the descriptor and the buffer is the call's type.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: fstatfs returned success, so the record is filled.
    let kind = unsafe { stat.assume_init() }.f_type as u32;
    // ext4, XFS, Btrfs, F2FS and tmpfs, by linux/magic.h.
    [0xef53, 0x5846_5342, 0x9123_683e, 0xf2f5_2010, 0x0102_1994].contains(&kind)
}

#[cfg(target_os = "macos")]
fn keeps_change_times(file: &File) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the file owns the descriptor and the buffer is the call's type.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: fstatfs returned success, so the record is filled.
    let stat = unsafe { stat.assume_init() };
    let name: Vec<u8> = stat
        .f_fstypename
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    name == b"apfs"
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn keeps_change_times(_file: &File) -> bool {
    false
}

struct Kept(Vec<(FileState, String)>);

#[cfg(test)]
use tests::with_programs;

/// One per process.
#[cfg(not(test))]
fn with_programs<R>(run: impl FnOnce(&Mutex<Kept>) -> R) -> R {
    static PROGRAMS: Mutex<Kept> = Mutex::new(Kept(Vec::new()));
    run(&PROGRAMS)
}

/// The SHA-256 and size of an open program file, for launch checks only.
pub(crate) fn launch_digest(file: &mut File) -> anyhow::Result<(String, u64)> {
    #[cfg(not(test))]
    let trusted = keeps_change_times(file);
    #[cfg(test)]
    let trusted = tests::trusted(file);
    with_programs(|kept| digest_with(kept, file, SystemTime::now(), trusted))
}

fn digest_with(
    kept: &Mutex<Kept>,
    file: &mut File,
    now: SystemTime,
    trusted: bool,
) -> anyhow::Result<(String, u64)> {
    let before = FileState::of(file)?;
    let reusable = trusted && before.shows_every_change(now);
    if reusable {
        let kept = kept.lock().unwrap_or_else(|err| err.into_inner());
        if let Some((_, sha256)) = kept.0.iter().find(|(state, _)| *state == before) {
            return Ok((sha256.clone(), before.size));
        }
    }
    let sha256 = read_all(file)?;
    anyhow::ensure!(
        FileState::of(file)? == before,
        "Installed artifact changed during admission"
    );
    let mut kept = kept.lock().unwrap_or_else(|err| err.into_inner());
    kept.0
        .retain(|(state, _)| (state.device, state.inode) != (before.device, before.inode));
    if reusable {
        kept.0.truncate(KEPT - 1);
        kept.0.insert(0, (before.clone(), sha256.clone()));
    }
    Ok((sha256, before.size))
}

fn read_all(file: &mut File) -> std::io::Result<String> {
    #[cfg(test)]
    tests::FULL_READS.with(|reads| reads.set(reads.get() + 1));
    file.rewind()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..count]);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    // Tests share a process, so each thread stands for one Home.
    thread_local! {
        pub(super) static FULL_READS: Cell<usize> = const { Cell::new(0) };
        static PROGRAMS: Mutex<Kept> = const { Mutex::new(Kept(Vec::new())) };
        static RELIED_ON: Cell<bool> = const { Cell::new(false) };
    }

    /// Take this thread's file system as one that keeps change times. A test
    /// machine may keep its temporary files on one that is not on the list.
    pub(crate) fn rely_on_this_file_system() -> impl Drop {
        struct Until;
        impl Drop for Until {
            fn drop(&mut self) {
                RELIED_ON.with(|relied| relied.set(false));
            }
        }
        RELIED_ON.with(|relied| relied.set(true));
        Until
    }

    pub(super) fn trusted(file: &File) -> bool {
        RELIED_ON.with(Cell::get) || keeps_change_times(file)
    }

    pub(super) fn with_programs<R>(run: impl FnOnce(&Mutex<Kept>) -> R) -> R {
        PROGRAMS.with(run)
    }

    /// How often this thread read a whole program file for a launch check.
    pub(crate) fn full_reads() -> usize {
        FULL_READS.with(Cell::get)
    }

    /// These proofs change files and look for it in their times. On a file
    /// system that counts whole seconds that shows nothing, for a test as for
    /// Home, so say what the machine lacks.
    pub(crate) fn needs_fine_times(path: &Path) {
        let state = FileState::of(&File::open(path).unwrap()).unwrap();
        assert!(
            state.changed.1 > 0,
            "this test needs temporary files on a file system with times finer than a second"
        );
    }

    /// Keep `sha256` for the file as it is now, whatever its bytes are.
    pub(crate) fn plant(path: &Path, sha256: &str) {
        let state = FileState::of(&File::open(path).unwrap()).unwrap();
        with_programs(|kept| {
            kept.lock().unwrap().0 = vec![(state, sha256.to_owned())];
        });
    }

    const FIRST: &[u8] = b"program bytes one";
    const SECOND: &[u8] = b"program bytes two";

    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    struct Program {
        folder: tempfile::TempDir,
        kept: Mutex<Kept>,
    }

    impl Program {
        /// A file whose first check was good and is kept.
        fn checked() -> Self {
            let program = Self {
                folder: tempfile::tempdir().unwrap(),
                kept: Mutex::new(Kept(Vec::new())),
            };
            std::fs::write(program.path(), FIRST).unwrap();
            needs_fine_times(&program.path());
            assert_eq!(program.check(true), (sha(FIRST), true));
            assert_eq!(program.check(true), (sha(FIRST), false), "kept");
            program
        }

        fn path(&self) -> std::path::PathBuf {
            self.folder.path().join("program")
        }

        /// The answer an hour from now, and whether every byte was read for it.
        fn check(&self, trusted: bool) -> (String, bool) {
            self.check_at(SystemTime::now() + Duration::from_secs(3600), trusted)
        }

        fn check_at(&self, now: SystemTime, trusted: bool) -> (String, bool) {
            let before = full_reads();
            let mut file = File::open(self.path()).unwrap();
            let (sha256, size) = digest_with(&self.kept, &mut file, now, trusted).unwrap();
            assert_eq!(size, FIRST.len() as u64);
            (sha256, full_reads() > before)
        }
    }

    #[test]
    fn a_changed_program_is_read_again_after_a_good_check() {
        // Same size, and the modified time put back.
        let program = Program::checked();
        let modified = std::fs::metadata(program.path()).unwrap().modified();
        std::fs::write(program.path(), SECOND).unwrap();
        let file = File::options().write(true).open(program.path()).unwrap();
        file.set_modified(modified.unwrap()).unwrap();
        assert_eq!(program.check(true), (sha(SECOND), true));

        // Another file moved into its place, with the first one's times.
        let program = Program::checked();
        let other = program.folder.path().join("other");
        std::fs::write(&other, SECOND).unwrap();
        let modified = std::fs::metadata(program.path()).unwrap().modified();
        let file = File::options().write(true).open(&other).unwrap();
        file.set_modified(modified.unwrap()).unwrap();
        std::fs::rename(other, program.path()).unwrap();
        assert_eq!(program.check(true), (sha(SECOND), true));

        // Opened to others.
        let program = Program::checked();
        let opened = std::fs::Permissions::from_mode(0o666);
        std::fs::set_permissions(program.path(), opened).unwrap();
        assert_eq!(program.check(true), (sha(FIRST), true));
    }

    /// The launch check's own reader of the running image, on this test program.
    #[test]
    fn the_running_image_is_read_once_and_named_by_its_real_hash() {
        use crate::running_executable::RunningExecutable;
        let _relied = rely_on_this_file_system();
        needs_fine_times(&std::env::current_exe().unwrap());
        let whole = RunningExecutable::current().unwrap().sha256;
        assert_eq!(RunningExecutable::launch_sha256().unwrap(), whole);
        let reads = full_reads();
        assert_eq!(RunningExecutable::launch_sha256().unwrap(), whole);
        assert_eq!(full_reads(), reads, "the kept hash answered");
    }

    #[test]
    fn a_file_system_that_is_not_on_the_list_is_not_relied_on() {
        #[cfg(target_os = "linux")]
        let unlisted = "/proc/self/status";
        #[cfg(not(target_os = "linux"))]
        let unlisted = "/dev/null";
        assert!(!keeps_change_times(&File::open(unlisted).unwrap()));
    }

    #[test]
    fn values_that_cannot_show_a_change_are_never_relied_on() {
        // An unknown or shared file system.
        let program = Program::checked();
        assert_eq!(program.check(false), (sha(FIRST), true));
        assert_eq!(program.check(true), (sha(FIRST), true), "nothing was kept");

        // A file that changed just now, or after the clock says.
        let program = Program::checked();
        std::fs::write(program.path(), SECOND).unwrap();
        for now in [
            SystemTime::now(),
            SystemTime::now() - Duration::from_secs(3600),
        ] {
            assert_eq!(program.check_at(now, true), (sha(SECOND), true));
            assert_eq!(program.check_at(now, true), (sha(SECOND), true));
        }

        let good = FileState {
            device: 1,
            inode: 2,
            size: 3,
            mode: 0o100_755,
            owner: 501,
            modified: (1_700_000_000, 5),
            changed: (1_700_000_000, 5),
        };
        let now = SystemTime::now();
        assert!(good.shows_every_change(now));
        for (what, state) in [
            (
                "no device",
                FileState {
                    device: 0,
                    ..good.clone()
                },
            ),
            (
                "no inode",
                FileState {
                    inode: 0,
                    ..good.clone()
                },
            ),
            (
                "no size",
                FileState {
                    size: 0,
                    ..good.clone()
                },
            ),
            (
                "no change time",
                FileState {
                    changed: (0, 0),
                    ..good.clone()
                },
            ),
            (
                "whole seconds",
                FileState {
                    changed: (1_700_000_000, 0),
                    ..good.clone()
                },
            ),
            (
                "no modified time",
                FileState {
                    modified: (0, 0),
                    ..good.clone()
                },
            ),
        ] {
            assert!(!state.shows_every_change(now), "{what}");
        }
        let restored = FileState {
            modified: (1_600_000_000, 0),
            ..good
        };
        assert!(
            restored.shows_every_change(now),
            "a program restored from an archive"
        );
    }
}
