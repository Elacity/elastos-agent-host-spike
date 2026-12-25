//! The first check that macOS makes of a program file.
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// How long one question waits for its answer. A program of 100 MB takes about
/// a second, and eight of 540 MB at once took 5.4 s on a Mac with a load of 80.
const PATIENCE: Duration = Duration::from_secs(10);
/// A question is lost when the service crashes meanwhile, so it is asked again.
/// After the last one the start goes on as if nobody had asked.
const QUESTIONS: usize = 3;

/// Let macOS check these program files now, before the first of them starts.
///
/// macOS checks each program file that it has not seen before, and holds the
/// started program until it knows the answer. Its service for that crashes
/// when the file goes away meanwhile. Then no new program starts on this Mac,
/// for up to 20 minutes. Home may end a program at any moment and removes its
/// private copy with it, so it asks for the check while it still keeps the
/// copy. The start afterwards is not held, and the wait is the same as before.
///
/// Nothing is loaded. Mapping the file as code makes macOS check it; without
/// the file's signature macOS then refuses the mapping itself.
pub fn let_macos_check(programs: impl IntoIterator<Item = PathBuf>) {
    let programs: Vec<_> = programs
        .into_iter()
        .filter_map(|program| open_program(&program).map(Arc::new))
        .collect();
    for _ in 0..QUESTIONS {
        if all_checked(&programs) {
            return;
        }
    }
}

/// Ask about all of them at once. `false` when an answer stays away.
fn all_checked(programs: &[Arc<File>]) -> bool {
    let (checking, checked) = mpsc::channel::<()>();
    for program in programs {
        let (program, checking) = (program.clone(), checking.clone());
        let _ = std::thread::Builder::new()
            .name("first-check".into())
            .spawn(move || {
                map_as_code(&program);
                drop(checking);
            });
    }
    drop(checking);
    // Nothing is ever sent: the wait ends when the last thread is done.
    checked.recv_timeout(PATIENCE) == Err(mpsc::RecvTimeoutError::Disconnected)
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

/// For tests: start a program and tell whether macOS held it.
#[cfg(any(test, feature = "test-hooks"))]
pub fn starts_held(command: &mut std::process::Command) -> bool {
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
        let folder = tempfile::tempdir().unwrap();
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
}
