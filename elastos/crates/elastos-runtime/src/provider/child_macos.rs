//! macOS owner-pipe watcher. The Runtime reaps the watcher; the watcher reaps its child.
use super::super::{checked_executable::PreparedExecutable, local_model_broker::process_birth};
use super::*;
use std::{
    ffi::{CStr, CString},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(in crate::provider) struct OwnerGuard {
    pipe: std::fs::File,
    pub(super) child: Option<(elastos_provider_fence::ProviderPid, u64)>,
    _copy: PreparedExecutable,
}
impl Drop for OwnerGuard {
    fn drop(&mut self) {
        // The watcher has exited when the reaper releases this guard. Bind any
        // emergency signal to the recorded process generation.
        if let Some((pid, birth)) = self.child {
            if process_birth(pid.get() as u32) == Some(birth) {
                unsafe {
                    libc::kill(pid.get(), libc::SIGKILL);
                }
            }
        }
    }
}

fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut pair = [-1; 2];
    if unsafe { libc::pipe(pair.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let ends = unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
    Ok((high_fd(ends.0.as_raw_fd())?, high_fd(ends.1.as_raw_fd())?))
}
fn high_fd(fd: i32) -> Result<OwnedFd, String> {
    let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
    if fd < 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}
fn wait_readable(fd: i32, timeout: i32) -> Result<(), String> {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let result = unsafe { libc::poll(&mut poll, 1, timeout) };
        if result > 0 {
            return Ok(());
        }
        if result < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err("child watcher refused: owner/report channel did not become ready".into());
    }
}

pub(in crate::provider) fn macos_start(spec: ChildSpec<'_>) -> Result<Started, String> {
    use sha2::{Digest, Sha256};
    let root = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(spec.root.path)
        .map_err(|error| error.to_string())?;
    let meta = root.metadata().map_err(|error| error.to_string())?;
    if (meta.dev(), meta.ino()) != (spec.root.dev, spec.root.ino) {
        return Err(
            "child start refused: the reopened storage root is not the checked directory".into(),
        );
    }
    let prepared = spec.executable.verify_at_spawn()?;
    let binary = std::fs::canonicalize(prepared.exec_path()).map_err(|error| error.to_string())?;
    let storage = std::fs::canonicalize(spec.root.path).map_err(|error| error.to_string())?;
    let current = std::fs::metadata(&storage).map_err(|error| error.to_string())?;
    if (current.dev(), current.ino()) != (meta.dev(), meta.ino()) {
        return Err("child start refused: held storage root path changed".into());
    }
    let parent = storage.parent().ok_or("child storage root has no parent")?;
    let profile = super::super::macos_profile::render_macos_profile(spec.provider, &spec.admitted);
    let args: Vec<&CStr> = spec.args.iter().map(CString::as_c_str).collect();
    let engine = os_entry::macos_sandbox_command(
        Path::new("/usr/bin/sandbox-exec"),
        &profile,
        &binary,
        &[
            ("STORAGE_ROOT", &storage),
            ("STORAGE_PARENT", parent),
            ("PROVIDER_EXECUTABLE", &binary),
        ],
        None,
        &args,
    )?;
    // Hash the current on-disk executable and check its private copy against
    // that hash. This is copy integrity, not a startup-captured Runtime identity.
    let runtime = std::env::current_exe().map_err(|error| error.to_string())?;
    let pin = format!(
        "sha256:{:x}",
        Sha256::digest(std::fs::read(&runtime).map_err(|error| error.to_string())?)
    );
    let watch_copy = CheckedExecutable::pinned(&runtime, &pin)?
        .with_home_data_dir(spec.executable.home_data_dir()?)
        .verify_at_spawn()?;
    let watch_binary =
        std::fs::canonicalize(watch_copy.exec_path()).map_err(|error| error.to_string())?;
    let watch_profile = super::super::macos_profile::render_watch_profile(&watch_binary)?;
    // Fork before applying the watcher fence: an inherited Seatbelt fence
    // cannot be replaced by the child's distinct admitted profile.
    let mut command = Command::new(&watch_binary);
    command.env_clear();
    let engine_args: Vec<_> = engine.get_args().map(|arg| arg.as_bytes()).collect();
    let (owner_read, owner_write) = pipe()?;
    let (report_read, report_write) = pipe()?;
    let input = high_fd(spec.stdio.stdin.as_raw_fd())?;
    let report_fd = report_write.as_raw_fd();
    let input_fd = input.as_raw_fd();
    command.env(
        "ELASTOS_CHILD_WATCH",
        serde_json::to_string(&(report_fd, input_fd, engine_args, watch_profile))
            .map_err(|error| error.to_string())?,
    );
    configure_test_watch(&mut command);
    let limit = i32::try_from(os_entry::macos_maxfilesperproc()?)
        .ok()
        .filter(|limit| *limit > 4)
        .ok_or("child watcher refused: descriptor limit unavailable")?;
    unsafe {
        command.pre_exec(move || {
            // Preserve std's exec-error channel. Normalize the two bootstrap
            // descriptors only after the watcher has successfully re-execed.
            for fd in 3..limit {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            for fd in [report_fd, input_fd] {
                if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut watcher = command
        .stdin(Stdio::from(owner_read))
        .stdout(Stdio::from(spec.stdio.stdout))
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| error.to_string())?;
    drop((report_write, input, spec.stdio.stdin));
    let mut owner = OwnerGuard {
        pipe: std::fs::File::from(owner_write),
        child: None,
        _copy: watch_copy,
    };
    let result = (|| {
        let (pid, birth) = read_child_report(&mut owner, watcher.id(), report_read, 5000)?;
        owner
            .pipe
            .write_all(b"1")
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            let length = unsafe {
                libc::proc_pidpath(pid.get(), path.as_mut_ptr().cast(), path.len() as u32)
            };
            if length > 0 {
                let path = unsafe { CStr::from_ptr(path.as_ptr().cast()) };
                if path.to_bytes() == binary.as_os_str().as_bytes()
                    && process_birth(pid.get() as u32) == Some(birth)
                {
                    return Ok(());
                }
            }
            if watcher
                .try_wait()
                .map_err(|error| error.to_string())?
                .is_some()
                || Instant::now() >= deadline
            {
                return Err(
                    "child watcher refused: checked executable did not start under Seatbelt".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    })();
    if let Err(error) = result {
        let _ = watcher.kill();
        let _ = watcher.wait();
        return Err(error);
    }
    let pid = watcher.id() as i32;
    drop(watcher); // ForkChild alone takes waitpid after this successful handoff.
    Ok(Started {
        launched: Launched {
            pid,
            to_child: spec.stdio.to_child,
            from_child: spec.stdio.from_child,
            prepared,
            omitted_libraries: Vec::new(),
            stderr: None,
        },
        owner,
    })
}

fn read_child_report(
    owner: &mut OwnerGuard,
    watcher: u32,
    report_read: OwnedFd,
    timeout: i32,
) -> Result<(elastos_provider_fence::ProviderPid, u64), String> {
    let mut report = std::fs::File::from(report_read);
    let mut bytes = Vec::new();
    loop {
        wait_readable(report.as_raw_fd(), timeout)?;
        let mut byte = [0];
        if report.read(&mut byte).map_err(|error| error.to_string())? != 1 || bytes.len() >= 64 {
            return Err("child watcher refused: invalid pid/birth report".into());
        }
        if byte[0] == b'\n' {
            break;
        }
        bytes.push(byte[0]);
    }
    let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    let (pid, birth) = text
        .split_once(' ')
        .ok_or("child watcher refused: missing birth")?;
    let pid: u32 = pid
        .parse()
        .map_err(|_| "child watcher refused: invalid pid")?;
    let birth: u64 = birth
        .parse()
        .map_err(|_| "child watcher refused: invalid birth")?;
    let pid = elastos_provider_fence::ProviderPid::from_child_id(Some(pid))
        .ok_or("child watcher refused: invalid child pid")?;
    if super::super::local_model_broker::child_birth(pid.get() as u32, watcher) != Some(birth) {
        return Err("child watcher refused: process parent or generation changed".into());
    }
    owner.child = Some((pid, birth));
    Ok((pid, birth))
}

#[cfg(test)]
thread_local! {
    static TEST_REPORT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static TEST_WATCH_PATH: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn configure_test_watch(command: &mut Command) {
    TEST_WATCH_PATH.with(|path| *path.borrow_mut() = Some(command.get_program().into()));
    TEST_REPORT.with(|mode| {
        if let Some(mode) = mode.get() {
            command.env("ELASTOS_TEST_WATCH_REPORT", mode);
            command.env("ELASTOS_TEST_WATCH_OWNER", std::process::id().to_string());
        }
    });
    command.args([
        "--exact",
        "provider::child::tests::watch_reexec_fixture",
        "--nocapture",
    ]);
}
#[cfg(not(test))]
fn configure_test_watch(_command: &mut Command) {}

#[cfg(test)]
pub(super) fn test_report() {
    let (report, _, _, _): (i32, i32, Vec<Vec<u8>>, String) =
        serde_json::from_str(&std::env::var("ELASTOS_CHILD_WATCH").unwrap()).unwrap();
    if let Ok(mode) = std::env::var("ELASTOS_TEST_WATCH_REPORT") {
        if mode == "timeout" {
            std::thread::sleep(Duration::from_secs(30));
        }
        let mut output = unsafe { std::fs::File::from_raw_fd(report) };
        match mode.as_str() {
            "zero" => writeln!(output, "0 0").unwrap(),
            "one" => writeln!(output, "1 {}", process_birth(1).unwrap_or(0)).unwrap(),
            "self" => {
                let pid: u32 = std::env::var("ELASTOS_TEST_WATCH_OWNER")
                    .unwrap()
                    .parse()
                    .unwrap();
                writeln!(output, "{pid} {}", process_birth(pid).unwrap()).unwrap();
            }
            "unrelated" => writeln!(
                output,
                "{} {}",
                std::process::id(),
                process_birth(std::process::id()).unwrap()
            )
            .unwrap(),
            "eof" => {}
            _ => panic!("unknown watcher test report"),
        }
        std::process::exit(127);
    }
}

// sandbox-exec uses the same Seatbelt library. Only the watcher parent calls
// this, while the child is blocked on its gate. Installation failure kills and
// reaps the blocked child; its checked bytes never run without their own fence.
fn install_watch_profile(profile: &CStr) -> Result<(), String> {
    #[link(name = "sandbox")]
    unsafe extern "C" {
        fn sandbox_init(
            profile: *const libc::c_char,
            flags: u64,
            error: *mut *mut libc::c_char,
        ) -> i32;
        fn sandbox_free_error(error: *mut libc::c_char);
    }
    let mut error = std::ptr::null_mut();
    let result = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) };
    if !error.is_null() {
        unsafe { sandbox_free_error(error) };
    }
    if result != 0 {
        return Err("child watcher refused: watcher Seatbelt profile did not install".into());
    }
    Ok(())
}

pub(super) fn watch() -> Result<(), String> {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    let (report, input, args, profile): (i32, i32, Vec<Vec<u8>>, String) = serde_json::from_str(
        &std::env::var("ELASTOS_CHILD_WATCH").map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    if report < 5 || input < 5 || report == input {
        return Err("child watcher refused: invalid bootstrap descriptors".into());
    }
    if unsafe { libc::dup2(report, 3) } < 0 || unsafe { libc::dup2(input, 4) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    unsafe {
        libc::close(report);
        libc::close(input);
    }
    command
        .args(args.iter().map(|arg| std::ffi::OsStr::from_bytes(arg)))
        .env_clear();
    let limit = i32::try_from(os_entry::macos_maxfilesperproc()?)
        .ok()
        .filter(|limit| *limit > 4)
        .ok_or("child watcher refused: descriptor limit unavailable")?;
    let profile = CString::new(profile).map_err(|error| error.to_string())?;
    let (gate_read, gate_write) = pipe()?;
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if pid == 0 {
        drop(gate_write);
        let mut byte = [0];
        if std::fs::File::from(gate_read)
            .read_exact(&mut byte)
            .is_err()
        {
            unsafe {
                libc::_exit(127);
            }
        }
        unsafe {
            if libc::dup2(4, 0) < 0 {
                libc::_exit(127);
            }
            for fd in 3..limit {
                libc::close(fd);
            }
        }
        let _ = command.exec();
        unsafe {
            libc::_exit(127);
        }
    }
    drop(gate_read);
    let mut gate = std::fs::File::from(gate_write);
    let outcome = (|| {
        install_watch_profile(&profile)?;
        let birth = process_birth(pid as u32).ok_or("child watcher refused: birth unavailable")?;
        let mut report = unsafe { std::fs::File::from_raw_fd(3) };
        writeln!(report, "{pid} {birth}").map_err(|error| error.to_string())?;
        drop(report);
        let mut byte = [0];
        std::io::stdin()
            .read_exact(&mut byte)
            .map_err(|error| error.to_string())?;
        gate.write_all(b"1").map_err(|error| error.to_string())?;
        drop(gate);
        unsafe {
            libc::close(4);
        }
        loop {
            let mut status = 0;
            let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if waited == pid {
                let code = if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                };
                std::process::exit(code);
            }
            if waited < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let mut poll = libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut poll, 1, 10) };
            if ready > 0
                && std::io::stdin()
                    .read(&mut byte)
                    .map_err(|error| error.to_string())?
                    == 0
            {
                return Ok(());
            }
            if ready < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
    })();
    {
        // EOF or a broken handshake owns an unconditional kill and one reap.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let mut status = 0;
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_refusals_preserve_runtime() {
        println!("Native process_birth(0)={:?}", process_birth(0));
        for mode in ["timeout", "eof", "zero", "one", "self", "unrelated"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "provider::child::macos::tests::startup_refusal_fixture",
                    "--nocapture",
                ])
                .env("ELASTOS_TEST_START_REFUSAL", mode)
                .process_group(0)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{mode}: {:?} {} {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("Runtime alive after refusal"),
                "{mode}"
            );
        }
    }

    #[test]
    fn startup_refusal_fixture() {
        let Ok(mode) = std::env::var("ELASTOS_TEST_START_REFUSAL") else {
            return;
        };
        let mode = match mode.as_str() {
            "timeout" => "timeout",
            "eof" => "eof",
            "zero" => "zero",
            "one" => "one",
            "self" => "self",
            "unrelated" => "unrelated",
            _ => panic!("unknown case"),
        };
        TEST_REPORT.with(|report| report.set(Some(mode)));
        let fixture = super::super::tests::Fixture::new();
        let error = match macos_start(fixture.spec()) {
            Ok(_) => panic!("invalid report started a child"),
            Err(error) => error,
        };
        let expected = match mode {
            "timeout" => "owner/report channel did not become ready",
            "eof" => "invalid pid/birth report",
            "zero" | "one" | "self" => "invalid child pid",
            _ => "process parent or generation changed",
        };
        assert!(error.contains(expected), "{mode}: {error}");
        assert_eq!(unsafe { libc::kill(std::process::id() as i32, 0) }, 0);
        println!(
            "Runtime alive after refusal: {mode}; process_birth(0)={:?}",
            process_birth(0)
        );
    }

    #[test]
    fn report_requires_matching_child_birth() {
        let fixture = super::super::tests::Fixture::new();
        let spec = fixture.spec();
        let (owner_read, owner_write) = pipe().unwrap();
        let mut owner = OwnerGuard {
            pipe: std::fs::File::from(owner_write),
            child: None,
            _copy: spec.executable.verify_at_spawn().unwrap(),
        };
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let birth = process_birth(child.id()).unwrap();
        let (report_read, report_write) = pipe().unwrap();
        writeln!(
            std::fs::File::from(report_write),
            "{} {}",
            child.id(),
            birth + 1
        )
        .unwrap();
        let result = read_child_report(&mut owner, std::process::id(), report_read, 100);
        let unarmed = owner.child.is_none();
        drop(owner);
        let alive = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        drop(owner_read);
        assert!(result.unwrap_err().contains("generation changed"));
        assert!(unarmed);
        assert!(alive, "a refused birth signalled the live child");
    }

    #[test]
    fn valid_report_arms_only_the_matching_child() {
        use std::os::unix::process::ExitStatusExt;
        let fixture = super::super::tests::Fixture::new();
        let spec = fixture.spec();
        let (owner_read, owner_write) = pipe().unwrap();
        let mut owner = OwnerGuard {
            pipe: std::fs::File::from(owner_write),
            child: None,
            _copy: spec.executable.verify_at_spawn().unwrap(),
        };
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let birth = process_birth(child.id()).unwrap();
        let (report_read, report_write) = pipe().unwrap();
        writeln!(std::fs::File::from(report_write), "{} {birth}", child.id()).unwrap();
        let report = read_child_report(&mut owner, std::process::id(), report_read, 100);
        drop(owner);
        let stopped = child.wait().unwrap();
        drop(owner_read);
        let (pid, reported_birth) = report.unwrap();
        assert_eq!((pid.get() as u32, reported_birth), (child.id(), birth));
        assert_eq!(stopped.signal(), Some(libc::SIGKILL));
        assert_eq!(unsafe { libc::kill(std::process::id() as i32, 0) }, 0);
    }

    #[test]
    fn watcher_profile_owns_only_post_fork_lifetime() {
        let profile =
            super::super::super::macos_profile::render_watch_profile(Path::new("/watcher"))
                .unwrap();
        assert!(!profile.contains("process-fork"));
        assert!(!profile.contains("process-exec"));
        assert!(profile.contains("(allow signal (target children))"));
    }

    #[test]
    fn watcher_copy_uses_home_for_nested_storage() {
        let fixture = super::super::tests::Fixture::new();
        let mut spec = fixture.spec();
        let home = std::fs::canonicalize(spec.executable.home_data_dir().unwrap()).unwrap();
        let nested = spec.root.path.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let meta = nested.metadata().unwrap();
        spec.root = os_entry::CheckedDirectory {
            path: &nested,
            dev: meta.dev(),
            ino: meta.ino(),
        };
        TEST_REPORT.with(|report| report.set(Some("eof")));
        let result = macos_start(spec);
        TEST_REPORT.with(|report| report.set(None));
        let error = match result {
            Ok(_) => panic!("test watcher started"),
            Err(error) => error,
        };
        assert!(error.contains("invalid pid/birth report"), "{error}");
        let copied = TEST_WATCH_PATH.with(|path| path.borrow().clone().unwrap());
        assert!(copied.starts_with(&home), "{copied:?}");
        assert!(!copied.starts_with(nested.parent().unwrap()), "{copied:?}");
        assert!(!copied.exists(), "refused watcher copy was retained");
    }

    #[test]
    fn watcher_fence_failure_keeps_checked_child_behind_gate() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("unconfined-child");
        let (report_read, report_write) = pipe().unwrap();
        let (input_read, input_write) = pipe().unwrap();
        let report = report_write.as_raw_fd();
        let input = input_read.as_raw_fd();
        let mut command = Command::new(std::env::current_exe().unwrap());
        configure_test_watch(&mut command);
        // If installation is skipped, this executable leaves proof before EOF.
        let args: Vec<Vec<u8>> = ["-p", "(version 1)(allow default)", "/usr/bin/touch"]
            .into_iter()
            .map(|arg| arg.as_bytes().to_vec())
            .chain(std::iter::once(marker.as_os_str().as_bytes().to_vec()))
            .collect();
        command.env(
            "ELASTOS_CHILD_WATCH",
            serde_json::to_string(&(report, input, args, "(invalid-watcher-profile)")).unwrap(),
        );
        unsafe {
            command.pre_exec(move || {
                for fd in [report, input] {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        struct Watcher(std::process::Child);
        impl Drop for Watcher {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut watcher = Watcher(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        drop((report_write, input_read, input_write));
        let mut report = std::fs::File::from(report_read);
        let fd = report.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let mut byte = [0];
        let mut read_report = || loop {
            match report.read(&mut byte) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                result => break result,
            }
        };
        // A refused fence exits without reporting. Another parallel child may
        // inherit the raw pipe end before high_fd sets CLOEXEC, so EOF alone
        // cannot prove this watcher has finished.
        let (reported, status) = loop {
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut poll, 1, 20) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "{error}");
            } else if ready > 0 {
                match read_report() {
                    Ok(n) => break (n, None),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("watcher report: {error}"),
                }
            }
            if let Some(status) = watcher.0.try_wait().unwrap() {
                // Drain a pre-exit report even if an inherited writer holds
                // the pipe open. The read is nonblocking in either case.
                let reported = match read_report() {
                    Ok(n) => n,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => 0,
                    Err(error) => panic!("exited watcher report: {error}"),
                };
                break (reported, Some(status));
            }
        };
        // A planted skipped install reports the pid. Release that row's gate
        // so its attempted unconfined execution is also observable.
        if reported > 0 {
            watcher.0.stdin.as_mut().unwrap().write_all(b"1").unwrap();
        }
        let status = status.unwrap_or_else(|| watcher.0.wait().unwrap());
        assert!(!status.success());
        assert_eq!(reported, 0, "failed fence reported a runnable child");
        assert!(!marker.exists(), "failed fence released the child gate");
    }
}
