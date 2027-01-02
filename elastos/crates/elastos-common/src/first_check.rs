//! The first check that macOS makes of a program file.
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long one question waits for its answer. A program of 100 MB takes about
/// a second, and eight of 540 MB at once took 5.4 s on a Mac with a load of 80.
const PATIENCE: Duration = Duration::from_secs(10);
/// A question is lost when the service crashes meanwhile, so it is asked again.
/// After the last one the start goes on as if nobody had asked, and the folder
/// of the program stays until every question has its answer.
const QUESTIONS: usize = 3;

/// What one process keeps at most while macOS is silent.
const LIMITS: Limits = Limits {
    threads: 64,
    copies: 16,
    bytes: 2 << 30,
};

/// Let macOS check these program files now, before the first of them starts.
///
/// macOS checks each program file that it has not seen before, and holds the
/// started program until it knows the answer. Its service for that likely
/// crashes when the file goes away meanwhile. Then no new program starts on
/// this Mac, for up to 20 minutes. Home may end a program at any moment and
/// removes its private copy with it, so it asks for the check while it still
/// keeps the copy. The start afterwards is not held, and the wait is the same
/// as before.
///
/// Nothing is loaded. Mapping the file as code makes macOS check it; without
/// the file's signature macOS then refuses the mapping itself.
pub fn let_macos_check(programs: impl IntoIterator<Item = PathBuf>) {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(slow) = SLOW.with_borrow(Clone::clone) {
        CHECKS.check(programs, Duration::ZERO, move |_| slow.wait());
        return;
    }
    if let Asked::Refused(error) = CHECKS.check(programs, PATIENCE, map_as_code) {
        eprintln!("macOS was not asked to check a program: no thread for it: {error}");
    }
}

/// How a check ended for the start that asked.
#[derive(Debug)]
enum Asked {
    /// macOS answered.
    Answered,
    /// macOS stayed silent, or as many questions wait as may.
    Open,
    /// No thread could be started to ask.
    Refused(std::io::Error),
}

#[derive(Clone, Copy)]
struct Limits {
    /// Threads that ask at one time.
    threads: usize,
    /// Folders that stay for an answer.
    copies: usize,
    /// The bytes in those folders. One folder alone may hold more.
    bytes: u64,
}

static CHECKS: LazyLock<Arc<Checks>> = LazyLock::new(|| Checks::new(LIMITS));

struct Checks {
    limits: Limits,
    state: Mutex<State>,
    moved: Condvar,
}

#[derive(Default)]
struct State {
    threads: usize,
    calls: Vec<Call>,
    /// Folders that could not be asked about, each with the newest call of
    /// that time. Such a folder waits until that call and the older ones end.
    unasked: Vec<(Number, u64)>,
    kept: Vec<Kept>,
    last: u64,
}

/// The questions of one call of [`let_macos_check`].
struct Call {
    id: u64,
    folders: Vec<Number>,
    /// Threads of all its questions that still ask.
    running: usize,
    /// Which question is the newest, and how many of its threads still ask.
    question: usize,
    newest: usize,
    /// The start has gone on.
    left: bool,
}

struct Kept {
    folder: Number,
    bytes: u64,
    owner: Box<dyn Send>,
}

impl State {
    fn call(&mut self, id: u64) -> Option<&mut Call> {
        self.calls.iter_mut().find(|call| call.id == id)
    }

    fn waits(&self, folder: Number) -> bool {
        self.unasked.iter().any(|(one, _)| *one == folder)
            || self
                .calls
                .iter()
                .any(|call| call.left && call.folders.contains(&folder))
    }

    /// Takes out the kept folders that wait for nothing any more.
    fn released(&mut self) -> Vec<Kept> {
        let calls = &self.calls;
        self.unasked
            .retain(|(_, until)| calls.iter().any(|call| call.id <= *until));
        let (stay, go) = std::mem::take(&mut self.kept)
            .into_iter()
            .partition(|kept| self.waits(kept.folder));
        self.kept = stay;
        go
    }
}

/// One thread that asks. Its end is told however it ends.
struct Asking {
    checks: Arc<Checks>,
    id: u64,
    question: usize,
}

impl Drop for Asking {
    fn drop(&mut self) {
        let gone = {
            let mut state = lock(&self.checks.state);
            state.threads -= 1;
            if let Some(call) = state.call(self.id) {
                call.running -= 1;
                if call.question == self.question {
                    call.newest -= 1;
                }
            }
            state.calls.retain(|call| !call.left || call.running > 0);
            state.released()
        };
        self.checks.moved.notify_all();
        gone.into_iter().for_each(|kept| drop(kept.owner));
    }
}

impl Checks {
    fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            state: Mutex::new(State::default()),
            moved: Condvar::new(),
        })
    }

    fn check<A>(
        self: &Arc<Self>,
        programs: impl IntoIterator<Item = PathBuf>,
        patience: Duration,
        ask: A,
    ) -> Asked
    where
        A: Fn(&File) + Send + Sync + 'static,
    {
        let programs: Vec<_> = programs
            .into_iter()
            .filter_map(|path| open_program(&path).map(|file| (path, Arc::new(file))))
            .collect();
        if programs.is_empty() {
            return Asked::Answered;
        }
        let mut folders: Vec<_> = programs
            .iter()
            .filter_map(|(path, _)| folder_number(path.parent()?))
            .collect();
        folders.sort_unstable();
        folders.dedup();
        let files: Vec<_> = programs.into_iter().map(|(_, file)| file).collect();
        let ask = Arc::new(ask);
        let id = {
            let mut state = lock(&self.state);
            state.last += 1;
            let id = state.last;
            state.calls.push(Call {
                id,
                folders: folders.clone(),
                running: 0,
                question: 0,
                newest: 0,
                left: false,
            });
            id
        };
        let mut asked = Asked::Open;
        for question in 1..=QUESTIONS {
            match self.ask_all(id, question, &files, &ask) {
                Err(error) => {
                    asked = Asked::Refused(error);
                    break;
                }
                Ok(0) => break,
                Ok(_) => {}
            }
            let state = lock(&self.state);
            let (mut state, _) = self
                .moved
                .wait_timeout_while(state, patience, |state| {
                    state.call(id).is_some_and(|call| call.newest > 0)
                })
                .unwrap_or_else(PoisonError::into_inner);
            if state.call(id).is_none_or(|call| call.newest == 0) {
                asked = Asked::Answered;
                break;
            }
        }
        let gone = {
            let mut state = lock(&self.state);
            let running = state.call(id).is_some_and(|call| call.running > 0);
            if running {
                if let Some(call) = state.call(id) {
                    call.left = true;
                }
            } else {
                state.calls.retain(|call| call.id != id);
                if !matches!(asked, Asked::Answered) {
                    for folder in folders {
                        if state.unasked.len() < self.limits.copies {
                            state.unasked.push((folder, id));
                        }
                    }
                }
            }
            state.released()
        };
        gone.into_iter().for_each(|kept| drop(kept.owner));
        asked
    }

    /// Ask about all of them at once, with as many threads as may still start.
    /// Answers how many started.
    fn ask_all<A>(
        self: &Arc<Self>,
        id: u64,
        question: usize,
        files: &[Arc<File>],
        ask: &Arc<A>,
    ) -> std::io::Result<usize>
    where
        A: Fn(&File) + Send + Sync + 'static,
    {
        if let Some(call) = lock(&self.state).call(id) {
            call.question = question;
            call.newest = 0;
        }
        let queue = Arc::new(Mutex::new(files.to_vec()));
        let mut started = 0;
        for _ in files {
            {
                let mut state = lock(&self.state);
                if state.threads >= self.limits.threads {
                    break;
                }
                state.threads += 1;
                if let Some(call) = state.call(id) {
                    call.running += 1;
                    call.newest += 1;
                }
            }
            let asking = Asking {
                checks: self.clone(),
                id,
                question,
            };
            let (queue, ask) = (queue.clone(), ask.clone());
            // A refused thread drops `asking`, which gives its place back.
            spawn(move || {
                let _asking = asking;
                loop {
                    let Some(file) = lock(&queue).pop() else {
                        break;
                    };
                    ask(&file);
                    #[cfg(any(test, feature = "test-hooks"))]
                    remember_checked(&file);
                }
            })?;
            started += 1;
        }
        Ok(started)
    }

    fn remove_after_check<T: Send + 'static>(&self, folder: &Path, owner: T) {
        if lock(&self.state).calls.is_empty() {
            return;
        }
        let Some(number) = folder_number(folder) else {
            return;
        };
        if !lock(&self.state).waits(number) {
            return;
        }
        let bytes = bytes_in(folder);
        let mut state = lock(&self.state);
        let held: u64 = state.kept.iter().map(|kept| kept.bytes).sum();
        let room = state.kept.is_empty()
            || (state.kept.len() < self.limits.copies
                && held.saturating_add(bytes) <= self.limits.bytes);
        if room && state.waits(number) {
            state.kept.push(Kept {
                folder: number,
                bytes,
                owner: Box::new(owner),
            });
        } else {
            drop(state);
            drop(owner);
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(test)]
    if tests::refused() {
        return Err(std::io::Error::other("no thread"));
    }
    std::thread::Builder::new()
        .name("first-check".into())
        .spawn(work)
        .map(drop)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Number = (u64, u64);

/// A folder by its number, however its path is written.
fn folder_number(folder: &Path) -> Option<Number> {
    let meta = std::fs::metadata(folder).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// The bytes of the files in a folder and in the folders inside it.
fn bytes_in(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
        .map(|(path, meta)| {
            if meta.is_dir() {
                bytes_in(&path)
            } else {
                meta.len()
            }
        })
        .fold(0, u64::saturating_add)
}

/// Lets go of `owner`, which removes `folder` then. While macOS still checks a
/// program in it, that happens later, once the answer has come. If this
/// process ends before, the folder stays for a later clean-up. Beyond the
/// limit of kept folders, `owner` goes at once.
pub fn remove_after_check<T: Send + 'static>(folder: &Path, owner: T) {
    CHECKS.remove_after_check(folder, owner);
}

/// Only a compiled program, for one kind of processor or for several. The
/// service does not mind when a script goes away.
fn open_program(path: &Path) -> Option<File> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic).ok()?;
    [[0xcf, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe]]
        .contains(&magic)
        .then_some(file)
}

fn map_as_code(file: &File) {
    let code = libc::PROT_READ | libc::PROT_EXEC;
    // SAFETY: the kernel chooses the place, the descriptor lives through the
    // call, and a mapping that is given is never read and goes at once.
    unsafe {
        let map = libc::mmap(
            std::ptr::null_mut(),
            1,
            code,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        if map != libc::MAP_FAILED {
            libc::munmap(map, 1);
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static SLOW: std::cell::RefCell<Option<Arc<Gate>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(any(test, feature = "test-hooks"))]
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

#[cfg(any(test, feature = "test-hooks"))]
impl Gate {
    fn wait(&self) {
        let mut open = lock(&self.open);
        while !*open {
            open = self
                .opened
                .wait(open)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// For tests: a check that macOS has not answered yet. Dropping it answers.
#[cfg(any(test, feature = "test-hooks"))]
pub struct SlowCheck(Arc<Gate>);

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for SlowCheck {
    fn drop(&mut self) {
        *lock(&self.0.open) = true;
        self.0.opened.notify_all();
    }
}

/// For tests: runs `start` while macOS answers no check that this thread asks
/// for, and `start` does not wait for it.
#[cfg(any(test, feature = "test-hooks"))]
pub fn slow_check<T>(start: impl FnOnce() -> T) -> (T, SlowCheck) {
    struct Ends;
    impl Drop for Ends {
        fn drop(&mut self) {
            SLOW.set(None);
        }
    }
    let slow = SlowCheck(Arc::default());
    SLOW.set(Some(slow.0.clone()));
    let _ends = Ends;
    (start(), slow)
}

/// For tests: the program files whose check macOS has answered.
#[cfg(any(test, feature = "test-hooks"))]
static CHECKED: Mutex<std::collections::VecDeque<Seen>> =
    Mutex::new(std::collections::VecDeque::new());

#[cfg(any(test, feature = "test-hooks"))]
type Seen = (u64, u64, u64, i64, i64);

#[cfg(any(test, feature = "test-hooks"))]
fn seen(meta: &std::fs::Metadata) -> Seen {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
    )
}

#[cfg(any(test, feature = "test-hooks"))]
fn remember_checked(file: &File) {
    if let Ok(meta) = file.metadata() {
        let mut checked = lock(&CHECKED);
        if checked.len() == 4096 {
            checked.pop_front();
        }
        checked.push_back(seen(&meta));
    }
}

/// For tests: whether macOS has answered a check of this program file.
#[cfg(any(test, feature = "test-hooks"))]
pub fn was_checked(program: &Path) -> bool {
    std::fs::metadata(program).is_ok_and(|meta| lock(&CHECKED).contains(&seen(&meta)))
}

/// For tests: whether macOS holds this program, which was just started. Such a
/// program stands still before it has used any processor time of its own.
#[cfg(any(test, feature = "test-hooks"))]
pub fn is_held(started: u32) -> bool {
    let mut standstill = 0;
    loop {
        // SAFETY: plain numbers, for which zero is a value.
        let mut task: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&task) as libc::c_int;
        let task_at = std::ptr::from_mut(&mut task).cast();
        // SAFETY: the buffer is `task`, writable and exactly as long as stated.
        let read =
            unsafe { libc::proc_pidinfo(started as i32, libc::PROC_PIDTASKINFO, 0, task_at, size) };
        if read != size || task.pti_total_user > 0 {
            return false;
        }
        standstill = if task.pti_numrunning == 0 {
            standstill + 1
        } else {
            0
        };
        if standstill == 20 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// For tests: a program that macOS has never seen. It ends with its input, so
/// a test need not end it, and never takes its file away too early.
#[cfg(any(test, feature = "test-hooks"))]
pub fn new_program(at: &Path) {
    let source = at.with_extension("c");
    let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
    let unlike = format!("{now:?} {} {}", std::process::id(), at.display());
    let text = format!(
        "#include <stdio.h>\nconst char unlike[] = {unlike:?};\n\
         int main(void) {{ return getchar() == EOF ? 0 : unlike[0]; }}\n"
    );
    std::fs::write(&source, text).unwrap();
    let built = std::process::Command::new("/usr/bin/cc")
        .args([source.as_path(), Path::new("-o"), at])
        .status();
    assert!(
        built.unwrap().success(),
        "cc did not build {}",
        at.display()
    );
}

/// For tests: start a program and tell whether macOS held it. A program that
/// macOS was not asked to check before this start fails the test.
#[cfg(any(test, feature = "test-hooks"))]
pub fn starts_held(command: &mut std::process::Command) -> bool {
    let program = Path::new(command.get_program());
    assert!(
        was_checked(program),
        "{} starts before macOS has checked it",
        program.display()
    );
    let mut child = command.stdin(std::process::Stdio::piped()).spawn().unwrap();
    let held = is_held(child.id());
    // `wait` closes the input first. The program ends by itself.
    assert!(child.wait().unwrap().success());
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_macos_has_checked_is_not_held_at_its_start() {
        let folder = crate::ProgramDir::new().unwrap();
        let programs = ["first", "second"].map(|name| folder.path().join(name));
        for program in &programs {
            new_program(program);
        }
        let_macos_check(programs.clone());
        for program in &programs {
            let held = starts_held(&mut std::process::Command::new(program));
            assert!(!held, "macOS still had to check {}", program.display());
        }
    }

    /// What has no code of its own is left alone, and nothing is refused here:
    /// the start itself says what is wrong.
    #[test]
    fn only_compiled_programs_are_checked() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("program");
        new_program(&program);
        assert!(open_program(&program).is_some());
        for (name, bytes) in [
            ("script", "#!/bin/sh\n"),
            ("short", "\u{7f}"),
            ("empty", ""),
        ] {
            let other = folder.path().join(name);
            std::fs::write(&other, bytes).unwrap();
            assert!(open_program(&other).is_none(), "{name}");
        }
        assert!(open_program(&folder.path().join("absent")).is_none());
    }

    thread_local! {
        /// How many more threads this thread may start.
        static ALLOWED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn refused() -> bool {
        match ALLOWED.get() {
            None => false,
            Some(0) => true,
            Some(left) => {
                ALLOWED.set(Some(left - 1));
                false
            }
        }
    }

    fn program_in(outer: &Path) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir_in(outer).unwrap();
        let program = folder.path().join("program");
        std::fs::write(&program, [0xcf, 0xfa, 0xed, 0xfe]).unwrap();
        (folder, program)
    }

    fn gone(at: &Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while at.exists() {
            assert!(std::time::Instant::now() < deadline, "the folder stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn silent() -> (SlowCheck, impl Fn(&File) + Send + Sync + 'static) {
        let slow = SlowCheck(Arc::default());
        let wait = slow.0.clone();
        (slow, move |_: &File| wait.wait())
    }

    /// However many starts come while macOS is silent, the threads that ask
    /// and the copies that stay have a limit.
    #[test]
    fn what_stays_while_macos_is_silent_has_a_limit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let checks = Checks::new(LIMITS);
        let outer = tempfile::tempdir().unwrap();
        let slow = SlowCheck(Arc::default());
        let asked = Arc::new(AtomicUsize::new(0));
        let mut kept = Vec::new();
        for _ in 0..100 {
            let (folder, program) = program_in(outer.path());
            let (wait, count) = (slow.0.clone(), asked.clone());
            checks.check([program], Duration::ZERO, move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                wait.wait();
            });
            let at = folder.path().to_path_buf();
            checks.remove_after_check(&at, folder);
            kept.push(at);
        }
        std::thread::sleep(Duration::from_millis(200));
        let threads = asked.load(Ordering::SeqCst);
        let copies = kept.iter().filter(|at| at.exists()).count();
        drop(slow);
        for at in &kept {
            gone(at);
        }
        assert_eq!(threads, LIMITS.threads, "threads that waited for macOS");
        assert_eq!(copies, LIMITS.copies, "copies that stayed on the disk");
        let (state, _) = checks
            .moved
            .wait_timeout_while(lock(&checks.state), Duration::from_secs(10), |state| {
                state.threads > 0
            })
            .unwrap();
        assert!(state.calls.is_empty() && state.unasked.is_empty());
        assert_eq!(state.threads, 0);
    }

    /// The bytes of the kept copies have a limit too. One copy alone stays.
    #[test]
    fn the_bytes_of_kept_copies_have_a_limit() {
        let checks = Checks::new(Limits {
            bytes: 10,
            ..LIMITS
        });
        let outer = tempfile::tempdir().unwrap();
        let slow = SlowCheck(Arc::default());
        let mut kept = Vec::new();
        for _ in 0..3 {
            let (folder, program) = program_in(outer.path());
            let inner = folder.path().join("inner");
            std::fs::create_dir(&inner).unwrap();
            std::fs::write(inner.join("more"), b"12").unwrap();
            assert_eq!(bytes_in(folder.path()), 6);
            let wait = slow.0.clone();
            checks.check([program], Duration::ZERO, move |_| wait.wait());
            let at = folder.path().to_path_buf();
            checks.remove_after_check(&at, folder);
            kept.push(at);
        }
        let stays: Vec<_> = kept.iter().map(|at| at.exists()).collect();
        drop(slow);
        gone(&kept[0]);
        assert_eq!(stays, [true, false, false]);
    }

    /// More programs than threads may start are all checked by those that do.
    #[test]
    fn few_threads_check_many_programs() {
        let checks = Checks::new(Limits {
            threads: 2,
            ..LIMITS
        });
        let outer = tempfile::tempdir().unwrap();
        let made: Vec<_> = (0..5).map(|_| program_in(outer.path())).collect();
        let programs: Vec<_> = made.iter().map(|(_, program)| program.clone()).collect();
        let asked = checks.check(programs.clone(), Duration::from_secs(10), |_| {});
        assert!(matches!(asked, Asked::Answered), "{asked:?}");
        assert!(programs.iter().all(|program| was_checked(program)));
    }

    /// A thread that cannot be started is told, and the folder stays while an
    /// earlier question still waits.
    #[test]
    fn a_refused_thread_is_not_taken_for_an_answer() {
        let checks = Checks::new(LIMITS);
        let outer = tempfile::tempdir().unwrap();
        let (folder, program) = program_in(outer.path());
        let at = folder.path().to_path_buf();
        let (slow, wait) = silent();
        ALLOWED.set(Some(1));
        let asked = checks.check([program], Duration::from_millis(10), wait);
        ALLOWED.set(None);
        assert!(matches!(asked, Asked::Refused(_)), "{asked:?}");
        checks.remove_after_check(&at, folder);
        std::thread::sleep(Duration::from_millis(50));
        assert!(at.exists(), "the folder went while macOS checked it");

        // A start that gets no thread at all waits for the question before it.
        let (next, program) = program_in(outer.path());
        let beside = next.path().to_path_buf();
        ALLOWED.set(Some(0));
        let asked = checks.check([program], Duration::from_millis(10), |_| {});
        ALLOWED.set(None);
        assert!(matches!(asked, Asked::Refused(_)), "{asked:?}");
        checks.remove_after_check(&beside, next);
        assert!(beside.exists(), "a folder that was not asked about went");

        drop(slow);
        gone(&at);
        gone(&beside);
    }

    /// When a later question is answered, the start goes on, and the folder
    /// stays until the earlier question has its answer too.
    #[test]
    fn an_earlier_question_keeps_the_folder_too() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let checks = Checks::new(LIMITS);
        let outer = tempfile::tempdir().unwrap();
        let (folder, program) = program_in(outer.path());
        let at = folder.path().to_path_buf();
        let (slow, wait) = silent();
        let count = AtomicUsize::new(0);
        let asked = checks.check([program], Duration::from_millis(200), move |file| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                wait(file);
            }
        });
        assert!(matches!(asked, Asked::Answered), "{asked:?}");
        checks.remove_after_check(&at, folder);
        std::thread::sleep(Duration::from_millis(50));
        assert!(at.exists(), "the folder went while macOS checked it");
        drop(slow);
        gone(&at);
    }

    /// The control of the tests that start a checked program: the old order,
    /// a start before the check, fails them.
    #[test]
    fn a_start_before_the_check_is_seen() {
        let folder = crate::ProgramDir::new().unwrap();
        let program = folder.path().join("program");
        new_program(&program);
        assert!(!was_checked(&program));
        let early =
            std::panic::catch_unwind(|| starts_held(&mut std::process::Command::new(&program)));
        assert!(early.is_err(), "a start before the check passed");
        let_macos_check([program.clone()]);
        assert!(was_checked(&program));
        let held = starts_held(&mut std::process::Command::new(&program));
        assert!(!held, "macOS still had to check {}", program.display());
    }

    /// A start goes on when macOS stays silent. The folder of its program stays
    /// until macOS answers, also when it is named by another path.
    #[test]
    fn a_folder_stays_until_macos_has_answered_a_late_check() {
        let outer = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir_in(outer.path()).unwrap();
        let at = folder.path().to_path_buf();
        let program = at.join("program");
        std::fs::write(&program, [0xcf, 0xfa, 0xed, 0xfe]).unwrap();
        let ((), slow) = slow_check(|| let_macos_check([program.clone()]));
        let other = outer.path().join("other");
        std::os::unix::fs::symlink(&at, &other).unwrap();
        remove_after_check(&other, folder);
        std::thread::sleep(Duration::from_millis(50));
        assert!(program.exists(), "the folder went while macOS checked it");
        drop(slow);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while at.exists() {
            assert!(std::time::Instant::now() < deadline, "the folder stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
        let next = tempfile::tempdir_in(outer.path()).unwrap();
        let at = next.path().to_path_buf();
        remove_after_check(&at, next);
        assert!(!at.exists(), "a folder without a check stayed");
    }
}
