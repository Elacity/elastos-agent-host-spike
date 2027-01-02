//! Fixed child install report. All allocation and path preparation finish before fork.

use super::super::{checked_executable::PreparedExecutable, CheckedExecutable};
use super::super::{landlock_plan, rights::AdmittedRights, rights_table::RuntimeProviderId};
use super::preexec_installer;
use std::{
    ffi::{CStr, CString},
    os::fd::{AsRawFd, OwnedFd},
    os::unix::ffi::OsStrExt,
    os::unix::fs::MetadataExt,
    path::Path,
};

#[cfg(test)]
thread_local! {
    static PRE_FORK_STORAGE_SWAP: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// The next Linux start renames `canary` onto the storage root after the plan
/// has recorded that directory's device and inode and before the child opens it.
#[cfg(test)]
fn set_pre_fork_storage_swap(canary: Option<std::path::PathBuf>) {
    PRE_FORK_STORAGE_SWAP.with(|slot| *slot.borrow_mut() = canary);
}

#[cfg(test)]
fn apply_pre_fork_storage_swap(storage_root: &Path) {
    let Some(canary) = PRE_FORK_STORAGE_SWAP.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    let name = storage_root
        .file_name()
        .expect("the swapped storage root has a name");
    let aside = storage_root.with_file_name(format!("{}.validated", name.to_string_lossy()));
    std::fs::rename(storage_root, &aside).expect("the validated root moves aside");
    std::fs::rename(&canary, storage_root).expect("the canary takes the storage root path");
}

/// Production starts leave the opened directory in place.
#[cfg(not(test))]
fn apply_pre_fork_storage_swap(_storage_root: &Path) {}

#[cfg(test)]
thread_local! {
    static OBSERVED_FORK_TID: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicI32>>> = const { std::cell::RefCell::new(None) };
}

const RECORD_LEN: usize = 12;
const EXEC_TAG: u32 = 7;
const DUP2_TAG: u32 = 8;
const GROUP_TAG: u32 = 10;
const WORKER_TAG: u32 = 11;
const WORKER_PARENT_TAG: u32 = 12;
const OWNER_DEATH_TAG: u32 = 13;
const NETNS_TAG: u32 = 14;
const ID_MAP_TAG: u32 = 15;
const HARDEN_TAG: u32 = 16;

#[cfg(test)]
#[derive(Clone, Copy)]
enum TestReport {
    Normal,
    NoRecordAfterDelay,
    ShortRecord,
    WrongWorkerParent,
}

#[cfg(test)]
type TestHook = TestReport;
#[cfg(not(test))]
type TestHook = ();

#[cfg(test)]
const NORMAL_TEST_HOOK: TestHook = TestReport::Normal;
#[cfg(not(test))]
const NORMAL_TEST_HOOK: TestHook = ();

#[derive(Debug)]
pub(super) enum LaunchError {
    BeforeFork(String),
    ChildFailed { pid: libc::pid_t, reason: String },
}

#[derive(Clone, Copy, Default)]
pub(super) struct LaunchStdio {
    pub(super) stdin: Option<i32>,
    pub(super) stdout: Option<i32>,
    pub(super) stderr: Option<i32>,
}

/// The successful PID belongs to the caller. Failed children belong to this function.
/// Stdio numbers borrow the caller's descriptors until return; the parent leaves
/// their ownership with the caller. The fork child exits or execs without drops.
pub(super) fn start(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    checked: super::CheckedDirectory<'_>,
    executable: (&CheckedExecutable, PreparedExecutable),
    args: &[&CStr],
    stdin_read: Option<i32>,
    stdout_write: Option<i32>,
) -> Result<(libc::pid_t, PreparedExecutable), LaunchError> {
    let (executable, verified) = executable;
    let (prepared, verified) = prepare(provider, admitted, checked, executable, Some(verified))?;
    let _hold_verified = verified;
    with_launch_fd(_hold_verified.fd(), || {
        launch(
            &prepared,
            executable,
            args,
            NORMAL_TEST_HOOK,
            LaunchStdio {
                stdin: stdin_read,
                stdout: stdout_write,
                stderr: None,
            },
            None,
        )
    })
    .map(|pid| (pid, _hold_verified))
}

fn prepare(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    checked: super::CheckedDirectory<'_>,
    executable: &CheckedExecutable,
    verified: Option<PreparedExecutable>,
) -> Result<(preexec_installer::Prepared, PreparedExecutable), LaunchError> {
    // The NUL check is the before-fork reason this row names. It runs before
    // the executable check, which refuses a path that cannot be opened.
    let _path = CString::new(executable.path().as_os_str().as_bytes()).map_err(|_| {
        LaunchError::BeforeFork(
            "landlock probe refused: PROVIDER_EXECUTABLE path contains NUL".into(),
        )
    })?;
    let verified = match verified {
        Some(verified) => verified,
        None => executable
            .verify_at_spawn()
            .map_err(LaunchError::BeforeFork)?,
    };
    let (dev, ino, held) = directory_identity(checked.path).map_err(LaunchError::BeforeFork)?;
    if dev != checked.dev || ino != checked.ino {
        return Err(LaunchError::BeforeFork(
            "provider start is refused: the reopened storage root is not the checked directory"
                .to_string(),
        ));
    }
    landlock_plan::set_checked_directory(held);
    // prepare takes the descriptor on success. An error before that take
    // drops it here, so the thread-local slot does not keep the fd.
    let _clear_checked = ClearCheckedDirectory;
    let storage = landlock_plan::StorageRoot {
        path: checked.path,
        dev,
        ino,
    };
    let prepared = landlock_plan::with_interpreter_fd(verified.fd(), || {
        preexec_installer::prepare(
            provider,
            admitted,
            &landlock_plan::Bindings {
                storage_root: storage.path.to_path_buf(),
                provider_executable: executable.path().to_path_buf(),
                storage_dev: storage.dev,
                storage_ino: storage.ino,
            },
        )
    })
    .map_err(LaunchError::BeforeFork)?;
    // A test may replace the opened directory after its identity is in the plan.
    apply_pre_fork_storage_swap(storage.path);
    Ok((prepared, verified))
}

#[cfg(test)]
#[derive(Default)]
struct LaunchProbe {
    stop_after_launch: bool,
    fork_tid: Option<std::sync::Arc<std::sync::atomic::AtomicI32>>,
}
#[cfg(not(test))]
#[derive(Default)]
struct LaunchProbe {
    _private: (),
}
#[cfg(test)]
impl LaunchProbe {
    fn observe(&self) {
        OBSERVED_FORK_TID.with(|slot| *slot.borrow_mut() = self.fork_tid.clone());
    }
    fn stop(&self) -> bool {
        self.stop_after_launch
    }
}
#[cfg(not(test))]
impl LaunchProbe {
    fn observe(&self) {}
    fn stop(&self) -> bool {
        false
    }
}
#[cfg(test)]
fn note_fork_tid() {
    OBSERVED_FORK_TID.with(|slot| {
        if let Some(tid) = slot.borrow().as_ref() {
            tid.store(
                unsafe { libc::syscall(libc::SYS_gettid) } as i32,
                std::sync::atomic::Ordering::SeqCst,
            );
        }
    });
}
#[cfg(not(test))]
fn note_fork_tid() {}

struct Job {
    prepared: preexec_installer::Prepared,
    verified: PreparedExecutable,
    executable: CheckedExecutable,
    args: Vec<CString>,
    env: Option<CString>,
    helper_env: Vec<CString>,
    stdin: OwnedFd,
    stdout: OwnedFd,
    reply: std::sync::mpsc::SyncSender<Result<(libc::pid_t, PreparedExecutable), LaunchError>>,
    probe: LaunchProbe,
}

static LAUNCHER: std::sync::OnceLock<Result<std::sync::mpsc::Sender<Job>, String>> =
    std::sync::OnceLock::new();

pub(super) fn start_generic(
    spec: super::super::child::ChildSpec<'_>,
) -> Result<super::super::child::Started, LaunchError> {
    let super::super::child::ChildSpec {
        provider,
        admitted,
        engine,
        model,
        root: checked,
        executable,
        args,
        stdio,
        helper,
    } = spec;
    let mut helper_env = Vec::new();
    if helper.is_none() && checked.is_none() {
        return Err(LaunchError::BeforeFork(
            "child start refused: storage root unavailable".into(),
        ));
    }
    let mut env = None;
    let (prepared, verified) = match engine {
        Some((authority, inputs, staged, weight_fd)) => {
            let mut verified = executable
                .verify_at_spawn()
                .map_err(LaunchError::BeforeFork)?;
            let binary = std::fs::canonicalize(verified.exec_path())
                .map_err(|error| LaunchError::BeforeFork(error.to_string()))?;
            let lib_dir = verified
                .attach_private_staging_dir(
                    executable
                        .home_data_dir()
                        .map_err(LaunchError::BeforeFork)?,
                )
                .map_err(LaunchError::BeforeFork)?;
            let inputs = super::super::engine_plan::with_copy(inputs, &binary, &lib_dir, staged)
                .map_err(LaunchError::BeforeFork)?;
            if !staged.entries.is_empty() {
                let path = inputs.lib_dir.as_os_str().as_bytes();
                if path.contains(&b':') || path.contains(&0) {
                    return Err(LaunchError::BeforeFork(
                        "engine start refused: invalid library path".into(),
                    ));
                }
                let mut entry = b"LD_LIBRARY_PATH=".to_vec();
                entry.extend_from_slice(path);
                env = Some(
                    CString::new(entry)
                        .map_err(|error| LaunchError::BeforeFork(error.to_string()))?,
                );
            }
            let prepared = landlock_plan::with_interpreter_fd(verified.fd(), || {
                preexec_installer::prepare_engine(authority, &inputs, weight_fd)
            })
            .map_err(LaunchError::BeforeFork)?;
            (prepared, verified)
        }
        None => match model {
            Some(inputs) => {
                inputs.check().map_err(LaunchError::BeforeFork)?;
                let verified = executable
                    .verify_at_spawn()
                    .map_err(LaunchError::BeforeFork)?;
                let prepared = landlock_plan::with_interpreter_fd(verified.fd(), || {
                    preexec_installer::prepare_model(&admitted, inputs, verified.exec_path())
                })
                .map_err(LaunchError::BeforeFork)?;
                (prepared, verified)
            }
            None => match helper {
                Some(helper) => {
                    helper.confirm_pins().map_err(LaunchError::BeforeFork)?;
                    for (key, value) in &helper.env {
                        let mut entry = Vec::new();
                        entry.extend_from_slice(key.as_bytes());
                        entry.push(b'=');
                        entry.extend_from_slice(value.as_bytes());
                        helper_env.push(
                            CString::new(entry)
                                .map_err(|error| LaunchError::BeforeFork(error.to_string()))?,
                        );
                    }
                    let verified = executable
                        .verify_at_spawn()
                        .map_err(LaunchError::BeforeFork)?;
                    let prepared = landlock_plan::with_interpreter_fd(verified.fd(), || {
                        preexec_installer::prepare_helper(&helper, verified.exec_path())
                    })
                    .map_err(LaunchError::BeforeFork)?;
                    (prepared, verified)
                }
                None => prepare(
                    provider,
                    &admitted,
                    checked.expect("storage root"),
                    &executable,
                    None,
                )?,
            },
        },
    };
    let launcher = LAUNCHER
        .get_or_init(|| {
            let (sender, jobs) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("confined-child-launcher".into())
                .spawn(move || launcher_loop(jobs))
                .map(|_| sender)
                .map_err(|error| format!("child launcher refused: {error}"))
        })
        .as_ref()
        .map_err(|error| LaunchError::BeforeFork(error.clone()))?;
    let isolate_netns = prepared.isolate_netns();
    let helper_netns = prepared.helper_netns;
    let (reply, result) = std::sync::mpsc::sync_channel(1);
    launcher
        .send(Job {
            prepared,
            verified,
            executable,
            args,
            env,
            helper_env,
            stdin: stdio.stdin,
            stdout: stdio.stdout,
            reply,
            probe: LaunchProbe::default(),
        })
        .map_err(|_| LaunchError::BeforeFork("child launcher refused: launcher stopped".into()))?;
    let (pid, prepared) = result
        .recv()
        .map_err(|_| LaunchError::BeforeFork("child launcher refused: reply closed".into()))??;
    let network = confirm_network(pid, isolate_netns, helper_netns)?;
    Ok(super::super::child::Started {
        launched: super::Launched {
            pid,
            prepared,
            to_child: stdio.to_child,
            from_child: stdio.from_child,
            omitted_libraries: landlock_plan::take_omitted_libraries(),
            stderr: None,
        },
        network,
    })
}

fn confirm_network(
    pid: libc::pid_t,
    isolate_netns: Option<super::super::engine_plan::Netns>,
    helper_netns: bool,
) -> Result<super::super::engine_plan::NetworkIsolation, LaunchError> {
    let network = match isolate_netns {
        None => Default::default(),
        Some(_) if helper_netns => engine_network(pid).ok_or_else(|| {
            reap_unconfined(pid);
            LaunchError::ChildFailed {
                pid,
                reason: "helper start refused: the private network namespace is unconfirmed".into(),
            }
        })?,
        Some(_) => match engine_network(pid) {
            Some(network) => network,
            None => {
                // Runtime confirms a private namespace before accepting the engine.
                reap_unconfined(pid);
                return Err(LaunchError::ChildFailed {
                    pid,
                    reason: "engine start refused: the private network namespace is unconfirmed"
                        .into(),
                });
            }
        },
    };
    Ok(network)
}

fn launcher_loop(jobs: std::sync::mpsc::Receiver<Job>) {
    for job in jobs {
        job.probe.observe();
        let args: Vec<_> = job.args.iter().map(CString::as_c_str).collect();
        HELPER_ENV.with(|slot| *slot.borrow_mut() = job.helper_env);
        let result = with_launch_fd(job.verified.fd(), || {
            OWNER_DEATH.with(|armed| armed.set(true));
            let result = launch(
                &job.prepared,
                &job.executable,
                &args,
                NORMAL_TEST_HOOK,
                LaunchStdio {
                    stdin: Some(job.stdin.as_raw_fd()),
                    stdout: Some(job.stdout.as_raw_fd()),
                    stderr: None,
                },
                job.env.as_deref(),
            );
            OWNER_DEATH.with(|armed| armed.set(false));
            result
        })
        .map(|pid| (pid, job.verified));
        // Release both child ends before returning the pid. EOF belongs to the owner.
        drop((job.stdin, job.stdout));
        if let Err(std::sync::mpsc::SendError(Ok((pid, _verified)))) = job.reply.send(result) {
            reap_unconfined(pid);
        }
        if job.probe.stop() {
            break;
        }
    }
}

/// Start a child whose Landlock plan and seccomp filter are already prepared.
/// `data_dir` is one `ELASTOS_DATA_DIR=...` entry. The single-root launcher
/// passes none. Stdio numbers borrow descriptors held by the caller until return.
pub(super) fn start_prepared(
    prepared: &preexec_installer::Prepared,
    executable: &CheckedExecutable,
    stdio: LaunchStdio,
    data_dir: Option<&CStr>,
) -> Result<libc::pid_t, LaunchError> {
    launch(prepared, executable, &[], NORMAL_TEST_HOOK, stdio, data_dir)
}

fn directory_identity(path: &Path) -> Result<(u64, u64, OwnedFd), String> {
    let name = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "provider start is refused: the storage root path contains NUL".to_string())?;
    let fd = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!(
            "provider start is refused: the storage root could not be opened: {}",
            std::io::Error::last_os_error()
        ));
    }
    let held = super::super::landlock_plan::owned_fd_above_stdio(fd).map_err(|errno| {
        format!(
            "provider start is refused: the storage root could not be opened: {}",
            std::io::Error::from_raw_os_error(errno)
        )
    })?;
    let file = std::fs::File::from(held);
    let meta = file.metadata().map_err(|error| {
        format!("provider start is refused: the storage root could not be stated: {error}")
    })?;
    Ok((meta.dev(), meta.ino(), OwnedFd::from(file)))
}

thread_local! {
    static OWNER_DEATH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAUNCH_FD: std::cell::Cell<i32> = const { std::cell::Cell::new(-1) };
    static HELPER_ENV: std::cell::RefCell<Vec<CString>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn with_launch_fd<T>(fd: i32, body: impl FnOnce() -> T) -> T {
    LAUNCH_FD.with(|slot| {
        struct ResetLaunchFd(i32);
        impl Drop for ResetLaunchFd {
            fn drop(&mut self) {
                LAUNCH_FD.with(|slot| slot.set(self.0));
            }
        }
        let _reset = ResetLaunchFd(slot.replace(fd));
        body()
    })
}

/// One `id id 1` map line and its length. Rendered before fork.
type IdMapLine = ([u8; 32], usize);

fn id_map_line(id: u32) -> IdMapLine {
    let text = format!("{id} {id} 1\n");
    let mut line = [0u8; 32];
    line[..text.len()].copy_from_slice(text.as_bytes());
    (line, text.len())
}

/// Whether the started engine left this process's network namespace. The
/// parent reads the kernel's answer; it does not take the child's word.
fn engine_network(pid: libc::pid_t) -> Option<super::super::engine_plan::NetworkIsolation> {
    // Runtime confirms a private namespace before accepting the engine.
    // Unreadable or shared: fail closed.
    let own = std::fs::read_link("/proc/self/ns/net").ok()?;
    let child = std::fs::read_link(format!("/proc/{pid}/ns/net")).ok()?;
    (own != child).then_some(super::super::engine_plan::NetworkIsolation::Private)
}

fn open_dev_null() -> Result<OwnedFd, String> {
    let fd = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "provider start is refused: /dev/null could not be opened: {}",
            std::io::Error::last_os_error()
        ));
    }
    let held = super::super::landlock_plan::owned_fd_above_stdio(fd).map_err(|errno| {
        format!(
            "provider start is refused: /dev/null could not be opened: {}",
            std::io::Error::from_raw_os_error(errno)
        )
    })?;
    let fd = held.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || flags & libc::FD_CLOEXEC == 0 {
        drop(held);
        return Err(
            "provider start is refused: the standard error descriptor lacks FD_CLOEXEC".into(),
        );
    }
    Ok(held)
}

/// Kill an unconfined child and reap it. A deleted `kill` or `waitpid`
/// leaves the child running, and the row that calls this turns red.
/// `ESRCH` means the child is already dead. This still calls `waitpid`:
/// a zombie is not reaped until that call, and `ECHILD` means it was
/// already reaped.
fn reap_unconfined(pid: libc::pid_t) -> bool {
    let mut already_dead = false;
    if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
        let err = std::io::Error::last_os_error().raw_os_error();
        if err != Some(libc::ESRCH) {
            return false;
        }
        already_dead = true;
    }
    let finished = |status: i32| {
        already_dead || (libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL)
    };
    let gone = |err: Option<i32>| already_dead && err == Some(libc::ECHILD);
    for _ in 0..100 {
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if waited == pid {
            return finished(status);
        }
        if waited < 0 {
            let err = std::io::Error::last_os_error().raw_os_error();
            if err == Some(libc::EINTR) {
                continue;
            }
            return gone(err);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    loop {
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid {
            return finished(status);
        }
        if waited < 0 {
            let err = std::io::Error::last_os_error().raw_os_error();
            if err == Some(libc::EINTR) {
                continue;
            }
            return gone(err);
        }
    }
}

struct ClearCheckedDirectory;

impl Drop for ClearCheckedDirectory {
    fn drop(&mut self) {
        landlock_plan::clear_checked_directory();
    }
}

#[cfg(test)]
fn launch_parent(hook: TestHook) -> libc::pid_t {
    unsafe { libc::getpid() + i32::from(matches!(hook, TestReport::WrongWorkerParent)) }
}

#[cfg(not(test))]
fn launch_parent(_: TestHook) -> libc::pid_t {
    unsafe { libc::getpid() }
}

fn launch(
    prepared: &preexec_installer::Prepared,
    executable: &CheckedExecutable,
    args: &[&CStr],
    test_hook: TestHook,
    stdio: LaunchStdio,
    environment_entry: Option<&CStr>,
) -> Result<libc::pid_t, LaunchError> {
    let helper_env = HELPER_ENV.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    prepared
        .confirm_storage_roots()
        .map_err(LaunchError::BeforeFork)?;
    // One verify: with_launch_fd already checked a staged descriptor.
    let staged = LAUNCH_FD.with(|slot| slot.replace(-1));
    let held;
    let executable_fd = if staged >= 0 {
        staged
    } else {
        held = executable
            .verify_at_spawn()
            .map_err(LaunchError::BeforeFork)?;
        held.fd()
    };
    let path = CString::new(executable.path().as_os_str().as_bytes())
        .map_err(|_| LaunchError::BeforeFork("provider executable path contains NUL".into()))?;
    let mut argv = Vec::with_capacity(args.len() + 2);
    argv.push(path.as_ptr());
    argv.extend(args.iter().map(|arg| arg.as_ptr()));
    argv.push(std::ptr::null());
    let mut envp = Vec::with_capacity(helper_env.len() + 2);
    for word in &helper_env {
        envp.push(word.as_ptr());
    }
    if let Some(value) = environment_entry {
        envp.push(value.as_ptr());
    }
    envp.push(std::ptr::null());
    // A zero-byte pipe only proves that the writer closed. Compare the live
    // child's executable with the requested file before handing out its PID.
    // Self-exec is ambiguous before exec, so fail closed in that case.
    let requested_exe = std::fs::metadata(format!("/proc/self/fd/{executable_fd}"))
        .ok()
        .map(|meta| (meta.dev(), meta.ino()));
    let launcher_exe = std::fs::metadata("/proc/self/exe")
        .ok()
        .map(|meta| (meta.dev(), meta.ino()));
    let mut pipe = [-1; 2];
    if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(LaunchError::BeforeFork(format!(
            "provider start is refused: the seccomp install report channel could not open: {}",
            std::io::Error::last_os_error()
        )));
    }
    if pipe[0] < 3 || pipe[1] < 3 {
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        return Err(LaunchError::BeforeFork(
            "provider start is refused: the report descriptor is below fd 3".into(),
        ));
    }
    let flags = unsafe { libc::fcntl(pipe[1], libc::F_GETFD) };
    if flags < 0 || flags & libc::FD_CLOEXEC == 0 {
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        return Err(LaunchError::BeforeFork(
            "provider start is refused: the report descriptor lacks FD_CLOEXEC".into(),
        ));
    }
    let stderr_null = match open_dev_null() {
        Ok(fd) => fd,
        Err(reason) => {
            unsafe {
                libc::close(pipe[0]);
                libc::close(pipe[1]);
            }
            return Err(LaunchError::BeforeFork(reason));
        }
    };
    let stderr_fd = stdio.stderr.unwrap_or_else(|| stderr_null.as_raw_fd());
    // The id map lines are rendered here: the child only copies their bytes.
    let netns = prepared.isolate_netns();
    let uid_map = id_map_line(unsafe { libc::geteuid() });
    let gid_map = id_map_line(unsafe { libc::getegid() });
    let armed_grandchild = armed_grandchild_bytes();
    let expected_parent = launch_parent(test_hook);
    let owner_death = OWNER_DEATH.with(std::cell::Cell::get);
    let owner_pid = unsafe { libc::getpid() };
    note_fork_tid();
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        let error = std::io::Error::last_os_error();
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        return Err(LaunchError::BeforeFork(format!(
            "provider start is refused: fork failed: {error}"
        )));
    }
    if pid == 0 {
        if unsafe { libc::setpgid(0, 0) } != 0 {
            let errno = unsafe { *libc::__errno_location() };
            unsafe {
                libc::close(pipe[0]);
            }
            write_record_and_exit(pipe[1], &error_record(GROUP_TAG, errno));
        }
        spawn_armed_grandchild(&armed_grandchild);

        unsafe {
            libc::close(pipe[0]);
        }
        if let Some(fd) = stdio.stdin {
            if unsafe { libc::dup2(fd, 0) } < 0 {
                write_record_and_exit(
                    pipe[1],
                    &error_record(DUP2_TAG, unsafe { *libc::__errno_location() }),
                );
            }
        }
        if let Some(fd) = stdio.stdout {
            if unsafe { libc::dup2(fd, 1) } < 0 {
                write_record_and_exit(
                    pipe[1],
                    &error_record(DUP2_TAG, unsafe { *libc::__errno_location() }),
                );
            }
        }
        // Replace the inherited standard error before confinement. close_range closes this source.
        if unsafe { libc::dup2(stderr_fd, 2) } < 0 {
            write_record_and_exit(
                pipe[1],
                &error_record(DUP2_TAG, unsafe { *libc::__errno_location() }),
            );
        }
        // The namespaces come before PR_SET_PDEATHSIG: a credential change may
        // clear that signal, and nothing after this step changes credentials.
        if let Some(policy) = netns {
            match enter_private_netns(
                policy.test_override(),
                &uid_map.0[..uid_map.1],
                &gid_map.0[..gid_map.1],
            ) {
                Ok(None) => {}
                Ok(Some(errno)) => write_record_and_exit(pipe[1], &error_record(NETNS_TAG, errno)),
                Err((tag, errno)) => write_record_and_exit(pipe[1], &error_record(tag, errno)),
            }
        }
        if prepared.harden_process {
            // Linux gives a crash to a crash program even at a limit of 0. At
            // 1 it does not, and no file is that small. A lower limit stays.
            let mut core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let read = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut core) };
            core.rlim_max = core.rlim_max.min(1);
            core.rlim_cur = core.rlim_max;
            if unsafe { libc::chdir(prepared.folder.as_ptr()) } != 0
                || read != 0
                || unsafe { libc::setrlimit(libc::RLIMIT_CORE, &core) } != 0
            {
                write_record_and_exit(
                    pipe[1],
                    &error_record(HARDEN_TAG, unsafe { *libc::__errno_location() }),
                );
            }
        }
        if prepared.worker {
            if unsafe {
                libc::prctl(
                    libc::PR_SET_PDEATHSIG,
                    libc::SIGKILL as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                )
            } != 0
            {
                write_record_and_exit(
                    pipe[1],
                    &error_record(WORKER_TAG, unsafe { *libc::__errno_location() }),
                );
            }
            if unsafe { libc::getppid() } != expected_parent {
                write_record_and_exit(pipe[1], &error_record(WORKER_PARENT_TAG, 0));
            }
        }
        if owner_death {
            if unsafe {
                libc::prctl(
                    libc::PR_SET_PDEATHSIG,
                    libc::SIGKILL as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                    0 as libc::c_ulong,
                )
            } != 0
            {
                write_record_and_exit(
                    pipe[1],
                    &error_record(OWNER_DEATH_TAG, unsafe { *libc::__errno_location() }),
                );
            }
            if unsafe { libc::getppid() } != owner_pid {
                unsafe {
                    libc::raise(libc::SIGKILL);
                    libc::_exit(127);
                }
            }
        }
        child_test_hook(test_hook, pipe[1]);
        if let Err(failure) =
            unsafe { preexec_installer::install(prepared, pipe[1], executable_fd) }
        {
            write_record_and_exit(pipe[1], &failure.record());
        }
        unsafe {
            // Native providers are ELF files. CLOEXEC closes the verified fd
            // after the kernel enters them, preserving the fd-only child contract.
            libc::fexecve(executable_fd, argv.as_ptr(), envp.as_ptr());
        }
        let errno = unsafe { *libc::__errno_location() };
        write_record_and_exit(pipe[1], &error_record(EXEC_TAG, errno));
    }
    let _ = unsafe { libc::setpgid(pid, pid) };
    drop(stderr_null);
    unsafe {
        libc::close(pipe[1]);
    }
    let mut bytes = [0u8; RECORD_LEN + 1];
    let mut length = 0;
    let mut read_failure = None;
    loop {
        let read = unsafe {
            libc::read(
                pipe[0],
                bytes[length..].as_mut_ptr().cast(),
                bytes.len() - length,
            )
        };
        if read == 0 {
            break;
        }
        if read < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            read_failure = Some(std::io::Error::last_os_error());
            break;
        }
        length += read as usize;
        if length == bytes.len() {
            break;
        }
    }
    unsafe {
        libc::close(pipe[0]);
    }
    if length == 0 && read_failure.is_none() {
        // CLOEXEC also closes an exec'd child's writer. An exited child may
        // have closed it without ever reporting a failed install or exec.
        let mut status = 0;
        loop {
            let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if waited == 0 {
                let child_exe = std::fs::metadata(format!("/proc/{pid}/exe"))
                    .ok()
                    .map(|meta| (meta.dev(), meta.ino()));
                if child_exe == requested_exe
                    && requested_exe.is_some()
                    && requested_exe != launcher_exe
                {
                    let proc_status =
                        std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
                    if super::super::landlock_plan::child_confinement_refusal(&proc_status)
                        .is_none()
                    {
                        return Ok(pid);
                    }
                    let reason = super::super::landlock_plan::child_confinement_refusal(&proc_status)
                        .unwrap_or(
                            "provider start is refused: the child is not confined (NoNewPrivs and Seccomp)",
                        )
                        .to_string();
                    if !reap_unconfined(pid) {
                        let mut status = 0;
                        loop {
                            let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
                            if waited == pid
                                || (waited < 0
                                    && std::io::Error::last_os_error().raw_os_error()
                                        != Some(libc::EINTR))
                            {
                                break;
                            }
                        }
                    }
                    return Err(LaunchError::ChildFailed { pid, reason });
                }
                // The writer closed before exec, the executable changed, or
                // the child exited while /proc was read. Refuse and own cleanup.
                unsafe { libc::kill(pid, libc::SIGKILL) };
                break;
            }
            if waited == pid {
                return Err(LaunchError::ChildFailed {
                    pid,
                    reason: decode(&[], Some(prepared)),
                });
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return Err(LaunchError::ChildFailed {
                    pid,
                    reason: decode(&[], Some(prepared)),
                });
            }
        }
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        return Err(LaunchError::ChildFailed {
            pid,
            reason: decode(&[], Some(prepared)),
        });
    }
    // A failed pre-exec launch owns only the leader here. Tests that arm a
    // pre-exec grandchild retain its cleanup guard after this leader is reaped.
    let reason = match read_failure {
        Some(ref error) => {
            format!("seccomp install report refused: the child report could not be read: {error}")
        }
        None => decode(&bytes[..length], Some(prepared)),
    };
    let mut status = 0;
    if read_failure.is_some() {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break;
        }
    }
    Err(LaunchError::ChildFailed { pid, reason })
}

#[cfg(test)]
thread_local! {
    static ARMED_GRANDCHILD: std::cell::Cell<[u8; 1024]> = const { std::cell::Cell::new([0; 1024]) };
    static FAIL_AFTER_GRANDCHILD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// The next armed `launch` on this thread fails after its grandchild forks:
/// the provider child exits before exec, so the grandchild is orphaned.
#[cfg(test)]
pub(super) fn arm_failure_after_grandchild(fail: bool) {
    FAIL_AFTER_GRANDCHILD.with(|cell| cell.set(fail));
}

/// The next `launch` on this thread forks a looping grandchild after
/// `setpgid` and writes its pid to `path`. `None` clears that arm.
#[cfg(test)]
pub(super) fn arm_looping_grandchild(path: Option<&Path>) {
    let mut bytes = [0u8; 1024];
    if let Some(path) = path {
        let raw = path.as_os_str().as_bytes();
        if raw.len() + 1 < bytes.len() {
            bytes[..raw.len()].copy_from_slice(raw);
        }
    }
    ARMED_GRANDCHILD.with(|cell| cell.set(bytes));
}

#[cfg(test)]
fn armed_grandchild_bytes() -> [u8; 1024] {
    ARMED_GRANDCHILD.with(|cell| cell.get())
}

#[cfg(not(test))]
fn armed_grandchild_bytes() -> [u8; 1024] {
    [0; 1024]
}

/// Fork a grandchild that loops, after the provider child has entered its
/// group and before seccomp. Only the armed test thread has a path. The
/// grandchild closes the report pipe so launch can see exec finish.
#[cfg(test)]
fn spawn_armed_grandchild(path: &[u8; 1024]) {
    if path[0] == 0 {
        return;
    }
    let child = unsafe { libc::fork() };
    if child != 0 {
        // A const thread-local has no lazy setup, so the forked child reads it.
        if child > 0 && FAIL_AFTER_GRANDCHILD.with(|cell| cell.get()) {
            unsafe { libc::_exit(127) };
        }
        return;
    }
    // The report pipe is CLOEXEC in the provider child. This grandchild must
    // drop its copy or `launch` waits for that pipe forever.
    let mut max_fd: i32 = 1024;
    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) } == 0 {
        let current = unsafe { limit.assume_init() }.rlim_cur;
        if let Ok(value) = i32::try_from(current) {
            if value > max_fd {
                max_fd = value.min(65536);
            }
        } else {
            max_fd = 65536;
        }
    }
    let mut fd = 0;
    while fd < max_fd {
        unsafe {
            libc::close(fd);
        }
        fd += 1;
    }
    let file = unsafe {
        libc::syscall(
            libc::SYS_openat,
            libc::AT_FDCWD,
            path.as_ptr().cast::<libc::c_char>(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC,
            0o644,
        )
    };
    if file >= 0 {
        if let Ok(descriptor) = i32::try_from(file) {
            write_pid_line(descriptor, unsafe { libc::getpid() });
            unsafe {
                libc::close(descriptor);
            }
        }
    }
    loop {
        unsafe {
            libc::pause();
        }
    }
}

#[cfg(test)]
fn write_pid_line(file: i32, mut pid: libc::pid_t) {
    let mut digits = [0u8; 16];
    let mut start = digits.len();
    loop {
        start -= 1;
        let digit = u8::try_from(pid % 10).unwrap_or(0);
        digits[start] = b'0' + digit;
        pid /= 10;
        if pid <= 0 {
            break;
        }
    }
    unsafe {
        libc::write(file, digits[start..].as_ptr().cast(), digits.len() - start);
        libc::write(file, b"\n".as_ptr().cast(), 1);
    }
}

#[cfg(not(test))]
fn spawn_armed_grandchild(_path: &[u8; 1024]) {}

#[cfg(test)]
fn child_test_hook(hook: TestHook, writer: i32) {
    match hook {
        TestReport::Normal | TestReport::WrongWorkerParent => {}
        TestReport::NoRecordAfterDelay => {
            unsafe { libc::close(writer) };
            let delay = libc::timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            };
            unsafe {
                libc::syscall(
                    libc::SYS_nanosleep,
                    &delay,
                    std::ptr::null::<libc::timespec>(),
                );
                libc::_exit(127)
            }
        }
        TestReport::ShortRecord => unsafe {
            libc::write(writer, b"short".as_ptr().cast(), 5);
            libc::_exit(127)
        },
    }
}

#[cfg(not(test))]
#[inline(always)]
fn child_test_hook(_: TestHook, _: i32) {}

fn error_record(tag: u32, errno: i32) -> [u8; RECORD_LEN] {
    let [t0, t1, t2, t3] = tag.to_ne_bytes();
    let [e0, e1, e2, e3] = errno.to_ne_bytes();
    [t0, t1, t2, t3, 0, 0, 0, 0, e0, e1, e2, e3]
}

/// Only async-signal-safe calls and stack data run here, including on write failure.
fn write_record_and_exit(fd: i32, record: &[u8; RECORD_LEN]) -> ! {
    let mut written = 0;
    while written < RECORD_LEN {
        let count = unsafe {
            libc::write(
                fd,
                record.as_ptr().add(written).cast(),
                RECORD_LEN - written,
            )
        };
        if count < 0 && unsafe { *libc::__errno_location() } == libc::EINTR {
            continue;
        }
        if count <= 0 {
            break;
        }
        written += count as usize;
    }
    unsafe { libc::_exit(127) }
}

/// Give the engine a user and network namespace of its own. Only
/// async-signal-safe calls and bytes rendered before fork run here.
/// `Ok(Some(errno))`: the host refused and nothing changed.
/// `Ok(None)`: private namespace is in place, or a test skipped unshare.
/// `Err`: any other failure, including a half-entered namespace.
fn enter_private_netns(
    test_override: Option<i32>,
    uid_map: &[u8],
    gid_map: &[u8],
) -> Result<Option<i32>, (u32, i32)> {
    let errno = match test_override {
        // The parent rejects the shared namespace when a test skips unshare.
        Some(0) => return Ok(None),
        Some(errno) => Some(errno),
        None if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET) } != 0 => {
            Some(unsafe { *libc::__errno_location() })
        }
        None => None,
    };
    if let Some(errno) = errno {
        return if errno == libc::EPERM || errno == libc::EACCES {
            Ok(Some(errno))
        } else {
            Err((NETNS_TAG, errno))
        };
    }
    // The same uid and gid stay mapped, never 0: exec leaves the engine no
    // capability in its namespaces. setgroups is denied before the gid map.
    for (path, line) in [
        (c"/proc/self/setgroups", &b"deny"[..]),
        (c"/proc/self/uid_map", uid_map),
        (c"/proc/self/gid_map", gid_map),
    ] {
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err((ID_MAP_TAG, unsafe { *libc::__errno_location() }));
        }
        let wrote = unsafe { libc::write(fd, line.as_ptr().cast(), line.len()) };
        let errno = unsafe { *libc::__errno_location() };
        unsafe { libc::close(fd) };
        if wrote != line.len() as isize {
            return Err((ID_MAP_TAG, if wrote < 0 { errno } else { libc::EIO }));
        }
    }
    Ok(None)
}

fn decode(bytes: &[u8], prepared: Option<&preexec_installer::Prepared>) -> String {
    decode_with_sysctl(
        bytes,
        prepared,
        Path::new("/proc/sys/kernel/apparmor_restrict_unprivileged_userns"),
    )
}

fn decode_with_sysctl(
    bytes: &[u8],
    prepared: Option<&preexec_installer::Prepared>,
    sysctl: &Path,
) -> String {
    if bytes.len() != RECORD_LEN {
        return format!("seccomp install report refused: the child reported {} bytes and one record is {RECORD_LEN}", bytes.len());
    }
    let tag = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
    let index = u32::from_ne_bytes(bytes[4..8].try_into().unwrap());
    let errno = i32::from_ne_bytes(bytes[8..].try_into().unwrap());
    if tag == OWNER_DEATH_TAG {
        return format!("child start refused: PR_SET_PDEATHSIG failed with errno {errno}");
    }
    if tag == EXEC_TAG {
        return format!("provider exec refused: execve failed with errno {errno}");
    }
    if tag == DUP2_TAG {
        return format!("provider start is refused: dup2 failed with errno {errno}");
    }
    if tag == HARDEN_TAG {
        return format!("child start refused: process hardening failed with errno {errno}");
    }
    if tag == WORKER_TAG {
        return format!("worker start is refused: launch isolation failed with errno {errno}");
    }
    if tag == WORKER_PARENT_TAG {
        return "worker start is refused: the launch parent exited".into();
    }
    if tag == GROUP_TAG {
        return format!(
            "provider start is refused: the process group could not be set: errno {errno}"
        );
    }
    let helper = prepared.is_some_and(|plan| plan.helper_netns);
    if !helper
        && matches!(tag, NETNS_TAG | ID_MAP_TAG)
        && matches!(errno, libc::EPERM | libc::EACCES)
    {
        return if std::fs::read_to_string(sysctl).is_ok_and(|value| value.trim() == "1") {
            super::super::engine_plan::APPARMOR_USERNS_REFUSAL
        } else {
            super::super::engine_plan::USERNS_REFUSAL
        }
        .into();
    }
    let subject = if helper { "helper" } else { "engine" };
    if tag == NETNS_TAG {
        return format!(
            "{subject} start refused: the private network namespace could not be created: errno {errno}"
        );
    }
    if tag == ID_MAP_TAG {
        return format!(
            "{subject} start refused: the namespace id maps could not be written: errno {errno}"
        );
    }
    if tag == 3 {
        if let Some((name, path)) =
            prepared.and_then(|prepared| prepared.added_rule(index as usize))
        {
            return format!(
                "landlock install refused: {name} {} could not be added with errno {errno}",
                path.display()
            );
        }
    }
    preexec_installer::Failure::from_record(tag, index, errno)
        .map(|failure| failure.to_string())
        .unwrap_or_else(|| format!("seccomp install report refused: the child named step {tag}, which is no install step"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_fd_restores_on_unwind() {
        with_launch_fd(42, || {
            let result = std::panic::catch_unwind(|| with_launch_fd(99, || panic!("injected")));
            assert!(result.is_err());
            assert_eq!(LAUNCH_FD.with(|slot| slot.get()), 42);
        });
        assert_eq!(LAUNCH_FD.with(|slot| slot.get()), -1);
    }

    fn start(
        provider: RuntimeProviderId,
        admitted: &AdmittedRights,
        checked: super::super::CheckedDirectory<'_>,
        executable: &CheckedExecutable,
        args: &[&CStr],
        stdin_read: Option<i32>,
        stdout_write: Option<i32>,
    ) -> Result<(libc::pid_t, PreparedExecutable), LaunchError> {
        CString::new(executable.path().as_os_str().as_bytes()).map_err(|_| {
            LaunchError::BeforeFork(
                "landlock probe refused: PROVIDER_EXECUTABLE path contains NUL".into(),
            )
        })?;
        let verified = executable
            .verify_at_spawn()
            .map_err(LaunchError::BeforeFork)?;
        super::start(
            provider,
            admitted,
            checked,
            (executable, verified),
            args,
            stdin_read,
            stdout_write,
        )
    }

    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn generic_fork_runs_on_the_launcher_and_launcher_exit_kills_child() {
        use std::sync::{
            atomic::{AtomicI32, Ordering},
            mpsc, Arc,
        };
        let fixture = super::super::super::child::tests::Fixture::new();
        let spec = fixture.spec();
        let executable = spec.executable.require_private_copy();
        let (prepared, verified) = prepare(
            spec.provider,
            &spec.admitted,
            spec.root.unwrap(),
            &executable,
            None,
        )
        .unwrap();
        let (sender, jobs) = mpsc::channel();
        let (tid_sender, tid_receiver) = mpsc::sync_channel(1);
        let caller_tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
        let launcher = std::thread::spawn(move || {
            tid_sender
                .send(unsafe { libc::syscall(libc::SYS_gettid) } as i32)
                .unwrap();
            launcher_loop(jobs);
        });
        let launcher_tid = tid_receiver.recv().unwrap();
        let fork_tid = Arc::new(AtomicI32::new(0));
        let (reply, result) = mpsc::sync_channel(1);
        sender
            .send(Job {
                prepared,
                verified,
                executable,
                args: spec.args,
                env: None,
                helper_env: Vec::new(),
                stdin: spec.stdio.stdin,
                stdout: spec.stdio.stdout,
                reply,
                probe: LaunchProbe {
                    stop_after_launch: true,
                    fork_tid: Some(fork_tid.clone()),
                },
            })
            .ok()
            .unwrap();
        let (pid, _verified) = result.recv().unwrap().unwrap();
        launcher.join().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut status = 0;
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if waited == 0 {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
        }
        assert_eq!(fork_tid.load(Ordering::SeqCst), launcher_tid);
        assert_ne!(launcher_tid, caller_tid);
        assert_eq!(waited, pid, "child survived the launcher thread");
        assert!(libc::WIFSIGNALED(status));
        assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
        std::thread::sleep(std::time::Duration::from_millis(4950));
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn generic_exec_uses_the_checked_copy_after_the_source_changes() {
        use sha2::{Digest, Sha256};
        let fixture = super::super::super::child::tests::Fixture::new();
        let spec = fixture.spec();
        let executable = spec.executable.require_private_copy();
        let expected = Sha256::digest(std::fs::read(executable.path()).unwrap());
        let (prepared, verified) = prepare(
            spec.provider,
            &spec.admitted,
            spec.root.unwrap(),
            &executable,
            None,
        )
        .unwrap();
        std::fs::write(executable.path(), b"planted replacement").unwrap();
        let (sender, jobs) = std::sync::mpsc::channel();
        let launcher = std::thread::spawn(move || launcher_loop(jobs));
        let (reply, result) = std::sync::mpsc::sync_channel(1);
        sender
            .send(Job {
                prepared,
                verified,
                executable,
                args: spec.args,
                env: None,
                helper_env: Vec::new(),
                stdin: spec.stdio.stdin,
                stdout: spec.stdio.stdout,
                reply,
                probe: LaunchProbe::default(),
            })
            .ok()
            .unwrap();
        let (pid, verified) = result.recv().unwrap().unwrap();
        let actual = std::fs::metadata(format!("/proc/{pid}/exe")).unwrap();
        let held = std::fs::metadata(format!("/proc/self/fd/{}", verified.fd())).unwrap();
        let actual_digest = Sha256::digest(std::fs::read(format!("/proc/{pid}/exe")).unwrap());
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let mut status = 0;
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                panic!("waitpid failed");
            }
        }
        drop(sender);
        launcher.join().unwrap();
        assert_eq!((actual.dev(), actual.ino()), (held.dev(), held.ino()));
        assert_eq!(actual_digest, expected);
    }

    #[test]
    fn generic_swapped_storage_refuses_without_a_pid() {
        let fixture = super::super::super::child::tests::Fixture::new();
        let spec = fixture.spec();
        let canary = spec.root.unwrap().path.with_file_name("canary");
        std::fs::create_dir(&canary).unwrap();
        set_pre_fork_storage_swap(Some(canary));
        match start_generic(spec) {
            Err(LaunchError::BeforeFork(reason)) => {
                assert!(
                    reason.contains("STORAGE_ROOT") && reason.contains("before fork"),
                    "{reason}"
                );
            }
            Ok(started) => {
                let pid = started.launched.pid;
                reap_unconfined(pid);
                panic!("stale storage started a child");
            }
            Err(error) => panic!("stale storage must be refused before fork: {error:?}"),
        }
    }

    #[test]
    fn generic_swapped_storage_refuses_before_fork() {
        let fixture = super::super::super::child::tests::Fixture::new();
        let spec = fixture.spec();
        let canary = spec.root.unwrap().path.with_file_name("canary");
        std::fs::create_dir(&canary).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let before = std::fs::symlink_metadata(&canary).unwrap();
        set_pre_fork_storage_swap(Some(canary));
        let root = spec.root.unwrap().path.to_path_buf();
        let result = start_generic(spec);
        match result {
            Err(LaunchError::BeforeFork(reason)) => {
                assert!(
                    reason.contains("STORAGE_ROOT") && reason.contains("before fork"),
                    "{reason}"
                );
            }
            Ok(started) => {
                let pid = started.launched.pid;
                reap_unconfined(pid);
                panic!("stale storage started a child with PID {pid}");
            }
            Err(error) => panic!("stale storage must be refused with zero PIDs: {error:?}"),
        }
        assert_eq!(std::fs::read(root.join("kept")).unwrap(), b"kept");
        let after = std::fs::symlink_metadata(root).unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        assert_eq!(after.permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn generic_failed_install_refuses_and_reaps_its_pid() {
        let fixture = super::super::super::child::tests::Fixture::new();
        let spec = fixture.spec();
        let executable = spec.executable.require_private_copy();
        let (mut prepared, verified) = prepare(
            spec.provider,
            &spec.admitted,
            spec.root.unwrap(),
            &executable,
            None,
        )
        .unwrap();
        prepared.drop_held_for_test(0);
        let (sender, jobs) = std::sync::mpsc::channel();
        let launcher = std::thread::spawn(move || launcher_loop(jobs));
        let (reply, result) = std::sync::mpsc::sync_channel(1);
        sender
            .send(Job {
                prepared,
                verified,
                executable,
                args: spec.args,
                env: None,
                helper_env: Vec::new(),
                stdin: spec.stdio.stdin,
                stdout: spec.stdio.stdout,
                reply,
                probe: LaunchProbe::default(),
            })
            .ok()
            .unwrap();
        drop(sender);
        let result = result.recv().unwrap();
        launcher.join().unwrap();
        let (pid, reason) = expect_child_refusal(result);
        assert!(reason.contains("landlock install refused"), "{reason}");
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

    fn expect_child_refusal(
        result: Result<(libc::pid_t, PreparedExecutable), LaunchError>,
    ) -> (libc::pid_t, String) {
        match result {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            Err(error) => panic!("the installed rule must refuse after fork: {error:?}"),
            Ok((pid, _verified)) => {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
                let mut status = 0;
                while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
                    if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                        break;
                    }
                }
                panic!("the broken install unexpectedly started pid {pid}");
            }
        }
    }

    fn static_elf_header() -> [u8; 64] {
        let mut header = [0u8; 64];
        header[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        header[4] = 2;
        header[5] = 1;
        header[6] = 1;
        header[16] = 2;
        header[18] = 0x3e;
        header[20] = 1;
        header[52] = 64;
        header
    }

    fn did_rows() -> super::super::super::rights::AdmittedRights {
        super::super::super::rights::admit_runtime_grant(RuntimeProviderId::Did)
    }

    fn opened_directory(path: &Path) -> super::super::CheckedDirectory<'_> {
        let (dev, ino, _held) = super::directory_identity(path).expect("the storage root opens");
        super::super::CheckedDirectory { path, dev, ino }
    }

    fn bindings_for(root: &Path, executable: &Path) -> landlock_plan::Bindings {
        let meta = std::fs::symlink_metadata(root).unwrap();
        landlock_plan::Bindings {
            storage_root: root.to_path_buf(),
            provider_executable: executable.to_path_buf(),
            storage_dev: meta.dev(),
            storage_ino: meta.ino(),
        }
    }

    #[test]
    fn worker_setup_failure_names_isolation_and_parent_loss() {
        assert_eq!(
            decode(&error_record(HARDEN_TAG, libc::EPERM), None),
            format!(
                "child start refused: process hardening failed with errno {}",
                libc::EPERM
            )
        );
        assert_eq!(
            decode(&error_record(WORKER_TAG, libc::EPERM), None),
            format!(
                "worker start is refused: launch isolation failed with errno {}",
                libc::EPERM
            )
        );
        assert_eq!(
            decode(&error_record(WORKER_PARENT_TAG, 0), None),
            "worker start is refused: the launch parent exited"
        );
    }

    // Linux-only: exercises the production parent recheck before the filter.
    #[test]
    fn worker_parent_recheck_refuses_and_reaps() {
        let root = tempfile::tempdir().unwrap();
        let executable = Path::new("/bin/true");
        let rights = super::super::super::rights::admit_runtime_grant(RuntimeProviderId::Worker);
        let (_, plan) = super::super::super::path_allow::render_with_plan(
            RuntimeProviderId::Worker,
            &rights,
            root.path(),
            executable,
            landlock_plan::kernel_abi().unwrap(),
        )
        .unwrap();
        let prepared =
            preexec_installer::prepare_path_allow(RuntimeProviderId::Worker, &rights, plan)
                .unwrap();
        let (pid, reason) = match launch(
            &prepared,
            &CheckedExecutable::for_test(executable),
            &[],
            TestReport::WrongWorkerParent,
            LaunchStdio::default(),
            None,
        ) {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            other => panic!("parent mismatch must refuse: {other:?}"),
        };
        assert_eq!(reason, "worker start is refused: the launch parent exited");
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

    #[test]
    fn group_setup_failure_names_the_failed_step() {
        assert_eq!(
            decode(&error_record(GROUP_TAG, libc::EPERM), None),
            format!(
                "provider start is refused: the process group could not be set: errno {}",
                libc::EPERM
            )
        );
    }

    #[test]
    fn refused_before_fork_names_reason() {
        let bad = Path::new(std::ffi::OsStr::from_bytes(b"bad\0path"));
        let rows = did_rows();
        let result = start(
            RuntimeProviderId::Did,
            &rows,
            opened_directory(Path::new("/")),
            &CheckedExecutable::for_test(bad),
            &[],
            None,
            None,
        );
        assert!(
            matches!(result, Err(LaunchError::BeforeFork(ref reason)) if reason == "landlock probe refused: PROVIDER_EXECUTABLE path contains NUL")
        );
    }

    #[test]
    fn owner_death_and_worker_isolation_have_distinct_reports() {
        assert_eq!(
            decode(&error_record(OWNER_DEATH_TAG, libc::EPERM), None),
            format!(
                "child start refused: PR_SET_PDEATHSIG failed with errno {}",
                libc::EPERM
            )
        );
        assert_eq!(
            decode(&error_record(WORKER_TAG, libc::EPERM), None),
            format!(
                "worker start is refused: launch isolation failed with errno {}",
                libc::EPERM
            )
        );
        assert_eq!(
            decode(&error_record(WORKER_PARENT_TAG, 0), None),
            "worker start is refused: the launch parent exited"
        );
    }

    #[test]
    fn decoder_refuses_invalid_records_and_names_dup2() {
        for length in [RECORD_LEN - 1, RECORD_LEN + 1] {
            assert_eq!(
                decode(&vec![0; length], None),
                format!("seccomp install report refused: the child reported {length} bytes and one record is {RECORD_LEN}")
            );
        }
        assert_eq!(
            decode(&error_record(9, libc::EACCES), None),
            "seccomp install report refused: the child named step 9, which is no install step"
        );
        assert_eq!(
            decode(&error_record(DUP2_TAG, libc::EBADF), None),
            "provider start is refused: dup2 failed with errno 9"
        );
    }

    #[test]
    fn an_add_refusal_names_the_rule_and_its_path() {
        let root = tempfile::tempdir().unwrap();
        let bindings = bindings_for(root.path(), Path::new("/bin/true"));
        let rows = did_rows();
        let prepared =
            preexec_installer::prepare(RuntimeProviderId::Did, &rows, &bindings).unwrap();
        let (name, path) = prepared.added_rule(0).expect("rule 0");
        let text = decode(&error_record(3, libc::EACCES), Some(&prepared));
        assert!(text.contains(name), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("could not be added"), "{text}");
    }

    #[test]
    fn an_unconfined_child_is_refused_by_name_and_killed() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            loop {
                unsafe { libc::pause() };
            }
        }
        let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let reason = landlock_plan::child_confinement_refusal(&text);
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let mut status = 0;
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        let reason = reason.expect("an unconfined child is refused");
        assert!(reason.contains("NoNewPrivs"), "{reason}");
        assert!(reason.contains("Seccomp"), "{reason}");
        assert!(!text.contains("NoNewPrivs:\t1") || !text.contains("Seccomp:\t2"));
    }

    #[test]
    fn installer_failure_crosses_pipe_and_child_is_reaped() {
        let root = tempfile::tempdir().unwrap();
        let bindings = bindings_for(root.path(), Path::new("/bin/true"));
        let rows = did_rows();
        let expected_rule = landlock_plan::build(
            RuntimeProviderId::Did,
            &rows,
            &bindings,
            landlock_plan::kernel_abi().unwrap(),
        )
        .unwrap()
        .rules
        .iter()
        .position(|rule| rule.0 == "STORAGE_ROOT")
        .expect("storage rule");
        let mut prepared =
            preexec_installer::prepare(RuntimeProviderId::Did, &rows, &bindings).unwrap();
        // The child adds the descriptor held at prepare. Removing the
        // directory leaves that descriptor valid, so the add succeeds.
        // Dropping the held descriptor is the installer failure inside the
        // child: errno 9, EBADF, still naming this rule and this path.
        prepared.drop_held_for_test(expected_rule);
        let (pid, reason) = match launch(
            &prepared,
            &CheckedExecutable::for_test(Path::new("/bin/true")),
            &[],
            TestReport::Normal,
            LaunchStdio::default(),
            None,
        ) {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            Ok(pid) => {
                let mut status = 0;
                unsafe { libc::waitpid(pid, &mut status, 0) };
                panic!("the failed installer must refuse the launch");
            }
            other => panic!("the failed installer must refuse the launch: {other:?}"),
        };
        let (name, path) = prepared
            .added_rule(expected_rule)
            .expect("the storage rule has a name and a path");
        assert_eq!(
            reason,
            format!(
                "landlock install refused: {name} {} could not be added with errno 9",
                path.display()
            ),
            "the failed installer must name the rule and its path"
        );
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1,
            "the failed child must already be reaped"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn exec_refusal_crosses_pipe_and_child_is_reaped() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("not-executable");
        // A 64-bit little-endian ELF with no program headers is Static, so
        // the ELF check does not refuse it before fork. Mode 0644 makes
        // fexecve return EACCES (errno 13). The report still crosses the pipe
        // and the child is reaped.
        std::fs::write(&executable, static_elf_header()).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o644)).unwrap();
        let rows = did_rows();
        let (pid, reason) = match start(
            RuntimeProviderId::Did,
            &rows,
            opened_directory(root.path()),
            &CheckedExecutable::for_test(&executable),
            &[],
            None,
            None,
        ) {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            Ok((pid, _verified)) => {
                let mut status = 0;
                unsafe { libc::waitpid(pid, &mut status, 0) };
                panic!("execve failure must refuse the launch");
            }
            other => panic!("execve failure must refuse the launch: {other:?}"),
        };
        assert_eq!(
            reason, "provider exec refused: execve failed with errno 13",
            "execve failure must cross the report pipe"
        );
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1,
            "the exec-refused child must already be reaped"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn changed_provider_pin_refuses_before_fork() {
        let root = tempfile::tempdir().unwrap();
        let rows = did_rows();
        let prepared = preexec_installer::prepare(
            RuntimeProviderId::Did,
            &rows,
            &bindings_for(root.path(), Path::new("/bin/true")),
        )
        .unwrap();
        let checked = CheckedExecutable::pinned(
            Path::new("/bin/true"),
            &format!("sha256:{}", "0".repeat(64)),
        )
        .unwrap();
        let result = launch(
            &prepared,
            &checked,
            &[],
            TestReport::Normal,
            LaunchStdio::default(),
            None,
        );
        assert!(matches!(result, Err(LaunchError::BeforeFork(reason))
            if reason == "provider executable differs from verified release checksum"));
    }

    #[test]
    fn child_exits_without_record_is_refused_and_reaped() {
        let root = tempfile::tempdir().unwrap();
        let rows = did_rows();
        let prepared = preexec_installer::prepare(
            RuntimeProviderId::Did,
            &rows,
            &bindings_for(root.path(), Path::new("/bin/true")),
        )
        .unwrap();
        let (pid, reason) = match launch(
            &prepared,
            &CheckedExecutable::for_test(Path::new("/bin/true")),
            &[],
            TestReport::NoRecordAfterDelay,
            LaunchStdio::default(),
            None,
        ) {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            Ok(pid) => {
                let mut status = 0;
                unsafe { libc::waitpid(pid, &mut status, 0) };
                panic!("a child that exits without a record must be refused");
            }
            other => panic!("a child that exits without a record must be refused: {other:?}"),
        };
        assert_eq!(
            reason,
            "seccomp install report refused: the child reported 0 bytes and one record is 12"
        );
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1,
            "the child without a record must already be reaped"
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn short_child_record_is_refused_and_reaped() {
        let root = tempfile::tempdir().unwrap();
        let rows = did_rows();
        let prepared = preexec_installer::prepare(
            RuntimeProviderId::Did,
            &rows,
            &bindings_for(root.path(), Path::new("/bin/true")),
        )
        .unwrap();
        let (pid, reason) = match launch(
            &prepared,
            &CheckedExecutable::for_test(Path::new("/bin/true")),
            &[],
            TestReport::ShortRecord,
            LaunchStdio::default(),
            None,
        ) {
            Err(LaunchError::ChildFailed { pid, reason }) => (pid, reason),
            other => panic!("a short child record must refuse the launch: {other:?}"),
        };
        assert_eq!(
            reason,
            "seccomp install report refused: the child reported 5 bytes and one record is 12"
        );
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

    #[test]
    fn exec_closes_report_and_all_other_descriptors() {
        let root = tempfile::tempdir().unwrap();
        let marker = std::fs::File::open("/dev/null").unwrap();
        assert_eq!(
            unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&marker), libc::F_SETFD, 0) },
            0
        );
        let rows = did_rows();
        let prepared = preexec_installer::prepare(
            RuntimeProviderId::Did,
            &rows,
            &bindings_for(root.path(), Path::new("/bin/cat")),
        )
        .unwrap();
        let mut input = [-1; 2];
        let mut output = [-1; 2];
        assert_eq!(
            unsafe { libc::pipe2(input.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        assert_eq!(
            unsafe { libc::pipe2(output.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        let pid = launch(
            &prepared,
            &CheckedExecutable::for_test(Path::new("/bin/cat")),
            &[],
            TestReport::Normal,
            LaunchStdio {
                stdin: Some(input[0]),
                stdout: Some(output[1]),
                stderr: None,
            },
            None,
        )
        .unwrap_or_else(|err| panic!("exec must succeed: {err:?}"));
        unsafe {
            libc::close(input[0]);
            libc::close(output[1]);
        }
        assert_eq!(unsafe { libc::write(input[1], b"x".as_ptr().cast(), 1) }, 1);
        let mut reply = [0u8; 1];
        assert_eq!(
            unsafe { libc::read(output[0], reply.as_mut_ptr().cast(), 1) },
            1,
            "the exec'd child must answer through fd 1"
        );
        assert_eq!(reply, *b"x");
        let fds = std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .parse::<i32>()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let stderr = std::fs::read_link(format!("/proc/{pid}/fd/2")).unwrap_or_default();
        assert_eq!(
            stderr,
            Path::new("/dev/null"),
            "the confined child standard error is /dev/null"
        );
        unsafe {
            libc::close(input[1]);
            libc::close(output[0]);
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert!(
            fds.iter().all(|fd| *fd <= 2),
            "the exec'd child must see only fds 0-2: {fds:?}; marker {}",
            std::os::fd::AsRawFd::as_raw_fd(&marker)
        );
        assert_eq!(status, 0);
    }

    #[test]
    fn swapped_storage_root_refuses_and_leaves_the_canary() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let canary = temp.path().join("canary");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&canary).unwrap();
        std::fs::write(canary.join("kept"), b"kept").unwrap();
        std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rows = did_rows();
        let _ = landlock_plan::kernel_abi().expect("this kernel has no Landlock");
        struct ResetSwap;
        impl Drop for ResetSwap {
            fn drop(&mut self) {
                set_pre_fork_storage_swap(None);
            }
        }
        let _reset = ResetSwap;
        let executable = CheckedExecutable::for_test(Path::new("/bin/true"));
        let verified = executable.verify_at_spawn().expect("/bin/true opens");
        let (_dev, _ino, held) = directory_identity(&root).expect("the storage root opens");
        landlock_plan::set_checked_directory(held);
        let prepared = landlock_plan::with_interpreter_fd(verified.fd(), || {
            preexec_installer::prepare(
                RuntimeProviderId::Did,
                &rows,
                &bindings_for(&root, Path::new("/bin/true")),
            )
        })
        .expect("the single-root plan");
        drop(verified);
        set_pre_fork_storage_swap(Some(canary));
        apply_pre_fork_storage_swap(&root);
        let kept_path = root.join("kept");
        let kept_c = std::ffi::CString::new(kept_path.as_os_str().as_bytes()).unwrap();
        let report = std::fs::File::open("/dev/null").unwrap();
        assert!(
            std::os::fd::AsRawFd::as_raw_fd(&report) >= 3,
            "the report fd must survive close_range"
        );
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            let code = if unsafe {
                preexec_installer::install(&prepared, std::os::fd::AsRawFd::as_raw_fd(&report), -1)
            }
            .is_err()
            {
                91
            } else {
                let opened = unsafe { libc::open(kept_c.as_ptr(), libc::O_RDONLY) };
                if opened >= 0 {
                    unsafe { libc::close(opened) };
                    0
                } else {
                    unsafe { *libc::__errno_location() }
                }
            };
            unsafe { libc::_exit(code) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert!(libc::WIFEXITED(status), "wait status {status}");
        assert_eq!(
            libc::WEXITSTATUS(status),
            libc::EACCES,
            "the confined child opening root/kept is refused (exit {})",
            libc::WEXITSTATUS(status)
        );
        let kept = std::fs::read(&kept_path)
            .unwrap_or_else(|_| panic!("the canary and its permissions stay unchanged"));
        assert_eq!(
            kept, b"kept",
            "the canary and its permissions stay unchanged"
        );
        let mode = std::fs::symlink_metadata(&root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755, "the canary and its permissions stay unchanged");
    }

    #[test]
    fn deleting_kill_and_waitpid_leaves_the_unconfined_child() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        }
        let reaped = reap_unconfined(pid);
        if !reaped {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            let mut status = 0;
            unsafe { libc::waitpid(pid, &mut status, 0) };
        }
        assert!(reaped, "kill and waitpid reap the unconfined child");
        let body = include_str!("failure_record.rs");
        let function = body
            .split("fn reap_unconfined")
            .nth(1)
            .unwrap()
            .split("fn launch")
            .next()
            .unwrap();
        assert!(function.contains("libc::kill"), "the row names kill");
        assert!(function.contains("libc::waitpid"), "the row names waitpid");
        let launch = body.split("fn launch(").nth(1).unwrap();
        let after_accept = launch.split("return Ok(pid)").nth(1).unwrap();
        assert!(
            after_accept.contains("reap_unconfined"),
            "an unconfined child is killed and reaped before its error returns"
        );
    }

    #[test]
    fn s4_parent_refuses_its_own_network_namespace() {
        assert_eq!(engine_network(unsafe { libc::getpid() }), None);
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) };
        }
        assert_eq!(unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) }, pid);
        assert_eq!(engine_network(pid), None);
    }

    #[test]
    fn helper_namespace_reports_the_failed_step_and_errno() {
        use super::super::super::helper_plan::{HelperPlan, NetworkPolicy};
        let temp = tempfile::tempdir().unwrap();
        let helper = HelperPlan {
            read_only: vec![],
            read_write: vec![],
            sockets: vec![],
            network: NetworkPolicy::None,
            env: vec![],
            tty: false,
        }
        .admit(temp.path())
        .unwrap();
        let binary = std::env::current_exe().unwrap();
        let file = std::fs::File::open(&binary).unwrap();
        let prepared = landlock_plan::with_kernel_abi_for_test(Ok(3), || {
            landlock_plan::with_interpreter_fd(file.as_raw_fd(), || {
                preexec_installer::prepare_helper(&helper, &binary)
            })
        })
        .unwrap();
        assert!(prepared.isolate_netns().is_some());
        for (tag, cause) in [
            (
                NETNS_TAG,
                "the private network namespace could not be created",
            ),
            (ID_MAP_TAG, "the namespace id maps could not be written"),
        ] {
            for errno in [libc::EPERM, libc::EACCES, libc::ENOSPC] {
                assert_eq!(
                    decode(&error_record(tag, errno), Some(&prepared)),
                    format!("helper start refused: {cause}: errno {errno}")
                );
            }
        }
    }

    #[test]
    fn unconfirmed_helper_namespace_reaps_and_names_the_helper() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) };
        }
        let result = confirm_network(pid, Some(Default::default()), true);
        assert_eq!(unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        let Err(LaunchError::ChildFailed {
            pid: refused,
            reason,
        }) = result
        else {
            panic!("expected a refused helper")
        };
        assert_eq!(refused, pid);
        assert_eq!(
            reason,
            "helper start refused: the private network namespace is unconfirmed"
        );
    }

    #[test]
    fn linux_userns_permission_refusal_names_apparmor_from_sysctl() {
        use super::super::super::engine_plan::{APPARMOR_USERNS_REFUSAL, USERNS_REFUSAL};
        let fixture = tempfile::tempdir().unwrap();
        let sysctl = fixture.path().join("apparmor_restrict_unprivileged_userns");
        for tag in [NETNS_TAG, ID_MAP_TAG] {
            for errno in [libc::EPERM, libc::EACCES] {
                for value in [Some("1\n"), Some("0\n"), None] {
                    if let Some(value) = value {
                        std::fs::write(&sysctl, value).unwrap();
                    } else {
                        std::fs::remove_file(&sysctl).unwrap();
                    }
                    assert_eq!(
                        decode_with_sysctl(&error_record(tag, errno), None, &sysctl),
                        if value == Some("1\n") {
                            APPARMOR_USERNS_REFUSAL
                        } else {
                            USERNS_REFUSAL
                        }
                    );
                }
            }
        }
        let reason = decode_with_sysctl(&error_record(NETNS_TAG, libc::ENOSPC), None, &sysctl);
        assert!(reason.contains("private network namespace"), "{reason}");
        let reason = decode_with_sysctl(&error_record(ID_MAP_TAG, libc::EIO), None, &sysctl);
        assert!(reason.contains("id maps"), "{reason}");
    }

    #[test]
    fn the_namespace_step_is_named_and_comes_before_the_owner_death_signal() {
        let unavailable = super::super::super::engine_plan::NETWORK_ISOLATION_UNAVAILABLE;
        for errno in [libc::EPERM, libc::EACCES] {
            let reason = decode(&error_record(NETNS_TAG, errno), None);
            assert!(reason.contains(unavailable), "{reason}");
        }
        let reason = decode(&error_record(NETNS_TAG, libc::ENOSPC), None);
        assert!(!reason.contains(unavailable), "{reason}");
        assert!(reason.contains("private network namespace"), "{reason}");
        // The model provider starts all the same on such a host.
        let no_namespace = super::super::super::engine_plan::host_gives_no_namespace;
        for (tag, errno) in [
            (NETNS_TAG, libc::EPERM),
            (NETNS_TAG, libc::ENOSPC),
            (ID_MAP_TAG, libc::EPERM),
            (ID_MAP_TAG, libc::EIO),
        ] {
            assert!(no_namespace(&decode(&error_record(tag, errno), None)));
        }
        assert!(!no_namespace(&decode(&error_record(GROUP_TAG, 1), None)));
        let reason = decode(&error_record(ID_MAP_TAG, libc::EPERM), None);
        assert!(reason.contains("id maps"), "{reason}");
        let (line, length) = id_map_line(1000);
        assert_eq!(&line[..length], b"1000 1000 1\n");
        assert_eq!(id_map_line(u32::MAX).1, 24);
        // The launcher uses this override to exercise the same errno handling
        // as unshare without changing the calling process's namespaces.
        for errno in [libc::EPERM, libc::EACCES] {
            assert_eq!(enter_private_netns(Some(errno), b"", b""), Ok(Some(errno)));
        }
        assert_eq!(
            enter_private_netns(Some(libc::ENOSPC), b"", b""),
            Err((NETNS_TAG, libc::ENOSPC))
        );
        assert_eq!(enter_private_netns(Some(0), b"", b""), Ok(None));
        let body = include_str!("failure_record.rs");
        let child = body.split("if pid == 0 {").nth(1).unwrap();
        let child = child.split("drop(stderr_null);").next().unwrap();
        let entered = child
            .find("enter_private_netns(")
            .expect("the child enters");
        let armed = child
            .find("libc::PR_SET_PDEATHSIG")
            .expect("the child arms");
        let installed = child
            .find("preexec_installer::install(")
            .expect("it installs");
        assert!(entered < armed && armed < installed);
    }

    #[test]
    fn reap_unconfined_waits_when_kill_says_esrch() {
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe { libc::_exit(0) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        // The child is already reaped, so kill returns ESRCH and waitpid
        // returns ECHILD. The reap still calls both.
        assert!(
            reap_unconfined(pid),
            "ESRCH from kill still waits for the child"
        );
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn an_error_before_take_clears_the_checked_directory() {
        let root = tempfile::tempdir().unwrap();
        let (_dev, _ino, held) = directory_identity(root.path()).unwrap();
        landlock_plan::set_checked_directory(held);
        let failed: Result<(), String> = {
            let _clear = ClearCheckedDirectory;
            Err("prepare stopped before take".into())
        };
        assert!(failed.is_err());
        assert!(
            !landlock_plan::checked_directory_is_held(),
            "the directory fd stayed in the thread-local slot"
        );
        let body = include_str!("failure_record.rs");
        let start = body.split("pub(super) fn start(").nth(1).unwrap();
        let start = start.split("pub(super) fn start_prepared").next().unwrap();
        assert!(
            start.contains("ClearCheckedDirectory"),
            "start clears the checked directory when prepare fails"
        );
    }
}
