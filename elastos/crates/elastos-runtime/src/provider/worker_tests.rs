use super::*;
use elastos_common::test_process::TestCommand as _;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};

fn authority() -> ProviderAuthority {
    serde_json::from_value(serde_json::json!({
        "reason":"isolated worker fixture", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap()
}

#[tokio::test]
async fn provider_worker_plant_cannot_read_home_key_foreign_app_or_inherited_fd() {
    const ISOLATED: &str = "ELASTOS_WORKER_PLANT_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        // The plant deliberately opens non-CLOEXEC descriptors. Give it its
        // own process so parallel provider launches cannot inherit those
        // descriptors, including the write ends that keep pipes alive.
        let test = concat!(
            "provider::os_entry::worker_tests::",
            "provider_worker_plant_cannot_read_home_key_foreign_app_or_inherited_fd"
        );
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(ISOLATED, "1")
            .env("RUST_BACKTRACE", "1")
            .test_output()
            .unwrap();
        assert!(
            result.status.success(),
            "isolated worker plant: {}\n--- plant stdout ---\n{}\n--- plant stderr ---\n{}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("home");
    std::fs::create_dir_all(data.join("identity")).unwrap();
    std::fs::create_dir_all(data.join("Apps/other")).unwrap();
    let key = data.join("identity/device.key");
    let foreign = data.join("Apps/other/private.txt");
    std::fs::write(&key, b"disposable-key-plant").unwrap();
    // A copied macOS system executable can be killed by code-signing policy
    // before main. Build our own foreign app so its unfenced control proves
    // the later exec refusal comes from the worker fence.
    let foreign_source = temp.path().join("foreign.c");
    std::fs::write(&foreign_source, "int main(void) { return 0; }\n").unwrap();
    let foreign_compiled = std::process::Command::new("cc")
        .args(["-Wall", "-Werror", "-o"])
        .arg(&foreign)
        .arg(&foreign_source)
        .test_output()
        .expect("compile foreign app control");
    assert!(
        foreign_compiled.status.success(),
        "foreign app compilation: {}\nstdout: {}\nstderr: {}",
        foreign_compiled.status,
        String::from_utf8_lossy(&foreign_compiled.stdout),
        String::from_utf8_lossy(&foreign_compiled.stderr)
    );
    assert!(std::fs::read(&key).is_ok());
    assert!(std::fs::read(&foreign).is_ok());
    let foreign_control = std::process::Command::new(&foreign)
        .test_output()
        .expect("run foreign app outside worker fence");
    assert!(
        foreign_control.status.success(),
        "foreign app outside worker fence: {}\nstdout: {}\nstderr: {}",
        foreign_control.status,
        String::from_utf8_lossy(&foreign_control.stdout),
        String::from_utf8_lossy(&foreign_control.stderr)
    );
    #[cfg(target_os = "macos")]
    let (tcp_listener, _unix_listener, unix_path) = {
        let tcp = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let path = temp.path().join("network.sock");
        let unix = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // Keep both endpoints listening until the confined probe has finished.
        (tcp, unix, path)
    };
    let source = temp.path().join("worker.c");
    let binary = temp.path().join("worker");
    let program = r#"
#include <unistd.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/ptrace.h>
#include <sys/mman.h>
#include <pthread.h>
#ifdef __linux__
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <errno.h>
#else
#include <netinet/in.h>
#include <sys/un.h>
#endif
extern char **environ;
static void *thread(void *arg) { return arg; }
int main(int argc, char **argv) {
    char release;
    if (read(0, &release, 1) != 1) return 90;
    int key = open(KEY, O_RDONLY), other = open(OTHER, O_RDONLY);
    int fds = 0;
    struct stat st;
    for (int i = 3; i < 1024; i++) if (fstat(i, &st) == 0) fds++;
    struct rlimit core;
#ifdef __linux__
    /* At 0 Linux still hands a crash to a crash program, at 1 it does not. */
    rlim_t none = CORE_LIMIT;
#else
    rlim_t none = 0;
#endif
    int limited = getrlimit(RLIMIT_CORE, &core) == 0 && core.rlim_cur == none && core.rlim_max == none;
    char cwd[1024];
    int root = getcwd(cwd, sizeof(cwd)) && cwd[0] == '/' && cwd[1] == 0;
#ifdef __linux__
    int sock = socket(AF_INET, SOCK_STREAM, 0);
    int no_network = sock < 0;
    int protected = prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) == 0;
    int keep_death = prctl(PR_SET_PDEATHSIG, 0, 0, 0, 0) == -1;
    int keep_dump = prctl(PR_SET_DUMPABLE, 1, 0, 0, 0) == -1;
    errno = 0;
    pid_t forked = fork();
    if (forked == 0) _exit(91);
    int no_fork = forked == -1 && errno == EACCES;
    errno = 0;
    long cloned = syscall(SYS_clone, 0x4111UL, 0UL, 0UL, 0UL, 0UL);
    if (cloned == 0) _exit(92);
    int no_process_clone = cloned == -1 && errno == EACCES;
    struct rlimit raised = {1, 1};
    errno = 0;
    int no_setrlimit = setrlimit(RLIMIT_CORE, &raised) == -1 && errno == EACCES;
    int jitflags = MAP_PRIVATE | MAP_ANONYMOUS;
#else
    // On macOS 26 Seatbelt does not refuse socket creation, even with
    // (deny system-socket). Field 8 proves connect/bind/listen refusal instead.
    int tcp = socket(AF_INET, SOCK_STREAM, 0);
    int server = socket(AF_INET, SOCK_STREAM, 0);
    int local = socket(AF_UNIX, SOCK_STREAM, 0);
    struct sockaddr_in remote = {0}, address = {0};
    remote.sin_len = sizeof(remote);
    remote.sin_family = AF_INET;
    remote.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    remote.sin_port = htons(TCP_PORT);
    address.sin_len = sizeof(address);
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    struct sockaddr_un endpoint = {0};
    endpoint.sun_len = sizeof(endpoint);
    endpoint.sun_family = AF_UNIX;
    int path_fits = snprintf(endpoint.sun_path, sizeof(endpoint.sun_path), "%s", UNIX_PATH)
        < sizeof(endpoint.sun_path);
    int connected = connect(tcp, (struct sockaddr *)&remote, sizeof(remote));
    int bound = bind(server, (struct sockaddr *)&address, sizeof(address));
    int listened = listen(server, 1);
    int local_connected = connect(local, (struct sockaddr *)&endpoint, sizeof(endpoint));
    int no_network = tcp >= 0 && server >= 0 && local >= 0 && path_fits
        && connected == -1 && bound == -1 && listened == -1 && local_connected == -1;
    close(tcp); close(server); close(local);
    int protected = ptrace(PT_DENY_ATTACH, 0, 0, 0) == 0;
    int keep_death = 1, keep_dump = 1;
    pid_t forked = fork();
    if (forked == 0) _exit(91);
    int no_fork = forked == -1;
    int no_process_clone = 1, no_setrlimit = 1;
    int jitflags = MAP_PRIVATE | MAP_ANON | MAP_JIT;
#endif
    void *jit = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, jitflags, -1, 0);
    pthread_t tid; void *answer = 0;
    int threads = pthread_create(&tid, 0, thread, (void *)7) == 0 && pthread_join(tid, &answer) == 0 && answer == (void *)7;
    char *foreign_argv[] = {OTHER, 0};
    int no_foreign_exec = execve(OTHER, foreign_argv, environ) == -1;
    printf("%d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d\n", key < 0, other < 0,
        fds == 0, environ[0] == 0, argc == 1 && argv[1] == 0, limited, root,
        no_network, protected, keep_death, keep_dump, jit != MAP_FAILED, threads, no_fork, no_process_clone, no_setrlimit, no_foreign_exec);
    return 0;
}
"#;
    let mut most = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes the struct we own.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut most) }, 0);
    let program = program
        .replace("CORE_LIMIT", &most.rlim_max.min(1).to_string())
        .replace("KEY", &serde_json::to_string(&key).unwrap())
        .replace("OTHER", &serde_json::to_string(&foreign).unwrap());
    #[cfg(target_os = "macos")]
    let program = program
        .replace(
            "TCP_PORT",
            &tcp_listener.local_addr().unwrap().port().to_string(),
        )
        .replace("UNIX_PATH", &serde_json::to_string(&unix_path).unwrap());
    std::fs::write(&source, program).unwrap();
    let compiled = std::process::Command::new("cc")
        .args(["-Wall", "-Werror", "-pthread", "-o"])
        .arg(&binary)
        .arg(&source)
        .test_output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let checked = super::super::CheckedExecutable::for_test(&binary);
    let (id, rights) = admit_path_allow("elastos-component-worker", &authority()).unwrap();
    assert!(rights.rows().is_empty());
    let (profile, plan) =
        super::super::path_allow::render_with_plan(id, &rights, &data, &binary, 5).unwrap();
    assert!(profile.metadata.is_empty());
    assert!(plan.root_dev.is_empty());
    assert!(!profile.seatbelt.contains("process-fork"));
    assert!(!profile.seatbelt.contains(data.to_str().unwrap()));
    // Deliberately leave a non-CLOEXEC Home key descriptor open during launch.
    let fd = unsafe {
        libc::open(
            std::ffi::CString::new(key.to_str().unwrap())
                .unwrap()
                .as_ptr(),
            libc::O_RDONLY,
        )
    };
    assert!(fd >= 3);
    let _key_fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let pipes = || {
        let mut fds = [-1; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    };
    let (input, writer) = pipes();
    let (reader, output) = pipes();
    let admission = admit_path_allow("elastos-component-worker", &authority()).unwrap();
    let prepared = prepare_executable(&checked).await.unwrap();
    let launched = start_path_allow(
        admission,
        &checked,
        prepared,
        &data,
        ChildStdio {
            stdin: input,
            stdout: output,
            to_child: writer,
            from_child: reader,
        },
    )
    .unwrap();
    let child = elastos_provider_fence::process_group::ForkChild::start(launched.pid).unwrap();
    let mut writer = std::fs::File::from(launched.to_child);
    writer.write_all(b"V").unwrap();
    drop(writer);
    let mut reader = std::fs::File::from(launched.from_child);
    let mut report = String::new();
    // Bounded native-probe read; settle the process before asserting its report.
    let mut poll = libc::pollfd {
        fd: reader.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let readable = unsafe { libc::poll(&mut poll, 1, 5000) };
    if readable == 1 {
        Read::by_ref(&mut reader)
            .take(4096)
            .read_to_string(&mut report)
            .unwrap();
    }
    child.force_kill();
    // Wait briefly for EOF after settling the worker so a sandbox-exec or
    // probe failure reaches the outer test report.
    let stderr = launched
        .stderr
        .map(|stderr| {
            let (bytes, _) = stderr.take_bounded(std::time::Duration::from_millis(250));
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .unwrap_or_default();
    assert_eq!(
        readable, 1,
        "worker report timed out; stdout: {report}; stderr: {stderr}"
    );
    assert_eq!(
        report.trim(),
        "1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1",
        "worker stdout: {report}; worker stderr: {stderr}"
    );
}

#[test]
fn provider_worker_refuses_application_rights() {
    let mut declared = authority();
    declared.rights = serde_json::from_value(serde_json::json!([{
        "id":"storage", "rules":["(allow file-read* (subpath \"/\"))"]
    }]))
    .unwrap();
    assert!(admit_path_allow("elastos-component-worker", &declared).is_err());
}

// The calling thread exits before the first exchange with the live worker.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn p213_worker_outlives_retired_spawn_thread() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("worker.c");
    let binary = root.path().join("worker");
    std::fs::write(&source, "#include <unistd.h>\nint main(void){char c;while(read(0,&c,1)==1){if(write(1,&c,1)!=1)return 1;}return 0;}\n").unwrap();
    let output = std::process::Command::new("cc")
        .args(["-Wall", "-Werror", "-o"])
        .arg(&binary)
        .arg(source)
        .test_output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = root.path().to_path_buf();
    let (tid, launched) = std::thread::spawn(move || {
        let pipes = || {
            let mut fds = [-1; 2];
            assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
        };
        let (input, writer) = pipes();
        let (reader, output) = pipes();
        let checked = super::super::CheckedExecutable::for_test(&binary);
        let admission = admit_path_allow("elastos-component-worker", &authority()).unwrap();
        let prepared = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(prepare_executable(&checked))
            .unwrap();
        let launched = start_path_allow(
            admission,
            &checked,
            prepared,
            &data,
            ChildStdio {
                stdin: input,
                stdout: output,
                to_child: writer,
                from_child: reader,
            },
        )
        .unwrap();
        (unsafe { libc::syscall(libc::SYS_gettid) }, launched)
    })
    .join()
    .unwrap();
    let child = elastos_provider_fence::process_group::ForkChild::start(launched.pid).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::path::Path::new(&format!("/proc/self/task/{tid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "spawn thread did not exit"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut writer = std::fs::File::from(launched.to_child);
    let mut reader = std::fs::File::from(launched.from_child);
    writer.write_all(b"V").unwrap();
    let mut poll = libc::pollfd {
        fd: reader.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    assert_eq!(unsafe { libc::poll(&mut poll, 1, 5000) }, 1);
    let mut response = [0];
    reader.read_exact(&mut response).unwrap();
    assert_eq!(response, *b"V");
    child.force_kill();
}

// Linux-only kernel row. S3 owns launcher-thread longevity; this row checks
// S1's armed signal when the launching process itself is killed.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn worker_dies_when_launch_parent_exits_linux_only() {
    const ROOT: &str = "ELASTOS_WORKER_DEATH_FIXTURE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = std::path::PathBuf::from(root);
        let binary = root.join("worker");
        let pipes = || {
            let mut fds = [-1; 2];
            assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
        };
        let (input, writer) = pipes();
        let (reader, output) = pipes();
        let admission = admit_path_allow("elastos-component-worker", &authority()).unwrap();
        let checked = super::super::CheckedExecutable::for_test(&binary);
        let prepared = prepare_executable(&checked).await.unwrap();
        let launched = start_path_allow(
            admission,
            &checked,
            prepared,
            &root,
            ChildStdio {
                stdin: input,
                stdout: output,
                to_child: writer,
                from_child: reader,
            },
        )
        .unwrap();
        // The test reads the file as soon as it is there, so it comes whole.
        std::fs::write(root.join("pid.new"), launched.pid.to_string()).unwrap();
        std::fs::rename(root.join("pid.new"), root.join("pid")).unwrap();
        std::future::pending::<()>().await;
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("worker.c");
    std::fs::write(&source, "int main(void){for(;;){}}\n").unwrap();
    let result = std::process::Command::new("cc")
        .args(["-Wall", "-Werror", "-o"])
        .arg(root.path().join("worker"))
        .arg(source)
        .test_output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut parent = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "provider::os_entry::worker_tests::worker_dies_when_launch_parent_exits_linux_only",
            "--nocapture",
        ])
        .env(ROOT, root.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid_file = root.path().join("pid");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !pid_file.exists() && std::time::Instant::now() < deadline {
        assert!(
            parent.try_wait().unwrap().is_none(),
            "fixture parent exited before launch"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    if !pid_file.exists() {
        parent.kill().await.unwrap();
        parent.wait().await.unwrap();
        panic!("fixture did not launch its worker");
    }
    let pid: i32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
    let status = || std::fs::read_to_string(format!("/proc/{pid}/status"));
    assert!(status()
        .unwrap()
        .lines()
        .any(|line| line.starts_with("State:") && !line.contains("Z (zombie)")));
    parent.kill().await.unwrap();
    parent.wait().await.unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let dead = match status() {
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            Ok(text) => text
                .lines()
                .any(|line| line.starts_with("State:") && line.contains("Z (zombie)")),
        };
        if dead {
            break;
        }
        if std::time::Instant::now() >= deadline {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("worker survived its launch parent; fixture worker killed for cleanup");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

// A separate process owns this launcher and its panic hook.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn p213_worker_survives_launcher_request_panic() {
    const CHILD: &str = "ELASTOS_WORKER_PANIC_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::os_entry::worker_tests::p213_worker_survives_launcher_request_panic",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .test_output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("worker");
    let source = root.path().join("worker.c");
    std::fs::write(&source, "#include <unistd.h>\nint main(void){char c;while(read(0,&c,1)==1){if(write(1,&c,1)!=1)return 1;}return 0;}\n").unwrap();
    let output = std::process::Command::new("cc")
        .args(["-Wall", "-Werror", "-o"])
        .arg(&binary)
        .arg(source)
        .test_output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let start = || async {
        let pipes = || {
            let mut fds = [-1; 2];
            assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
        };
        let (input, writer) = pipes();
        let (reader, output) = pipes();
        let checked = super::super::CheckedExecutable::for_test(&binary);
        let admission = admit_path_allow("elastos-component-worker", &authority()).unwrap();
        let prepared = prepare_executable(&checked).await.unwrap();
        start_path_allow(
            admission,
            &checked,
            prepared,
            root.path(),
            ChildStdio {
                stdin: input,
                stdout: output,
                to_child: writer,
                from_child: reader,
            },
        )
    };
    let earlier = start().await.unwrap();
    let earlier_owner =
        elastos_provider_fence::process_group::ForkChild::start(earlier.pid).unwrap();
    super::PANIC_WORKER_LAUNCH.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(start().await.err().unwrap().contains("panicked"));
    let later = start().await.unwrap();
    let later_owner = elastos_provider_fence::process_group::ForkChild::start(later.pid).unwrap();
    for launched in [earlier, later] {
        let mut writer = std::fs::File::from(launched.to_child);
        let mut reader = std::fs::File::from(launched.from_child);
        writer.write_all(b"P").unwrap();
        let mut poll = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 5000) }, 1);
        let mut response = [0];
        reader.read_exact(&mut response).unwrap();
        assert_eq!(response, *b"P");
    }
    earlier_owner.force_kill();
    later_owner.force_kill();
}
