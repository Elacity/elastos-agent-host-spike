//! The two steps on Linux: the places first (Landlock), then the calls
//! (seccomp). Every step that fails ends the start of Home.

use crate::calls::{program, Machine, CALLS};
use crate::places::{rows, How, PLACES};
use crate::Refusal;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Since this version Linux also watches how files are cut short.
const OLDEST_LANDLOCK: libc::c_long = 3;

// The rights of Landlock version 3, linux/landlock.h.
const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const REMOVE: u64 = 1 << 4 | 1 << 5;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_FILE: u64 = 1 << 8;
const MAKE_SOCKET: u64 = 1 << 9;
const MAKE_PIPE: u64 = 1 << 10;
const MAKE_LINK: u64 = 1 << 12;
const MOVE: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
/// All fifteen rights: what no row gives is refused, making devices too.
const EVERY_RIGHT: u64 = (1 << 15) - 1;
/// The rights that a single file can have. The others are about folders.
const OF_A_FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE;

const fn rights(how: How) -> u64 {
    let read = READ_FILE | READ_DIR;
    let write = read
        | WRITE_FILE
        | TRUNCATE
        | REMOVE
        | MAKE_DIR
        | MAKE_FILE
        | MAKE_SOCKET
        | MAKE_PIPE
        | MAKE_LINK
        | MOVE;
    match how {
        How::Names => READ_DIR,
        How::Read => read,
        How::Run => read | EXECUTE,
        How::Write => write,
        How::Own => write | EXECUTE,
        How::Without => 0,
    }
}

fn refusal(what: impl Into<String>) -> Refusal {
    Refusal(what.into())
}

fn failed(what: &str) -> Refusal {
    refusal(format!("{what}: {}", io::Error::last_os_error()))
}

pub fn enter(data: &Path) -> Result<(), Refusal> {
    let machine = Machine::this().ok_or_else(|| refusal("there is no list for this processor"))?;
    let filter = program(CALLS, machine).map_err(refusal)?;
    let places = rows(PLACES, data, &std::env::temp_dir()).map_err(refusal)?;
    if !data.is_dir() {
        return Err(refusal(format!(
            "there is no Home at {} yet. Set Home up first",
            data.display()
        )));
    }
    one_thread()?;
    // SAFETY: a plain call with numbers. It cannot be undone, which is wanted.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(failed("Linux did not give up later rights"));
    }
    bind_places(&places)?;
    bind_calls(&filter)?;
    if !in_force() {
        return Err(refusal("the limits are not in force"));
    }
    Ok(())
}

/// Landlock binds one thread and those that it starts.
fn one_thread() -> Result<(), Refusal> {
    let threads = std::fs::read_dir("/proc/self/task")
        .map_err(|error| refusal(format!("cannot count the threads: {error}")))?
        .count();
    if threads != 1 {
        return Err(refusal(format!("{threads} threads already run")));
    }
    Ok(())
}

#[repr(C)]
struct Ruleset {
    files: u64,
}

#[repr(C, packed)]
struct Rule {
    rights: u64,
    folder: i32,
}

fn bind_places(places: &[(How, std::path::PathBuf)]) -> Result<(), Refusal> {
    // SAFETY: asks for the version only; no memory is passed.
    let version = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) };
    if version < OLDEST_LANDLOCK {
        return Err(refusal(
            "this Linux cannot limit places (Landlock 3). It needs Linux 6.2 or newer",
        ));
    }
    let every = Ruleset { files: EVERY_RIGHT };
    // SAFETY: `every` lives through the call and its size is passed with it.
    let made = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &every as *const Ruleset,
            std::mem::size_of::<Ruleset>(),
            0u32,
        )
    };
    if made < 0 {
        return Err(failed("the list of places could not be made"));
    }
    // SAFETY: Linux just gave us this descriptor.
    let ruleset = unsafe { OwnedFd::from_raw_fd(made as i32) };
    for (how, place) in places.iter().filter(|(how, _)| *how != How::Without) {
        let Some(open) = held(place)? else {
            continue; // this computer has no such place, so nobody can use it
        };
        let rights = match place.is_dir() {
            true => rights(*how),
            false => rights(*how) & OF_A_FILE,
        };
        let rule = Rule {
            rights,
            folder: open.as_raw_fd(),
        };
        // SAFETY: both descriptors are open and `rule` lives through the call.
        let added = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset.as_raw_fd(),
                1u32,
                &rule as *const Rule,
                0u32,
            )
        };
        if added != 0 {
            return Err(failed(&format!("{} is not bound", place.display())));
        }
    }
    // SAFETY: the descriptor is open; the call takes no memory.
    if unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0u32) } != 0 {
        return Err(failed("the places are not bound"));
    }
    Ok(())
}

/// The place, held open without the right to read it. `None` when it is not
/// there.
fn held(place: &Path) -> Result<Option<OwnedFd>, Refusal> {
    let name = CString::new(place.as_os_str().as_bytes())
        .map_err(|_| refusal("a place on the list has a wrong name"))?;
    // SAFETY: `name` ends with a zero byte and lives through the call.
    let open = unsafe { libc::open(name.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if open >= 0 {
        // SAFETY: Linux just gave us this descriptor.
        return Ok(Some(unsafe { OwnedFd::from_raw_fd(open) }));
    }
    match io::Error::last_os_error() {
        error if error.kind() == io::ErrorKind::NotFound => Ok(None),
        error => Err(refusal(format!("{}: {error}", place.display()))),
    }
}

fn bind_calls(filter: &[crate::calls::Instruction]) -> Result<(), Refusal> {
    let mut code: Vec<libc::sock_filter> = filter
        .iter()
        .map(|&(code, jt, jf, k)| libc::sock_filter { code, jt, jf, k })
        .collect();
    let program = libc::sock_fprog {
        len: u16::try_from(code.len()).map_err(|_| refusal("the list of calls is too long"))?,
        filter: code.as_mut_ptr(),
    };
    // SAFETY: `program` points at `code`; both live through the call, and Linux
    // copies them. The flag asks Linux to note refused calls in its own log.
    let bound = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_LOG,
            &program as *const libc::sock_fprog,
        )
    };
    if bound != 0 {
        return Err(failed("the system calls are not bound"));
    }
    Ok(())
}

/// Asks Linux for a call that every Linux has and that the list leaves out.
/// The question is one that Linux refuses in any case, so it changes nothing.
pub fn in_force() -> bool {
    // SAFETY: plain calls with numbers; neither reads nor writes our memory.
    unsafe {
        libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0) == 2
            && libc::syscall(libc::SYS_bpf, -1i64, 0usize, 0usize) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ENOSYS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const PART: &str = "ELASTOS_FIXED_HOST_TEST";

    /// What a bound program and its child can do. It runs in a process of its
    /// own, because nobody can take the limits off again.
    #[test]
    fn a_bound_program_and_its_children_have_only_what_is_on_the_list() {
        // Beside this program, because Home may write to the common folder for
        // temporary files.
        let program = std::env::current_exe().unwrap();
        let own = program.with_file_name(format!("elastos-fixed-host-{}", std::process::id()));
        if let Some(part) = std::env::var_os(PART) {
            return bound(Path::new(&part));
        }
        std::fs::create_dir(&own).unwrap();
        let test = "linux::tests::a_bound_program_and_its_children_have_only_what_is_on_the_list";
        let ran = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(PART, &own)
            .env("TMPDIR", own.join("none"))
            .output()
            .unwrap();
        std::fs::remove_dir_all(&own).unwrap();
        let said = String::from_utf8_lossy(&ran.stdout).into_owned()
            + &String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{said}");
        assert!(said.contains("every question was asked"), "{said}");
    }

    fn bound(own: &Path) {
        // The test runner has threads, so a fresh process does the work.
        // SAFETY: the child only calls what is below and then ends.
        let child = unsafe { libc::fork() };
        assert!(child >= 0);
        if child == 0 {
            let good = std::panic::catch_unwind(|| questions(own)).is_ok();
            // SAFETY: ends this process at once, without the runner's clean-up.
            unsafe { libc::_exit(i32::from(!good)) };
        }
        let mut status = 0;
        // SAFETY: `status` is ours; `child` is our child.
        assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
        assert_eq!(status, 0, "the bound program ended with {status:#x}");
        println!("every question was asked");
    }

    fn questions(own: &Path) {
        assert!(!in_force(), "nothing is bound before the switch");
        std::fs::read("/etc/hostname")
            .or_else(|_| std::fs::read("/etc/passwd"))
            .unwrap();
        enter(own).unwrap();
        assert!(in_force());
        // Home's own folder works in every way.
        let file = own.join("a");
        std::fs::write(&file, "x").unwrap();
        std::fs::create_dir(own.join("folder")).unwrap();
        std::fs::rename(&file, own.join("folder/b")).unwrap();
        assert_eq!(std::fs::read(own.join("folder/b")).unwrap(), b"x");
        std::fs::remove_dir_all(own.join("folder")).unwrap();
        // The installed program is not in that folder, and neither is this one.
        // Home starts it once more for its keys and for the browser, and reads
        // it to check it. Falsifier: take `run {program}` off the list.
        let program = std::env::current_exe().unwrap();
        assert!(!program.starts_with(own));
        std::fs::File::open(&program).unwrap();
        let again = Command::new("/proc/self/exe").arg("--list").output();
        assert!(again.unwrap().status.success());
        // Other places are closed, for reading and for writing. Their names
        // can be seen, no more.
        let mut seen = 0;
        let places = rows(PLACES, own, own).unwrap();
        for entry in std::fs::read_dir("/etc").unwrap().flatten() {
            let allowed = places.iter().any(|(how, place)| {
                !matches!(how, How::Names | How::Without) && *place == entry.path()
            });
            if entry.file_type().unwrap().is_file() && !allowed {
                let error = std::fs::File::open(entry.path()).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{entry:?}");
                seen += 1;
            }
        }
        assert!(seen > 0, "nothing was asked");
        let beside = own.with_extension("beside");
        let error = std::fs::write(&beside, "x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        // A call that is not on the list is not there, whatever it is asked.
        for number in [
            libc::SYS_bpf,
            libc::SYS_mount,
            libc::SYS_swapon,
            libc::SYS_init_module,
            9999,
        ] {
            // SAFETY: Linux does not run these calls, so the zeros are not used.
            let answer = unsafe { libc::syscall(number, 0usize, 0usize, 0usize, 0usize, 0usize) };
            let error = io::Error::last_os_error().raw_os_error();
            assert_eq!((answer, error), (-1, Some(libc::ENOSYS)), "call {number}");
        }
        // A child has the same limits, and nobody can take them off.
        // SAFETY: the child asks one question and ends.
        let child = unsafe { libc::fork() };
        if child == 0 {
            let held = in_force() && std::fs::write(&beside, "x").is_err();
            // SAFETY: ends the child at once.
            unsafe { libc::_exit(i32::from(!held)) };
        }
        let mut status = 0;
        // SAFETY: `status` is ours; `child` is our child.
        assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
        assert_eq!(status, 0, "the child is not bound");
    }

    /// The test runner itself has threads, so it is the example.
    #[test]
    fn a_program_that_already_has_threads_is_refused() {
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || wait.recv());
        let refusal = one_thread().unwrap_err().to_string();
        assert!(refusal.contains("threads already run"), "{refusal}");
        drop(stop);
        assert!(other.join().unwrap().is_err());
    }

    /// The numbers on the list are the numbers of this machine's Linux.
    #[test]
    fn the_numbers_are_those_of_this_machine() {
        let known = [("read", libc::SYS_read), ("openat", libc::SYS_openat)];
        let rows = crate::calls::numbers(CALLS, Machine::this().unwrap()).unwrap();
        for (name, number) in known {
            assert!(rows.contains(&(name, number as u32)), "{name}");
        }
    }
}
