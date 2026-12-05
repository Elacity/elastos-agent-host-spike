use super::*;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// Re-exec keeps forked children out of the Rust test harness's address space.
const TEST: &str = "parent_watch::tests::startup_parent_loss";
const ROLE: &str = "ELASTOS_WATCH_TEST_ROLE";

struct Cleanup(i32);
impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.0 > 0 {
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                while libc::waitpid(self.0, std::ptr::null_mut(), 0) < 0 {
                    if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                        break;
                    }
                }
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while unsafe { libc::kill(self.0, 0) } == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                unsafe { libc::kill(self.0, 0) },
                -1,
                "startup cleanup left a process"
            );
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        }
    }
}

fn read_line(reader: &mut impl AsRawFd) -> String {
    let mut bytes = Vec::new();
    loop {
        let mut poll = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert!(
            unsafe { libc::poll(&mut poll, 1, 2000) } > 0,
            "startup handshake timed out"
        );
        let mut byte = 0u8;
        assert_eq!(
            unsafe { libc::read(reader.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            1
        );
        if byte == b'\n' {
            return String::from_utf8(bytes).unwrap();
        }
        bytes.push(byte);
        assert!(bytes.len() < 100);
    }
}

fn command(role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
        .env(ROLE, role);
    command
}

#[test]
fn orphan_parent_exits_before_registering() {
    const CHILD: &str = "ELASTOS_WATCH_ORPHAN_TEST";
    if std::env::var_os(CHILD).is_some() {
        // Stop at the existing test hook if the PID 1 guard is deleted.
        // A later kqueue refusal or parent recheck cannot hide that regression.
        let _ = arm(1, || unsafe { libc::_exit(42) }, || {}, || {});
        unsafe { libc::_exit(43) };
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "parent_watch::tests::orphan_parent_exits_before_registering",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(1),
        "an orphan must exit at the PID guard"
    );
}

#[test]
fn startup_parent_loss() {
    match std::env::var(ROLE).as_deref() {
        Ok("home") => {
            // Home spawns the worker directly. The worker reads getppid.
            let mut worker = command("worker").spawn().unwrap();
            // Preserve launch ownership until the observer kills this Home.
            let _ = worker.wait();
            panic!("worker ended before Home loss");
        }
        Ok("worker") => {
            let parent = unsafe { libc::getppid() };
            assert!(
                std::env::var_os("ELASTOS_WORKER_HOME_PID").is_none(),
                "the worker environment must not carry Home's PID"
            );
            println!("worker={}", std::process::id());
            let pause = || {
                println!("race_ready");
                std::io::stdout().flush().unwrap();
                let mut byte = [0];
                std::io::stdin().read_exact(&mut byte).unwrap();
                // The observer has killed and reaped Home before releasing us.
                assert_ne!(unsafe { libc::getppid() }, parent);
            };
            let stage = std::env::var("ELASTOS_WATCH_TEST_STAGE").unwrap();
            let result = if stage == "armed" {
                watch_home()
            } else {
                arm(
                    parent,
                    || {
                        if stage == "before" {
                            pause();
                        }
                    },
                    || {
                        if stage == "after" {
                            pause();
                        }
                    },
                    || {
                        // Reaching thread creation after the deterministic
                        // parent loss means the startup check admitted an orphan.
                        // Hold here so a queued event cannot mask that failure.
                        loop {
                            std::thread::park();
                        }
                    },
                )
            };
            if result.is_err() {
                unsafe { libc::_exit(1) };
            }
            if stage == "armed" {
                println!("race_ready");
                std::io::stdout().flush().unwrap();
            }
            // A missing supervisor remains wedged even with input held open.
            loop {
                std::thread::park();
            }
        }
        _ => {}
    }
    for stage in ["before", "after", "armed"] {
        let mut home = command("home")
            .env("ELASTOS_WATCH_TEST_STAGE", stage)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut home_cleanup = Cleanup(home.id() as i32);
        let mut input = home.stdin.take().unwrap();
        let mut output = home.stdout.take().unwrap();
        let pid = loop {
            let line = read_line(&mut output);
            // The harness can prefix its test name to the first printed line.
            if let Some((_, value)) = line.split_once("worker=") {
                break value.parse::<i32>().unwrap();
            }
        };
        let mut worker_cleanup = Cleanup(pid);
        while read_line(&mut output) != "race_ready" {}
        let killed = Instant::now();
        home.kill().unwrap();
        home.wait().unwrap();
        home_cleanup.0 = 0;
        if stage != "armed" {
            input.write_all(b"x").unwrap();
        }
        let absent = || unsafe { libc::kill(pid, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        while !absent() && killed.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(absent(), "worker survived startup race {stage}");
        worker_cleanup.0 = 0;
        println!(
            "N04b startup_race={stage} absent=true elapsed_ms={}",
            killed.elapsed().as_millis()
        );
    }
}
