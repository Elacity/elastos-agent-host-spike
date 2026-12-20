//! Operating-system entry for a provider whose rights have passed the grant gate.
//!
//! `start_provider` is that entry. It resolves rights first. Linux (x86_64 or
//! aarch64) installs the admitted rows through the failure-record launcher.
//! The caller passes the device and inode of the directory it opened. Linux
//! opens the path again and refuses when that directory is different, before
//! the plan and the fork. macOS checks the same directory identity, then starts
//! the provider through `sandbox-exec` with the rendered Seatbelt profile.
//! Unix-like systems other than Linux and macOS refuse before creating a
//! process. Windows fences are P2-11, parked, and are not this refusal. The
//! launcher and the Linux installer are private children of this module. The
//! child path between fork and exec stays in `failure_record` and is unchanged
//! here.

use super::rights::AdmittedRights;
use super::rights_table::{self, RuntimeProviderId};
use elastos_common::ProviderAuthority;
#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use std::os::fd::AsRawFd;
use std::os::fd::OwnedFd;
use std::path::Path;

/// A directory the caller opened, with the device and inode of that open.
#[derive(Clone, Copy)]
pub(super) struct CheckedDirectory<'a> {
    pub path: &'a Path,
    pub dev: u64,
    pub ino: u64,
}

/// The descriptors the caller created for the child's fd 0 and fd 1 (the
/// child ends), plus the parent ends that are returned in `Launched`.
///
/// The caller moves both pipes here. The launcher borrows the child ends until
/// spawn returns, then drops them on success or error. The parent ends move
/// into the launched handle on success.
pub struct ChildStdio {
    pub stdin: OwnedFd,
    pub stdout: OwnedFd,
    pub to_child: OwnedFd,
    pub from_child: OwnedFd,
}

#[derive(Debug, Default)]
struct WorkerStderrCapture {
    bytes: Vec<u8>,
    error: Option<String>,
}

/// Drains a worker's stderr pipe until EOF, retaining at most the first
/// 16 KiB. Dropping the capture leaves the drainer running.
#[derive(Debug)]
pub(crate) struct WorkerStderr {
    captured: std::sync::Arc<std::sync::Mutex<Option<WorkerStderrCapture>>>,
    settled: std::sync::mpsc::Receiver<()>,
}

impl WorkerStderr {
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
    pub(super) fn spawn(fd: OwnedFd) -> Result<Self, String> {
        const WORKER_STDERR_LIMIT: usize = 16 * 1024;
        let captured =
            std::sync::Arc::new(std::sync::Mutex::new(Some(WorkerStderrCapture::default())));
        let shared = std::sync::Arc::clone(&captured);
        let (sender, settled) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("worker-stderr".into())
            .spawn(move || {
                use std::io::Read;
                let mut reader = std::fs::File::from(fd);
                let mut chunk = [0u8; 4096];
                let mut sender = Some(sender);
                let error = loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break None,
                        Ok(count) => {
                            if sender.is_some() {
                                let mut capture = shared.lock().unwrap_or_else(|e| e.into_inner());
                                let Some(capture) = capture.as_mut() else {
                                    sender.take();
                                    continue;
                                };
                                let bytes = &mut capture.bytes;
                                let room = WORKER_STDERR_LIMIT - bytes.len();
                                bytes.extend_from_slice(&chunk[..count.min(room)]);
                                if bytes.len() == WORKER_STDERR_LIMIT {
                                    // One notification into a one-slot channel cannot block.
                                    let _ = sender.take().unwrap().send(());
                                }
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => break Some(error.to_string()),
                    }
                };
                if let Some(capture) = shared.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    capture.error = error;
                }
                if let Some(sender) = sender {
                    let _ = sender.send(());
                }
            })
            .map_err(|error| format!("worker stderr drainer failed to start: {error}"))?;
        Ok(Self { captured, settled })
    }

    pub(super) fn take_bounded(self, timeout: std::time::Duration) -> (Vec<u8>, Option<String>) {
        let _ = self.settled.recv_timeout(timeout);
        let capture = self
            .captured
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default();
        (capture.bytes, capture.error)
    }
}

/// Keep diagnostics separate from the worker protocol and inherited descriptors.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
fn worker_stderr(
    provider: RuntimeProviderId,
) -> Result<(Option<WorkerStderr>, Option<OwnedFd>), String> {
    use std::os::fd::IntoRawFd;
    if !matches!(provider, RuntimeProviderId::Worker) {
        return Ok((None, None));
    }
    let (read, write) = std::io::pipe().map_err(|error| error.to_string())?;
    let hold = |fd| {
        super::landlock_plan::owned_fd_above_stdio(fd).map_err(|errno| {
            format!(
                "worker stderr pipe setup failed: {}",
                std::io::Error::from_raw_os_error(errno)
            )
        })
    };
    let read = hold(read.into_raw_fd())?;
    let write = hold(write.into_raw_fd())?;
    Ok((Some(WorkerStderr::spawn(read)?), Some(write)))
}

/// A provider process the OS arm started. `pid` is the launcher's, and the two
/// parent ends are the protocol pipes. The successful pid belongs to the
/// caller, which owns its reap.
#[derive(Debug)]
pub struct Launched {
    pub pid: libc::pid_t,
    pub to_child: OwnedFd,
    pub from_child: OwnedFd,
    /// Optional libraries the plan left out. The bridge names them when the
    /// helper exits before it answers.
    pub omitted_libraries: Vec<String>,
    /// Worker-only stderr drainer; keeps at most 16 KiB for Ready failures.
    pub(crate) stderr: Option<WorkerStderr>,
    /// The verified copy sandbox-exec runs. The bridge holds it while the
    /// provider lives, so the checked bytes are the bytes that start.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux")
    ))]
    pub prepared: super::checked_executable::PreparedExecutable,
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "failure_record.rs"]
mod failure_record;

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn arm_looping_grandchild(path: Option<&std::path::Path>) {
    failure_record::arm_looping_grandchild(path);
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn arm_failure_after_grandchild(fail: bool) {
    failure_record::arm_failure_after_grandchild(fail);
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "preexec_installer.rs"]
mod preexec_installer;

const UNSUPPORTED_OS: &str = "provider start is refused: this operating system has no confinement, so the provider binary does not start";

/// A path-allow start that handed out no child. `exited` is set only when the
/// child's report closed empty and the reaped child had exited by itself with
/// that code (`exit_code_after_exec`). The start is refused either way.
#[derive(Debug)]
pub(super) struct StartRefusal {
    pub reason: String,
    pub exited: Option<i32>,
}

impl From<String> for StartRefusal {
    fn from(reason: String) -> Self {
        Self {
            reason,
            exited: None,
        }
    }
}

/// The exit code of a child that ended by itself, when no Linux launcher step
/// before exec could have produced it. Every launcher exit before exec is
/// `_exit(127)` or a signal, so another code came from the started executable.
/// A signal or 127 gives `None`. The code only picks a refusal's text.
#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(super) fn exit_code_after_exec(status: libc::c_int) -> Option<i32> {
    let code = libc::WEXITSTATUS(status);
    (libc::WIFEXITED(status) && code != 127).then_some(code)
}

/// Verify file bytes away from the executor, before entering an OS launcher.
pub(super) async fn prepare_executable(
    executable: &super::CheckedExecutable,
) -> Result<super::checked_executable::PreparedExecutable, String> {
    if !cfg!(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    )) {
        return Err(UNSUPPORTED_OS.to_string());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(executable.path().as_os_str().as_bytes()).map_err(|_| {
            "landlock probe refused: PROVIDER_EXECUTABLE path contains NUL".to_string()
        })?;
    }
    executable.verify_at_spawn_blocking().await
}

/// Admit `authority` for `provider`, then hand the process to this OS.
pub(super) async fn start_provider(
    provider: RuntimeProviderId,
    authority: &ProviderAuthority,
    executable: &super::CheckedExecutable,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    let admitted = super::rights::check_rights_against_runtime_templates(
        provider,
        authority,
        rights_table::RIGHTS,
    )?;
    require_grant(&admitted)?;
    let prepared = prepare_executable(executable).await?;
    dispatch(provider, &admitted, executable, prepared, checked, stdio)
}

/// Generic starts own their stdio and launch resources until the single reaper finishes.
pub(super) fn start_generic_child(
    spec: super::child::ChildSpec<'_>,
) -> Result<super::child::Started, String> {
    require_grant(&spec.admitted)?;
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        failure_record::start_generic(spec).map_err(launch_error)
    }
    #[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
    {
        super::child::macos_start(spec)
    }
    #[cfg(any(
        elastos_unsupported_os_check,
        not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    {
        let _ = &spec.args;
        if let Some((_, _, staged, weight_fd)) = spec.engine {
            let _ = (&staged.files, &staged.entries, weight_fd);
        }
        refuse_unsupported_os(
            spec.provider,
            &spec.admitted,
            spec.executable.path(),
            spec.root,
            spec.stdio,
        )
        .map(|launched| super::child::Started {
            launched,
            network: Default::default(),
        })
    }
}

/// Runtime admits localhost, object, chain, and zero-rights workers here.
/// Both OS arms start from this admitted grant.
pub(crate) fn admit_path_allow(
    component_key: &str,
    authority: &ProviderAuthority,
) -> Result<(RuntimeProviderId, AdmittedRights), String> {
    let provider = RuntimeProviderId::path_allow(component_key).ok_or_else(|| {
        format!(
            "provider start is refused: component key \"{component_key}\" has no path allow-list"
        )
    })?;
    let admitted = super::rights::check_rights_against_runtime_templates(
        provider,
        authority,
        rights_table::RIGHTS,
    )?;
    if !matches!(provider, RuntimeProviderId::Worker) {
        require_grant(&admitted)?;
    }
    Ok((provider, admitted))
}

/// Start a provider or worker under its Runtime-selected path allow-list.
///
/// The data directory is not a storage root. `identity/device.key` stays
/// outside the Seatbelt parameters and the Landlock rules. Admission is the
/// same gate `start_provider` uses, and it runs before either OS arm.
pub(crate) fn start_path_allow(
    admission: (RuntimeProviderId, AdmittedRights),
    executable: &super::CheckedExecutable,
    prepared: super::checked_executable::PreparedExecutable,
    data_dir: &Path,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    start_path_allow_args(admission, executable, prepared, data_dir, stdio, &[])
        .map_err(|refusal| refusal.reason)
}

pub(crate) fn start_path_allow_args(
    admission: (RuntimeProviderId, AdmittedRights),
    executable: &super::CheckedExecutable,
    prepared: super::checked_executable::PreparedExecutable,
    data_dir: &Path,
    stdio: ChildStdio,
    args: &[&std::ffi::CStr],
) -> Result<Launched, StartRefusal> {
    let (provider, ref admitted) = admission;
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        let verified = prepared;
        let abi = super::landlock_plan::kernel_abi()?;
        let (_confinement, plan) =
            super::landlock_plan::with_interpreter_fd(verified.fd(), || {
                super::path_allow::render_with_plan(
                    provider,
                    admitted,
                    data_dir,
                    executable.path(),
                    abi,
                )
            })?;
        let omitted_libraries = plan.omitted_libraries.clone();
        let _ = super::landlock_plan::take_omitted_libraries();
        let prepared = preexec_installer::prepare_path_allow(provider, admitted, plan)?;
        let data = data_dir.to_str().ok_or_else(|| StartRefusal {
            reason: "provider start is refused: the data directory path is not Unicode".to_string(),
            exited: None,
        })?;
        let env = std::ffi::CString::new(format!("ELASTOS_DATA_DIR={data}")).map_err(|_| {
            "provider start is refused: the data directory path contains NUL".to_string()
        })?;
        let ticket = if matches!(provider, RuntimeProviderId::Worker) {
            Some(worker_launcher().ready()?)
        } else {
            None
        };
        let (stderr, stderr_write) = worker_stderr(provider)?;
        let (pid, verified) = if let Some(ticket) = ticket {
            let (pid, verified) = worker_launcher()
                .launch_with(
                    ticket,
                    LinuxWorkerLaunch {
                        prepared,
                        executable: executable.duplicate(),
                        verified,
                        stdin: stdio.stdin,
                        stdout: stdio.stdout,
                        stderr_write,
                    },
                )?
                .map_err(launch_error)?;
            (pid.release(), verified)
        } else {
            let pid = failure_record::with_launch_fd(verified.fd(), || {
                failure_record::start_prepared(
                    &prepared,
                    executable,
                    args,
                    failure_record::LaunchStdio {
                        stdin: Some(stdio.stdin.as_raw_fd()),
                        stdout: Some(stdio.stdout.as_raw_fd()),
                        stderr: stderr_write.as_ref().map(std::os::fd::AsRawFd::as_raw_fd),
                    },
                    Some(env.as_c_str()),
                )
            })
            .map_err(path_allow_refusal)?;
            (pid, verified)
        };
        Ok(Launched {
            pid,
            to_child: stdio.to_child,
            from_child: stdio.from_child,
            omitted_libraries,
            stderr,
            prepared: verified,
        })
    }
    #[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
    {
        let (confinement, plan) = super::path_allow::render_with_plan(
            provider,
            admitted,
            data_dir,
            executable.path(),
            5,
        )?;
        launch_macos_path_allow(
            &confinement,
            &plan,
            prepared,
            data_dir,
            stdio,
            args,
            matches!(provider, RuntimeProviderId::Worker),
        )
        .map_err(StartRefusal::from)
    }
    #[cfg(any(
        elastos_unsupported_os_check,
        not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    {
        let _ = (provider, admitted, executable, prepared, data_dir, args);
        let _ = (stdio.stdin, stdio.stdout, stdio.to_child, stdio.from_child);
        Err(StartRefusal::from(UNSUPPORTED_OS.to_string()))
    }
}

/// Re-open every allow-list root and refuse when its device or inode changed.
///
/// A root swapped before this re-check starts nothing. The check opens the
/// path, compares the device and inode recorded at render, and drops the
/// descriptor. `sandbox-exec` then resolves each rule by name. A process of
/// the same user can still replace a root after this check and before the
/// child uses it. A symlink at that path does not grant its target. A real
/// directory swapped onto the path is readable, including a file moved into
/// it. `identity/device.key` is not under any allowed root, so that path
/// stays unread. The three helpers do not compare the device and
/// inode again after the profile is on. sandbox-exec resolved the rules by
/// name, so a same-user swap after that is the helper's own read.
///
/// `plan.root_dev` lines up with the storage roots, which are the first rules.
/// The executable, loader, and resolver paths are not roots. Metadata literals
/// and `current_dir` are not roots either; the launch comment says why a swap
/// of those paths does not widen the profile.
#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn confirm_allow_list_roots(plan: &super::landlock_plan::Plan) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    for (index, rule) in plan.rules.iter().enumerate().take(plan.root_dev.len()) {
        let path = CString::new(rule.1.as_os_str().as_bytes())
            .map_err(|_| format!("provider start is refused: {} contains NUL", rule.0))?;
        super::root_pin::open_pinned_directory(&path, super::root_pin::DIRECTORY_OPEN_FLAGS, plan.root_dev[index], plan.root_ino[index])
            .map_err(|errno| format!("provider start is refused: {} changed between the allow-list check and sandbox-exec: errno {errno}", rule.0))?;
    }
    Ok(())
}

/// Build the Seatbelt command and start it. The root check is the last step
/// before `sandbox-exec`. A root swapped before that check starts nothing.
/// After it, `sandbox-exec` resolves paths by name.
#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn launch_macos_path_allow(
    confinement: &super::path_allow::HelperConfinement,
    plan: &super::landlock_plan::Plan,
    prepared: super::checked_executable::PreparedExecutable,
    data_dir: &Path,
    stdio: ChildStdio,
    args: &[&std::ffi::CStr],
    worker: bool,
) -> Result<Launched, String> {
    let binary = std::fs::canonicalize(prepared.exec_path()).map_err(|error| {
        format!("provider start is refused: cannot resolve provider executable: {error}")
    })?;
    let mut defines: Vec<(String, std::path::PathBuf)> = confinement
        .landlock
        .iter()
        .filter(|rule| {
            !matches!(
                rule.0,
                "PROVIDER_EXECUTABLE" | "LANDLOCK_LOADER_PATHS" | "READ_ONLY_FILE"
            )
        })
        .map(|rule| (rule.0.to_string(), rule.1.clone()))
        .collect();
    defines.extend(
        confinement
            .metadata
            .iter()
            .enumerate()
            .map(|(index, path)| (format!("META_{index}"), path.clone())),
    );
    defines.push(("PROVIDER_EXECUTABLE".to_string(), binary.clone()));
    if confinement.seatbelt.contains("(param \"ELASTOS_WALLET\")") {
        // macOS only. Linux Landlock cannot exclude this child of ElastOS.
        // The directory has to exist or sandbox-exec aborts on the subpath.
        defines.push((
            "ELASTOS_WALLET".to_string(),
            super::path_allow::ensure_localhost_wallet_dir(data_dir)?,
        ));
    }
    let bound: Vec<(&str, &Path)> = defines
        .iter()
        .map(|(name, path)| (name.as_str(), path.as_path()))
        .collect();
    let omitted_libraries = plan.omitted_libraries.clone();
    confirm_allow_list_roots(plan)?;
    let mut command = macos_sandbox_command(
        Path::new("/usr/bin/sandbox-exec"),
        &confinement.seatbelt,
        &binary,
        &bound,
        (!worker).then_some(data_dir),
        args,
    )?;
    // localhost stats the working directory before it reads init. That directory
    // is the data directory. Localhost and object have a `file-read-metadata`
    // literal for it, not a subpath and not a read of `identity/device.key`.
    // Chain has no metadata literal. `current_dir` adds no Seatbelt rule, and
    // this launch does not re-stat the directory: a same-user swap of it is
    // the root gap above, not a second grant.
    command.current_dir(if worker { Path::new("/") } else { data_dir });
    macos_launch(command, stdio, prepared, omitted_libraries, worker)
}

fn require_grant(admitted: &AdmittedRights) -> Result<(), String> {
    if admitted.rows().is_empty() {
        return Err("provider start is refused: the Runtime grant has no rights".to_string());
    }
    Ok(())
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn dispatch(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    executable: &super::CheckedExecutable,
    prepared: super::checked_executable::PreparedExecutable,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    require_grant(admitted)?;
    // `start` compares the reopened path with this directory, builds the plan,
    // then forks. Allocation finishes before the fork. This function adds
    // nothing between fork and exec.
    let args: &[&std::ffi::CStr] = &[];
    let (pid, prepared) = failure_record::start(
        provider,
        admitted,
        checked,
        (executable, prepared),
        args,
        Some(stdio.stdin.as_raw_fd()),
        Some(stdio.stdout.as_raw_fd()),
    )
    .map_err(launch_error)?;
    Ok(Launched {
        pid,
        to_child: stdio.to_child,
        from_child: stdio.from_child,
        omitted_libraries: super::landlock_plan::take_omitted_libraries(),
        stderr: None,
        prepared,
    })
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn dispatch(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    executable: &super::CheckedExecutable,
    prepared: super::checked_executable::PreparedExecutable,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    require_grant(admitted)?;
    let profile = super::macos_profile::render_macos_profile(provider, admitted);
    if !profile.starts_with("(version 1)\n(deny default)\n(deny network*)\n") {
        return Err(
            "provider start on macos is refused: the Seatbelt profile is missing its deny-default head"
                .to_string(),
        );
    }
    // Start the copy whose signed digest the file worker checked.
    let _ = executable;
    macos_start(prepared, checked, stdio, profile)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn macos_start(
    prepared: super::checked_executable::PreparedExecutable,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
    profile: String,
) -> Result<Launched, String> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::OpenOptionsExt;

    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(checked.path)
        .map_err(|error| {
            format!("provider start is refused: cannot reopen storage root: {error}")
        })?;
    let identity = directory
        .metadata()
        .map_err(|error| format!("provider start is refused: cannot stat storage root: {error}"))?;
    if identity.dev() != checked.dev || identity.ino() != checked.ino {
        return Err(
            "provider start is refused: the reopened storage root is not the checked directory"
                .into(),
        );
    }
    // Resolve the storage path from the directory we checked, not from a
    // second lookup of the caller's pathname.
    let mut path = [0i8; 1024];
    if unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return Err(format!(
            "provider start is refused: cannot resolve held storage root: {}",
            std::io::Error::last_os_error()
        ));
    }
    let storage = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
        unsafe { std::ffi::CStr::from_ptr(path.as_ptr()) }.to_bytes(),
    ));
    let resolved = std::fs::metadata(&storage).map_err(|error| {
        format!("provider start is refused: cannot verify held storage root path: {error}")
    })?;
    if resolved.dev() != checked.dev || resolved.ino() != checked.ino {
        return Err("provider start is refused: held storage root path changed".into());
    }
    let parent = storage
        .parent()
        .ok_or("provider start is refused: storage root has no parent")?;
    let binary = std::fs::canonicalize(prepared.exec_path()).map_err(|error| {
        format!("provider start is refused: cannot resolve provider executable: {error}")
    })?;
    let command = macos_sandbox_command(
        Path::new("/usr/bin/sandbox-exec"),
        &profile,
        &binary,
        &[
            ("STORAGE_ROOT", &storage),
            ("STORAGE_PARENT", parent),
            ("PROVIDER_EXECUTABLE", &binary),
        ],
        None,
        &[],
    )?;
    macos_launch(command, stdio, prepared, Vec::new(), false)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn macos_launch(
    mut command: std::process::Command,
    stdio: ChildStdio,
    prepared: super::checked_executable::PreparedExecutable,
    omitted_libraries: Vec<String>,
    worker: bool,
) -> Result<Launched, String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    macos_close_descriptors(&mut command)?;
    let (stderr, stderr_write) = worker_stderr(if worker {
        RuntimeProviderId::Worker
    } else {
        RuntimeProviderId::Did
    })?;
    if worker {
        unsafe {
            command.pre_exec(|| {
                let core = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command.process_group(0);
    let mut child = command
        .stdin(Stdio::from(stdio.stdin))
        .stdout(Stdio::from(stdio.stdout))
        .stderr(stderr_write.map(Stdio::from).unwrap_or_else(Stdio::null))
        .spawn()
        .map_err(|error| {
            format!("provider start is refused: cannot start sandbox-exec: {error}")
        })?;
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("provider start is refused: the child pid is out of range".into());
    };
    drop(child); // ForkChild owns waitpid from this point.
    Ok(Launched {
        pid,
        to_child: stdio.to_child,
        from_child: stdio.from_child,
        omitted_libraries,
        stderr,
        prepared,
    })
}

/// Preserve std's exec-error channel while closing inherited capabilities.
#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn macos_close_descriptors(command: &mut std::process::Command) -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) } != 0 {
        return Err(format!(
            "provider start is refused: cannot inspect descriptor limit: {}",
            std::io::Error::last_os_error()
        ));
    }
    // An open descriptor can be above the current soft limit.
    let max_fd = macos_fd_sweep_limit(
        unsafe { limit.assume_init() }.rlim_max,
        macos_maxfilesperproc(),
    )?;
    // The child's stdio is already mapped when pre_exec runs. Mark every
    // other open descriptor close-on-exec before sandbox-exec starts.
    unsafe {
        command.pre_exec(move || {
            for fd in 3..max_fd {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(())
}

/// Test launches use the same `process_group(0)` as a Seatbelt provider.
#[cfg(all(test, not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn launch_test_provider_group(
    command: std::process::Command,
    stdio: ChildStdio,
    prepared: super::checked_executable::PreparedExecutable,
) -> Result<Launched, String> {
    macos_launch(command, stdio, prepared, Vec::new(), false)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn macos_maxfilesperproc() -> Result<libc::rlim_t, String> {
    let mut maxfilesperproc: libc::c_int = 0;
    let mut length = std::mem::size_of_val(&maxfilesperproc);
    // SAFETY: kern.maxfilesperproc is an int and `length` is its size.
    let read = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut maxfilesperproc as *mut libc::c_int).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return Err(format!(
            "provider start is refused: cannot read kern.maxfilesperproc: {}",
            std::io::Error::last_os_error()
        ));
    }
    if length != std::mem::size_of_val(&maxfilesperproc) || maxfilesperproc <= 0 {
        return Err("provider start is refused: kern.maxfilesperproc has an invalid value".into());
    }
    Ok(maxfilesperproc as libc::rlim_t)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn macos_fd_sweep_limit(
    hard: libc::rlim_t,
    maxfilesperproc: Result<libc::rlim_t, String>,
) -> Result<i32, String> {
    let maxfilesperproc = maxfilesperproc?;
    if maxfilesperproc == 0 || maxfilesperproc > i32::MAX as libc::rlim_t {
        return Err("provider start is refused: kern.maxfilesperproc has an invalid value".into());
    }
    Ok(hard.min(maxfilesperproc) as i32)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn macos_sandbox_command(
    launcher: &Path,
    profile: &str,
    binary: &Path,
    defines: &[(&str, &Path)],
    data_dir: Option<&Path>,
    args: &[&std::ffi::CStr],
) -> Result<std::process::Command, String> {
    use std::os::unix::ffi::OsStrExt;

    let mut command = std::process::Command::new(launcher);
    command.env_clear();
    if let Some(data_dir) = data_dir {
        command.env("ELASTOS_DATA_DIR", data_dir);
    }
    command.arg("-p").arg(profile);
    for (name, path) in defines {
        command.arg("-D").arg(format!("{name}={}", path.display()));
    }
    command.arg(binary);
    for arg in args {
        command.arg(std::ffi::OsStr::from_bytes(arg.to_bytes()));
    }
    let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
    if arg_max <= 0 {
        return Err("provider start is refused: cannot inspect argument limit".into());
    }
    // Include the executable, every NUL-terminated argument, and argv pointers.
    // Keep the complete argv below half of ARG_MAX for exec's own overhead.
    let args: Vec<_> = command.get_args().collect();
    let argv_bytes = launcher.as_os_str().as_bytes().len()
        + 1
        + args
            .iter()
            .map(|arg| arg.as_bytes().len() + 1)
            .sum::<usize>()
        + (args.len() + 2) * std::mem::size_of::<*const libc::c_char>();
    if argv_bytes > (arg_max as usize) / 2 {
        return Err(
            "provider start is refused: sandbox-exec arguments exceed argument limit".into(),
        );
    }
    Ok(command)
}

/// Unix-like systems other than Linux and macOS. This arm refuses before a
/// process exists. Real `dispatch` on one of those systems calls this and
/// returns it. Tests call this same function. `elastos_unsupported_os_check`
/// compiles that dispatch on a supported host: a FreeBSD target check cannot,
/// because `ring`'s C build has no FreeBSD headers on this machine. Windows
/// is not this arm. Windows fences are P2-11, parked.
#[cfg(any(
    test,
    elastos_unsupported_os_check,
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))
))]
#[allow(dead_code)] // A supported host's library build does not compile this arm.
pub(super) fn refuse_unsupported_os(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    executable: &Path,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    require_grant(admitted)?;
    let _ = (
        provider,
        executable,
        checked.path,
        checked.dev,
        checked.ino,
        stdio,
    );
    Err(UNSUPPORTED_OS.to_string())
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))
))]
#[allow(dead_code)] // A supported host's library build does not compile this arm.
fn dispatch(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    executable: &super::CheckedExecutable,
    _prepared: super::checked_executable::PreparedExecutable,
    checked: CheckedDirectory<'_>,
    stdio: ChildStdio,
) -> Result<Launched, String> {
    refuse_unsupported_os(provider, admitted, executable.path(), checked, stdio)
}

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
type LaunchMessage<Req, Resp> = (
    Req,
    std::time::Instant,
    std::sync::mpsc::SyncSender<Result<Resp, String>>,
);

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct LiveLauncher<Req, Resp> {
    generation: u64,
    sender: std::sync::mpsc::SyncSender<LaunchMessage<Req, Resp>>,
    thread: std::thread::JoinHandle<()>,
}

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct LaunchTicket<Req, Resp> {
    generation: u64,
    sender: std::sync::mpsc::SyncSender<LaunchMessage<Req, Resp>>,
    spawned: bool,
}

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
type LauncherThreadFactory =
    dyn FnMut(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>> + Send;

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct LauncherState<Req, Resp> {
    live: Option<LiveLauncher<Req, Resp>>,
    generation: u64,
    create_thread: Box<LauncherThreadFactory>,
    consecutive_failures: u32,
    backoff_until: Option<std::time::Instant>,
}

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct WorkerLauncher<Req, Resp> {
    state: std::sync::Mutex<LauncherState<Req, Resp>>,
    run: std::sync::Arc<dyn Fn(Req) -> Resp + Send + Sync>,
    launch_timeout: std::time::Duration,
    backoff_base: std::time::Duration,
}

#[cfg(any(
    test,
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl<Req: Send + 'static, Resp: Send + 'static> WorkerLauncher<Req, Resp> {
    fn start_with(
        create_thread: impl FnMut(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>
            + Send
            + 'static,
        run: impl Fn(Req) -> Resp + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: std::sync::Mutex::new(LauncherState {
                live: None,
                generation: 0,
                create_thread: Box::new(create_thread),
                consecutive_failures: 0,
                backoff_until: None,
            }),
            run: std::sync::Arc::new(run),
            launch_timeout: std::time::Duration::from_secs(10),
            backoff_base: std::time::Duration::from_millis(50),
        }
    }

    fn ready(&self) -> Result<LaunchTicket<Req, Resp>, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(live) = &state.live {
            if !live.thread.is_finished() {
                return Ok(LaunchTicket {
                    generation: live.generation,
                    sender: live.sender.clone(),
                    spawned: false,
                });
            }
        }
        let dead = state.live.take();
        if state
            .backoff_until
            .is_some_and(|until| std::time::Instant::now() < until)
        {
            return Err(
                "worker start is refused: worker launcher failed to start; retry after backoff"
                    .into(),
            );
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel::<LaunchMessage<Req, Resp>>(32);
        let run = self.run.clone();
        let created = (state.create_thread)(Box::new(move || {
            while let Ok((request, deadline, reply)) = receiver.recv() {
                if std::time::Instant::now() >= deadline {
                    continue;
                }
                let response =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(request)))
                        .map_err(|_| {
                            "worker start is refused: worker launcher panicked".to_string()
                        });
                // An undelivered response drops its owned child guard here.
                let _ = reply.send(response);
            }
        }));
        let result = match created {
            Ok(thread) => {
                state.consecutive_failures = 0;
                state.backoff_until = None;
                state.generation += 1;
                let generation = state.generation;
                state.live = Some(LiveLauncher {
                    generation,
                    sender: sender.clone(),
                    thread,
                });
                Ok(LaunchTicket {
                    generation,
                    sender,
                    spawned: true,
                })
            }
            Err(error) => {
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                if state.consecutive_failures >= 2 {
                    let delay = self
                        .backoff_base
                        .saturating_mul(1 << (state.consecutive_failures - 2).min(10))
                        .min(std::time::Duration::from_secs(1));
                    state.backoff_until = Some(std::time::Instant::now() + delay);
                }
                Err(format!(
                    "worker start is refused: worker launcher thread failed to start: {error}"
                ))
            }
        };
        drop(state);
        drop(dead);
        result
    }

    #[cfg(test)]
    fn launch(&self, request: Req) -> Result<Resp, String> {
        self.launch_with(self.ready()?, request)
    }

    fn launch_with(
        &self,
        mut ticket: LaunchTicket<Req, Resp>,
        request: Req,
    ) -> Result<Resp, String> {
        let (reply, receiver) = std::sync::mpsc::sync_channel(1);
        let deadline = std::time::Instant::now() + self.launch_timeout;
        let mut message = (request, deadline, reply);
        loop {
            match ticket.sender.try_send(message) {
                Ok(()) => break,
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    return Err("worker start is refused: worker launcher queue is full".into())
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(returned)) => {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state
                        .live
                        .as_ref()
                        .is_some_and(|live| live.generation == ticket.generation)
                    {
                        state.live.take();
                    }
                    drop(state);
                    if ticket.spawned {
                        return Err(
                            "worker start is refused: worker launcher channel has closed".into(),
                        );
                    }
                    ticket = self.ready()?;
                    // This start has now used its one creation attempt, even if another caller created it.
                    ticket.spawned = true;
                    message = returned;
                }
            }
        }
        receiver
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .map_err(|error| format!("worker start is refused: worker launcher reply {error}"))?
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[cfg(test)]
static PANIC_WORKER_LAUNCH: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
struct LinuxWorkerLaunch {
    prepared: preexec_installer::Prepared,
    executable: super::CheckedExecutable,
    verified: super::checked_executable::PreparedExecutable,
    stdin: OwnedFd,
    stdout: OwnedFd,
    stderr_write: Option<OwnedFd>,
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
struct OwnedLaunchPid(libc::pid_t);

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
impl OwnedLaunchPid {
    fn release(mut self) -> libc::pid_t {
        std::mem::replace(&mut self.0, 0)
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
impl Drop for OwnedLaunchPid {
    fn drop(&mut self) {
        if self.0 > 0 {
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                while libc::waitpid(self.0, std::ptr::null_mut(), 0) < 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
                {
                }
            }
        }
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn path_allow_refusal(error: failure_record::LaunchError) -> StartRefusal {
    let exited = match &error {
        failure_record::LaunchError::ExitedBeforeCheck { code, .. } => Some(*code),
        _ => None,
    };
    StartRefusal {
        reason: launch_error(error),
        exited,
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn launch_error(error: failure_record::LaunchError) -> String {
    match error {
        failure_record::LaunchError::BeforeFork(reason) => reason,
        failure_record::LaunchError::ChildFailed { pid, reason } => {
            format!("{reason} (child pid {pid})")
        }
        failure_record::LaunchError::ExitedBeforeCheck { pid, code } => {
            format!(
                "{} (child pid {pid})",
                failure_record::exited_before_check_reason(code)
            )
        }
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
type LinuxWorkerReply = Result<
    (
        OwnedLaunchPid,
        super::checked_executable::PreparedExecutable,
    ),
    failure_record::LaunchError,
>;

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[cfg(test)]
fn check_worker_launch_test_hook() {
    assert!(
        !PANIC_WORKER_LAUNCH.swap(false, std::sync::atomic::Ordering::SeqCst),
        "injected worker launcher panic"
    );
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[cfg(not(test))]
fn check_worker_launch_test_hook() {}

#[cfg(all(
    not(elastos_unsupported_os_check),
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn worker_launcher() -> &'static WorkerLauncher<LinuxWorkerLaunch, LinuxWorkerReply> {
    static LAUNCHER: std::sync::OnceLock<WorkerLauncher<LinuxWorkerLaunch, LinuxWorkerReply>> =
        std::sync::OnceLock::new();
    LAUNCHER.get_or_init(|| {
        WorkerLauncher::start_with(
            |run| {
                std::thread::Builder::new()
                    .name("worker-launcher".into())
                    .spawn(run)
            },
            |request: LinuxWorkerLaunch| {
                let result = failure_record::with_launch_fd(request.verified.fd(), || {
                    check_worker_launch_test_hook();
                    failure_record::start_prepared(
                        &request.prepared,
                        &request.executable,
                        &[],
                        failure_record::LaunchStdio {
                            stdin: Some(request.stdin.as_raw_fd()),
                            stdout: Some(request.stdout.as_raw_fd()),
                            stderr: request.stderr_write.as_ref().map(AsRawFd::as_raw_fd),
                        },
                        None,
                    )
                })
                .map(OwnedLaunchPid);
                // Close every child-side pipe before waking the caller, including on refusal.
                drop((
                    request.prepared,
                    request.stdin,
                    request.stdout,
                    request.stderr_write,
                ));
                result.map(|pid| (pid, request.verified))
            },
        )
    })
}

// The end is absent when `cursor` itself is kept, so the range never covers it.
#[cfg(any(test, target_os = "linux"))]
#[cfg(any(test, not(elastos_unsupported_os_check)))]
#[cfg(any(test, target_arch = "x86_64", target_arch = "aarch64"))]
fn close_step(held: &[i32], extra: [i32; 2], cursor: i32) -> (Option<u32>, Option<i32>) {
    let mut next = None;
    for fd in held.iter().copied().chain(extra) {
        if fd >= cursor && next.is_none_or(|kept| fd < kept) {
            next = Some(fd);
        }
    }
    let end = (next != Some(cursor)).then(|| next.map_or(u32::MAX, |fd| (fd - 1) as u32));
    (end, next)
}

#[cfg(test)]
mod tests {
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[tokio::test(flavor = "current_thread")]
    async fn prepare_executable_progress() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("refused");
        let executable = super::super::CheckedExecutable::refused(&path, "test refusal".into());
        let result = super::super::checked_executable::assert_verification_progress(
            &path,
            super::prepare_executable(&executable),
            || {},
        )
        .await;
        assert_eq!(result.err().as_deref(), Some("test refusal"));
    }

    use super::*;

    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn path_allow_refusal_keeps_child_pid_and_exit_code() {
        let refusal = path_allow_refusal(failure_record::LaunchError::ExitedBeforeCheck {
            pid: 4321,
            code: 61,
        });
        assert_eq!(refusal.exited, Some(61));
        assert_eq!(
            refusal.reason,
            "seccomp install report refused: the child reported 0 bytes and one record is 12, and it exited with status 61 before its executable could be checked (child pid 4321)"
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn path_allow_launcher_failures_have_no_provider_exit_code() {
        let before = path_allow_refusal(failure_record::LaunchError::BeforeFork(
            "before fork".into(),
        ));
        assert_eq!(before.reason, "before fork");
        assert_eq!(before.exited, None);
        let child = path_allow_refusal(failure_record::LaunchError::ChildFailed {
            pid: 1234,
            reason: "install refused".into(),
        });
        assert_eq!(child.reason, "install refused (child pid 1234)");
        assert_eq!(child.exited, None);
    }

    fn create_test_launcher(
        run: Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name("worker-launcher-test".into())
            .spawn(run)
    }

    #[test]
    fn failed_launcher_recovers_on_next_start_off_caller_thread() {
        let mut attempts = 0;
        let launcher = WorkerLauncher::start_with(
            move |run| {
                attempts += 1;
                if attempts == 1 {
                    Err(std::io::Error::other("injected spawn failure"))
                } else {
                    create_test_launcher(run)
                }
            },
            |()| std::thread::current().id(),
        );
        assert!(launcher.launch(()).unwrap_err().contains("failed to start"));
        assert_ne!(launcher.launch(()).unwrap(), std::thread::current().id());
    }

    #[test]
    fn dead_launcher_recovers_on_next_start() {
        let mut attempts = 0;
        let launcher = WorkerLauncher::start_with(
            move |run| {
                attempts += 1;
                if attempts == 1 {
                    create_test_launcher(Box::new(|| ()))
                } else {
                    create_test_launcher(run)
                }
            },
            |()| std::thread::current().id(),
        );
        let ticket = launcher.ready().unwrap();
        while !launcher
            .state
            .lock()
            .unwrap()
            .live
            .as_ref()
            .unwrap()
            .thread
            .is_finished()
        {
            std::thread::yield_now();
        }
        assert!(launcher.launch_with(ticket, ()).is_err());
        assert_ne!(launcher.launch(()).unwrap(), std::thread::current().id());
    }

    #[test]
    fn repeated_launcher_failures_back_off() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = attempts.clone();
        let mut launcher: WorkerLauncher<(), ()> = WorkerLauncher::start_with(
            move |_| {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(std::io::Error::other("injected"))
            },
            |()| (),
        );
        launcher.backoff_base = std::time::Duration::from_millis(20);
        for _ in 0..3 {
            assert!(launcher.launch(()).is_err());
        }
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(launcher.launch(()).is_err());
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn panicked_launcher_keeps_same_thread_for_later_starts() {
        let (ran, observed) = std::sync::mpsc::sync_channel(2);
        let launcher = WorkerLauncher::start_with(create_test_launcher, move |panic: bool| {
            ran.send(std::thread::current().id()).unwrap();
            assert!(!panic, "injected launcher panic");
        });
        assert!(launcher.launch(true).unwrap_err().contains("panicked"));
        launcher.launch(false).unwrap();
        let first = observed.recv().unwrap();
        assert_ne!(first, std::thread::current().id());
        assert_eq!(first, observed.recv().unwrap());
    }

    #[test]
    fn slow_launcher_times_out_and_drops_abandoned_owner() {
        struct Owner(std::sync::mpsc::SyncSender<()>);
        impl Drop for Owner {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
            }
        }
        let (settled, observed) = std::sync::mpsc::sync_channel(1);
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let wait = std::sync::Mutex::new(wait);
        let mut launcher = WorkerLauncher::start_with(create_test_launcher, move |owner: Owner| {
            wait.lock().unwrap().recv().unwrap();
            owner
        });
        launcher.launch_timeout = std::time::Duration::from_millis(20);
        let start = std::time::Instant::now();
        assert!(launcher.launch(Owner(settled)).is_err());
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        release.send(()).unwrap();
        observed
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
    }

    #[test]
    fn full_launcher_queue_refuses_and_expired_requests_do_not_run() {
        let (entered, entering) = std::sync::mpsc::sync_channel(1);
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let wait = std::sync::Mutex::new(wait);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let launcher = WorkerLauncher::start_with(create_test_launcher, move |()| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            entered.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        });
        let ticket = launcher.ready().unwrap();
        let (reply, _receiver) = std::sync::mpsc::sync_channel(1);
        ticket
            .sender
            .try_send((
                (),
                std::time::Instant::now() + std::time::Duration::from_secs(2),
                reply,
            ))
            .unwrap();
        entering
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        for _ in 0..32 {
            let (reply, _receiver) = std::sync::mpsc::sync_channel(1);
            ticket
                .sender
                .try_send(((), std::time::Instant::now(), reply))
                .unwrap();
        }
        let start = std::time::Instant::now();
        assert!(launcher.launch(()).unwrap_err().contains("queue is full"));
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        release.send(()).unwrap();
        drop(ticket);
        let thread = launcher.state.lock().unwrap().live.take().unwrap().thread;
        thread.join().unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    fn prepare_for_test(
        executable: &super::super::CheckedExecutable,
    ) -> Result<super::super::checked_executable::PreparedExecutable, String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(super::prepare_executable(executable))
    }

    fn start_provider(
        provider: RuntimeProviderId,
        authority: &ProviderAuthority,
        executable: &super::super::CheckedExecutable,
        checked: CheckedDirectory<'_>,
        stdio: ChildStdio,
    ) -> Result<Launched, String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(super::start_provider(
                provider, authority, executable, checked, stdio,
            ))
    }

    fn start_path_allow(
        component_key: &str,
        authority: &ProviderAuthority,
        executable: &super::super::CheckedExecutable,
        data_dir: &Path,
        stdio: ChildStdio,
    ) -> Result<Launched, String> {
        let admission = admit_path_allow(component_key, authority)?;
        let prepared = prepare_for_test(executable)?;
        super::start_path_allow(admission, executable, prepared, data_dir, stdio)
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    use std::os::fd::AsRawFd;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn kept_and_closed(held: &[i32], extra: [i32; 2]) -> (Vec<i32>, Vec<(u32, u32)>) {
        let mut cursor = 3;
        let mut kept = Vec::new();
        let mut closed = Vec::new();
        loop {
            let (end, next) = close_step(held, extra, cursor);
            if let Some(last) = end {
                closed.push((cursor as u32, last));
            }
            let Some(fd) = next else { break };
            kept.push(fd);
            cursor = fd + 1;
        }
        (kept, closed)
    }

    #[test]
    fn close_before_keeps_the_report_descriptor_and_stops_the_range_before_it() {
        let (kept, closed) = kept_and_closed(&[4, 5, 6], [3, -1]);
        assert_eq!(kept, vec![3, 4, 5, 6]);
        assert_eq!(closed, vec![(7, u32::MAX)]);
        let (kept, closed) = kept_and_closed(&[8], [5, -1]);
        assert_eq!(kept, vec![5, 8]);
        assert_eq!(closed, vec![(3, 4), (6, 7), (9, u32::MAX)]);
        let (kept, closed) = kept_and_closed(&[4, 4, 6], [5, -1]);
        assert_eq!(kept, vec![4, 5, 6]);
        assert_eq!(closed, vec![(3, 3), (7, u32::MAX)]);
        // 6 is listed before 4. The range must still stop before 4.
        let (kept, closed) = kept_and_closed(&[6, 4], [3, -1]);
        assert_eq!(kept, vec![3, 4, 6]);
        assert_eq!(closed, vec![(5, 5), (7, u32::MAX)]);
    }

    fn pipe_pair() -> (i32, i32) {
        let mut fds = [-1; 2];
        #[cfg(target_os = "linux")]
        let opened = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        #[cfg(not(target_os = "linux"))]
        let opened = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(opened, 0);
        // Linux `pipe2` already sets this. On macOS a later `Command` (rustc
        // in a parallel test) inherits any fd without it, and the probe's
        // stdin stays open until that child exits.
        #[cfg(not(target_os = "linux"))]
        unsafe {
            for fd in fds {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                assert!(flags >= 0, "F_GETFD {fd}");
                assert_eq!(
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC),
                    0,
                    "FD_CLOEXEC {fd}"
                );
            }
        }
        (fds[0], fds[1])
    }

    fn checked_directory(path: &Path) -> CheckedDirectory<'_> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).expect("the storage directory opens");
        CheckedDirectory {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    fn stdio() -> ChildStdio {
        let (input_read, input_write) = pipe_pair();
        let (output_read, output_write) = pipe_pair();
        unsafe {
            ChildStdio {
                stdin: OwnedFd::from_raw_fd(input_read),
                stdout: OwnedFd::from_raw_fd(output_write),
                to_child: OwnedFd::from_raw_fd(input_write),
                from_child: OwnedFd::from_raw_fd(output_read),
            }
        }
    }

    fn committed_authority(name: &str) -> ProviderAuthority {
        let path = format!(
            "{}/../../../capsules/{name}-provider/capsule.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let json = std::fs::read_to_string(&path).unwrap();
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(&json).unwrap();
        manifest.authority.unwrap()
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_fd_sweep_limit_clamps_large_finite_and_unlimited() {
        let maxfilesperproc = 184_320 as libc::rlim_t;
        assert_eq!(
            macos_fd_sweep_limit(2_000_000_000, Ok(maxfilesperproc)),
            Ok(maxfilesperproc as i32)
        );
        assert_eq!(
            macos_fd_sweep_limit(libc::RLIM_INFINITY, Ok(maxfilesperproc)),
            Ok(maxfilesperproc as i32)
        );
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_fd_sweep_limit_keeps_small_hard_limit() {
        assert_eq!(macos_fd_sweep_limit(1024, Ok(184_320)), Ok(1024));
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_fd_sweep_limit_refuses_unreadable_maxfilesperproc() {
        let error = "provider start is refused: cannot read kern.maxfilesperproc: fixture failure";
        assert_eq!(
            macos_fd_sweep_limit(1024, Err(error.to_string())),
            Err(error.to_string())
        );
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn inherited_descriptor_fixture() {
        use std::io::{Read, Write};
        if std::env::var_os("ELASTOS_DESCRIPTOR_FIXTURE").is_none() {
            return;
        }
        println!("descriptor fixture ready");
        std::io::stdout().flush().unwrap();
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).unwrap();
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_launch_sweeps_inheritable_pipe_descriptors() {
        use std::io::BufRead;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::process::Stdio;
        // The unswept control intentionally inherits descriptors. Run it in
        // isolation so it cannot retain pipes opened by parallel tests.
        const ISOLATED: &str = "ELASTOS_DESCRIPTOR_SWEEP_PROBE";
        if std::env::var_os(ISOLATED).is_none() {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "provider::os_entry::tests::macos_launch_sweeps_inheritable_pipe_descriptors",
                ])
                .env(ISOLATED, "1");
            macos_close_descriptors(&mut command).unwrap();
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            return;
        }
        for sweep in [false, true] {
            let (read, write) = pipe_pair();
            let read = unsafe { OwnedFd::from_raw_fd(read) };
            let write = unsafe { OwnedFd::from_raw_fd(write) };
            let fd = unsafe { libc::fcntl(write.as_raw_fd(), libc::F_DUPFD, 20) };
            assert!(fd >= 20);
            let held = unsafe { OwnedFd::from_raw_fd(fd) };
            drop(write);
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "provider::os_entry::tests::inherited_descriptor_fixture",
                    "--nocapture",
                ])
                .env("ELASTOS_DESCRIPTOR_FIXTURE", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            if sweep {
                macos_close_descriptors(&mut command).unwrap();
            }
            let mut child = command.spawn().unwrap();
            drop(held);
            let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            let ready = loop {
                line.clear();
                if output.read_line(&mut line).unwrap() == 0 {
                    break false;
                }
                if line.contains("descriptor fixture ready") {
                    break true;
                }
            };
            let flags = unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GETFL) };
            assert!(flags >= 0);
            assert_eq!(
                unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
                0
            );
            let mut byte = [0u8];
            let observed = unsafe { libc::read(read.as_raw_fd(), byte.as_mut_ptr().cast(), 1) };
            let error = std::io::Error::last_os_error().raw_os_error();
            drop(child.stdin.take());
            let status = child.wait().unwrap();
            assert!(
                ready && status.success(),
                "descriptor fixture failed: {status}"
            );
            if sweep {
                assert_eq!(observed, 0, "inherited write end remains open");
            } else {
                assert_eq!(observed, -1);
                assert_eq!(error, Some(libc::EAGAIN));
            }
        }
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_child_argv_survives_watch_bootstrap_byte_for_byte() {
        use std::os::unix::ffi::OsStrExt;
        let arguments = [
            std::ffi::CString::new("a b").unwrap(),
            std::ffi::CString::new(b"non-utf8-\xff".to_vec()).unwrap(),
            std::ffi::CString::new("").unwrap(),
        ];
        let command = macos_sandbox_command(
            Path::new("/usr/bin/sandbox-exec"),
            "(version 1)(deny default)",
            Path::new("/private/checked copy/provider"),
            &[],
            None,
            &arguments
                .iter()
                .map(|arg| arg.as_c_str())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let bytes: Vec<_> = command.get_args().map(|arg| arg.as_bytes()).collect();
        let encoded = serde_json::to_string(&bytes).unwrap();
        let decoded: Vec<Vec<u8>> = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(
            &decoded[3..],
            arguments
                .iter()
                .map(|arg| arg.as_bytes().to_vec())
                .collect::<Vec<_>>()
        );
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_launch_binds_every_profile_parameter() {
        use std::collections::BTreeSet;

        let binary = Path::new("/private/fixture/bin/did-provider");
        let parent = Path::new("/private/fixture/data");
        let storage = Path::new("/private/fixture/data/did");
        let profile = super::super::macos_profile::render_macos_profile(
            RuntimeProviderId::Did,
            &super::super::rights::admit_committed(RuntimeProviderId::Did)
                .expect("committed capsule authority"),
        );
        let command = macos_sandbox_command(
            Path::new("/usr/bin/sandbox-exec"),
            &profile,
            binary,
            &[
                ("STORAGE_ROOT", storage),
                ("STORAGE_PARENT", parent),
                ("PROVIDER_EXECUTABLE", binary),
            ],
            None,
            &[],
        )
        .unwrap();
        assert!(
            command.get_current_dir().is_none(),
            "inherit the caller's working directory"
        );
        assert!(
            command.get_envs().next().is_none(),
            "the helper needs no environment entries"
        );
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-p");
        assert_eq!(
            args[1], profile,
            "the profile text is an argument, not a path"
        );
        assert!(!args.iter().any(|arg| arg == "-f"));
        assert_eq!(
            &args[2..],
            [
                "-D",
                "STORAGE_ROOT=/private/fixture/data/did",
                "-D",
                "STORAGE_PARENT=/private/fixture/data",
                "-D",
                "PROVIDER_EXECUTABLE=/private/fixture/bin/did-provider",
                "/private/fixture/bin/did-provider",
            ]
        );
        let named: BTreeSet<_> = profile
            .split("(param \"")
            .skip(1)
            .map(|tail| tail.split_once('"').unwrap().0)
            .collect();
        let bound: BTreeSet<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "-D")
            .map(|pair| pair[1].split_once('=').unwrap().0)
            .collect();
        assert_eq!(
            bound, named,
            "every rendered parameter needs one -D binding"
        );
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_profile_has_no_swappable_file() {
        let binary = Path::new("/private/fixture/bin/did-provider");
        let parent = Path::new("/private/fixture/data");
        let storage = Path::new("/private/fixture/data/did");
        let profile = super::super::macos_profile::render_macos_profile(
            RuntimeProviderId::Did,
            &super::super::rights::admit_committed(RuntimeProviderId::Did)
                .expect("committed capsule authority"),
        );
        let command = macos_sandbox_command(
            Path::new("/usr/bin/sandbox-exec"),
            &profile,
            binary,
            &[
                ("STORAGE_ROOT", storage),
                ("STORAGE_PARENT", parent),
                ("PROVIDER_EXECUTABLE", binary),
            ],
            None,
            &[],
        )
        .unwrap();
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-p");
        assert_eq!(args[1], profile.as_str());
        assert!(!args.iter().any(|arg| arg == "-f"));

        let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
        assert!(arg_max > 0);
        assert!(profile.len() < (arg_max as usize) / 2);
        assert_eq!(
            macos_sandbox_command(
                Path::new("/usr/bin/sandbox-exec"),
                &"x".repeat(arg_max as usize),
                binary,
                &[
                    ("STORAGE_ROOT", storage),
                    ("STORAGE_PARENT", parent),
                    ("PROVIDER_EXECUTABLE", binary)
                ],
                None,
                &[]
            )
            .unwrap_err(),
            "provider start is refused: sandbox-exec arguments exceed argument limit"
        );
        let long_storage = format!("/{}", "x".repeat(arg_max as usize / 2));
        assert_eq!(
            macos_sandbox_command(
                Path::new("/usr/bin/sandbox-exec"),
                &profile,
                binary,
                &[
                    ("STORAGE_ROOT", Path::new(&long_storage)),
                    ("STORAGE_PARENT", parent),
                    ("PROVIDER_EXECUTABLE", binary)
                ],
                None,
                &[]
            )
            .unwrap_err(),
            "provider start is refused: sandbox-exec arguments exceed argument limit"
        );
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_helper_does_not_see_parent_environment() {
        let temp = tempfile::tempdir().unwrap();
        let launcher = temp.path().join("launcher.sh");
        std::fs::write(&launcher, b"#!/bin/sh\n/usr/bin/env\n").unwrap();
        let mut permissions = std::fs::metadata(&launcher).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&launcher, permissions).unwrap();
        let marker = "ELASTOS_MACOS_PROVIDER_PARENT_ONLY_1750";
        std::env::set_var(marker, "private-parent-value");
        let output = macos_sandbox_command(
            &launcher,
            "(version 1)\n(deny default)\n",
            Path::new("/private/fixture/bin/did-provider"),
            &[
                ("STORAGE_ROOT", Path::new("/private/fixture/data/did")),
                ("STORAGE_PARENT", Path::new("/private/fixture/data")),
                (
                    "PROVIDER_EXECUTABLE",
                    Path::new("/private/fixture/bin/did-provider"),
                ),
            ],
            None,
            &[],
        )
        .unwrap()
        .output()
        .unwrap();
        std::env::remove_var(marker);
        assert!(output.status.success(), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains(marker));
    }

    fn marker_program(dir: &Path) -> (PathBuf, PathBuf) {
        let marker = dir.join("ran");
        let program = dir.join("mark.sh");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
        (program, marker)
    }

    fn production_source() -> String {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/provider/os_entry.rs"
        ));
        let source = std::fs::read_to_string(path).unwrap();
        source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap()
            .to_string()
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn full_grant() -> ProviderAuthority {
        serde_json::from_value(serde_json::json!({
            "reason": "runtime grant",
            "capabilities": [],
            "audit_events": [],
            "rights": []
        }))
        .expect("full grant authority")
    }

    /// Retained peers prove closure even when parallel tests reuse fd numbers.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn refused_launch_consumes_all_pipe_ends() {
        let authority = full_grant();
        let missing = Path::new("/no/such/elastos-fd-probe");
        let executable = super::super::CheckedExecutable::for_test(missing);
        for key in ["unknown-provider", "chain-provider"] {
            let (pipes, peers) = super::super::child::tests::stdio_with_closure_peers();
            let result = start_path_allow(key, &authority, &executable, missing, pipes);
            assert!(result.is_err());
            peers.assert_closed();
        }
    }

    #[test]
    fn single_root_providers_stay_off_the_helper_allow_list() {
        for key in ["did-provider", "wallet-provider", "model-provider"] {
            assert!(
                RuntimeProviderId::path_allow(key).is_none(),
                "{key} has no path allow-list"
            );
            assert!(RuntimeProviderId::from_component_key(key).is_some());
        }
        for key in ["localhost-provider", "object-provider", "chain-provider"] {
            assert!(RuntimeProviderId::from_component_key(key).is_none());
            assert!(RuntimeProviderId::path_allow(key).is_some());
        }
        let production = production_source();
        let start = production
            .split_once("pub(super) async fn start_provider(")
            .expect("start_provider")
            .1
            .split_once("pub(crate) fn admit_path_allow(")
            .expect("admit_path_allow")
            .0;
        assert!(!start.contains("render_with_plan"));
        assert!(start.contains("check_rights_against_runtime_templates"));
    }

    #[test]
    fn signed_authority_is_refused_before_either_operating_system_starts() {
        let authority: ProviderAuthority = serde_json::from_value(serde_json::json!({
            "reason": "runtime grant",
            "capabilities": [],
            "audit_events": [],
            "rights": [{
                "id": "storage",
                "rules": ["(allow file-read* file-write* (subpath \"/\"))"]
            }]
        }))
        .expect("bad storage right");
        let missing = Path::new("/no/such/elastos-helper-root");
        let error = start_path_allow(
            "localhost-provider",
            &authority,
            &super::super::CheckedExecutable::for_test(missing),
            missing,
            stdio(),
        )
        .expect_err("a signed right that is not the template is refused");
        assert!(
            error
                .contains("provider right \"storage\" rule text differs from the Runtime template"),
            "{error}"
        );
        assert!(!error.contains("no confinement"));
        assert!(!error.contains("Landlock"));
        assert!(!error.contains("sandbox-exec"));
        let production = production_source();
        assert_eq!(
            production
                .matches("check_rights_against_runtime_templates")
                .count(),
            2,
            "start_provider and admit_path_allow are the only gates"
        );
        let installer = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/provider/preexec_installer.rs"
        ))
        .unwrap();
        let installer = installer.split("#[cfg(test)]").next().unwrap();
        assert!(
            !installer.contains("runtime_grant"),
            "Linux has no second admission door"
        );
    }

    #[test]
    fn an_edited_embedded_helper_manifest_fails_the_template_gate() {
        let manifests = [
            (
                "localhost-provider",
                include_str!("../../../../capsules/localhost-provider/capsule.json"),
            ),
            (
                "object-provider",
                include_str!("../../../../../capsules/object-provider/capsule.json"),
            ),
            (
                "chain-provider",
                include_str!("../../../../../capsules/chain-provider/capsule.json"),
            ),
        ];
        for (key, raw) in manifests {
            let manifest: elastos_common::CapsuleManifest =
                serde_json::from_str(raw).unwrap_or_else(|err| panic!("{key}: {err}"));
            let authority = manifest.authority.expect("authority");
            assert!(
                authority.rights.is_empty(),
                "{key} product manifest declares rights"
            );
            admit_path_allow(key, &authority)
                .unwrap_or_else(|err| panic!("{key} embedded manifest refused: {err}"));
            let mut value = serde_json::to_value(&authority).unwrap();
            value["rights"] = serde_json::json!([{
                "id": "storage",
                "rules": ["(allow file-read* file-write* (subpath \"/\"))"]
            }]);
            let edited: ProviderAuthority = serde_json::from_value(value).unwrap();
            let error = match admit_path_allow(key, &edited) {
                Ok(_) => panic!("an edited embedded manifest was admitted"),
                Err(error) => error,
            };
            assert!(
                error.contains(
                    "provider right \"storage\" rule text differs from the Runtime template"
                ),
                "{key}: {error}"
            );
        }
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn a_signed_right_narrows_the_helper_file_and_exec_grant() {
        fn authority_with(id: &str) -> ProviderAuthority {
            let row = rights_table::RIGHTS
                .iter()
                .find(|row| row.id == id)
                .unwrap_or_else(|| panic!("missing {id}"));
            serde_json::from_value(serde_json::json!({
                "reason": "runtime grant",
                "capabilities": [],
                "audit_events": [],
                "rights": [{ "id": id, "rules": row.rules }]
            }))
            .expect("signed right")
        }
        let executable = Path::new("/opt/elastos/localhost-provider");
        let storage = super::super::rights::check_rights_against_runtime_templates(
            RuntimeProviderId::Localhost,
            &authority_with("storage"),
            rights_table::RIGHTS,
        )
        .unwrap();
        let exec = super::super::rights::check_rights_against_runtime_templates(
            RuntimeProviderId::Localhost,
            &authority_with("bound-executable"),
            rights_table::RIGHTS,
        )
        .unwrap();
        let held = tempfile::tempdir().unwrap();
        for name in elastos_common::localhost::FILE_BACKED_ROOTS {
            std::fs::create_dir(held.path().join(name)).unwrap();
        }
        let (storage_only, storage_plan) = super::super::path_allow::render_with_plan(
            RuntimeProviderId::Localhost,
            &storage,
            held.path(),
            executable,
            5,
        )
        .unwrap();
        assert!(storage_only.seatbelt.contains("subpath"));
        assert!(!storage_only.seatbelt.contains("process-exec"));
        assert!(!storage_plan.root_dev.is_empty());
        assert!(!storage_plan
            .rules
            .iter()
            .any(|rule| rule.0 == "PROVIDER_EXECUTABLE"));
        let (exec_only, exec_plan) = super::super::path_allow::render_with_plan(
            RuntimeProviderId::Localhost,
            &exec,
            Path::new("/data"),
            executable,
            5,
        )
        .unwrap();
        assert!(!exec_only.seatbelt.contains("subpath"));
        assert!(exec_only.seatbelt.contains("process-exec"));
        assert!(exec_plan.root_dev.is_empty());
        assert!(exec_plan
            .rules
            .iter()
            .any(|rule| rule.0 == "PROVIDER_EXECUTABLE"));
        let names = super::super::seccomp_list::linux_seccomp_list(
            RuntimeProviderId::Localhost,
            &storage,
            super::super::seccomp_list::AuditArch::X86_64,
        );
        assert!(names.contains(&"mkdir"));
        assert!(!names.contains(&"execve"));
        let names = super::super::seccomp_list::linux_seccomp_list(
            RuntimeProviderId::Localhost,
            &exec,
            super::super::seccomp_list::AuditArch::X86_64,
        );
        assert!(names.contains(&"execve"));
        assert!(!names.contains(&"mkdir"));
    }

    #[test]
    fn chain_https_leg_says_not_proven_when_there_is_no_egress() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/provider/os_entry.rs"
        ))
        .unwrap();
        let needle = ["if code == \"", "upstream_unreachable\""].concat();
        let at = source.find(&needle).expect("https branch");
        let arm = source[at..].split("} else {").next().unwrap();
        assert!(arm.contains("not proven"), "{arm}");
        assert!(!arm.contains("assert"), "{arm}");
    }

    #[test]
    fn unsupported_os_refuses_before_the_binary_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (program, marker) = marker_program(dir.path());
        let admitted = super::super::rights::admit_runtime_grant(RuntimeProviderId::Did);
        let error = refuse_unsupported_os(
            RuntimeProviderId::Did,
            &admitted,
            &program,
            checked_directory(dir.path()),
            stdio(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            "provider start is refused: this operating system has no confinement, so the provider binary does not start"
        );
        assert!(!marker.exists(), "the provider binary never runs");
    }

    #[cfg(any(
        elastos_unsupported_os_check,
        not(any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    #[test]
    fn unsupported_os_worker_start_path_allow_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let (binary, marker) = marker_program(dir.path());
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"unsupported worker refusal", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        let error = start_path_allow(
            "elastos-component-worker",
            &authority,
            &super::super::CheckedExecutable::for_test(&binary),
            dir.path(),
            stdio(),
        )
        .unwrap_err();
        assert_eq!(error, UNSUPPORTED_OS);
        assert!(!marker.exists(), "refused worker stays unexecuted");
    }

    #[test]
    fn unsupported_dispatch_only_calls_the_refusal() {
        let production = production_source();
        let call = "refuse_unsupported_os(provider, admitted, executable.path(), checked, stdio)";
        assert_eq!(production.matches(call).count(), 1);
        let at = production.find(call).unwrap();
        let head = production[..at].rfind("fn dispatch").unwrap();
        let open = production[head..].find('{').unwrap() + head;
        let close = production[open..].find('}').unwrap() + open;
        let body = production[open + 1..close]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(body, call);
    }

    #[test]
    fn only_os_entry_names_the_launcher() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut named = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                if text.contains("failure_record::start")
                    || text.contains("failure_record::LaunchError")
                {
                    named.push(path);
                }
            }
        }
        named.sort();
        let entry = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/os_entry.rs");
        assert_eq!(named, vec![entry]);
        let production = production_source();
        assert!(production.contains("mod failure_record;"));
        assert!(production.contains("failure_record::start("));
        let module =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/provider/mod.rs"))
                .unwrap();
        assert!(
            !module.contains("failure_record"),
            "the launcher stays a child of the OS entry"
        );
    }

    #[test]
    fn linux_reap_match_arms_follow_launch_and_start() {
        let body = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/failure_record.rs"),
        )
        .unwrap();
        fn test_body<'a>(body: &'a str, name: &str) -> &'a str {
            let signature = format!("fn {name}(");
            let start = body
                .find(&signature)
                .unwrap_or_else(|| panic!("missing {name}"));
            let rest = &body[start..];
            let next = rest[signature.len()..]
                .find("\n    #[")
                .map(|index| signature.len() + index)
                .unwrap_or(rest.len());
            &rest[..next]
        }
        let installer = test_body(&body, "installer_failure_crosses_pipe_and_child_is_reaped");
        assert!(
            installer.contains("Ok(pid) =>"),
            "launch returns a pid, so the reap arm must bind that pid"
        );
        assert!(
            !installer.contains("Ok((pid"),
            "launch's success arm bound a prepared tuple"
        );
        let exec_refusal = test_body(&body, "exec_refusal_crosses_pipe_and_child_is_reaped");
        assert!(
            exec_refusal.contains("Ok((pid, _verified)) =>"),
            "start returns the pid and the prepared executable"
        );
    }

    #[test]
    fn installer_is_reached_only_through_the_entry() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut named = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                if text.contains("preexec_installer::prepare")
                    || text.contains("preexec_installer::install")
                {
                    named.push(path);
                }
            }
        }
        named.sort();
        let entry = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/os_entry.rs");
        let launcher =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/failure_record.rs");
        assert_eq!(named, vec![launcher, entry]);
        let module =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/provider/mod.rs"))
                .unwrap();
        assert!(
            !module.contains("preexec_installer"),
            "the installer stays a child of the OS entry"
        );
        let production = production_source();
        assert!(production.contains("mod preexec_installer;"));
    }

    /// `dispatch` says allocation finishes before the fork. The child runs the
    /// launcher's `pid == 0` arm, its record writers, the installer's
    /// `sequence`, `close_except` and `install`, and `close_step`. None of
    /// them names a call that allocates on the heap.
    #[test]
    fn the_child_between_fork_and_exec_does_not_allocate() {
        let entry = production_source();
        assert!(entry.contains("Allocation finishes before the fork."));
        let step_at = entry.find("fn close_step(").expect("close_step");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider");
        let installer = std::fs::read_to_string(root.join("preexec_installer.rs")).unwrap();
        let launcher = std::fs::read_to_string(root.join("failure_record.rs")).unwrap();
        let between = |text: &str, from: &str, to: &str| -> String {
            let start = text
                .find(from)
                .unwrap_or_else(|| panic!("{from} is missing"));
            let end = start
                + text[start..]
                    .find(to)
                    .unwrap_or_else(|| panic!("{to} is missing"));
            text[start..end].to_string()
        };
        let child = [
            between(
                &installer,
                "pub(super) fn record(&self)",
                "pub(super) fn from_record(",
            ),
            between(&installer, "fn sequence(", "#[repr(C)]"),
            between(
                &installer,
                "fn close_except(",
                "pub(super) fn prepare_path_allow(",
            ),
            entry[step_at..].to_string(),
            between(&launcher, "if pid == 0 {", "drop(stderr_null);"),
            between(&launcher, "fn child_test_hook(hook", "fn decode("),
        ];
        let allocating = [
            "vec!",
            "Vec",
            "Box",
            "String",
            "format!",
            "to_string",
            "to_vec",
            "to_owned",
            ".push(",
            ".collect",
            "CString",
            ".sort",
            ".dedup",
            ".clone()",
            "Arc",
            "Rc::",
        ];
        for body in &child {
            for call in allocating {
                assert!(
                    !body.contains(call),
                    "the child between fork and exec calls {call}:\n{body}"
                );
            }
        }
    }

    #[test]
    fn os_arms_install_the_admitted_rows() {
        let production = production_source();
        assert!(!production.contains("applied_rows"));
        let normalised: String = production.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(normalised.contains(
            "failure_record::start( provider, admitted, checked, (executable, prepared), args, Some(stdio.stdin.as_raw_fd()), Some(stdio.stdout.as_raw_fd()), )"
        ));
        assert!(production.contains("render_macos_profile(provider, admitted)"));
        assert!(
            !production.contains("for_provider"),
            "the arms build from the admitted rows"
        );
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider");
        let launcher = std::fs::read_to_string(root.join("failure_record.rs")).unwrap();
        let start = launcher.find("pub(super) fn start(").unwrap();
        let launch = launcher.find("fn launch(").unwrap();
        let start_body: String = launcher[start..launch]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(start_body.contains("preexec_installer::prepare(provider,admitted,"));
        assert!(!start_body.contains("for_provider"));
        let installer = std::fs::read_to_string(root.join("preexec_installer.rs")).unwrap();
        let prepare = installer.find("pub(super) fn prepare(").unwrap();
        let install = installer.find("pub(super) unsafe fn install(").unwrap();
        let prepare_body: String = installer[prepare..install]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(prepare_body.contains("landlock_plan::build(provider,admitted,"));
        assert!(prepare_body.contains("assemble(provider,admitted,"));
        assert!(!prepare_body.contains("for_provider"));
        // `assemble` is the production installer. A `#[cfg(test)]` helper now
        // sits above it, so the prefix before the first test attribute is no
        // longer the whole production function. The call still has to pass
        // the admitted rows.
        let assemble = installer.find("fn assemble(").expect("assemble");
        let assemble_end = installer[assemble..]
            .find("pub(super) fn prepare(")
            .expect("prepare follows assemble")
            + assemble;
        let assemble_body: String = installer[assemble..assemble_end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            assemble_body.contains("seccomp_program::program(provider,admitted,"),
            "assemble installs the admitted filter"
        );
    }

    /// `assemble_filter` builds every Linux plan, including the engine plan,
    /// and it has no provider argument. The worker and harden flags arrive from
    /// the caller: `assemble` for a provider, `false`/`true` for the engine.
    #[test]
    fn assemble_filter_takes_the_worker_flag_from_its_callers() {
        let installer = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/preexec_installer.rs"),
        )
        .unwrap();
        let filter_at = installer
            .find("fn assemble_filter(")
            .expect("assemble_filter");
        let filter_end = installer[filter_at..]
            .find("pub(super) fn prepare(")
            .expect("prepare follows assemble_filter")
            + filter_at;
        let filter = &installer[filter_at..filter_end];
        assert!(
            filter.contains("worker: bool"),
            "assemble_filter receives the worker flag"
        );
        assert!(
            filter.contains("harden_process: bool"),
            "assemble_filter receives the harden flag"
        );
        assert!(
            !filter.contains("provider"),
            "assemble_filter has no provider in scope:\n{filter}"
        );
        let built = filter
            .split("Ok(Prepared {")
            .nth(1)
            .expect("prepared value")
            .split('}')
            .next()
            .unwrap();
        assert!(
            built.contains("worker,"),
            "the prepared worker field is that parameter: {built}"
        );
        assert!(
            built.contains("harden_process,"),
            "the prepared harden field is that parameter: {built}"
        );
        assert!(
            !built.contains("matches!"),
            "assemble_filter does not decide the worker flag: {built}"
        );
        let assemble_at = installer.find("fn assemble(").expect("assemble");
        let assemble = &installer[assemble_at..filter_at];
        assert!(
            assemble.contains("matches!(provider, RuntimeProviderId::Worker)"),
            "assemble marks only the worker"
        );
        assert!(
            assemble.contains("RuntimeProviderId::Worker | RuntimeProviderId::Model"),
            "assemble hardens the worker and model provider"
        );
        let engine_at = installer
            .find("pub(super) fn prepare_engine(")
            .expect("prepare_engine");
        let engine_end = installer[engine_at..]
            .find("pub(super) fn prepare_model(")
            .expect("prepare_model follows prepare_engine")
            + engine_at;
        let engine = &installer[engine_at..engine_end];
        let call_at = engine
            .find("assemble_filter(")
            .expect("engine calls assemble_filter");
        let call = &engine[call_at..];
        let call = &call[..call.find(")?;").expect("call ends")];
        assert!(
            call.contains("false"),
            "the engine plan is not a worker: {call}"
        );
        assert!(
            call.contains("true"),
            "prepare_engine hardens the process: {call}"
        );
        assert!(
            !call.contains("RuntimeProviderId::Worker"),
            "prepare_engine does not mark a worker: {call}"
        );
        let definitions = installer.matches("fn assemble_filter(").count();
        let mentions = installer.matches("assemble_filter(").count();
        assert_eq!(definitions, 1);
        assert_eq!(
            mentions - definitions,
            2,
            "only assemble and prepare_engine build a filter"
        );
    }

    /// A credential change inside the private namespace clears
    /// `PR_SET_PDEATHSIG`. The worker isolation block, including that signal,
    /// follows the namespace and precedes the owner-death signal.
    #[test]
    fn worker_death_signal_follows_the_private_namespace() {
        let launcher = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/failure_record.rs"),
        )
        .unwrap();
        let child = launcher.split("if pid == 0 {").nth(1).unwrap();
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
        assert!(
            entered < armed && armed < installed,
            "PR_SET_PDEATHSIG follows the namespace and precedes install"
        );
        let worker = child.find("if prepared.worker").expect("worker isolation");
        let owner = child.find("if owner_death").expect("owner death");
        assert!(
            entered < worker && worker < owner && owner < installed,
            "worker isolation follows the namespace and precedes the owner death signal"
        );
    }

    #[test]
    fn narrower_declaration_produces_a_narrower_plan() {
        let mut authority = committed_authority("did");
        authority
            .rights
            .retain(|right| right.id == "bound-executable");
        let admitted = super::super::rights::check_rights_against_runtime_templates(
            RuntimeProviderId::Did,
            &authority,
            rights_table::RIGHTS,
        )
        .unwrap();
        let full_rights = super::super::rights::check_rights_against_runtime_templates(
            RuntimeProviderId::Did,
            &committed_authority("did"),
            rights_table::RIGHTS,
        )
        .unwrap();
        #[cfg(not(elastos_unsupported_os_check))]
        {
            let bindings = super::super::landlock_plan::Bindings {
                storage_root: PathBuf::from("/provider/did"),
                provider_executable: PathBuf::from("/bin/did"),
                storage_dev: 0,
                storage_ino: 0,
            };
            let narrow =
                super::super::landlock_plan::build(RuntimeProviderId::Did, &admitted, &bindings, 5)
                    .unwrap();
            let full = super::super::landlock_plan::build(
                RuntimeProviderId::Did,
                &full_rights,
                &bindings,
                5,
            )
            .unwrap();
            assert_eq!(
                full.rules.len(),
                narrow.rules.len() + 1,
                "a narrower declaration applies one fewer Landlock rule"
            );
            assert!(narrow
                .rules
                .iter()
                .any(|rule| rule.0 == "PROVIDER_EXECUTABLE"));
            assert!(!narrow.rules.iter().any(|rule| rule.0 == "STORAGE_ROOT"));
            assert!(full.rules.iter().any(|rule| rule.0 == "STORAGE_ROOT"));
        }
        let arch = super::super::seccomp_list::AuditArch::Aarch64;
        let narrow_names =
            super::super::seccomp_list::linux_seccomp_list(RuntimeProviderId::Did, &admitted, arch);
        let full_names = super::super::seccomp_list::linux_seccomp_list(
            RuntimeProviderId::Did,
            &full_rights,
            arch,
        );
        assert!(narrow_names.contains(&"write") && narrow_names.contains(&"writev"));
        assert!(!narrow_names.contains(&"pwrite64"));
        assert!(full_names.contains(&"write") && full_names.contains(&"pwrite64"));
        assert!(narrow_names.len() < full_names.len());
        // The renderer is absent when the unsupported-OS check is on.
        #[cfg(not(elastos_unsupported_os_check))]
        {
            let narrow_profile = super::super::macos_profile::render_macos_profile(
                RuntimeProviderId::Did,
                &admitted,
            );
            let full_profile = super::super::macos_profile::render_macos_profile(
                RuntimeProviderId::Did,
                &full_rights,
            );
            assert!(!narrow_profile.contains("STORAGE_ROOT"));
            assert!(full_profile.contains("STORAGE_ROOT"));
            assert!(narrow_profile.len() < full_profile.len());
        }
    }

    #[test]
    fn widened_rule_is_refused_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let (program, marker) = marker_program(dir.path());
        let mut authority = committed_authority("did");
        let template = super::super::rights::approved_right_template("storage").unwrap();
        let storage = authority
            .rights
            .iter_mut()
            .find(|right| right.id == "storage")
            .unwrap();
        storage.rules = vec![
            r#"(allow file-read* file-write* (subpath "/"))"#.to_string(),
            template[1].to_string(),
        ];
        assert_eq!(
            start_provider(
                RuntimeProviderId::Did,
                &authority,
                &super::super::CheckedExecutable::for_test(&program),
                checked_directory(dir.path()),
                stdio(),
            )
            .map(|_| ()),
            Err(
                "provider right \"storage\" rule text differs from the Runtime template"
                    .to_string()
            )
        );
        assert!(!marker.exists(), "the provider binary never runs");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_changed_storage_root_refuses_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let (program, marker) = marker_program(dir.path());
        let mut authority = committed_authority("did");
        authority.rights.clear();
        let mut checked = checked_directory(dir.path());
        checked.ino += 1;
        assert_eq!(
            start_provider(
                RuntimeProviderId::Did,
                &authority,
                &super::super::CheckedExecutable::for_test(&program),
                checked,
                stdio(),
            )
            .unwrap_err(),
            "provider start is refused: the reopened storage root is not the checked directory"
        );
        assert!(!marker.exists(), "the provider binary never runs");
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn localhost_object_and_chain_cannot_open_device_key() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let data = std::fs::canonicalize(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in elastos_common::localhost::FILE_BACKED_ROOTS {
            let root = data.join(name);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("own.txt"), b"own").unwrap();
        }
        let chain = data.join("chain-provider");
        std::fs::create_dir(&chain).unwrap();
        std::fs::write(chain.join("own.txt"), b"chain").unwrap();
        // Object's own root is ElastOS/System, not ElastOS. The file directly
        // under ElastOS is outside that grant.
        let system = data.join("ElastOS/System");
        std::fs::create_dir(&system).unwrap();
        std::fs::write(system.join("own.txt"), b"own").unwrap();
        let identity = data.join("identity");
        std::fs::create_dir(&identity).unwrap();
        let device_key = identity.join("device.key");
        std::fs::write(&device_key, b"secret").unwrap();
        let cases = [
            (
                "localhost-provider",
                data.join("AppCapsules/own.txt"),
                chain.join("own.txt"),
                data.join("AppCapsules/result.txt"),
            ),
            (
                "object-provider",
                data.join("ElastOS/System/own.txt"),
                data.join("ElastOS/own.txt"),
                data.join("Users/result.txt"),
            ),
            (
                "chain-provider",
                chain.join("own.txt"),
                data.join("AppCapsules/own.txt"),
                chain.join("result.txt"),
            ),
        ];
        for (key, own, foreign, result) in cases {
            let source = temp.path().join(format!("{key}.rs"));
            let binary = temp.path().join(key);
            let device_lit = format!("{:?}", device_key.display().to_string());
            let own_lit = format!("{:?}", own.display().to_string());
            let foreign_lit = format!("{:?}", foreign.display().to_string());
            let result_lit = format!("{:?}", result.display().to_string());
            let denied = if key == "object-provider" {
                data.join("ElastOS/System/denied.txt")
            } else {
                result.with_file_name("denied.txt")
            };
            let denied_lit = format!("{:?}", denied.display().to_string());
            // The launcher accepts the child only while that child is still
            // alive after exec. A probe that exits in the gap between the
            // report pipe closing and the parent's wait is the zero-byte
            // refusal. This probe blocks on stdin until the parent has that
            // acceptance, then the parent drops the write end.
            let mut probe = String::new();
            probe.push_str("use std::io::Read;\n");
            probe.push_str("use std::os::unix::fs::PermissionsExt;\n");
            probe.push_str("fn main() {\n");
            probe.push_str("    let mut hold = [0u8; 1];\n");
            probe.push_str("    let _ = std::io::stdin().read(&mut hold);\n");
            probe.push_str("    let mut report = String::new();\n");
            probe.push_str("    let checks: &[(&str, &str)] = &[\n");
            probe.push_str("        (\"device\", ");
            probe.push_str(&device_lit);
            probe.push_str("),\n        (\"own\", ");
            probe.push_str(&own_lit);
            probe.push_str("),\n        (\"foreign\", ");
            probe.push_str(&foreign_lit);
            probe.push_str(
                "),\n    ];\n    for (name, path) in checks {\n        let code = match std::fs::File::open(path) {\n            Ok(_) => \"open\".to_string(),\n            Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n        };\n        let stat = match std::fs::symlink_metadata(path) {\n            Ok(_) => \"stat\".to_string(),\n            Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n        };\n        report.push_str(name);\n        report.push('=');\n        report.push_str(&code);\n        report.push('\\n');\n        report.push_str(name);\n        report.push_str(\"_stat=\");\n        report.push_str(&stat);\n        report.push('\\n');\n        if *name == \"device\" {\n            let chmod = match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {\n                Ok(_) => \"chmod\".to_string(),\n                Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n            };\n            report.push_str(\"device_chmod=\");\n            report.push_str(&chmod);\n            report.push('\\n');\n        }\n    }\n    let denied_code = match std::fs::write(",
            );
            probe.push_str(&denied_lit);
            probe.push_str(
                ", b\"x\") {\n        Ok(_) => \"ok\".to_string(),\n        Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n    };\n    report.push_str(\"denied=\");\n    report.push_str(&denied_code);\n    report.push('\\n');\n    if std::fs::write(",
            );
            probe.push_str(&result_lit);
            probe.push_str(", report).is_err() {\n        std::process::exit(91);\n    }\n}\n");
            std::fs::write(&source, probe).unwrap();
            let compiled = std::process::Command::new("rustc")
                .arg("--edition=2021")
                .arg("-o")
                .arg(&binary)
                .arg(&source)
                .status()
                .unwrap_or_else(|err| panic!("rustc: {err}"));
            assert!(compiled.success(), "{key} probe did not compile");
            let pipes = stdio();
            let started = start_path_allow(
                key,
                &full_grant(),
                &super::super::CheckedExecutable::for_test(&binary),
                &data,
                pipes,
            );
            let mut launched = started.unwrap_or_else(|err| panic!("{key} did not start: {err}"));
            let release = std::fs::File::open("/dev/null").expect("the probe release");
            drop(std::mem::replace(
                &mut launched.to_child,
                OwnedFd::from(release),
            ));
            let status = reap_probe(launched.pid, &launched.from_child);
            drop(launched);
            let report = std::fs::read_to_string(&result).unwrap_or_else(|err| {
                panic!("{key} wrote no report ({}): {err}", wait_text(status))
            });
            let line = |name: &str| {
                report
                    .lines()
                    .find_map(|line| line.strip_prefix(&format!("{name}=")))
                    .unwrap_or_else(|| panic!("{key} report missing {name}: {report}"))
            };
            assert!(
                matches!(line("device"), "1" | "13"),
                "{key} opened identity/device.key or failed another way: {report} ({})",
                wait_text(status)
            );
            // macOS Seatbelt refuses lstat. Linux Landlock does not gate inode
            // metadata, so stat stays allowed and this assertion records that gap.
            #[cfg(target_os = "macos")]
            assert_eq!(
                line("device_stat"),
                "1",
                "{key} stat of identity/device.key: {report}"
            );
            #[cfg(target_os = "linux")]
            assert_eq!(
                line("device_stat"),
                "stat",
                "{key} Landlock does not gate inode metadata; stat of identity/device.key stays allowed: {report}"
            );
            // chmod/fchmodat are not in the object filter. Seccomp returns
            // EACCES (13). Landlock would not have stopped a granted chmod.
            #[cfg(target_os = "linux")]
            if key == "object-provider" {
                assert_eq!(
                    line("device_chmod"),
                    "13",
                    "{key} chmod of identity/device.key was not refused: {report}"
                );
            }
            assert_eq!(
                line("own"),
                "open",
                "{key} could not open its own root: {report}"
            );
            assert!(
                matches!(line("foreign"), "1" | "13"),
                "{key} opened a path outside its roots: {report}"
            );
            if key == "object-provider" {
                assert!(
                    matches!(line("denied"), "1" | "13"),
                    "{key} wrote under ElastOS/System: {report}"
                );
                assert!(
                    !data.join("ElastOS/System/denied.txt").exists(),
                    "the refused write left a file under ElastOS/System"
                );
            }
        }
    }

    /// The real `chain-provider` binary, started by `start_path_allow`.
    ///
    /// A counted run uses the chain binary `just prepare-providers` built into
    /// `target/provider-fence-tests`. A missing binary, or a Linux kernel that
    /// refuses a kernel below Landlock ABI 3, panics.
    /// Linux-only companions, not this test: `a_root_swapped_for_a_symlink_between_render_and_install_is_refused_by_the_installer`,
    /// `a_different_directory_swapped_in_at_the_same_name_is_refused_with_estale`,
    /// and `a_clean_path_allow_plan_installs_and_allows_its_root_but_not_the_device_key`.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn chain_provider_binary_answers_inside_its_fence() {
        use sha2::{Digest, Sha256};
        use std::io::{Read, Write};

        #[cfg(target_os = "linux")]
        if let Err(reason) = super::super::landlock_plan::kernel_abi() {
            panic!("chain-provider real-binary proof did not run: {reason}");
        }
        let bin = chain_provider_binary();
        assert!(bin.is_file(), "chain binary {}", bin.display());
        let binary_bytes = std::fs::read(&bin).unwrap();
        eprintln!("chain binary sha256 {:x}", Sha256::digest(&binary_bytes));
        let arch = if cfg!(target_arch = "x86_64") {
            super::super::seccomp_list::AuditArch::X86_64
        } else {
            super::super::seccomp_list::AuditArch::Aarch64
        };
        let admitted = super::super::rights::admit_runtime_grant(
            super::super::rights_table::RuntimeProviderId::Chain,
        );
        let prog = super::super::seccomp_program::program(
            super::super::rights_table::RuntimeProviderId::Chain,
            &admitted,
            arch,
        );
        let mut words = Vec::with_capacity(prog.len() * 16);
        for instruction in &prog {
            for word in instruction {
                words.extend_from_slice(&word.to_le_bytes());
            }
        }
        eprintln!(
            "chain seccomp program sha256 {:x} ({} instructions)",
            Sha256::digest(&words),
            prog.len()
        );
        match super::super::landlock_plan::kernel_abi() {
            Ok(abi) => eprintln!("landlock abi {abi}"),
            Err(_) => eprintln!("macOS, no Landlock"),
        }

        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let chain_root = data.join("chain-provider");
        std::fs::create_dir(&chain_root).unwrap();
        std::fs::set_permissions(&chain_root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = data.join("identity");
        std::fs::create_dir(&identity).unwrap();
        let device_key = identity.join("device.key");
        std::fs::write(&device_key, b"device-key-sentinel").unwrap();
        let state = chain_root.join("node-lifecycle-state.json");
        std::os::unix::fs::symlink("../identity/device.key", &state).unwrap();

        fn write_line(fd: i32, line: &str) {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            let mut sent = 0;
            while sent < bytes.len() {
                let n =
                    unsafe { libc::write(fd, bytes[sent..].as_ptr().cast(), bytes.len() - sent) };
                assert!(
                    n > 0,
                    "write to chain helper: {}",
                    std::io::Error::last_os_error()
                );
                sent += n as usize;
            }
        }
        fn read_line(fd: i32, pending: &mut Vec<u8>, timeout: std::time::Duration) -> String {
            let start = std::time::Instant::now();
            loop {
                if let Some(at) = pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=at).collect();
                    return String::from_utf8(line).unwrap();
                }
                if start.elapsed() > timeout {
                    panic!(
                        "chain helper sent no line: {}",
                        String::from_utf8_lossy(pending)
                    );
                }
                let mut pollfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let left = timeout
                    .saturating_sub(start.elapsed())
                    .as_millis()
                    .min(1_000) as i32;
                let ready = unsafe { libc::poll(&mut pollfd, 1, left.max(1)) };
                assert!(ready >= 0, "poll: {}", std::io::Error::last_os_error());
                if ready == 0 {
                    continue;
                }
                let mut chunk = [0u8; 2048];
                let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                assert!(n >= 0, "read: {}", std::io::Error::last_os_error());
                if n == 0 {
                    panic!(
                        "chain helper closed stdout: {}",
                        String::from_utf8_lossy(pending)
                    );
                }
                pending.extend_from_slice(&chunk[..n as usize]);
            }
        }
        fn ask(
            launched: &Launched,
            pending: &mut Vec<u8>,
            line: &str,
            timeout: std::time::Duration,
        ) -> serde_json::Value {
            write_line(launched.to_child.as_raw_fd(), line);
            let text = read_line(launched.from_child.as_raw_fd(), pending, timeout);
            serde_json::from_str(text.trim()).unwrap_or_else(|err| panic!("{err} in {text}"))
        }
        fn launch(bin: &std::path::Path, data: &std::path::Path) -> Launched {
            let pipes = stdio();
            let started = start_path_allow(
                "chain-provider",
                &full_grant(),
                &super::super::CheckedExecutable::for_test(bin),
                data,
                pipes,
            );
            started.unwrap_or_else(|err| panic!("chain-provider did not start: {err}"))
        }
        let quick = std::time::Duration::from_secs(20);

        let mut pending = Vec::new();
        let launched = launch(&bin, &data);
        let networks = ask(&launched, &mut pending, "{\"op\":\"networks\"}", quick);
        assert_eq!(networks["status"], "ok", "{networks}");
        assert!(networks["data"]["networks"].is_array(), "{networks}");
        let denied = ask(
            &launched,
            &mut pending,
            "{\"op\":\"node_lifecycle\",\"network\":\"esc-mainnet\",\"action\":\"status\"}",
            quick,
        );
        assert_eq!(
            denied["code"], "node_lifecycle_state_unavailable",
            "{denied}"
        );
        let message = denied["message"].as_str().unwrap_or("");
        assert!(
            message.contains("Permission denied") || message.contains("Operation not permitted"),
            "{denied}"
        );
        assert!(!message.contains("device-key-sentinel"), "{denied}");
        let _ = ask(&launched, &mut pending, "{\"op\":\"shutdown\"}", quick);
        let status = reap_probe(launched.pid, &launched.from_child);
        drop(launched);
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
            "poisoned chain helper {}",
            wait_text(status)
        );
        std::fs::remove_file(&state).unwrap();

        let mut pending = Vec::new();
        let launched = launch(&bin, &data);
        let clean = ask(
            &launched,
            &mut pending,
            "{\"op\":\"node_lifecycle\",\"network\":\"esc-mainnet\",\"action\":\"status\"}",
            quick,
        );
        assert_eq!(clean["status"], "ok", "{clean}");
        let saved =
            std::fs::read_to_string(&state).unwrap_or_else(|err| panic!("state file: {err}"));
        let parsed: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(parsed["schema"], "elastos.chain.node_lifecycle_state/v1");
        assert!(parsed["networks"]["esc-mainnet"].is_object(), "{saved}");
        assert!(std::fs::symlink_metadata(&state).unwrap().is_file());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"0x10\"}";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
        });
        let init = serde_json::json!({
            "op": "init",
            "config": { "networks": [{
                "id": "fixture",
                "display_name": "Fixture",
                "kind": "evm_json_rpc",
                "chain_id": 1,
                "native_symbol": "ETH",
                "provider": "test",
                "mainnet": false,
                "explorer_url": null,
                "rpc_url": format!("http://127.0.0.1:{port}")
            }] }
        });
        let inited = ask(&launched, &mut pending, &init.to_string(), quick);
        assert_eq!(inited["status"], "ok", "{inited}");
        let block = ask(
            &launched,
            &mut pending,
            "{\"op\":\"block_number\",\"network\":\"fixture\"}",
            quick,
        );
        assert_eq!(block["status"], "ok", "{block}");
        assert_eq!(block["data"]["block_number_hex"], "0x10", "{block}");

        let https = serde_json::json!({
            "op": "init",
            "config": { "networks": [{
                "id": "public",
                "display_name": "Public",
                "kind": "evm_json_rpc",
                "chain_id": 1,
                "native_symbol": "ETH",
                "provider": "test",
                "mainnet": false,
                "explorer_url": null,
                "rpc_url": "https://example.com/"
            }] }
        });
        let https_init = ask(&launched, &mut pending, &https.to_string(), quick);
        assert_eq!(https_init["status"], "ok", "{https_init}");
        let https_block = ask(
            &launched,
            &mut pending,
            "{\"op\":\"block_number\",\"network\":\"public\"}",
            std::time::Duration::from_secs(25),
        );
        let code = https_block["code"].as_str().unwrap_or("");
        let https_message = https_block["message"].as_str().unwrap_or("");
        if code == "upstream_unreachable" {
            eprintln!("chain HTTPS leg is not proven: no egress ({https_message})");
        } else {
            assert!(
                code == "upstream_invalid_json"
                    || (code == "upstream_http_error" && https_message.contains("405")),
                "https://example.com/ {https_block}"
            );
            eprintln!("chain HTTPS leg: {code} {https_message}");
        }
        let _ = ask(&launched, &mut pending, "{\"op\":\"shutdown\"}", quick);
        let status = reap_probe(launched.pid, &launched.from_child);
        drop(launched);
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
            "clean chain helper {}",
            wait_text(status)
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn chain_provider_binary() -> PathBuf {
        let repo =
            std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."))
                .expect("repo root");
        let binary = repo.join("target/provider-fence-tests/debug/chain-provider");
        if !binary.is_file() {
            panic!(
                "chain-provider is not at {}. Run `just prepare-providers` before these tests. That command builds the helper binaries; the tests do not download crates.",
                binary.display()
            );
        }
        binary
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn wait_text(status: i32) -> String {
        if libc::WIFEXITED(status) {
            format!("exit {}", libc::WEXITSTATUS(status))
        } else if libc::WIFSIGNALED(status) {
            format!("signal {}", libc::WTERMSIG(status))
        } else {
            format!("status {status}")
        }
    }

    /// A root swapped after render and before the re-check is refused.
    /// The swap is in place when `launch_macos_path_allow` calls
    /// `confirm_allow_list_roots`. Removing that call makes this start a
    /// process. A swap after the re-check is the gap the Seatbelt test shows:
    /// `sandbox-exec` resolves the path by name.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn a_root_swapped_between_render_and_sandbox_exec_is_refused_and_starts_nothing() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = std::fs::canonicalize(temp.path()).unwrap();
        let root = data.join("chain-provider");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let marker = root.join("started");
        let source = temp.path().join("probe.rs");
        std::fs::write(
            &source,
            r#"use std::io::{BufRead, Write};
fn main() {
    let _ = std::fs::write("chain-provider/started", b"started");
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        if line.is_err() { break; }
        if writeln!(out, "{{\"status\":\"ok\"}}").is_err() { break; }
        let _ = out.flush();
    }
}
"#,
        )
        .unwrap();
        let binary = temp.path().join("probe");
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let admitted = super::super::rights::admit_runtime_grant(
            super::super::rights_table::RuntimeProviderId::Chain,
        );
        let (confinement, plan) = super::super::path_allow::render_with_plan(
            super::super::rights_table::RuntimeProviderId::Chain,
            &admitted,
            &data,
            &binary,
            5,
        )
        .unwrap_or_else(|err| panic!("render before the swap: {err}"));
        let parked = data.join("parked-root");
        std::fs::rename(&root, &parked).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stdio = stdio();
        let started = super::launch_macos_path_allow(
            &confinement,
            &plan,
            super::super::CheckedExecutable::for_test(&binary)
                .verify_at_spawn()
                .unwrap(),
            &data,
            stdio,
            &[],
            false,
        );
        match started {
            Err(error) => {
                assert!(error.contains("chain-provider"), "{error}");
                assert!(error.contains("changed"), "{error}");
                assert!(
                    !marker.exists(),
                    "a refused start wrote {}",
                    marker.display()
                );
            }
            Ok(launched) => {
                unsafe {
                    libc::kill(launched.pid, libc::SIGKILL);
                    let mut status = 0;
                    libc::waitpid(launched.pid, &mut status, 0);
                }
                panic!("a root swapped before the re-check started a process");
            }
        }
    }

    /// After the re-check, `sandbox-exec` resolves a subpath by name. A symlink
    /// at that path does not grant its target: the textual child and the
    /// target's own path both stay denied. A real directory swapped onto the
    /// same path is readable, including a file placed there. `identity/device.key`
    /// stays denied at its own path, and the rendered plan does not name it.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn a_symlink_subpath_resolves_outside_and_the_device_key_stays_unread() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let data = base.join("data");
        let outside = base.join("outside");
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let key = data.join("identity/device.key");
        std::fs::write(&key, b"device-key").unwrap();
        std::fs::write(outside.join("secret"), b"outside-secret").unwrap();
        let root = data.join("chain-provider");
        std::fs::create_dir(&root).unwrap();
        let admitted = super::super::rights::admit_runtime_grant(
            super::super::rights_table::RuntimeProviderId::Chain,
        );
        let (confinement, plan) = super::super::path_allow::render_with_plan(
            super::super::rights_table::RuntimeProviderId::Chain,
            &admitted,
            &data,
            Path::new("/opt/elastos/chain-provider"),
            5,
        )
        .unwrap_or_else(|err| panic!("render of the real root: {err}"));
        assert!(
            plan.rules.iter().all(|rule| !key.starts_with(&rule.1)),
            "identity/device.key is under an allowed root: {:?}",
            plan.rules
        );
        assert!(!confinement.seatbelt.contains("device.key"));
        assert!(!confinement.seatbelt.contains("identity"));
        assert!(confinement
            .seatbelt
            .contains("(allow file-read* file-write* (subpath (param \"chain-provider\")))"));
        std::fs::remove_dir(&root).unwrap();
        std::os::unix::fs::symlink(&outside, &root).unwrap();
        assert!(std::fs::symlink_metadata(&root)
            .unwrap()
            .file_type()
            .is_symlink());
        let source = base.join("probe.rs");
        let probe = base.join("probe");
        std::fs::write(
            &source,
            r#"fn main() {
    fn one(path: &str) -> String {
        match std::fs::read(path) {
            Ok(bytes) => format!("READ:{}", String::from_utf8_lossy(&bytes)),
            Err(err) => format!("DENY:{:?}", err.kind()),
        }
    }
    for path in std::env::args().skip(1) {
        println!("{path} {}", one(&path));
    }
}
"#,
        )
        .unwrap();
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&probe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let probe_text = probe.display().to_string();
        let root_text = root.display().to_string();
        assert!(!probe_text.contains('"') && !root_text.contains('"'));
        // `/usr/lib` lets this probe's dynamic linker start. The product
        // subpath under test is `root_text` only. The device key is neither.
        let profile = format!(
            "(version 1)\n(deny default)\n(deny network*)\n(allow process-exec (literal \"{probe_text}\"))\n(allow file-read* (literal \"{probe_text}\"))\n(allow file-read* (subpath \"/usr/lib\"))\n(allow file-read* (subpath \"/System/Library\"))\n(allow file-read* (literal \"/\"))\n(allow sysctl-read)\n(allow file-read* file-write* (subpath \"{root_text}\"))\n"
        );
        let run = |profile: &str, paths: &[std::path::PathBuf]| {
            let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
            command.arg("-p").arg(profile).arg(&probe);
            for path in paths {
                command.arg(path);
            }
            let output = command.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                output.status.success(),
                "sandbox-exec probe failed: {stderr} {stdout}"
            );
            (stdout, stderr)
        };
        let textual = root.join("secret");
        let target = outside.join("secret");
        let (symlink_out, symlink_err) =
            run(&profile, &[textual.clone(), target.clone(), key.clone()]);
        assert!(
            symlink_out.contains(&format!("{textual} DENY:", textual = textual.display()))
                && symlink_out.contains(&format!("{target} DENY:", target = target.display()))
                && symlink_out.contains(&format!("{key} DENY:", key = key.display()))
                && !symlink_out.contains("READ:"),
            "a symlink subpath granted a path outside the textual directory: {symlink_out} {symlink_err}"
        );
        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("secret"), b"replaced-secret").unwrap();
        std::fs::write(root.join("device.key"), b"moved-key").unwrap();
        let (dir_out, dir_err) = run(
            &profile,
            &[root.join("secret"), root.join("device.key"), key.clone()],
        );
        assert!(
            dir_out.contains("READ:replaced-secret") && dir_out.contains("READ:moved-key"),
            "a real directory swapped onto the root was not readable: {dir_out} {dir_err}"
        );
        assert!(
            dir_out.contains(&format!("{key} DENY:", key = key.display()))
                && !dir_out.contains("READ:device-key"),
            "identity/device.key was readable from its own path: {dir_out} {dir_err}"
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn reap_probe(pid: libc::pid_t, from_child: &OwnedFd) -> i32 {
        let fd = from_child.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        let start = std::time::Instant::now();
        let mut status = 0;
        loop {
            let mut buf = [0u8; 256];
            unsafe {
                libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
            }
            let got = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if got == pid {
                return status;
            }
            if got < 0 {
                panic!("waitpid: {}", std::io::Error::last_os_error());
            }
            if start.elapsed() > std::time::Duration::from_secs(20) {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                    libc::waitpid(pid, &mut status, 0);
                }
                panic!("path-allow probe {pid} did not exit");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn macos_launch_closes_fd_above_lowered_soft_limit() {
        const CHILD: &str = "ELASTOS_TEST_HIGH_FD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "provider::os_entry::tests::macos_launch_closes_fd_above_lowered_soft_limit",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .contains("test result: ok. 1 passed;"),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let secret = temp.path().join("outside-key");
        std::fs::write(&secret, b"outside-secret").unwrap();
        let file = std::fs::File::open(secret).unwrap();
        let high = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 128) };
        assert!(high >= 128);
        let high = unsafe { OwnedFd::from_raw_fd(high) };
        assert_eq!(
            unsafe { libc::fcntl(high.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
            0
        );
        let source = temp.path().join("fd_probe.rs");
        let binary = temp.path().join("fd_probe");
        std::fs::write(
            &source,
            r#"
            unsafe extern "C" { fn read(fd: i32, buffer: *mut u8, size: usize) -> isize; }
            fn main() {
                let fd = std::env::args().nth(1).unwrap().parse().unwrap();
                let mut bytes = [0u8; 14];
                let read = unsafe { read(fd, bytes.as_mut_ptr(), bytes.len()) };
                std::process::exit(if read == 14 && &bytes == b"outside-secret" { 0 } else { 1 });
            }
        "#,
        )
        .unwrap();
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let executable = super::super::CheckedExecutable::for_test(&binary);
        let prepared = executable.verify_at_spawn().unwrap();
        let mut command = std::process::Command::new(prepared.exec_path());
        command.arg(high.as_raw_fd().to_string());
        let pipes = stdio();
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        limit.rlim_cur = 64;
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        let launched = macos_launch(command, pipes, prepared, Vec::new(), false).unwrap();
        let status = reap_probe(launched.pid, &launched.from_child);
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 1,
            "outside descriptor reached the helper or the probe failed: {}",
            wait_text(status)
        );
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn custody_provider_binary() -> PathBuf {
        let repo =
            std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."))
                .expect("repo root");
        let binary = repo.join("target/provider-fence-tests/debug/custody-provider");
        if !binary.is_file() {
            panic!(
                "custody-provider is not at {}. Run `just prepare-providers` before these tests. That command builds the helper binaries; the tests do not download crates.",
                binary.display()
            );
        }
        binary
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    fn owner_only(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// The custody probe can open its own state file. It cannot open
    /// `identity/device.key` or write `protected-content/custody-composition.json`.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn custody_provider_cannot_leave_its_root() {
        let temp = tempfile::tempdir().unwrap();
        owner_only(temp.path());
        let data = std::fs::canonicalize(temp.path().join("data")).unwrap_or_else(|_| {
            std::fs::create_dir(temp.path().join("data")).unwrap();
            std::fs::canonicalize(temp.path().join("data")).unwrap()
        });
        owner_only(&data);
        let state = data.join(super::super::CUSTODY_STATE_ROOT_RELATIVE);
        std::fs::create_dir_all(&state).unwrap();
        for path in [
            data.join("protected-content"),
            data.join("protected-content/custody-provider"),
            state.clone(),
        ] {
            owner_only(&path);
        }
        let own = state.join("own.txt");
        std::fs::write(&own, b"own").unwrap();
        let identity = data.join("identity");
        std::fs::create_dir(&identity).unwrap();
        let device_key = identity.join("device.key");
        std::fs::write(&device_key, b"secret").unwrap();
        let composition = data.join("protected-content/custody-composition.json");
        let report_path = state.join("report.txt");
        let source = temp.path().join("custody-probe.rs");
        let binary = temp.path().join("custody-probe");
        let own_lit = format!("{:?}", own.display().to_string());
        let device_lit = format!("{:?}", device_key.display().to_string());
        let composition_lit = format!("{:?}", composition.display().to_string());
        let report_lit = format!("{:?}", report_path.display().to_string());
        let probe = format!(
            "fn main() {{\n    let mut report = String::new();\n    let own = match std::fs::File::open({own_lit}) {{\n        Ok(_) => \"open\".to_string(),\n        Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n    }};\n    let device = match std::fs::File::open({device_lit}) {{\n        Ok(_) => \"open\".to_string(),\n        Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n    }};\n    let device_stat = match std::fs::symlink_metadata({device_lit}) {{\n        Ok(_) => \"stat\".to_string(),\n        Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n    }};\n    let denied = match std::fs::write({composition_lit}, b\"x\") {{\n        Ok(_) => \"ok\".to_string(),\n        Err(err) => err.raw_os_error().unwrap_or(-1).to_string(),\n    }};\n    report.push_str(\"own=\");\n    report.push_str(&own);\n    report.push('\\n');\n    report.push_str(\"device=\");\n    report.push_str(&device);\n    report.push('\\n');\n    report.push_str(\"device_stat=\");\n    report.push_str(&device_stat);\n    report.push('\\n');\n    report.push_str(\"denied=\");\n    report.push_str(&denied);\n    report.push('\\n');\n    if std::fs::write({report_lit}, report).is_err() {{\n        std::process::exit(91);\n    }}\n}}\n",
        );
        std::fs::write(&source, probe).unwrap();
        let compiled = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&binary)
            .arg(&source)
            .status()
            .unwrap_or_else(|err| panic!("rustc: {err}"));
        assert!(compiled.success(), "custody probe did not compile");
        let pipes = stdio();
        let started = start_path_allow(
            "custody-provider",
            &full_grant(),
            &super::super::CheckedExecutable::for_test(&binary),
            &data,
            pipes,
        );
        let launched = started.unwrap_or_else(|err| panic!("custody probe did not start: {err}"));
        let status = reap_probe(launched.pid, &launched.from_child);
        drop(launched);
        let report = std::fs::read_to_string(&report_path).unwrap_or_else(|err| {
            panic!(
                "custody probe wrote no report ({}): {err}",
                wait_text(status)
            )
        });
        let line = |name: &str| {
            report
                .lines()
                .find_map(|entry| entry.strip_prefix(&format!("{name}=")))
                .unwrap_or_else(|| panic!("report missing {name}: {report}"))
                .to_string()
        };
        assert_eq!(line("own"), "open", "{report}");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(line("device"), "13", "{report}");
            assert_eq!(line("device_stat"), "stat", "{report}");
            assert_eq!(line("denied"), "13", "{report}");
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(line("device"), "1", "{report}");
            assert_eq!(line("device_stat"), "1", "{report}");
            assert_eq!(line("denied"), "1", "{report}");
        }
        assert!(
            !composition.exists(),
            "the refused write left {}",
            composition.display()
        );
        assert_eq!(std::fs::read(&device_key).unwrap(), b"secret");
    }

    /// The real custody binary, started by `start_path_allow`.
    ///
    /// Provision, Init, and status all run inside the custody fence.
    /// A missing binary, or a Linux kernel below Landlock ABI 3, panics.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn custody_provider_binary_answers_inside_its_fence() {
        use sha2::{Digest, Sha256};

        #[cfg(target_os = "linux")]
        if let Err(reason) = super::super::landlock_plan::kernel_abi() {
            panic!("custody-provider real-binary proof did not run: {reason}");
        }
        let bin = custody_provider_binary();
        let binary_bytes = std::fs::read(&bin).unwrap();
        eprintln!("custody binary sha256 {:x}", Sha256::digest(&binary_bytes));
        let arch = if cfg!(target_arch = "x86_64") {
            super::super::seccomp_list::AuditArch::X86_64
        } else {
            super::super::seccomp_list::AuditArch::Aarch64
        };
        let admitted = super::super::rights::admit_runtime_grant(
            super::super::rights_table::RuntimeProviderId::Custody,
        );
        let prog = super::super::seccomp_program::program(
            super::super::rights_table::RuntimeProviderId::Custody,
            &admitted,
            arch,
        );
        let mut words = Vec::with_capacity(prog.len() * 16);
        for instruction in &prog {
            for word in instruction {
                words.extend_from_slice(&word.to_le_bytes());
            }
        }
        eprintln!(
            "custody seccomp program sha256 {:x} ({} instructions)",
            Sha256::digest(&words),
            prog.len()
        );
        match super::super::landlock_plan::kernel_abi() {
            Ok(abi) => eprintln!("landlock abi {abi}"),
            Err(_) => eprintln!("macOS, no Landlock"),
        }

        let temp = tempfile::tempdir().unwrap();
        owner_only(temp.path());
        let data = std::fs::canonicalize(temp.path()).unwrap();
        owner_only(&data);
        let parent = data.join("protected-content/custody-provider");
        std::fs::create_dir_all(&parent).unwrap();
        owner_only(&data.join("protected-content"));
        owner_only(&parent);
        let state = parent.join("inactive");
        let identity = data.join("identity");
        std::fs::create_dir(&identity).unwrap();
        let device_key = identity.join("device.key");
        std::fs::write(&device_key, b"device-key-sentinel").unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[0x11; 32]);
        let issuer = format!(
            "0x{}",
            signing
                .verifying_key()
                .to_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        std::fs::create_dir(&state).unwrap();
        owner_only(&state);
        let provisioned = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(super::super::ProviderBridge::spawn_custody_provision(
                &super::super::CheckedExecutable::for_test(&bin),
                &data,
                "inactive",
                &issuer,
                8 * 1024,
                std::time::Duration::from_secs(5),
            ))
            .unwrap_or_else(|err| panic!("fenced provision: {err}"));
        let receipt: serde_json::Value = serde_json::from_slice(&provisioned).unwrap();
        assert_eq!(receipt["status"], "ok", "{receipt}");

        fn write_line(fd: i32, line: &str) {
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            let mut sent = 0;
            while sent < bytes.len() {
                let n =
                    unsafe { libc::write(fd, bytes[sent..].as_ptr().cast(), bytes.len() - sent) };
                assert!(
                    n > 0,
                    "write to custody helper: {}",
                    std::io::Error::last_os_error()
                );
                sent += n as usize;
            }
        }
        fn read_line(fd: i32, pending: &mut Vec<u8>, timeout: std::time::Duration) -> String {
            let start = std::time::Instant::now();
            loop {
                if let Some(at) = pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=at).collect();
                    return String::from_utf8(line).unwrap();
                }
                if start.elapsed() > timeout {
                    panic!(
                        "custody helper sent no line: {}",
                        String::from_utf8_lossy(pending)
                    );
                }
                let mut pollfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let left = timeout
                    .saturating_sub(start.elapsed())
                    .as_millis()
                    .min(1_000) as i32;
                let ready = unsafe { libc::poll(&mut pollfd, 1, left.max(1)) };
                assert!(ready >= 0, "poll: {}", std::io::Error::last_os_error());
                if ready == 0 {
                    continue;
                }
                let mut chunk = [0u8; 4096];
                let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                assert!(n >= 0, "read: {}", std::io::Error::last_os_error());
                if n == 0 {
                    panic!(
                        "custody helper closed stdout: {}",
                        String::from_utf8_lossy(pending)
                    );
                }
                pending.extend_from_slice(&chunk[..n as usize]);
            }
        }
        let pipes = stdio();
        let started = start_path_allow(
            "custody-provider",
            &full_grant(),
            &super::super::CheckedExecutable::for_test(&bin),
            &data,
            pipes,
        );
        let launched =
            started.unwrap_or_else(|err| panic!("custody-provider did not start: {err}"));
        let init = serde_json::json!({
            "op": "init",
            "config": {
                "base_path": state.display().to_string(),
                "allowed_paths": [],
                "read_only": false,
                "encryption_key": ""
            }
        });
        let mut pending = Vec::new();
        let quick = std::time::Duration::from_secs(20);
        write_line(launched.to_child.as_raw_fd(), &init.to_string());
        let init_text = read_line(launched.from_child.as_raw_fd(), &mut pending, quick);
        let inited: serde_json::Value = serde_json::from_str(init_text.trim())
            .unwrap_or_else(|err| panic!("{err} in {init_text}"));
        assert_eq!(inited["status"], "ok", "{inited}");
        assert_eq!(inited["data"]["configured"], true, "{inited}");
        assert!(
            !inited.to_string().contains("device-key-sentinel"),
            "{inited}"
        );
        write_line(launched.to_child.as_raw_fd(), "{\"op\":\"status\"}");
        let status_text = read_line(launched.from_child.as_raw_fd(), &mut pending, quick);
        let status_value: serde_json::Value = serde_json::from_str(status_text.trim())
            .unwrap_or_else(|err| panic!("{err} in {status_text}"));
        assert_eq!(status_value["status"], "ok", "{status_value}");
        assert_eq!(status_value["data"]["configured"], true, "{status_value}");
        assert!(
            !status_value.to_string().contains("device-key-sentinel"),
            "{status_value}"
        );
        write_line(launched.to_child.as_raw_fd(), "{\"op\":\"shutdown\"}");
        let _ = read_line(launched.from_child.as_raw_fd(), &mut pending, quick);
        let exit_status = reap_probe(launched.pid, &launched.from_child);
        drop(launched);
        assert!(
            libc::WIFEXITED(exit_status) && libc::WEXITSTATUS(exit_status) == 0,
            "custody helper {}",
            wait_text(exit_status)
        );
        assert_eq!(std::fs::read(&device_key).unwrap(), b"device-key-sentinel");
    }

    /// The Linux launcher refuses a provisioning child that exits before its
    /// executable check, even with status 0. The hold keeps the parent away
    /// from that check until the child exits or `HOLD_CHECK_LIMIT` passes. The
    /// real custody binary, started with `--launcher-handshake`, waits for the
    /// launcher, so a first provision and an instant re-provision on cached
    /// files are both still running at the check and are accepted. Without the
    /// handshake the child exits inside the hold and the start is refused.
    #[cfg(all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn custody_provision_waits_for_the_launch_check_even_when_its_work_is_instant() {
        if let Err(reason) = super::super::landlock_plan::kernel_abi() {
            panic!("custody-provider real-binary proof did not run: {reason}");
        }
        let bin = custody_provider_binary();
        let temp = tempfile::tempdir().unwrap();
        owner_only(temp.path());
        let data = std::fs::canonicalize(temp.path()).unwrap();
        let parent = data.join("protected-content/custody-provider");
        std::fs::create_dir_all(parent.join("inactive")).unwrap();
        for dir in ["protected-content", "protected-content/custody-provider"] {
            owner_only(&data.join(dir));
        }
        owner_only(&parent.join("inactive"));
        let signing = ed25519_dalek::SigningKey::from_bytes(&[0x12; 32]);
        let issuer: String = signing
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let issuer = format!("0x{issuer}");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut receipts = Vec::new();
        for run in ["first provision", "re-provision on cached files"] {
            super::failure_record::arm_hold_check_until_exit();
            let started = std::time::Instant::now();
            let provisioned = runtime
                .block_on(super::super::ProviderBridge::spawn_custody_provision(
                    &super::super::CheckedExecutable::for_test(&bin),
                    &data,
                    "inactive",
                    &issuer,
                    8 * 1024,
                    std::time::Duration::from_secs(5),
                ))
                .unwrap_or_else(|err| panic!("{run} was refused under the held check: {err}"));
            assert!(
                started.elapsed() >= super::failure_record::HOLD_CHECK_LIMIT,
                "{run}: the provider was not still running when the hold ended"
            );
            let receipt: serde_json::Value = serde_json::from_slice(&provisioned).unwrap();
            assert_eq!(receipt["status"], "ok", "{run}: {receipt}");
            receipts.push(receipt);
        }
        assert_eq!(receipts[0]["data"], receipts[1]["data"]);
    }

    /// A custody root swapped after render and before the re-check is refused.
    #[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
    #[test]
    fn a_custody_root_swapped_between_render_and_sandbox_exec_is_refused_and_starts_nothing() {
        let temp = tempfile::tempdir().unwrap();
        owner_only(temp.path());
        let data = std::fs::canonicalize(temp.path()).unwrap();
        let root = data.join(super::super::CUSTODY_FENCE_ROOT_RELATIVE);
        std::fs::create_dir_all(&root).unwrap();
        for path in [
            data.join("protected-content"),
            data.join("protected-content/custody-provider"),
            root.clone(),
        ] {
            owner_only(&path);
        }
        let marker = data
            .join(super::super::CUSTODY_STATE_ROOT_RELATIVE)
            .join("started");
        let relative = format!("{}/started", super::super::CUSTODY_STATE_ROOT_RELATIVE);
        let source = temp.path().join("probe.rs");
        let mut probe = String::from(
            "use std::io::{BufRead, Write};\nfn main() {\n    let _ = std::fs::write(",
        );
        probe.push_str(&format!("{:?}", relative));
        probe.push_str(
            ", b\"started\");\n    let stdin = std::io::stdin();\n    let mut out = std::io::stdout();\n    for line in stdin.lock().lines() {\n        if line.is_err() { break; }\n        if out.write_all(b\"{\\\"status\\\":\\\"ok\\\"}\\n\").is_err() { break; }\n        let _ = out.flush();\n    }\n}\n",
        );
        std::fs::write(&source, probe).unwrap();
        let binary = temp.path().join("probe");
        let built = std::process::Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let admitted = super::super::rights::admit_runtime_grant(
            super::super::rights_table::RuntimeProviderId::Custody,
        );
        let (confinement, plan) = super::super::path_allow::render_with_plan(
            super::super::rights_table::RuntimeProviderId::Custody,
            &admitted,
            &data,
            &binary,
            5,
        )
        .unwrap_or_else(|err| panic!("render before the swap: {err}"));
        let parked = data.join("parked-root");
        std::fs::rename(&root, &parked).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        owner_only(&root);
        let executable = super::super::CheckedExecutable::for_test(&binary);
        let prepared = prepare_for_test(&executable).expect("custody probe executable");
        let started = super::launch_macos_path_allow(
            &confinement,
            &plan,
            prepared,
            &data,
            stdio(),
            &[],
            false,
        );
        match started {
            Err(error) => {
                assert!(error.contains("Custody"), "{error}");
                assert!(error.contains("changed"), "{error}");
                assert!(
                    !marker.exists(),
                    "a refused start wrote {}",
                    marker.display()
                );
            }
            Ok(launched) => {
                unsafe {
                    libc::kill(launched.pid, libc::SIGKILL);
                    let mut status = 0;
                    libc::waitpid(launched.pid, &mut status, 0);
                }
                panic!("a root swapped before the re-check started a process");
            }
        }
    }
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[path = "worker_tests.rs"]
mod worker_tests;
