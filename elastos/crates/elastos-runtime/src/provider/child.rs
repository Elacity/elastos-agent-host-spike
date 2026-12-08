//! Generic confined children. Admission stays with Runtime; each pid has one reaper.
use super::{
    os_entry::{self, CheckedDirectory, ChildStdio, Launched},
    rights::AdmittedRights,
    rights_table::RuntimeProviderId,
    CheckedExecutable,
};
use elastos_provider_fence::ForkChild;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

/// Exact helper executables and local services a child may use beyond its admitted rows,
/// from the provider's declaration. Both OS arms refuse every other one. A
/// TCP port is macOS only (Seatbelt `localhost`): Linux Landlock binds a port,
/// not an address. Linux Unix sockets require ABI 9 and a private network namespace.
/// Plain TCP declarations still refuse on Linux.
#[derive(Default)]
pub struct Declared {
    pub(super) helpers: Vec<PathBuf>,
    pub(super) tcp_connect: Vec<u16>,
    pub(super) unix_connect: Vec<PathBuf>,
}

impl Declared {
    /// Before any process: each helper is one absolute, Seatbelt-quotable executable
    /// file at its canonical path under an admitted exec row; each port is nonzero.
    pub(super) fn check(&self, admitted: &AdmittedRights) -> Result<(), String> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let exec = admitted.rows().iter().any(|r| r.id == "bound-executable");
        let bounded =
            self.helpers.len() <= 8 && self.tcp_connect.len() <= 8 && self.unix_connect.len() <= 8;
        if (!exec && !self.helpers.is_empty()) || !bounded || self.tcp_connect.contains(&0) {
            return Err("child start refused: at most 8 helpers under bound-executable and 8 nonzero TCP ports and 8 Unix sockets".into());
        }
        if !cfg!(target_os = "macos") && !self.tcp_connect.is_empty() {
            return Err("child start refused: a declared TCP port needs a loopback-only network namespace on Linux".into());
        }
        for path in &self.unix_connect {
            if !path.is_absolute()
                || path
                    .to_str()
                    .is_none_or(|s| s.contains(['"', '\\', '\n', '\r', '\0']))
                || !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
                || !std::fs::canonicalize(path).is_ok_and(|real| &real == path)
            {
                return Err(format!(
                    "child start refused: {} is not one exact Unix socket",
                    path.display()
                ));
            }
        }
        for helper in &self.helpers {
            let exact = helper.is_absolute()
                && helper
                    .to_str()
                    .is_some_and(|text| !text.contains(['"', '\\', '\n', '\r']))
                && std::fs::symlink_metadata(helper)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                && std::fs::canonicalize(helper).is_ok_and(|real| &real == helper);
            if !exact {
                return Err(format!(
                    "child start refused: declared helper {} is not one exact executable file",
                    helper.display()
                ));
            }
        }
        Ok(())
    }
}

/// Runtime constructs this only after admission and directory checks.
/// This seam has no model or engine caller in this slice.
pub struct ChildSpec<'a> {
    pub(super) root: CheckedDirectory<'a>,
    pub(super) provider: RuntimeProviderId,
    pub(super) admitted: AdmittedRights,
    pub(super) executable: CheckedExecutable,
    #[cfg(any(
        test,
        all(
            not(elastos_unsupported_os_check),
            any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )
        )
    ))]
    pub(super) args: Vec<std::ffi::CString>,
    pub(super) declared: Declared,
    pub(super) stdio: ChildStdio,
}

pub(super) struct Started {
    pub launched: Launched,
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    pub owner: OwnerGuard,
}

/// The process handle owns termination; its background task owns waitpid.
pub struct Child {
    pub process: ForkChild,
    pub to_child: OwnedFd,
    pub from_child: OwnedFd,
}

pub fn start(spec: ChildSpec<'_>) -> Result<Child, String> {
    tokio::runtime::Handle::try_current()
        .map_err(|_| "child start refused: a Runtime reaper is required")?;
    let started = os_entry::start_generic_child(spec)?;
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
        process,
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
    for (int fd = 3; fd < 65536; ++fd) if (fstat(fd, &st) == 0) ++extra;
    char out[2048]; int n = snprintf(out, sizeof out, "%s,%s fds=%d", argv[1], argv[2], extra);
    for (int i = 3; i < last; ++i) {
        int fd = open(argv[i], O_RDONLY); int error = errno; char data[16] = {0};
        int size = fd < 0 ? -1 : (int)read(fd, data, sizeof(data)-1);
        if (fd >= 0) close(fd);
        n += snprintf(out+n, sizeof(out)-n, " %s:%s:%d", i == 3 ? "inside" : "outside", size > 0 ? data : "denied", size < 0 ? error : 0);
    }
    out[n++] = '\n'; write(1, out, n);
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
                .output()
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
                "sha256:{:x}",
                Sha256::digest(std::fs::read(&self.executable).unwrap())
            );
            ChildSpec {
                root: CheckedDirectory {
                    path: &self.root,
                    dev: meta.dev(),
                    ino: meta.ino(),
                },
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
                declared: Declared::default(),
                stdio: stdio(),
            }
        }
    }

    fn line(fd: &OwnedFd) -> String {
        let mut file = std::fs::File::from(fd.try_clone().unwrap());
        let mut result = Vec::new();
        loop {
            let mut poll = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            assert!(
                unsafe { libc::poll(&mut poll, 1, 5000) } > 0,
                "child reply timed out"
            );
            let mut byte = [0];
            assert_eq!(
                file.read(&mut byte).unwrap(),
                1,
                "child exited before reply"
            );
            if byte[0] == b'\n' {
                let text = String::from_utf8(result).unwrap();
                if let Some(index) = text.find("a,b fds=") {
                    return text[index..].to_string();
                }
                result = Vec::new();
                continue;
            }
            result.push(byte[0]);
            assert!(result.len() < 4096);
        }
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
            line(&started.launched.from_child);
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
        let process = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::child::tests::owner_crash_fixture",
                "--nocapture",
            ])
            .env("ELASTOS_CHILD_OWNER_ROW", &receipt)
            .spawn()
            .unwrap();
        let mut owner = Owner {
            process,
            engine: None,
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let record = loop {
            if let Ok(text) = std::fs::read_to_string(&receipt) {
                break text;
            }
            if owner.process.try_wait().unwrap().is_some() {
                panic!("owner refused before the crash row");
            }
            if std::time::Instant::now() >= deadline {
                owner.process.kill().unwrap();
                owner.process.wait().unwrap();
                panic!("owner receipt timed out");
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
        let mut poll = libc::pollfd {
            fd: child.from_child.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert!(
            unsafe { libc::poll(&mut poll, 1, 5000) } > 0,
            "stdin echo timed out"
        );
        let mut reader = std::fs::File::from(child.from_child.try_clone().unwrap());
        let mut echo = [0];
        reader.read_exact(&mut echo).unwrap();
        assert_eq!(echo, *b"x");
        drop(writer);
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(5),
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
        spec.root.ino = spec.root.ino.wrapping_add(1);
        let error = start(spec).err().expect("stale directory refuses");
        assert!(error.contains("checked directory"), "{error}");
    }

    #[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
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
        let mut poll = libc::pollfd {
            fd: child.from_child.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert!(
            unsafe { libc::poll(&mut poll, 1, 5000) } > 0,
            "live child echo timed out"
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

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn bindings_source() -> &'static str {
        include_str!("tests/child_bindings_probe_linux.c")
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    fn bindings_source() -> &'static str {
        r#"
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
static int tcp(int port) {
    int s = socket(AF_INET, SOCK_STREAM, 0); if (s < 0) return errno;
    struct sockaddr_in a; memset(&a, 0, sizeof a); a.sin_family = AF_INET;
    a.sin_port = htons(port); a.sin_addr.s_addr = htonl(0x7f000001);
    int e = connect(s, (struct sockaddr *)&a, sizeof a) < 0 ? errno : 0; close(s); return e;
}
int main(int argc, char **argv) {
    if (argc == 2) { printf("%s\n", argv[1]); return 0; }
    if (argc != 5) return 90;
    printf("declared:%d other:%d\n", tcp(atoi(argv[3])), tcp(atoi(argv[4]))); fflush(stdout);
    char byte; if (read(0, &byte, 1) != 1) return 91;
    char *sibling[] = {argv[2], "sibling", 0}; execv(argv[2], sibling);
    printf("sibling:%d\n", errno); fflush(stdout);
    char *helper[] = {argv[1], "helper", 0}; execv(argv[1], helper);
    printf("helper:%d\n", errno); return 1;
}
"#
    }

    /// The bindings probe, an exact helper and its sibling in one directory,
    /// and two listening loopback ports. Only the helper and, on macOS, the
    /// first port are declared.
    fn declared_spec(fixture: &Fixture) -> (ChildSpec<'_>, Vec<std::net::TcpListener>) {
        use std::os::unix::ffi::OsStrExt;
        let base = fixture.root.parent().unwrap();
        let bin = base.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let source = base.join("bindings.c");
        let probe = base.join("bindings");
        std::fs::write(&source, bindings_source()).unwrap();
        let mut compiler = std::process::Command::new("cc");
        configure_probe_compiler(&mut compiler);
        let output = compiler
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for name in ["helper", "sibling"] {
            std::fs::copy(&probe, bin.join(name)).unwrap();
        }
        let listeners: Vec<_> = (0..2)
            .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            .collect();
        let ports: Vec<u16> = listeners
            .iter()
            .map(|listener| listener.local_addr().unwrap().port())
            .collect();
        let digest = format!(
            "sha256:{:x}",
            Sha256::digest(std::fs::read(&probe).unwrap())
        );
        let mut spec = fixture.spec();
        spec.executable = CheckedExecutable::pinned(&probe, &digest)
            .unwrap()
            .with_home_data_dir(fixture.dir.path());
        let helper = bin.join("helper");
        spec.args = [
            helper.clone(),
            bin.join("sibling"),
            PathBuf::from(ports[0].to_string()),
            PathBuf::from(ports[1].to_string()),
        ]
        .iter()
        .map(|arg| CString::new(arg.as_os_str().as_bytes()).unwrap())
        .collect();
        // Linux refuses any TCP declaration until a loopback-only network
        // namespace exists, so there the probe's two ports are both refused.
        let tcp_connect = if cfg!(target_os = "macos") {
            vec![ports[0]]
        } else {
            Vec::new()
        };
        spec.declared = Declared {
            helpers: vec![helper],
            tcp_connect,
            unix_connect: Vec::new(),
        };
        (spec, listeners)
    }

    fn probe_ready(fd: i32, events: i16, deadline: std::time::Instant) {
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "probe I/O timed out");
            let mut poll = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let result = unsafe { libc::poll(&mut poll, 1, remaining.as_millis().max(1) as i32) };
            if result < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert!(result > 0, "probe I/O timed out or failed");
            return;
        }
    }

    fn probe_read(fd: &OwnedFd, deadline: std::time::Instant) -> Option<String> {
        let mut file = std::fs::File::from(fd.try_clone().unwrap());
        let mut text = Vec::new();
        loop {
            probe_ready(file.as_raw_fd(), libc::POLLIN, deadline);
            let mut byte = [0];
            match file.read(&mut byte) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Ok(0) => {
                    assert!(text.is_empty(), "partial probe line");
                    return None;
                }
                Ok(1) => {}
                other => panic!("probe read failed: {other:?}"),
            }
            if byte[0] == b'\n' {
                return Some(String::from_utf8(text).unwrap());
            }
            text.push(byte[0]);
            assert!(text.len() < 4096);
        }
    }

    /// The macOS watcher shares the pipe with its harness. Bound the whole
    /// search, including harness lines, by one deadline.
    fn probe_line(fd: &OwnedFd) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let line = probe_read(fd, deadline).expect("probe exited early");
            if ["declared:", "sibling", "helper"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
            {
                return line;
            }
        }
    }

    #[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
    fn raw_line(fd: &OwnedFd) -> String {
        probe_read(
            fd,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .expect("probe exited early")
    }

    /// SEC-CON slice 6 acceptance. The declared helper runs and its sibling
    /// in the same directory does not. On macOS the declared TCP port
    /// connects and another loopback port is refused (Seatbelt, EPERM); on
    /// Linux no port is declared and seccomp refuses both (EACCES).
    #[tokio::test]
    async fn only_the_declared_helper_and_tcp_port_work() {
        let fixture = Fixture::new();
        let (spec, _listeners) = declared_spec(&fixture);
        let mut child = start(spec).unwrap();
        #[cfg(target_os = "macos")]
        let (refused, declared) = (libc::EPERM, 0);
        #[cfg(not(target_os = "macos"))]
        let (refused, declared) = (libc::EACCES, libc::EACCES);
        assert_eq!(
            probe_line(&child.from_child),
            format!("declared:{declared} other:{refused}")
        );
        std::fs::File::from(child.to_child.try_clone().unwrap())
            .write_all(b"x")
            .unwrap();
        assert_eq!(
            probe_line(&child.from_child),
            format!("sibling:{refused}"),
            "an undeclared executable next to the helper must not run"
        );
        assert_eq!(probe_line(&child.from_child), "helper");
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            child.process.status_mut(),
        )
        .await
        .unwrap()
        .unwrap();
        child.process.mark_reaped();
        assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
    }

    /// A declaration that is not exact refuses before any process exists,
    /// by the guard named for that case: every stdio end is closed and no
    /// payload holds one.
    #[tokio::test]
    async fn an_inexact_declaration_starts_no_payload() {
        type Change = fn(&mut ChildSpec<'_>, &Path);
        const INEXACT: &str = "is not one exact executable file";
        const BOUNDS: &str = "at most 8 helpers under bound-executable";
        fn copy(bin: &Path, name: &str) -> PathBuf {
            std::fs::copy(bin.join("helper"), bin.join(name)).unwrap();
            bin.join(name)
        }
        let cases: [(&str, &str, Change); 13] = [
            ("symlink helper", INEXACT, |spec, bin| {
                std::os::unix::fs::symlink(bin.join("helper"), bin.join("link")).unwrap();
                spec.declared.helpers = vec![bin.join("link")];
            }),
            ("symlinked parent", INEXACT, |spec, bin| {
                let link = bin.with_file_name("binlink");
                std::os::unix::fs::symlink(bin, &link).unwrap();
                spec.declared.helpers = vec![link.join("helper")];
            }),
            ("dot-dot helper", INEXACT, |spec, bin| {
                spec.declared.helpers = vec![bin.join("..").join("bin").join("helper")];
            }),
            ("directory helper", INEXACT, |spec, bin| {
                spec.declared.helpers = vec![bin.to_path_buf()];
            }),
            ("relative helper", INEXACT, |spec, _| {
                spec.declared.helpers = vec![PathBuf::from("bin/helper")];
            }),
            ("quote in a helper name", INEXACT, |spec, bin| {
                spec.declared.helpers = vec![copy(bin, "he\"lper")];
            }),
            ("backslash in a helper name", INEXACT, |spec, bin| {
                spec.declared.helpers = vec![copy(bin, "he\\lper")];
            }),
            ("newline in a helper name", INEXACT, |spec, bin| {
                spec.declared.helpers = vec![copy(bin, "he\nlper")];
            }),
            ("helper without an execute bit", INEXACT, |spec, bin| {
                use std::os::unix::fs::PermissionsExt;
                let plain = copy(bin, "plain");
                std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
                spec.declared.helpers = vec![plain];
            }),
            ("nine helpers", BOUNDS, |spec, bin| {
                spec.declared.helpers = vec![bin.join("helper"); 9];
            }),
            ("nine ports", BOUNDS, |spec, _| {
                spec.declared.tcp_connect = vec![1; 9];
            }),
            ("helper without the exec row", BOUNDS, |spec, _| {
                let mut authority =
                    super::super::rights::explicit_runtime_grant(RuntimeProviderId::Did);
                authority.rights.retain(|right| right.id == "storage");
                spec.admitted = super::super::rights::check_rights_against_runtime_templates(
                    RuntimeProviderId::Did,
                    &authority,
                    super::super::rights_table::RIGHTS,
                )
                .unwrap();
            }),
            ("port zero", BOUNDS, |spec, _| {
                spec.declared.tcp_connect = vec![0];
            }),
        ];
        for (case, reason, change) in cases {
            let fixture = Fixture::new();
            let (mut spec, _listeners) = declared_spec(&fixture);
            let (stdio, peers) = stdio_with_closure_peers();
            spec.stdio = stdio;
            change(&mut spec, &fixture.root.parent().unwrap().join("bin"));
            let error = start(spec)
                .err()
                .unwrap_or_else(|| panic!("{case} started"));
            assert!(error.contains("child start refused"), "{case}: {error}");
            assert!(error.contains(reason), "{case}: {error}");
            peers.assert_closed();
        }
    }

    /// Linux Landlock binds a TCP port, not an address, so a declared port
    /// would reach any host. Until a loopback-only network namespace exists,
    /// any TCP declaration refuses before launch and stdio closes.
    #[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn a_declared_tcp_port_on_linux_refuses_before_launch() {
        let fixture = Fixture::new();
        let (mut spec, _listeners) = declared_spec(&fixture);
        let (stdio, peers) = stdio_with_closure_peers();
        spec.stdio = stdio;
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        spec.declared.tcp_connect = vec![port.local_addr().unwrap().port()];
        let error = start(spec).err().expect("declared TCP on Linux refuses");
        assert!(error.contains("loopback-only"), "{error}");
        peers.assert_closed();
    }

    #[tokio::test]
    async fn unix_declarations_are_exact_and_bounded_before_launch() {
        use std::os::unix::net::UnixListener;
        let fixture = Fixture::new();
        let base = fixture.root.parent().unwrap();
        let socket = base.join("s");
        let _server = UnixListener::bind(&socket).unwrap();
        let mut good = fixture.spec();
        good.declared.unix_connect = vec![socket.clone()];
        good.declared.check(&good.admitted).unwrap();
        std::os::unix::fs::symlink(&socket, base.join("link")).unwrap();
        std::os::unix::fs::symlink(base, base.join("parent")).unwrap();
        let _unquotable: Vec<_> = ["s\"", "s\\", "s\n", "s\r"]
            .iter()
            .map(|name| UnixListener::bind(base.join(name)).unwrap())
            .collect();
        for path in [
            base.join("link"),
            base.join("parent/s"),
            base.join("storage/../s"),
            base.join("outside"),
            base.to_path_buf(),
            PathBuf::from("relative"),
            base.join("s\""),
            base.join("s\\"),
            base.join("s\n"),
            base.join("s\r"),
            base.join("s\0"),
        ] {
            let (stdio, peers) = stdio_with_closure_peers();
            let mut spec = fixture.spec();
            spec.stdio = stdio;
            spec.declared.unix_connect = vec![path.clone()];
            let error = start(spec).err().expect("inexact socket started");
            assert!(
                error.contains("exact Unix socket"),
                "{}: {error}",
                path.display()
            );
            peers.assert_closed();
        }
        let (stdio, peers) = stdio_with_closure_peers();
        good.stdio = stdio;
        good.declared.unix_connect = vec![socket; 9];
        assert!(start(good).err().unwrap().contains("at most 8"));
        peers.assert_closed();
    }

    // Linux lane only: ABI 9+ and unprivileged user namespaces are required.
    // An unavailable namespace is a failing acceptance result, never a skip.
    #[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn unix_service_has_no_host_network_or_sibling_socket() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        for provider in [RuntimeProviderId::Chain, RuntimeProviderId::Did] {
            let fixture = Fixture::new();
            let base = fixture.root.parent().unwrap();
            let declared = base.join("service");
            let sibling = base.join("sibling");
            let server = UnixListener::bind(&declared).unwrap();
            let _sibling = UnixListener::bind(&sibling).unwrap();
            let name = format!("seccon-{}-{provider:?}", std::process::id());
            let _abstract =
                UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap()).unwrap();
            let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let source = base.join("unix.c");
            // Resolve the shared C include from its source directory.
            std::fs::write(&source, include_str!("tests/child_unix_linux.c")).unwrap();
            let mut compiler = std::process::Command::new("cc");
            configure_probe_compiler(&mut compiler);
            let output = compiler
                .arg("-I")
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/provider/tests"))
                .arg(&source)
                .arg("-o")
                .arg(&fixture.executable)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut spec = fixture.spec();
            spec.provider = provider;
            spec.admitted = super::super::rights::admit_runtime_grant(provider);
            spec.declared.unix_connect = vec![declared.clone()];
            spec.args = [
                declared,
                sibling,
                PathBuf::from(tcp.local_addr().unwrap().port().to_string()),
                PathBuf::from(name),
            ]
            .iter()
            .map(|p| {
                use std::os::unix::ffi::OsStrExt;
                CString::new(p.as_os_str().as_bytes()).unwrap()
            })
            .collect();
            let mut child = start(spec).expect("Linux lane requires ABI 9 and userns/netns");
            let denied = if matches!(provider, RuntimeProviderId::Chain) {
                libc::ENETUNREACH
            } else {
                libc::EACCES
            };
            assert_eq!(raw_line(&child.from_child), format!("tcp:{denied}"));
            assert_eq!(raw_line(&child.from_child), format!("outside:{denied}"));
            assert_eq!(raw_line(&child.from_child), format!("dns:{denied}"));
            let wait = std::time::Duration::from_secs(5);
            server.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + wait;
            let (mut stream, _) = loop {
                probe_ready(server.as_raw_fd(), libc::POLLIN, deadline);
                match server.accept() {
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                        ) =>
                    {
                        continue
                    }
                    result => break result.unwrap(),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(wait)).unwrap();
            stream.set_write_timeout(Some(wait)).unwrap();
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte, *b"x");
            stream.write_all(b"y").unwrap();
            assert_eq!(raw_line(&child.from_child), "declared:0");
            assert_eq!(
                raw_line(&child.from_child),
                format!("sibling:{}", libc::EACCES)
            );
            assert_eq!(
                raw_line(&child.from_child),
                format!("abstract:{}", libc::ECONNREFUSED)
            );
            assert_eq!(
                raw_line(&child.from_child),
                format!("resolver:{}", libc::EACCES)
            );
            probe_ready(
                child.to_child.as_raw_fd(),
                libc::POLLOUT,
                std::time::Instant::now() + wait,
            );
            std::fs::File::from(child.to_child).write_all(b"x").unwrap();
            assert_eq!(
                probe_read(&child.from_child, std::time::Instant::now() + wait),
                None
            );
            drop(child.from_child);
            let status = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                child.process.status_mut(),
            )
            .await
            .unwrap()
            .unwrap();
            child.process.mark_reaped();
            assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0);
        }
    }
}
