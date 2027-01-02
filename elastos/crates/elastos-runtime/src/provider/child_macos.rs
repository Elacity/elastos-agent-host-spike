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
    pub(super) pipe: std::sync::Arc<std::sync::Mutex<Option<std::fs::File>>>,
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

const MODEL_TIMING_DIAGNOSTICS: &str = "ELASTOS_MODEL_TIMING_DIAGNOSTICS";

fn model_timing_diagnostics_requested() -> bool {
    std::env::var_os(MODEL_TIMING_DIAGNOSTICS).as_deref() == Some(std::ffi::OsStr::new("1"))
}

fn is_model_provider(spec: &ChildSpec<'_>) -> bool {
    spec.engine.is_none() && spec.model.is_some()
}

fn payload_stderr(timing: bool) -> Stdio {
    if timing {
        Stdio::inherit()
    } else {
        Stdio::null()
    }
}

// The diagnostic is the model provider's clock. An engine, and every other
// confined child, keeps the cleared environment and a null stderr.
fn arm_model_timing(command: &mut Command, model_provider: bool) -> Stdio {
    let timing = model_provider && model_timing_diagnostics_requested();
    if timing {
        command.env(MODEL_TIMING_DIAGNOSTICS, "1");
    }
    payload_stderr(timing)
}

/// macOS puts this name behind the owner's cache folder. It is the one entry an
/// engine's environment can hold, and only when the start has its own folder.
const GRAPHICS_FOLDER: &str = "DIRHELPER_USER_DIR_SUFFIX";

fn apply_payload_timing(command: &mut Command) {
    let timing = model_timing_diagnostics_requested();
    let graphics = std::env::var_os(GRAPHICS_FOLDER);
    command.env_clear();
    if let Some(name) = graphics {
        command.env(GRAPHICS_FOLDER, name);
    }
    if timing {
        command.env(MODEL_TIMING_DIAGNOSTICS, "1");
    }
}

pub(in crate::provider) fn macos_start(spec: ChildSpec<'_>) -> Result<Started, String> {
    let prepared = spec.executable.verify_at_spawn()?;
    let binary = std::fs::canonicalize(prepared.exec_path()).map_err(|error| error.to_string())?;
    let helper_env = spec
        .helper
        .as_ref()
        .map(|helper| helper.env.clone())
        .unwrap_or_default();
    let opened_root;
    let storage = if let Some(helper) = spec.helper.as_ref() {
        helper.confirm_pins()?;
        opened_root = None;
        None
    } else {
        let root = spec
            .root
            .as_ref()
            .ok_or("child start refused: storage root unavailable")?;
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.path)
            .map_err(|error| error.to_string())?;
        let meta = opened.metadata().map_err(|error| error.to_string())?;
        if (meta.dev(), meta.ino()) != (root.dev, root.ino) {
            return Err(
                "child start refused: the reopened storage root is not the checked directory"
                    .into(),
            );
        }
        let storage = std::fs::canonicalize(root.path).map_err(|error| error.to_string())?;
        let current = std::fs::metadata(&storage).map_err(|error| error.to_string())?;
        if (current.dev(), current.ino()) != (meta.dev(), meta.ino()) {
            return Err("child start refused: held storage root path changed".into());
        }
        let parent = storage
            .parent()
            .ok_or("child storage root has no parent")?
            .to_path_buf();
        opened_root = Some(opened);
        Some((storage, parent))
    };
    let profile = if let Some(helper) = spec.helper.as_ref() {
        super::super::helper_plan::seatbelt(helper, &binary)?
    } else {
        match spec.engine {
            Some((authority, inputs, staged, _weight_fd)) => {
                let inputs = super::super::engine_plan::with_copy(
                    inputs,
                    &binary,
                    binary
                        .parent()
                        .ok_or("engine start refused: copy parent unavailable")?,
                    staged,
                )?;
                super::super::engine_plan::render_macos(authority, &inputs, &inputs.weight)?
            }
            None => match spec.model {
                Some(inputs) => inputs.render(&binary)?,
                None => {
                    super::super::macos_profile::render_macos_profile(spec.provider, &spec.admitted)
                }
            },
        }
    };
    let args: Vec<&CStr> = spec.args.iter().map(CString::as_c_str).collect();
    let define_storage;
    let define_refs: &[(&str, &Path)] = if let Some((ref held, ref parent)) = storage {
        define_storage = [
            ("STORAGE_ROOT", held.as_path()),
            ("STORAGE_PARENT", parent.as_path()),
            ("PROVIDER_EXECUTABLE", binary.as_path()),
        ];
        &define_storage
    } else {
        &[]
    };
    let engine = os_entry::macos_sandbox_command(
        Path::new("/usr/bin/sandbox-exec"),
        &profile,
        &binary,
        define_refs,
        None,
        &args,
    )?;
    // Re-exec a checked private copy of the current on-disk Runtime.
    // The streaming hash proves copy integrity, not startup-captured identity.
    let runtime =
        std::fs::canonicalize(std::env::current_exe().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let pin = watcher_pin(&mut std::fs::File::open(&runtime).map_err(|error| error.to_string())?)?;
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
    let timing_stderr = arm_model_timing(&mut command, is_model_provider(&spec));
    if let Some(kept) = spec
        .engine
        .and_then(|(_, inputs, ..)| inputs.graphics.as_ref())
    {
        let name = kept.dir.file_name();
        command.env(
            GRAPHICS_FOLDER,
            name.ok_or("engine start refused: no graphics folder")?,
        );
    }
    let engine_args: Vec<_> = engine.get_args().map(|arg| arg.as_bytes()).collect();
    let (owner_read, owner_write) = pipe()?;
    let (report_read, report_write) = pipe()?;
    let input = high_fd(spec.stdio.stdin.as_raw_fd())?;
    let output = high_fd(spec.stdio.stdout.as_raw_fd())?;
    let report_fd = report_write.as_raw_fd();
    let input_fd = input.as_raw_fd();
    let output_fd = output.as_raw_fd();
    command.env(
        "ELASTOS_CHILD_WATCH",
        serde_json::to_string(&(report_fd, input_fd, output_fd, engine_args, watch_profile))
            .map_err(|error| error.to_string())?,
    );
    if !helper_env.is_empty() {
        let encoded = serde_json::to_string(&helper_env).map_err(|error| error.to_string())?;
        let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
        if arg_max <= 0 || encoded.len() > (arg_max as usize) / 2 {
            return Err("child watcher refused: helper environment exceeds argument limit".into());
        }
        command.env("ELASTOS_CHILD_WATCH_ENV", encoded);
    }
    configure_test_watch(&mut command);
    let limit = i32::try_from(os_entry::macos_maxfilesperproc()?)
        .ok()
        .filter(|limit| *limit > 4)
        .ok_or("child watcher refused: descriptor limit unavailable")?;
    unsafe {
        command.pre_exec(move || {
            // Preserve std's exec-error channel. Normalize the bootstrap
            // descriptors only after the watcher has successfully re-execed.
            for fd in 3..inherited_sweep_limit(limit) {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            for fd in [report_fd, input_fd, output_fd] {
                if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    // A test harness writes its banner on its own stdout. The payload alone
    // owns the protocol pipe, through the descriptor passed above.
    let mut watcher = command
        .stdin(Stdio::from(owner_read))
        .stdout(Stdio::null())
        .stderr(timing_stderr)
        .process_group(0)
        .spawn()
        .map_err(|error| error.to_string())?;
    drop((
        report_write,
        input,
        output,
        spec.stdio.stdin,
        spec.stdio.stdout,
    ));
    let mut owner = OwnerGuard {
        pipe: std::sync::Arc::new(std::sync::Mutex::new(Some(std::fs::File::from(
            owner_write,
        )))),
        child: None,
        _copy: watch_copy,
    };
    let result = (|| {
        let (pid, birth) =
            read_child_report(&mut owner, watcher.id(), report_read, report_wait_ms())?;
        owner
            .pipe
            .lock()
            .map_err(|_| "child watcher refused: owner channel poisoned")?
            .as_mut()
            .ok_or("child watcher refused: owner channel closed")?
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
    drop(opened_root);
    Ok(Started {
        launched: Launched {
            pid,
            to_child: spec.stdio.to_child,
            from_child: spec.stdio.from_child,
            prepared,
            omitted_libraries: Vec::new(),
            stderr: None,
        },
        network: Default::default(),
        owner,
    })
}

// Inspect the fork's stable descriptor table, including descriptors above a
// lowered soft limit. A denied or full snapshot keeps the complete sweep.
fn inherited_sweep_limit(fallback: i32) -> i32 {
    let mut entries = [libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    }; 8192];
    let capacity = std::mem::size_of_val(&entries) as i32;
    let bytes = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            entries.as_mut_ptr().cast(),
            capacity,
        )
    };
    if bytes <= 0
        || bytes >= capacity
        || !(bytes as usize).is_multiple_of(std::mem::size_of::<libc::proc_fdinfo>())
    {
        return fallback;
    }
    entries[..bytes as usize / std::mem::size_of::<libc::proc_fdinfo>()]
        .iter()
        .map(|entry| entry.proc_fd.saturating_add(1))
        .max()
        .unwrap_or(fallback)
}

fn watcher_pin(reader: &mut impl Read) -> Result<String, String> {
    let digest =
        super::super::checked_executable::digest_of(reader).map_err(|error| error.to_string())?;
    Ok(format!("sha256:{}", hex::encode(digest)))
}
#[cfg(not(test))]
fn server_test_harness() -> bool {
    std::env::current_exe().is_ok_and(|path| server_test_harness_path(&path))
}
fn server_test_harness_path(path: &Path) -> bool {
    // Cargo replaces main in the CLI tests too. Only match its hashed test
    // executable, since other installed programs also use the elastos- prefix.
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    cfg!(feature = "test-hooks")
        && (name.starts_with("elastos_server-")
            || name.strip_prefix("elastos-").is_some_and(|hash| {
                hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            }))
}

#[cfg(test)]
mod r24_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    #[test]
    fn r24_server_prefix_only_selects_watcher_fixture_with_test_hooks() {
        assert_eq!(
            server_test_harness_path(Path::new("elastos_server-fake")),
            cfg!(feature = "test-hooks")
        );
        assert_eq!(
            server_test_harness_path(Path::new("deps/elastos-0123456789abcdef")),
            cfg!(feature = "test-hooks")
        );
        assert!(!server_test_harness_path(Path::new("elastos")));
        assert!(!server_test_harness_path(Path::new("elastos-provider")));
        for name in [
            "elastos-",
            "elastos-foo",
            "ELASTOS-904b4fcf976f3d08",
            "elastos_server",
        ] {
            assert!(!server_test_harness_path(Path::new(name)), "{name}");
        }
    }
    #[test]
    fn helper_watch_env_refuses_non_unicode() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let error = helper_watch_env(Err(std::env::VarError::NotUnicode(OsString::from_vec(
            vec![0xff],
        ))))
        .unwrap_err();
        assert_eq!(
            error,
            "child watcher refused: helper environment is not unicode"
        );
        assert!(helper_watch_env(Err(std::env::VarError::NotPresent))
            .unwrap()
            .is_empty());
        assert_eq!(
            helper_watch_env(Ok("[[\"HELPER_PROBE\",\"ok\"]]".into())).unwrap(),
            vec![("HELPER_PROBE".into(), "ok".into())]
        );
    }
    #[test]
    fn r25_descriptor_sweep_keeps_open_fds_above_lowered_soft_limit() {
        let file = std::fs::File::open("/dev/null").unwrap();
        let high = high_fd(file.as_raw_fd()).unwrap();
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            let mut limits = std::mem::MaybeUninit::<libc::rlimit>::uninit();
            let mut passed = false;
            if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limits.as_mut_ptr()) } == 0 {
                let mut limits = unsafe { limits.assume_init() };
                limits.rlim_cur = 4;
                if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limits) } == 0 {
                    let bound = inherited_sweep_limit(i32::MAX);
                    passed = bound > high.as_raw_fd() && bound < i32::MAX;
                }
            }
            unsafe {
                libc::_exit(if passed { 0 } else { 1 });
            }
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(status, 0);
    }
    #[test]
    fn r24_watcher_pin_hashes_with_bounded_reads() {
        struct Image {
            remaining: usize,
            reads: usize,
        }
        impl Read for Image {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                assert!(bytes.len() <= 64 * 1024, "watcher image must stream");
                let count = bytes.len().min(self.remaining);
                bytes[..count].fill(0);
                self.remaining -= count;
                self.reads += 1;
                Ok(count)
            }
        }
        let mut image = Image {
            remaining: 1024 * 1024,
            reads: 0,
        };
        assert_eq!(
            watcher_pin(&mut image).unwrap(),
            format!(
                "sha256:{}",
                hex::encode(Sha256::digest(vec![0; 1024 * 1024]))
            )
        );
        assert!(image.reads > 1);
    }
}

#[cfg(test)]
fn report_wait_ms() -> i32 {
    if TEST_REPORT.with(|report| report.get() == Some("timeout")) {
        1_000
    } else {
        30_000
    }
}
#[cfg(not(test))]
fn report_wait_ms() -> i32 {
    if server_test_harness() {
        30_000
    } else {
        5_000
    }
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
        // Keep the harness's per-test prefix out of payload protocol lines.
        "--quiet",
        "--nocapture",
    ]);
}
#[cfg(not(test))]
fn configure_test_watch(command: &mut Command) {
    // The server unit-test harness re-execs itself. Its fixture enters the
    // watcher. The installed binary enters through main and keeps its argv.
    if server_test_harness() {
        let fixture = "test_support::watch_reexec_fixture";
        command.args(["--exact", fixture, "--quiet", "--nocapture"]);
    }
}

#[cfg(test)]
pub(super) fn test_report() {
    let (report, _, _, _, _): (i32, i32, i32, Vec<Vec<u8>>, String) =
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

fn helper_watch_env(
    value: Result<String, std::env::VarError>,
) -> Result<Vec<(String, String)>, String> {
    match value {
        Ok(raw) => serde_json::from_str(&raw).map_err(|error| error.to_string()),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("child watcher refused: helper environment is not unicode".into())
        }
    }
}

pub(super) fn watch() -> Result<(), String> {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    let watch = std::env::var("ELASTOS_CHILD_WATCH").map_err(|error| error.to_string())?;
    let helper_env = helper_watch_env(std::env::var("ELASTOS_CHILD_WATCH_ENV"))?;
    let (report, input, output, args, profile): (i32, i32, i32, Vec<Vec<u8>>, String) =
        serde_json::from_str(&watch).map_err(|error| error.to_string())?;
    if report < 5
        || input < 5
        || output < 5
        || report == input
        || report == output
        || input == output
    {
        return Err("child watcher refused: invalid bootstrap descriptors".into());
    }
    if unsafe { libc::dup2(report, 3) } < 0 || unsafe { libc::dup2(input, 4) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    unsafe {
        libc::close(report);
        libc::close(input);
    }
    command.args(args.iter().map(|arg| std::ffi::OsStr::from_bytes(arg)));
    apply_payload_timing(&mut command);
    for (key, value) in &helper_env {
        command.env(key, value);
    }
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
            if libc::dup2(4, 0) < 0 || libc::dup2(output, 1) < 0 {
                libc::_exit(127);
            }
            for fd in 3..inherited_sweep_limit(limit) {
                libc::close(fd);
            }
        }
        let core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::chdir(c"/".as_ptr()) } != 0
            || unsafe { libc::setrlimit(libc::RLIMIT_CORE, &core) } != 0
        {
            unsafe {
                libc::_exit(127);
            }
        }
        let _ = command.exec();
        unsafe {
            libc::_exit(127);
        }
    }
    drop(gate_read);
    unsafe {
        libc::close(output);
    }
    let mut gate = std::fs::File::from(gate_write);
    let outcome = (|| {
        // Listens from before the first wait, so no end is missed.
        let mut ends = elastos_provider_fence::ChildAndOwner::watch(pid, 0)
            .map_err(|error| error.to_string())?;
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
            if ends.child_ended().map_err(|error| error.to_string())? {
                let mut status = 0;
                if unsafe { libc::waitpid(pid, &mut status, 0) } != pid {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                let code = if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                };
                std::process::exit(code);
            }
            match std::io::stdin().read(&mut byte) {
                Ok(0) => return Ok(()),
                Err(error) if error.kind() != std::io::ErrorKind::Interrupted => {
                    return Err(error.to_string());
                }
                _ => {}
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
    use elastos_common::test_process::TestCommand as _;

    #[test]
    fn r9_symlinked_runtime_completes_checked_engine_start_stop_restart() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("elastos-link");
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &link).unwrap();
        let output = Command::new(&link)
            .args([
                "--exact",
                "provider::engine_owner::tests::s3_j_owned_generation_stop_and_restart",
                "--nocapture",
            ])
            .test_output()
            .unwrap();
        assert!(
            output.status.success(),
            "symlinked Runtime failed its checked launch journey: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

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
                .test_output()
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
            pipe: std::sync::Arc::new(std::sync::Mutex::new(Some(std::fs::File::from(
                owner_write,
            )))),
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
            pipe: std::sync::Arc::new(std::sync::Mutex::new(Some(std::fs::File::from(
                owner_write,
            )))),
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

    /// The wait has no time limit, so an end that comes before it must be seen
    /// by it: the payload's exit, and the owner's.
    #[test]
    fn an_end_before_the_wait_is_seen_by_the_wait() {
        let end = |owner: i32, pid: u32| {
            let (told, seen) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let ends = elastos_provider_fence::ChildAndOwner::watch(pid as i32, owner);
                let _ = told.send(ends.and_then(|mut ends| ends.child_ended()).ok());
            });
            seen.recv_timeout(Duration::from_secs(30))
        };
        let (owner_read, owner_write) = pipe().unwrap();
        let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // Wait for the exit and leave the payload for its one reap.
        let options = libc::WEXITED | libc::WNOWAIT;
        let left = unsafe { libc::waitid(libc::P_PID, ended.id(), info.as_mut_ptr(), options) };
        assert_eq!(left, 0);
        let exit = end(owner_read.as_raw_fd(), ended.id());
        assert!(ended.wait().unwrap().success());
        assert_eq!(exit, Ok(Some(true)));

        let mut alive = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        drop(owner_write);
        let owner = end(owner_read.as_raw_fd(), alive.id());
        alive.kill().unwrap();
        alive.wait().unwrap();
        assert_eq!(owner, Ok(Some(false)));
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
        let nested = spec.root.as_ref().unwrap().path.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let meta = nested.metadata().unwrap();
        spec.root = Some(os_entry::CheckedDirectory {
            path: &nested,
            dev: meta.dev(),
            ino: meta.ino(),
        });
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
        let sink = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .unwrap();
        let output = high_fd(sink.as_raw_fd()).unwrap();
        let output_fd = output.as_raw_fd();
        command.env(
            "ELASTOS_CHILD_WATCH",
            serde_json::to_string(&(report, input, output_fd, args, "(invalid-watcher-profile)"))
                .unwrap(),
        );
        unsafe {
            command.pre_exec(move || {
                for fd in [report, input, output_fd] {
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
        drop((report_write, input_read, input_write, output));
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
        let end = std::time::Instant::now() + elastos_common::test_process::LIMIT;
        let (reported, status) = loop {
            assert!(std::time::Instant::now() < end, "watcher report timed out");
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
        let status = status.unwrap_or_else(|| {
            let left = end.saturating_duration_since(std::time::Instant::now());
            elastos_common::test_process::finish_within(&mut watcher.0, None, left)
                .unwrap()
                .status
        });
        assert!(!status.success());
        assert_eq!(reported, 0, "failed fence reported a runnable child");
        assert!(!marker.exists(), "failed fence released the child gate");
    }

    const TIMING_PROBE_C: &str = r#"
#include <errno.h>
#include <fcntl.h>
#include <libproc.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
extern char **environ;
int main(int argc, char **argv) {
    // Only the test parent runs this mode. The payload can write its inherited
    // log but Seatbelt restricts metadata reads on files outside its storage.
    if (argc == 3 && strcmp(argv[1], "--stderr-of") == 0) {
        struct vnode_fdinfo info;
        if (proc_pidfdinfo(atoi(argv[2]), STDERR_FILENO, PROC_PIDFDVNODEINFO,
                           &info, sizeof info) != sizeof info) {
            perror("probe stderr identity");
            return 2;
        }
        printf("STDERR dev=%d ino=%llu\n", (dev_t)info.pvi.vi_stat.vst_dev,
               (unsigned long long)info.pvi.vi_stat.vst_ino);
        return 0;
    }
    // Hold the actual payload open for the descriptor check on both launches.
    char start;
    if (write(1, "ready\n", 6) != 6 || read(0, &start, 1) != 1 || start != '1') return 3;
    if (argc == 2) {
        // Both profiles must refuse the fixture file outside provider storage.
        if (open(argv[1], O_RDONLY) >= 0 || errno != EPERM) return 4;
        const char sentinel[] = "timing-probe\n";
        if (write(2, sentinel, sizeof sentinel - 1) != sizeof sentinel - 1) return 5;
    }
    const char *value = getenv("ELASTOS_MODEL_TIMING_DIAGNOSTICS");
    int count = 0;
    char **entry = environ;
    if (entry != 0) {
        while (*entry != 0) {
            count += 1;
            entry += 1;
        }
    }
    printf("probe var=%s count=%d\n", value != 0 ? value : "-", count);
    entry = environ;
    if (entry != 0) {
        while (*entry != 0) {
            printf("probe-env %s\n", *entry);
            entry += 1;
        }
    }
    fflush(stdout);
    return 0;
}
"#;

    enum PayloadKind {
        Model,
        Engine,
        Both,
        Other,
    }

    fn payload_flags() -> (bool, bool, bool, bool) {
        let fixture = super::super::tests::Fixture::new();
        let inputs = super::super::super::model_plan::ModelInputs {
            roots: [
                (std::path::PathBuf::from("/model-root"), 1, 1),
                (std::path::PathBuf::from("/model-journal"), 1, 2),
            ],
            sockets: Vec::new(),
            own_network: true,
        };
        let authority = super::super::super::engine_owner::tests::authority();
        let engine_inputs = super::super::super::engine_plan::EngineInputs {
            copy: std::path::PathBuf::from("/engine-copy"),
            lib_dir: std::path::PathBuf::from("/engine-lib"),
            weight: std::path::PathBuf::from("/engine-weight"),
            bind_dir: std::path::PathBuf::from("/engine-bind"),
            netns: Default::default(),
            graphics: None,
        };
        let staged = super::super::super::engine_plan::StagedLibraries {
            files: Vec::new(),
            entries: Vec::new(),
        };
        let weight = std::fs::File::open("/dev/null").unwrap();
        let flag = |kind: PayloadKind| {
            let mut spec = fixture.spec();
            match kind {
                PayloadKind::Model => spec.model = Some(&inputs),
                PayloadKind::Engine => {
                    spec.engine = Some((
                        &authority,
                        &engine_inputs,
                        &staged,
                        std::os::fd::AsFd::as_fd(&weight),
                    ));
                }
                PayloadKind::Both => {
                    spec.model = Some(&inputs);
                    spec.engine = Some((
                        &authority,
                        &engine_inputs,
                        &staged,
                        std::os::fd::AsFd::as_fd(&weight),
                    ));
                }
                PayloadKind::Other => {}
            }
            is_model_provider(&spec)
        };
        (
            flag(PayloadKind::Model),
            flag(PayloadKind::Engine),
            flag(PayloadKind::Both),
            flag(PayloadKind::Other),
        )
    }

    fn macos_start_wires_model_timing() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/provider/child_macos.rs"
        ))
        .unwrap();
        let start = source
            .find("pub(in crate::provider) fn macos_start")
            .unwrap();
        let end = source.find("fn inherited_sweep_limit").unwrap();
        let body: String = source[start..end]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let clear = body.find("command.env_clear();").unwrap();
        let arm = body
            .find("arm_model_timing(&mutcommand,is_model_provider(&spec))")
            .unwrap();
        assert!(clear < arm);
        assert!(body.contains(".stderr(timing_stderr)"));
        let watch = source.find("pub(super) fn watch()").unwrap();
        let (watch_body, _) = source[watch..].split_once("#[cfg(test)]").unwrap();
        let watched: String = watch_body
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(watched.contains("apply_payload_timing(&mutcommand)"));
    }

    fn identity(fd: i32) -> (i64, u64) {
        let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
        assert_eq!(unsafe { libc::fstat(fd, info.as_mut_ptr()) }, 0);
        let info = unsafe { info.assume_init() };
        (info.st_dev as i64, info.st_ino)
    }

    fn read_fd(fd: i32, deadline: std::time::Instant, one_line: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        while std::time::Instant::now() < deadline && out.len() < 65_536 {
            if one_line && out.contains(&b'\n') {
                break;
            }
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let left = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as i32;
            let ready = unsafe { libc::poll(&mut poll, 1, left.max(1)) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "{error}");
                continue;
            }
            if ready == 0 {
                break;
            }
            let count = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if count < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if count == 0 {
                break;
            }
            out.extend_from_slice(&buf[..count as usize]);
        }
        out
    }

    fn probe_output(
        probe: &Path,
        pid: i32,
        input: OwnedFd,
        output: OwnedFd,
        deadline: Instant,
    ) -> Vec<u8> {
        assert_eq!(read_fd(output.as_raw_fd(), deadline, true), b"ready\n");
        let observed = Command::new(probe)
            .arg("--stderr-of")
            .arg(pid.to_string())
            .test_output()
            .unwrap();
        assert!(
            observed.status.success(),
            "probe {pid}: {}",
            String::from_utf8_lossy(&observed.stderr)
        );
        std::fs::File::from(input).write_all(b"1").unwrap();
        let mut text = observed.stdout;
        text.extend(read_fd(output.as_raw_fd(), deadline, false));
        text
    }

    fn watcher_control(model_provider: bool, probe: &Path, profile: &str) -> String {
        let (report_read, report_write) = pipe().unwrap();
        let (output_read, output_write) = pipe().unwrap();
        let (input, input_write) = pipe().unwrap();
        let report = report_write.as_raw_fd();
        let input_fd = input.as_raw_fd();
        let output = output_write.as_raw_fd();
        let args: Vec<Vec<u8>> = ["-p", profile]
            .into_iter()
            .map(|arg| arg.as_bytes().to_vec())
            .chain(std::iter::once(probe.as_os_str().as_bytes().to_vec()))
            .collect();
        let watch_profile = super::super::super::macos_profile::render_watch_profile(
            &std::env::current_exe().unwrap(),
        )
        .unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        let stderr = arm_model_timing(&mut command, model_provider);
        command.env(
            "ELASTOS_CHILD_WATCH",
            serde_json::to_string(&(report, input_fd, output, args, watch_profile)).unwrap(),
        );
        configure_test_watch(&mut command);
        unsafe {
            command.pre_exec(move || {
                for fd in [report, input_fd, output] {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        struct Running {
            child: std::process::Child,
            armed: bool,
        }
        impl Drop for Running {
            fn drop(&mut self) {
                if self.armed {
                    unsafe {
                        libc::killpg(self.child.id() as i32, libc::SIGKILL);
                    }
                    let _ = self.child.wait();
                }
            }
        }
        let mut watcher = Running {
            child: command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(stderr)
                .process_group(0)
                .spawn()
                .unwrap(),
            armed: true,
        };
        drop((report_write, output_write, input));
        let report = read_fd(
            report_read.as_raw_fd(),
            std::time::Instant::now() + std::time::Duration::from_secs(30),
            true,
        );
        if let Err(error) = watcher.child.stdin.as_mut().unwrap().write_all(b"1") {
            let status = watcher.child.try_wait().unwrap();
            watcher.armed = status.is_none();
            panic!(
                "gate write {error}; status {status:?}\nreport {}",
                String::from_utf8_lossy(&report)
            );
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let (pid, _) = std::str::from_utf8(&report)
            .unwrap()
            .split_once(' ')
            .unwrap();
        let output = probe_output(
            probe,
            pid.parse().unwrap(),
            input_write,
            output_read,
            deadline,
        );
        let status = loop {
            if let Some(status) = watcher.child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "watcher hung\nreport {}\n{}",
                    String::from_utf8_lossy(&report),
                    String::from_utf8_lossy(&output)
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        watcher.armed = false;
        assert!(
            status.success(),
            "watcher {status}\nreport {}\n{}",
            String::from_utf8_lossy(&report),
            String::from_utf8_lossy(&output)
        );
        String::from_utf8_lossy(&output).into_owned()
    }

    #[tokio::test]
    async fn timing_runtime_fixture() {
        let Some(probe) = std::env::var_os("ELASTOS_TIMING_PROBE") else {
            return;
        };
        if std::env::var_os("ELASTOS_TIMING_RUNTIME_FIXTURE").is_none() {
            return;
        }
        let model_provider = std::env::var_os("ELASTOS_TIMING_MODEL_PROVIDER").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        let (parent_dev, parent_ino) = identity(2);
        let null = std::fs::File::open("/dev/null").unwrap();
        let (null_dev, null_ino) = identity(null.as_raw_fd());
        let fixture = super::super::tests::Fixture::new();
        let mut spec = fixture.spec();
        let base = spec.root.as_ref().unwrap().path.parent().unwrap();
        let config = super::super::super::bridge::ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"journal_dir": base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        let inputs = super::super::super::model_plan::ModelInputs::new(&config, vec![]).unwrap();
        if model_provider {
            spec.model = Some(&inputs);
            spec.root = Some(inputs.root());
            spec.provider = RuntimeProviderId::Model;
            spec.admitted = super::super::super::rights::admit_runtime_grant(spec.provider);
        }
        let probe = std::fs::canonicalize(probe).unwrap();
        let pin = watcher_pin(&mut std::fs::File::open(&probe).unwrap()).unwrap();
        spec.executable = CheckedExecutable::pinned(&probe, &pin)
            .unwrap()
            .with_home_data_dir(base);
        let outside = base.join("outside");
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        spec.args = vec![CString::new(outside.as_os_str().as_bytes()).unwrap()];
        let Started {
            launched, owner, ..
        } = macos_start(spec).unwrap();
        let pid = owner.child.unwrap().0.get();
        let mut watcher =
            ForkChild::start_with_guard(launched.pid, (launched.prepared, owner)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let output = probe_output(
            &probe,
            pid,
            launched.to_child,
            launched.from_child,
            deadline,
        );
        let status = tokio::time::timeout_at(deadline.into(), watcher.status_mut())
            .await
            .unwrap()
            .unwrap();
        watcher.mark_reaped();
        assert_eq!(status, 0, "probe wait status");
        let text = String::from_utf8(output).unwrap();
        let profile = inputs.render(&probe).unwrap();
        assert_eq!(text, watcher_control(model_provider, &probe, &profile));
        println!("PARENT dev={parent_dev} ino={parent_ino}");
        println!("NULL dev={null_dev} ino={null_ino}");
        print!("{text}");
    }

    fn field<'a>(line: &'a str, key: &str) -> &'a str {
        let prefix = format!("{key}=");
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("missing {key} in {line}"))
    }

    fn run_timing_case(value: Option<&str>, model_provider: bool, probe: &Path) -> String {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "provider::child::macos::tests::timing_runtime_fixture",
            "--nocapture",
            "--quiet",
        ]);
        command.env("ELASTOS_TIMING_RUNTIME_FIXTURE", "1");
        command.env("ELASTOS_TIMING_PROBE", probe);
        command.env(
            "ELASTOS_TIMING_MODEL_PROVIDER",
            if model_provider { "1" } else { "0" },
        );
        match value {
            Some(value) => {
                command.env(MODEL_TIMING_DIAGNOSTICS, value);
            }
            None => {
                command.env_remove(MODEL_TIMING_DIAGNOSTICS);
            }
        }
        let log = tempfile::NamedTempFile::new().unwrap();
        command.stderr(log.reopen().unwrap());
        command.stdin(std::process::Stdio::null());
        command.stdout(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        let output = elastos_common::test_process::finish(&mut child, None).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = std::fs::read_to_string(log.path()).unwrap();
        assert!(
            output.status.success(),
            "timing fixture failed\n{stdout}\n{stderr}"
        );
        let sentinels = stderr
            .lines()
            .filter(|line| *line == "timing-probe")
            .count();
        assert_eq!(
            sentinels,
            usize::from(model_provider && value == Some("1")),
            "{stderr}"
        );
        stdout.into_owned()
    }

    fn line_starting<'a>(text: &'a str, prefix: &str) -> &'a str {
        text.lines()
            .find(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("missing {prefix} in {text}"))
    }

    #[test]
    fn model_provider_payload_keeps_timing_diagnostics_and_inherited_stderr_only_when_set() {
        macos_start_wires_model_timing();
        let (model, engine, both, other) = payload_flags();
        assert!(model);
        assert!(!engine);
        assert!(!both);
        assert!(!other);
        let temp = elastos_common::ProgramDir::new().unwrap();
        let source = temp.path().join("timing-probe.c");
        let probe = temp.path().join("timing-probe");
        std::fs::write(&source, TIMING_PROBE_C).unwrap();
        let compiled = Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .test_output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let expect = |value: Option<&str>, model_provider: bool, timing: bool| {
            let text = run_timing_case(value, model_provider, &probe);
            let probe_line = line_starting(&text, "probe ");
            let stderr = line_starting(&text, "STDERR ");
            let parent = line_starting(&text, "PARENT ");
            let null = line_starting(&text, "NULL ");
            assert_eq!(field(probe_line, "var") == "1", timing, "{text}");
            assert_eq!(
                field(probe_line, "count"),
                if timing { "1" } else { "0" },
                "{text}"
            );
            let probe_id = (
                field(stderr, "dev").parse::<i64>().unwrap(),
                field(stderr, "ino").parse::<u64>().unwrap(),
            );
            let parent_id = (
                field(parent, "dev").parse::<i64>().unwrap(),
                field(parent, "ino").parse::<u64>().unwrap(),
            );
            let null_id = (
                field(null, "dev").parse::<i64>().unwrap(),
                field(null, "ino").parse::<u64>().unwrap(),
            );
            assert_ne!(
                parent_id, null_id,
                "the runtime stderr is /dev/null\n{text}"
            );
            if timing {
                assert_eq!(probe_id, parent_id, "{text}");
            } else {
                assert_eq!(probe_id, null_id, "{text}");
            }
        };
        expect(Some("1"), model, true);
        expect(Some("1"), engine, false);
        expect(None, model, false);
        expect(Some("0"), model, false);
    }
}
