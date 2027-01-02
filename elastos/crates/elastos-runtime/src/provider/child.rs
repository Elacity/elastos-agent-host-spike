//! Generic confined children. Admission stays with Runtime; each pid has one reaper.
use super::{
    os_entry::{self, CheckedDirectory, ChildStdio, Launched},
    rights::AdmittedRights,
    rights_table::RuntimeProviderId,
    CheckedExecutable,
};
use elastos_provider_fence::ForkChild;
use std::os::fd::OwnedFd;

/// Runtime constructs this only after admission and directory checks.
/// Runtime may supply an engine plan in place of the provider storage renderer.
pub struct ChildSpec<'a> {
    pub(super) model: Option<&'a super::model_plan::ModelInputs>,
    pub(super) engine: Option<(
        &'a elastos_common::ProviderAuthority,
        &'a super::engine_plan::EngineInputs,
        &'a super::engine_plan::StagedLibraries,
        std::os::fd::BorrowedFd<'a>,
    )>,
    pub(super) root: Option<CheckedDirectory<'a>>,
    pub(super) provider: RuntimeProviderId,
    pub(super) admitted: AdmittedRights,
    pub(super) executable: CheckedExecutable,
    pub(super) args: Vec<std::ffi::CString>,
    pub(super) stdio: ChildStdio,
    pub(super) helper: Option<super::helper_plan::AdmittedHelper>,
}

pub(super) struct Started {
    pub launched: Launched,
    pub network: super::engine_plan::NetworkIsolation,
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    pub owner: OwnerGuard,
}

/// The process handle owns termination; its background task owns waitpid.
pub struct Child {
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    stop_channel: std::sync::Arc<std::sync::Mutex<Option<std::fs::File>>>,
    pub process: ForkChild,
    pub payload_generation: (u32, u64),
    /// Linux engines start only with a confirmed private network namespace.
    /// Runtime confirms private Linux network isolation before accepting an engine.
    pub network: super::engine_plan::NetworkIsolation,
    pub to_child: OwnedFd,
    pub from_child: OwnedFd,
}

impl Child {
    #[cfg(test)]
    pub(super) fn with_test_reaper(process: ForkChild, payload_generation: (u32, u64)) -> Self {
        let null = std::fs::File::open("/dev/null").unwrap();
        Self {
            #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
            stop_channel: std::sync::Arc::new(std::sync::Mutex::new(None)),
            process,
            payload_generation,
            network: Default::default(),
            to_child: null.try_clone().unwrap().into(),
            from_child: null.into(),
        }
    }

    /// The watcher retains its one reap on macOS; Linux signals its owned child.
    #[cfg(unix)]
    pub fn request_stop(&self) {
        #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
        self.stop_channel
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        #[cfg(not(all(target_os = "macos", not(elastos_unsupported_os_check))))]
        self.process.signal_kill();
    }
}

#[cfg(test)]
thread_local! { pub(in crate::provider) static CHECKED_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
fn note_checked_start() {
    CHECKED_STARTS.with(|starts| starts.set(starts.get() + 1));
}
#[cfg(not(test))]
fn note_checked_start() {}

pub fn start(spec: ChildSpec<'_>) -> Result<Child, String> {
    tokio::runtime::Handle::try_current()
        .map_err(|_| "child start refused: a Runtime reaper is required")?;
    if let Some(inputs) = spec.model {
        inputs.check()?;
    }
    if let Some((_, inputs, _, _)) = spec.engine {
        super::engine_plan::socket_path(&inputs.bind_dir)?;
    }
    note_checked_start();
    let started = os_entry::start_generic_child(spec)?;
    let network = started.network;
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    let payload_generation = {
        let (pid, birth) = started
            .owner
            .child
            .ok_or("child start refused: payload generation unavailable")?;
        (pid.get() as u32, birth)
    };
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    let stop_channel = started.owner.pipe.clone();
    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        not(all(target_os = "macos", not(elastos_unsupported_os_check)))
    ))]
    let payload_generation = {
        let pid = started.launched.pid as u32;
        let Some(birth) = super::local_model_broker::process_birth(pid) else {
            drop(ForkChild::start_with_guard(started.launched.pid, started));
            return Err("child start refused: payload generation unavailable".into());
        };
        (pid, birth)
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let payload_generation = (0, 0);
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    ))]
    let guard = started.launched.prepared;
    #[cfg(not(all(
        not(elastos_unsupported_os_check),
        any(target_os = "linux", target_os = "macos")
    )))]
    let guard = ();
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    let guard = (guard, started.owner);
    let process = ForkChild::start_with_guard(started.launched.pid, guard)
        .map_err(|error| error.to_string())?;
    Ok(Child {
        #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
        stop_channel,
        process,
        payload_generation,
        network,
        to_child: started.launched.to_child,
        from_child: started.launched.from_child,
    })
}

#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
#[path = "child_macos.rs"]
mod macos;
#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
pub(super) use macos::{macos_start, OwnerGuard};

/// Enter before the CLI creates threads. The watch process has a private owner pipe.
/// An environment entry alone grants no Runtime rights; the watcher installs its
/// child's Seatbelt profile and keeps only the supplied descriptors.
pub fn watch_reexec() -> Result<bool, String> {
    if std::env::var_os("ELASTOS_CHILD_WATCH").is_none() {
        return Ok(false);
    }
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    {
        macos::watch()?;
        Ok(true)
    }
    #[cfg(not(all(target_os = "macos", not(elastos_unsupported_os_check))))]
    {
        Err("child watcher refused: this operating system has no watcher arm".into())
    }
}

#[cfg(test)]
pub(in crate::provider) mod tests {
    use super::*;
    use elastos_common::test_process::TestCommand as _;
    use sha2::{Digest, Sha256};
    use std::{
        ffi::CString,
        io::{Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, PermissionsExt},
        },
        path::{Path, PathBuf},
    };

    /// The fence's reap hold is one process-wide slot, so its tests take turns.
    pub(in crate::provider) static REAP_HOLD_LOCK: tokio::sync::Mutex<()> =
        tokio::sync::Mutex::const_new(());

    #[test]
    fn watch_reexec_fixture() {
        if std::env::var_os("ELASTOS_CHILD_WATCH").is_some() {
            #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
            macos::test_report();
            assert!(watch_reexec().unwrap());
        }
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

    fn stdio() -> ChildStdio {
        let (stdin, to_child) = pipe();
        let (from_child, stdout) = pipe();
        ChildStdio {
            stdin,
            stdout,
            to_child,
            from_child,
        }
    }

    /// Each consumed end has its own pipe, so retained peers cannot keep it open.
    pub(in crate::provider) struct ClosurePeers {
        readers: [OwnedFd; 2],
        writers: [OwnedFd; 2],
    }

    pub(in crate::provider) fn stdio_with_closure_peers() -> (ChildStdio, ClosurePeers) {
        let (stdin, stdin_peer) = pipe();
        let (stdout_peer, stdout) = pipe();
        let (to_child_peer, to_child) = pipe();
        let (from_child, from_child_peer) = pipe();
        (
            ChildStdio {
                stdin,
                stdout,
                to_child,
                from_child,
            },
            ClosurePeers {
                readers: [stdout_peer, to_child_peer],
                writers: [stdin_peer, from_child_peer],
            },
        )
    }

    impl ClosurePeers {
        pub(in crate::provider) fn assert_closed(self) {
            // Rust test processes ignore SIGPIPE. Keep that disposition explicit
            // so a broken pipe is observed as EPIPE rather than a signal exit.
            assert_ne!(
                unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) },
                libc::SIG_ERR
            );
            // A concurrent fork can briefly hold a pipe until its CLOEXEC
            // sweep completes. Bound that wait; an actual leak still fails.
            let wait_for_close = |fd, events| {
                let mut poll = libc::pollfd {
                    fd,
                    events,
                    revents: 0,
                };
                assert!(
                    unsafe { libc::poll(&mut poll, 1, 5000) } > 0,
                    "pipe closure timed out"
                );
            };
            for peer in self.readers {
                let fd = peer.as_raw_fd();
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
                assert!(flags >= 0);
                assert_eq!(
                    unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
                    0
                );
                wait_for_close(fd, libc::POLLIN);
                let mut byte = [0u8];
                assert_eq!(
                    unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) },
                    0,
                    "write end remains open"
                );
            }
            for peer in self.writers {
                let fd = peer.as_raw_fd();
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
                assert!(flags >= 0);
                assert_eq!(
                    unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
                    0
                );
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let (written, error) = loop {
                    let written = unsafe { libc::write(fd, b"x".as_ptr().cast(), 1) };
                    let error = std::io::Error::last_os_error().raw_os_error();
                    if (written == -1 && error == Some(libc::EPIPE))
                        || std::time::Instant::now() >= deadline
                    {
                        break (written, error);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                };
                assert_eq!(written, -1, "read end remains open");
                assert_eq!(error, Some(libc::EPIPE));
            }
        }
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn probe_source() -> &'static str {
        include_str!("tests/child_probe_linux.c")
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    fn probe_source() -> &'static str {
        r#"
#include <unistd.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <poll.h>
int main(int argc, char **argv) {
    int stay = argc == 6 && argv[5][0] == 's';
    int last = stay ? argc - 1 : argc;
    int extra = 0; struct stat st;
    if (fstat(0, &st) != 0 || !S_ISFIFO(st.st_mode)) _exit(91);
    if (stay) {
        if (write(1, "READY\n", 6) != 6) _exit(92);
    } else {
        for (int fd = 3; fd < 65536; ++fd) if (fstat(fd, &st) == 0) ++extra;
        char out[2048]; int n = snprintf(out, sizeof out, "%s,%s fds=%d", argv[1], argv[2], extra);
        for (int i = 3; i < last; ++i) {
            int fd = open(argv[i], O_RDONLY); int error = errno; char data[16] = {0};
            int size = fd < 0 ? -1 : (int)read(fd, data, sizeof(data)-1);
            if (fd >= 0) close(fd);
            n += snprintf(out+n, sizeof(out)-n, " %s:%s:%d", i == 3 ? "inside" : "outside", size > 0 ? data : "denied", size < 0 ? error : 0);
        }
        out[n++] = '\n'; write(1, out, n);
    }
    char byte; while (read(0, &byte, 1) > 0) { if (write(1, &byte, 1) != 1) _exit(92); }
    if (stay) for (;;) poll(0, 0, 1000);
    _exit(0);
}
"#
    }
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn configure_probe_compiler(command: &mut std::process::Command) {
        command.args([
            "-O2",
            "-nostdlib",
            "-static",
            "-no-pie",
            "-ffreestanding",
            "-fno-builtin",
            "-fno-stack-protector",
            "-Wl,-e,_start",
        ]);
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    fn configure_probe_compiler(_command: &mut std::process::Command) {}

    pub(in crate::provider) struct Fixture {
        dir: tempfile::TempDir,
        root: PathBuf,
        executable: PathBuf,
    }
    impl Fixture {
        pub(in crate::provider) fn new() -> Self {
            let dir = if let Some(receipt) = std::env::var_os("ELASTOS_CHILD_OWNER_ROW") {
                tempfile::tempdir_in(Path::new(&receipt).parent().unwrap()).unwrap()
            } else {
                tempfile::tempdir().unwrap()
            };
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let base = std::fs::canonicalize(dir.path()).unwrap();
            let root = base.join("storage");
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("inside"), b"inside").unwrap();
            std::fs::write(base.join("outside"), b"outside").unwrap();
            let source = base.join("probe.c");
            let executable = base.join("probe");
            std::fs::write(&source, probe_source()).unwrap();
            let mut compiler = std::process::Command::new("cc");
            configure_probe_compiler(&mut compiler);
            let output = compiler
                .arg(&source)
                .arg("-o")
                .arg(&executable)
                .test_output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Self {
                dir,
                root,
                executable,
            }
        }
        pub(in crate::provider) fn spec(&self) -> ChildSpec<'_> {
            let meta = std::fs::metadata(&self.root).unwrap();
            let digest = format!(
                "sha256:{}",
                hex::encode(Sha256::digest(std::fs::read(&self.executable).unwrap()))
            );
            ChildSpec {
                model: None,
                engine: None,
                root: Some(CheckedDirectory {
                    path: &self.root,
                    dev: meta.dev(),
                    ino: meta.ino(),
                }),
                provider: RuntimeProviderId::Did,
                admitted: super::super::rights::admit_runtime_grant(RuntimeProviderId::Did),
                executable: CheckedExecutable::pinned(&self.executable, &digest)
                    .unwrap()
                    .with_home_data_dir(self.dir.path()),
                args: [
                    Path::new("a"),
                    Path::new("b"),
                    &self.root.join("inside"),
                    &self.root.parent().unwrap().join("outside"),
                ]
                .iter()
                .map(|path| {
                    use std::os::unix::ffi::OsStrExt;
                    CString::new(path.as_os_str().as_bytes()).unwrap()
                })
                .collect(),
                stdio: stdio(),
                helper: None,
            }
        }
    }

    fn poll_readable(fd: i32, deadline: std::time::Instant, label: &str) {
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "{label}: hang guard expired");
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let timeout = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
            let result = unsafe { libc::poll(&mut poll, 1, timeout) };
            if result > 0 {
                assert_eq!(poll.revents & libc::POLLNVAL, 0, "{label}: invalid fd");
                return;
            }
            if result < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::Interrupted,
                    "{label}: {error}"
                );
            }
        }
    }

    fn read_until_line(fd: &OwnedFd, needle: &str, hang_guard: std::time::Duration) -> String {
        let deadline = std::time::Instant::now() + hang_guard;
        let mut file = std::fs::File::from(fd.try_clone().unwrap());
        let mut result = Vec::new();
        loop {
            poll_readable(file.as_raw_fd(), deadline, needle);
            let mut byte = [0];
            match file.read(&mut byte) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                result => assert_eq!(result.unwrap(), 1, "child exited before {needle}"),
            }
            if byte[0] == b'\n' {
                let text = String::from_utf8(result).unwrap();
                if let Some(index) = text.find(needle) {
                    return text[index..].to_string();
                }
                result = Vec::new();
                continue;
            }
            result.push(byte[0]);
            assert!(result.len() < 4096);
        }
    }

    fn line(fd: &OwnedFd) -> String {
        read_until_line(fd, "a,b fds=", std::time::Duration::from_secs(60))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wait_ready(fd: &OwnedFd) {
        read_until_line(fd, "READY", std::time::Duration::from_secs(60));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn owner_crash_fixture() {
        let Some(receipt) = std::env::var_os("ELASTOS_CHILD_OWNER_ROW") else {
            return;
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let fixture = Fixture::new();
            let mut spec = fixture.spec();
            spec.args.push(CString::new("stay").unwrap());
            let started = os_entry::start_generic_child(spec).unwrap();
            wait_ready(&started.launched.from_child);
            let watcher = started.launched.pid;
            #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
            let engine = started.owner.child.unwrap().0.get() as u32;
            #[cfg(not(all(target_os = "macos", not(elastos_unsupported_os_check))))]
            let engine = watcher as u32;
            let birth = super::super::local_model_broker::process_birth(engine).unwrap();
            let _process = ForkChild::start_with_guard(watcher, started).unwrap();
            let receipt = PathBuf::from(receipt);
            let ready = receipt.with_extension("ready");
            std::fs::write(&ready, format!("{watcher} {engine} {birth}")).unwrap();
            std::fs::rename(ready, receipt).unwrap();
            std::future::pending::<()>().await;
        });
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn crash_row(kill_watcher: bool) {
        let temp = tempfile::tempdir().unwrap();
        let receipt = temp.path().join("pid");
        struct Owner {
            process: std::process::Child,
            engine: Option<(u32, u64)>,
        }
        impl Drop for Owner {
            fn drop(&mut self) {
                let _ = self.process.kill();
                let _ = self.process.wait();
                if let Some((pid, birth)) = self.engine {
                    if super::super::local_model_broker::process_birth(pid) == Some(birth) {
                        unsafe {
                            libc::kill(pid as i32, libc::SIGKILL);
                        }
                    }
                }
            }
        }
        let stderr = temp.path().join("owner.err");
        let process = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::child::tests::owner_crash_fixture",
                "--nocapture",
            ])
            .env("ELASTOS_CHILD_OWNER_ROW", &receipt)
            .stderr(std::process::Stdio::from(
                std::fs::File::create(&stderr).unwrap(),
            ))
            .spawn()
            .unwrap();
        let mut owner = Owner {
            process,
            engine: None,
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let record = loop {
            if let Ok(text) = std::fs::read_to_string(&receipt) {
                break text;
            }
            if let Some(status) = owner.process.try_wait().unwrap() {
                panic!(
                    "owner refused before the crash row: {status}\n{}",
                    std::fs::read_to_string(&stderr).unwrap()
                );
            }
            if std::time::Instant::now() >= deadline {
                owner.process.kill().unwrap();
                let status = owner.process.wait().unwrap();
                panic!(
                    "owner receipt hang guard expired: {status}\n{}",
                    std::fs::read_to_string(&stderr).unwrap()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let values: Vec<u64> = record
            .split_whitespace()
            .map(|word| word.parse().unwrap())
            .collect();
        assert_eq!(values.len(), 3);
        owner.engine = Some((values[1] as u32, values[2]));
        if kill_watcher {
            assert_eq!(unsafe { libc::kill(values[0] as i32, libc::SIGKILL) }, 0);
        } else {
            owner.process.kill().unwrap();
            owner.process.wait().unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        let at_50ms = super::super::local_model_broker::process_birth(values[1] as u32);
        std::thread::sleep(std::time::Duration::from_millis(4950));
        let at_5s = super::super::local_model_broker::process_birth(values[1] as u32);
        if kill_watcher {
            owner.process.kill().unwrap();
            owner.process.wait().unwrap();
        }
        if at_5s == Some(values[2]) {
            unsafe {
                libc::kill(values[1] as i32, libc::SIGKILL);
            }
        }
        assert_ne!(
            at_50ms,
            Some(values[2]),
            "child survived owner/watcher crash at 50 ms"
        );
        assert_ne!(
            at_5s,
            Some(values[2]),
            "child survived owner/watcher crash at 5 s"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn owner_sigkill_kills_child_at_50ms_and_5s() {
        crash_row(false);
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn watcher_sigkill_kills_child_at_50ms_and_5s() {
        crash_row(true);
    }

    /// A guard only waits for its child's end and for Home's. While the child
    /// sleeps the guard sleeps too, and the child's end still wakes it.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn the_guard_of_a_sleeping_child_sleeps() {
        // How often the system has put this program on a processor.
        fn wakes(pid: i32) -> i32 {
            let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
            let info_at = (&raw mut info).cast();
            let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, info_at, size) };
            assert_eq!(read, size, "{}", std::io::Error::last_os_error());
            info.pti_csw
        }
        let fixture = Fixture::new();
        let mut spec = fixture.spec();
        spec.args.push(CString::new("stay").unwrap());
        let mut child = start(spec).unwrap();
        wait_ready(&child.from_child);
        let guard = child.process.pid().get();
        let before = wakes(guard);
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let woke = wakes(guard) - before;
        let payload = child.payload_generation.0 as i32;
        assert_eq!(unsafe { libc::kill(payload, libc::SIGKILL) }, 0);
        let limit = std::time::Duration::from_secs(60);
        let status = tokio::time::timeout(limit, child.process.status_mut()).await;
        let status = status.expect("the guard slept past its child's end");
        child.process.mark_reaped();
        assert_eq!(libc::WEXITSTATUS(status.unwrap()), 128 + libc::SIGKILL);
        assert!(woke < 10, "the guard woke {woke} times in one second");
    }

    #[test]
    fn unsupported_os_refuses_by_name_and_closes_every_pipe() {
        let fixture = Fixture::new();
        let mut spec = fixture.spec();
        let (stdio, peers) = stdio_with_closure_peers();
        spec.stdio = stdio;
        let error = os_entry::refuse_unsupported_os(
            spec.provider,
            &spec.admitted,
            spec.executable.path(),
            spec.root,
            spec.stdio,
            false,
        )
        .unwrap_err();
        assert!(
            error.contains("this operating system has no confinement"),
            "{error}"
        );
        peers.assert_closed();
    }

    #[tokio::test]
    async fn argv_descriptors_and_plan_reads_then_eof_and_exactly_one_reap() {
        let fixture = Fixture::new();
        let sentinel = std::fs::File::open(&fixture.executable).unwrap();
        let inherited = unsafe { libc::fcntl(sentinel.as_raw_fd(), libc::F_DUPFD, 3) };
        assert!(inherited >= 3);
        let _inherited = unsafe { OwnedFd::from_raw_fd(inherited) };
        let mut child = start(fixture.spec()).unwrap();
        let output = line(&child.from_child);
        assert!(
            output.starts_with("a,b fds=0 inside:inside:0 outside:denied:"),
            "{output}"
        );
        // The fence refuses the outside read on both systems; Seatbelt reports
        // the refusal as EPERM, Landlock as EACCES.
        #[cfg(target_os = "macos")]
        let refused = libc::EPERM;
        #[cfg(not(target_os = "macos"))]
        let refused = libc::EACCES;
        assert!(output.ends_with(&format!("denied:{refused}")), "{output}");
        let pid = child.process.pid().get();
        let mut writer = std::fs::File::from(child.to_child);
        writer.write_all(b"x").unwrap();
        poll_readable(
            child.from_child.as_raw_fd(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
            "stdin echo",
        );
        let mut reader = std::fs::File::from(child.from_child.try_clone().unwrap());
        let mut echo = [0];
        reader.read_exact(&mut echo).unwrap();
        assert_eq!(echo, *b"x");
        drop(writer);
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            child.process.status_mut(),
        )
        .await
        .unwrap()
        .unwrap();
        child.process.mark_reaped();
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 0);
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn model_child_executes_verified_installed_inode() {
        let mut fixture = Fixture::new();
        let base = std::fs::canonicalize(fixture.dir.path()).unwrap();
        std::fs::create_dir(base.join("bin")).unwrap();
        let installed = base.join("bin/model-provider");
        std::fs::rename(&fixture.executable, &installed).unwrap();
        fixture.executable = installed.clone();
        let config = super::super::bridge::ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        let inputs = super::super::model_plan::ModelInputs::new(&config, Vec::new()).unwrap();
        let mut spec = fixture.spec();
        spec.provider = RuntimeProviderId::Model;
        spec.admitted = super::super::rights::admit_runtime_grant(RuntimeProviderId::Model);
        spec.root = Some(inputs.root());
        spec.model = Some(&inputs);
        spec.args.push(CString::new("stay").unwrap());
        let mut child = start(spec).unwrap();
        wait_ready(&child.from_child);
        let actual =
            std::fs::read_link(format!("/proc/{}/exe", child.process.pid().get())).unwrap();
        child.request_stop();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            child.process.status_mut(),
        )
        .await
        .unwrap()
        .unwrap();
        child.process.mark_reaped();
        assert_eq!(actual, std::fs::canonicalize(installed).unwrap());
        assert!(!base.join("provider-copies").exists());
    }

    /// Runtime proof that Linux model-provider children chdir("/") and set
    /// RLIMIT_CORE to 0/0. Fails if `| RuntimeProviderId::Model` leaves
    /// `assemble`'s harden_process match.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn model_child_runs_with_root_cwd_and_zero_core_limit() {
        const ISOLATED: &str = "ELASTOS_MODEL_CORE_LIMIT_ISOLATED";
        if std::env::var_os(ISOLATED).is_none() {
            let test = concat!(
                "provider::child::tests::",
                "model_child_runs_with_root_cwd_and_zero_core_limit"
            );
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture", "--test-threads=1"])
                .env(ISOLATED, "1")
                .env("RUST_BACKTRACE", "1")
                .test_output()
                .unwrap();
            assert!(
                result.status.success(),
                "isolated model core-limit plant: {}\n--- plant stdout ---\n{}\n--- plant stderr ---\n{}",
                result.status,
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(work.path()).unwrap();
        let mut previous_core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut previous_core) },
            0
        );
        // Hosts with ulimit -Hc 0 only falsify cwd.
        if previous_core.rlim_max > 0 {
            let raised = libc::rlimit {
                rlim_cur: (1 << 20).min(previous_core.rlim_max),
                rlim_max: previous_core.rlim_max,
            };
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raised) }, 0);
        }
        let mut fixture = Fixture::new();
        let base = std::fs::canonicalize(fixture.dir.path()).unwrap();
        std::fs::create_dir(base.join("bin")).unwrap();
        let installed = base.join("bin/model-provider");
        std::fs::rename(&fixture.executable, &installed).unwrap();
        fixture.executable = installed;
        let config = super::super::bridge::ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        let inputs = super::super::model_plan::ModelInputs::new(&config, Vec::new()).unwrap();
        let mut spec = fixture.spec();
        spec.provider = RuntimeProviderId::Model;
        spec.admitted = super::super::rights::admit_runtime_grant(RuntimeProviderId::Model);
        spec.root = Some(inputs.root());
        spec.model = Some(&inputs);
        spec.args.push(CString::new("stay").unwrap());
        let mut child = start(spec).unwrap();
        wait_ready(&child.from_child);
        let pid = child.process.pid().get();
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap();
        assert_eq!(
            cwd,
            PathBuf::from("/"),
            "model-provider cwd must be / (got {cwd:?})"
        );
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
        let core = limits
            .lines()
            .find(|line| line.starts_with("Max core file size"))
            .expect("Max core file size row");
        let columns: Vec<_> = core.split_whitespace().collect();
        assert!(
            columns.len() >= 6,
            "unexpected Max core file size row: {core}"
        );
        // At 0 Linux would still hand a crash to a crash program, at 1 it does not.
        let none = previous_core.rlim_max.min(1).to_string();
        assert_eq!(columns[4], none, "soft RLIMIT_CORE must be {none}: {core}");
        assert_eq!(columns[5], none, "hard RLIMIT_CORE must be {none}: {core}");
        child.request_stop();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            child.process.status_mut(),
        )
        .await
        .unwrap()
        .unwrap();
        child.process.mark_reaped();
        assert_eq!(
            unsafe { libc::setrlimit(libc::RLIMIT_CORE, &previous_core) },
            0
        );
        std::env::set_current_dir(previous).unwrap();
    }

    #[tokio::test]
    async fn changed_digest_and_stale_directory_refuse_before_pid() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        std::fs::write(&fixture.executable, b"changed executable").unwrap();
        let error = start(spec).err().expect("changed bytes refuse");
        assert!(
            error.contains("checksum") || error.contains("digest"),
            "{error}"
        );
        let fixture = Fixture::new();
        let mut spec = fixture.spec();
        spec.root.as_mut().unwrap().ino = spec.root.as_ref().unwrap().ino.wrapping_add(1);
        let error = start(spec).err().expect("stale directory refuses");
        assert!(error.contains("checked directory"), "{error}");
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn missing_landlock_and_old_abi_refuse_before_launch() {
        let fixture = Fixture::new();
        for (abi, expected) in [
            (
                Err("linux confinement refused: Landlock unavailable".into()),
                "Landlock unavailable",
            ),
            (Ok(1), "Landlock ABI 1"),
        ] {
            let error = super::super::landlock_plan::with_kernel_abi_for_test(abi, || {
                start(fixture.spec())
            })
            .err()
            .expect("unsupported confinement refuses before a pid is returned");
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn shutting_down_the_callers_runtime_keeps_the_child_alive() {
        let (fixture, mut child) = std::thread::spawn(|| {
            let fixture = Fixture::new();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let child = runtime.block_on(async { start(fixture.spec()).unwrap() });
            runtime.shutdown_background();
            (fixture, child)
        })
        .join()
        .unwrap();
        line(&child.from_child);
        std::thread::sleep(std::time::Duration::from_secs(5));
        echo(&child);
        let pid = child.process.pid().get();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            let _ = child.process.status_mut().await;
            child.process.mark_reaped();
        });
        drop(fixture);
    }

    fn echo(child: &Child) {
        let mut writer = std::fs::File::from(child.to_child.try_clone().unwrap());
        writer.write_all(b"x").unwrap();
        poll_readable(
            child.from_child.as_raw_fd(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
            "live child echo",
        );
        let mut reader = std::fs::File::from(child.from_child.try_clone().unwrap());
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"x");
    }

    #[tokio::test]
    async fn cancelling_the_start_task_keeps_the_child_alive() {
        let (sent, received) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let fixture = Fixture::new();
            let child = start(fixture.spec()).unwrap();
            sent.send((fixture, child)).ok().unwrap();
            std::future::pending::<()>().await;
        });
        let (_fixture, mut child) = received.await.unwrap();
        let pid = child.process.pid().get();
        line(&child.from_child);
        task.abort();
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        echo(&child);
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = child.process.status_mut().await;
        child.process.mark_reaped();
    }
}
