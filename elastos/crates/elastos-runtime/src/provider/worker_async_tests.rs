//! N04: native feasibility tests; run commands live with the probe fixture.
use super::*;
use std::time::{Duration, Instant};

const BOUND: Duration = Duration::from_secs(2);
const NATIVE_TIMEOUT: Duration = Duration::from_secs(60);

fn probe(root: &std::path::Path) -> crate::provider::CheckedExecutable {
    let path = std::env::var_os("ELASTOS_TEST_ASYNC_PROBE")
        .expect("set ELASTOS_TEST_ASYNC_PROBE to the built async_engine_probe example");
    crate::provider::CheckedExecutable::for_test(std::path::Path::new(&path))
        .with_home_data_dir(root)
}

fn pipe() -> (OwnedFd, OwnedFd) {
    let mut fds = [-1; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    for fd in fds {
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
}

fn launch(root: &std::path::Path, input: Option<OwnedFd>) -> super::Launched {
    let (read, write) = pipe();
    let (output, child_output) = pipe();
    super::start_path_allow(
        "elastos-component-worker",
        &authority(),
        &probe(root),
        root,
        super::ChildStdio {
            stdin: input.unwrap_or(read),
            stdout: child_output,
            to_child: write,
            from_child: output,
        },
    )
    .expect("S1 fenced async launch")
}

// Print diagnostics on success and unwind. Declare before Reap so failure
// cleanup closes the worker's stderr writer before collecting the capture.
struct ReportStderr {
    stderr: Option<super::WorkerStderr>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reporter: Option<std::thread::JoinHandle<()>>,
}
impl ReportStderr {
    fn new(stderr: Option<super::WorkerStderr>) -> Self {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reporter = stderr.as_ref().map(|stderr| {
            let captured = stderr.captured.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    if let Some(capture) =
                        captured.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
                    {
                        if !capture.bytes.is_empty() {
                            eprintln!(
                                "N04 worker stderr: {}",
                                String::from_utf8_lossy(&capture.bytes)
                            );
                            capture.bytes.clear();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        });
        Self {
            stderr,
            done,
            reporter,
        }
    }
}
impl Drop for ReportStderr {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
        if self
            .reporter
            .take()
            .is_some_and(|reporter| reporter.join().is_err())
        {
            eprintln!("N04 worker stderr reporter panicked");
        }
        if let Some(stderr) = self.stderr.take() {
            let (bytes, error) = stderr.take_bounded(Duration::from_millis(250));
            if !bytes.is_empty() {
                eprintln!("N04 worker stderr: {}", String::from_utf8_lossy(&bytes));
            }
            if let Some(error) = error {
                eprintln!("N04 worker stderr capture: {error}");
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn atomic_write(root: &std::path::Path, name: &str, value: &str) {
    let temporary = root.join(format!("{name}.tmp"));
    std::fs::write(&temporary, value).unwrap();
    std::fs::rename(temporary, root.join(name)).unwrap();
}

struct Reap(i32);
impl Drop for Reap {
    fn drop(&mut self) {
        if self.0 <= 0 {
            return;
        }
        unsafe {
            libc::kill(self.0, libc::SIGKILL);
            // Direct children belong to this owner. Orphans belong to the OS
            // reaper; ECHILD still requires an independent absence check.
            while libc::waitpid(self.0, std::ptr::null_mut(), 0) < 0 {
                if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                    break;
                }
            }
        }
        let deadline = Instant::now() + BOUND;
        loop {
            if unsafe { libc::kill(self.0, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return;
            }
            if Instant::now() >= deadline {
                eprintln!("N04 cleanup failed: worker PID {} remains", self.0);
                if !std::thread::panicking() {
                    panic!("orphan cleanup failed");
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

// Reader uses poll before each byte: a wedged worker cannot hang the test.
fn line(reader: &mut std::fs::File) -> String {
    let deadline = Instant::now() + NATIVE_TIMEOUT;
    let mut bytes = Vec::new();
    loop {
        let mut poll = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        assert!(left > 0, "worker phase timed out");
        assert!(
            unsafe { libc::poll(&mut poll, 1, left.min(i32::MAX as u128) as i32) } > 0,
            "worker output timed out: {}",
            std::io::Error::last_os_error()
        );
        let mut byte = [0];
        reader
            .read_exact(&mut byte)
            .expect("worker exited before expected phase");
        if byte[0] == b'\n' {
            return String::from_utf8(bytes).unwrap();
        }
        bytes.push(byte[0]);
        assert!(bytes.len() < 256, "closed probe line bound");
    }
}

#[cfg(target_os = "linux")]
fn threads(pid: i32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Threads:"))?
        .trim()
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
fn threads(pid: i32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    u64::try_from(unsafe { info.assume_init() }.pti_threadnum).ok()
}

#[test]
fn p213_async_runner_under_worker_fence() {
    let root = tempfile::tempdir().unwrap();
    let launched = launch(root.path(), None);
    let _stderr;
    let mut reap = Reap(launched.pid);
    _stderr = ReportStderr::new(launched.stderr);
    let mut writer = std::fs::File::from(launched.to_child);
    let reader = std::fs::File::from(launched.from_child);
    // Sample from before engine initialization through compilation and execution.
    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done = finished.clone();
    let pid = launched.pid;
    let sampler = std::thread::spawn(move || {
        let mut peak = 0;
        while !done.load(std::sync::atomic::Ordering::Acquire) {
            let Some(count) = threads(pid) else { break };
            peak = peak.max(count);
            std::thread::sleep(Duration::from_millis(1));
        }
        peak
    });
    writer
        .write_all(b"{\"op\":\"launch_verified\"}\nn")
        .unwrap();
    let output = std::thread::spawn(move || {
        let mut reader = reader;
        let compile = line(&mut reader);
        assert!(compile.starts_with("compile_us="), "{compile}");
        assert_eq!(line(&mut reader), "async_callback_cancel_ok");
        compile
    });
    // Bound the entire probe, including its cancellation check.
    let deadline = Instant::now() + NATIVE_TIMEOUT;
    while !output.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    finished.store(true, std::sync::atomic::Ordering::Release);
    let peak_threads = sampler.join().expect("thread sampling");
    assert!(output.is_finished(), "async probe wedged");
    let compile = output.join().expect("async probe assertions");
    writer.write_all(b"x").unwrap();
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let mut status = 0;
    let deadline = Instant::now() + BOUND;
    loop {
        let waited = unsafe { libc::wait4(pid, &mut status, libc::WNOHANG, usage.as_mut_ptr()) };
        if waited == pid {
            break;
        }
        assert_eq!(waited, 0);
        assert!(Instant::now() < deadline, "probe exit timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
    reap.0 = 0;
    assert!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "status {status}"
    );
    let usage = unsafe { usage.assume_init() };
    #[cfg(target_os = "linux")]
    let peak_bytes = usage.ru_maxrss as u64 * 1024;
    #[cfg(target_os = "macos")]
    let peak_bytes = usage.ru_maxrss as u64;
    assert!(peak_bytes > 0);
    assert!(
        peak_threads >= 3,
        "main, epoch and compiler/runner threads must be observed"
    );
    println!("N04 os={} arch={} peak_rss_bytes={peak_bytes} sampled_peak_threads={peak_threads} sample_ms=1 {compile}",
        std::env::consts::OS, std::env::consts::ARCH);
}

#[cfg(target_os = "macos")]
#[test]
fn p213_macos_parent_loss_wedge() {
    const ROOT: &str = "ELASTOS_N04_WEDGE_ROOT";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = std::path::PathBuf::from(root);
        // The outer observer retains the writer to this pipe after killing
        // Home. The worker's blocked control reader cannot observe EOF.
        let input = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
        assert!(input >= 0);
        let launched = launch(&root, Some(unsafe { OwnedFd::from_raw_fd(input) }));
        let _stderr;
        let mut worker_reap = Reap(launched.pid);
        _stderr = ReportStderr::new(launched.stderr);
        atomic_write(&root, "pid", &launched.pid.to_string());
        let mut reader = std::fs::File::from(launched.from_child);
        let expected = std::env::var("ELASTOS_N04_WEDGE_PHASE").unwrap();
        loop {
            if line(&mut reader) == expected {
                break;
            }
        }
        atomic_write(&root, "phase", &expected);
        // The observer now owns the published worker PID.
        worker_reap.0 = 0;
        // Keep descriptors, verified executable and launcher ownership alive.
        loop {
            std::thread::park();
        }
    }
    let mut failed = Vec::new();
    for (mode, phase) in [(b'c', "compiling"), (b'i', "idle"), (b'b', "blocked")] {
        let root = tempfile::tempdir().unwrap();
        let mut home = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::os_entry::worker_tests::async_fence::p213_macos_parent_loss_wedge",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ROOT, root.path())
            .env("ELASTOS_N04_WEDGE_PHASE", phase)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut home_reap = Reap(home.id() as i32);
        let mut writer = home.stdin.take().unwrap();
        writer.write_all(b"{\"op\":\"launch_verified\"}\n").unwrap();
        writer.write_all(&[mode]).unwrap();
        let deadline = Instant::now() + NATIVE_TIMEOUT;
        while !root.path().join("pid").exists() && Instant::now() < deadline {
            assert!(home.try_wait().unwrap().is_none(), "Home fixture exited");
            std::thread::sleep(Duration::from_millis(1));
        }
        let pid: i32 = std::fs::read_to_string(root.path().join("pid"))
            .expect("worker PID")
            .parse()
            .unwrap();
        let mut worker_reap = Reap(pid);
        while !root.path().join("phase").exists() && Instant::now() < deadline {
            assert!(
                home.try_wait().unwrap().is_none(),
                "Home fixture exited before {phase}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            root.path().join("phase").exists(),
            "worker never reached {phase}"
        );
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            0,
            "worker must be alive at Home loss"
        );
        let killed = Instant::now();
        home.kill().unwrap();
        home.wait().unwrap();
        home_reap.0 = 0;
        let deadline = killed + BOUND;
        while !process_group_absent(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let gone = process_group_absent(pid);
        let members = living_members(pid).map(|found| found.len());
        println!(
            "N04 parent_loss phase={phase} bound_ms={} elapsed_ms={} absent={gone}",
            BOUND.as_millis(),
            killed.elapsed().as_millis()
        );
        println!("N04 parent_loss phase={phase} members={members:?}");
        if gone {
            worker_reap.0 = 0;
        } else {
            failed.push(phase);
            // The row is already failed. Signal the whole group so a child
            // that outlived the leader does not remain after the test.
            let group = unsafe { libc::getpgid(pid) };
            let leads = group == pid;
            let occupied = matches!(members, Some(count) if count > 0);
            if pid > 1 && (leads || occupied) {
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        }
        // Cleanup runs only after recording failure. A killed leftover stays a
        // failed row; ESRCH requires even an orphan zombie to have been reaped.
        drop(worker_reap);
        drop(writer);
    }
    assert!(
        failed.is_empty(),
        "worker process group survived Home loss: {failed:?}"
    );
}

// PROC_PGRP_ONLY from the macOS SDK's sys/proc_info.h. libc exports the call.
#[cfg(target_os = "macos")]
const PROC_PGRP_ONLY: u32 = 2;

#[cfg(target_os = "macos")]
fn pid_esrch(pid: i32) -> bool {
    let result = unsafe { libc::kill(pid, 0) };
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Every live member of `leader`'s process group, or None when the listing
/// cannot prove the set. A reaped PID is not a member.
#[cfg(target_os = "macos")]
fn living_members(leader: i32) -> Option<Vec<i32>> {
    if leader <= 1 {
        return None;
    }
    let Ok(group) = u32::try_from(leader) else {
        return None;
    };
    let mut pids = [0 as libc::pid_t; 128];
    let buffer_size = std::mem::size_of_val(&pids) as libc::c_int;
    unsafe { *libc::__error() = 0 };
    let bytes = unsafe {
        libc::proc_listpids(PROC_PGRP_ONLY, group, pids.as_mut_ptr().cast(), buffer_size)
    };
    if bytes < 0
        || bytes >= buffer_size
        || !(bytes as usize).is_multiple_of(std::mem::size_of::<libc::pid_t>())
    {
        return None;
    }
    let mut members = Vec::new();
    let count = bytes as usize / std::mem::size_of::<libc::pid_t>();
    for &pid in &pids[..count] {
        if pid > 0 && still_in_group(pid, leader) {
            members.push(pid);
        }
    }
    Some(members)
}

#[cfg(target_os = "macos")]
fn still_in_group(pid: libc::pid_t, leader: libc::pid_t) -> bool {
    let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
    let expected = std::mem::size_of_val(&info) as libc::c_int;
    unsafe { *libc::__error() = 0 };
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDT_SHORTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdshortinfo).cast(),
            expected,
        )
    };
    if bytes != expected {
        return std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    }
    let Ok(group) = u32::try_from(leader) else {
        return false;
    };
    info.pbsi_pgid == group
}

/// The leader has been reaped and no process remains in its group.
#[cfg(target_os = "macos")]
fn process_group_absent(leader: i32) -> bool {
    if leader <= 1 {
        return false;
    }
    let Some(members) = living_members(leader) else {
        return false;
    };
    let group_result = unsafe { libc::kill(-leader, 0) };
    let group_gone =
        group_result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    members.is_empty() && pid_esrch(leader) && group_gone
}

#[cfg(target_os = "macos")]
struct GroupCleanup(i32);
#[cfg(target_os = "macos")]
impl Drop for GroupCleanup {
    fn drop(&mut self) {
        if self.0 > 1 {
            unsafe { libc::kill(-self.0, libc::SIGKILL) };
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn p213_group_absence_sees_a_member_after_the_leader_exits() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut leader = Command::new("/bin/sh")
        .args(["-c", "sleep 30 & wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = i32::try_from(leader.id()).unwrap();
    let _cleanup = GroupCleanup(pid);
    let deadline = Instant::now() + BOUND;
    let mut saw_member = false;
    while Instant::now() < deadline {
        let count = living_members(pid).map(|found| found.len()).unwrap_or(0);
        if count >= 2 {
            saw_member = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(saw_member, "the fixture group did not grow past its leader");
    leader.kill().unwrap();
    leader.wait().unwrap();
    assert!(
        !process_group_absent(pid),
        "a surviving group member must keep the worker present"
    );
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    let deadline = Instant::now() + BOUND;
    while !process_group_absent(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        process_group_absent(pid),
        "the process group must be gone after its members exit"
    );
}
