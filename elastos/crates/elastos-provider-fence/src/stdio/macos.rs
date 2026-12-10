use super::{Command, Path, CONFINEMENT_REFUSAL};
use std::os::unix::{ffi::OsStrExt, process::CommandExt};

unsafe extern "C" {
    fn sandbox_check(
        pid: libc::pid_t,
        operation: *const libc::c_char,
        filter: libc::c_int,
        ...
    ) -> libc::c_int;
}

const PROFILE: &str = "\
(version 1)
(deny default)
(deny network*)
(allow process-exec (literal (param \"EXECUTABLE\")))
(allow file-read* (literal (param \"EXECUTABLE\")) (subpath \"/usr/lib\") (subpath \"/System/Library\"))
(allow file-read-metadata (literal \"/\") (literal \"/dev/null\"))
(allow sysctl-read)
";

pub(super) fn build(executable: &Path, webspace: Option<&Path>) -> Result<Command, &'static str> {
    let launcher = Path::new("/usr/bin/sandbox-exec");
    // An arbitrary inherited profile is not proof of this role's policy.
    if unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) } != 0
        || unsafe { libc::access(c"/usr/bin/sandbox-exec".as_ptr(), libc::X_OK) } != 0
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    let mut binding = std::ffi::OsString::from("EXECUTABLE=");
    binding.push(executable);
    let mut profile = PROFILE.to_owned();
    if webspace.is_some() {
        profile.push_str("(allow file-read* file-write-data file-write-create file-write-unlink (subpath (param \"WEBSPACE\")))\n");
    }
    let mut command = Command::new(launcher);
    command
        .env_clear()
        .args(["-p", &profile, "-D"])
        .arg(binding);
    if let Some(root) = webspace {
        let mut binding = std::ffi::OsString::from("WEBSPACE=");
        binding.push(root);
        command.arg("-D").arg(binding);
    }
    command.arg(executable);
    let argv_bytes = launcher.as_os_str().as_bytes().len()
        + 1
        + command
            .get_args()
            .map(|arg| arg.as_bytes().len() + 1)
            .sum::<usize>()
        + 7 * std::mem::size_of::<*const libc::c_char>();
    let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
    if arg_max <= 0 || argv_bytes > arg_max as usize / 2 {
        return Err(CONFINEMENT_REFUSAL);
    }

    let mut max_fd: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&max_fd);
    if unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut max_fd as *mut libc::c_int).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || max_fd <= 0
        || len != std::mem::size_of_val(&max_fd)
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    unsafe {
        command.pre_exec(move || {
            for fd in 3..max_fd {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(command)
}
