use super::{prepare_storage, Command, Path, CONFINEMENT_REFUSAL};
use std::os::{
    fd::{AsRawFd, FromRawFd, OwnedFd},
    unix::{ffi::OsStrExt, process::CommandExt},
};

const EXECUTE: u64 = 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const ABI3_ACCESS: u64 = (1 << 15) - 1;

#[repr(C, packed)]
struct PathRule {
    access: u64,
    fd: libc::c_int,
}

fn add_rule(ruleset: &OwnedFd, path: &Path, access: u64) -> std::io::Result<()> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let fd = unsafe { libc::open(name.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    add_fd_rule(ruleset, fd.as_raw_fd(), access)
}

fn add_fd_rule(ruleset: &OwnedFd, fd: libc::c_int, access: u64) -> std::io::Result<()> {
    let rule = PathRule { access, fd };
    if unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset.as_raw_fd(),
            1,
            &rule,
            0,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn ruleset(executable: &Path) -> std::io::Result<OwnedFd> {
    let abi = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1) };
    if abi < 3 {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported));
    }
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &ABI3_ACCESS,
            std::mem::size_of::<u64>(),
            0,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let set = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    add_rule(&set, executable, EXECUTE | READ_FILE)?;
    // Shared objects need read access for mmap. Landlock EXECUTE is for
    // exec opens, so only the checked executable and ELF interpreters get it.
    for dir in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
        match add_rule(&set, Path::new(dir), READ_FILE | READ_DIR) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    #[cfg(target_arch = "x86_64")]
    let loaders = ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-musl-x86_64.so.1"];
    #[cfg(target_arch = "aarch64")]
    let loaders = ["/lib/ld-linux-aarch64.so.1", "/lib/ld-musl-aarch64.so.1"];
    for loader in loaders {
        match add_rule(&set, Path::new(loader), EXECUTE | READ_FILE) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(set)
}

fn filter(webspace: bool) -> Vec<libc::sock_filter> {
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let deny = bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EACCES as u32);
    let allow = bpf(6, 0, 0, libc::SECCOMP_RET_ALLOW);
    let mut program = vec![
        bpf(0x20, 0, 0, 4),
        bpf(0x15, 1, 0, ARCH),
        deny,
        bpf(0x20, 0, 0, 0),
    ];
    let calls = [
        libc::SYS_read,
        libc::SYS_readv,
        libc::SYS_write,
        libc::SYS_writev,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_openat,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_pread64,
        libc::SYS_readlinkat,
        libc::SYS_lseek,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_brk,
        libc::SYS_futex,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_getrandom,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_getuid,
        libc::SYS_geteuid,
        libc::SYS_getgid,
        libc::SYS_getegid,
        libc::SYS_sched_getaffinity,
        libc::SYS_clock_gettime,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_ppoll,
        libc::SYS_execve,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];
    #[cfg(target_arch = "x86_64")]
    let calls = calls.into_iter().chain([
        libc::SYS_arch_prctl,
        libc::SYS_open,
        libc::SYS_readlink,
        libc::SYS_poll,
    ]);
    for call in calls {
        program.extend([bpf(0x15, 0, 1, call as u32), allow]);
    }
    if webspace {
        // create_dir_all needs EEXIST for the preflighted root. Landlock
        // still handles and denies MAKE_DIR for paths that do not exist.
        let calls = [
            libc::SYS_renameat,
            libc::SYS_renameat2,
            libc::SYS_unlinkat,
            libc::SYS_mkdirat,
        ];
        #[cfg(target_arch = "x86_64")]
        let calls = calls.into_iter().chain([
            libc::SYS_rename,
            libc::SYS_unlink,
            libc::SYS_mkdir,
            libc::SYS_stat,
            libc::SYS_lstat,
        ]);
        for call in calls {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    // Descriptor inspection suffices for stdio startup.
    program.extend([
        bpf(0x15, 0, 5, libc::SYS_fcntl as u32),
        bpf(0x20, 0, 0, 24),
        bpf(0x15, 2, 0, libc::F_GETFD as u32),
        bpf(0x15, 1, 0, libc::F_GETFL as u32),
        deny,
        allow,
    ]);
    // Permit reading limits only. The provider cannot change another process's
    // resource limits, even when it runs under the same uid.
    program.extend([
        bpf(0x15, 0, 5, libc::SYS_prlimit64 as u32),
        bpf(0x20, 0, 0, 32),
        bpf(0x15, 0, 3, 0),
        bpf(0x20, 0, 0, 36),
        bpf(0x15, 0, 1, 0),
        allow,
    ]);
    program.push(deny);
    program
}

pub(super) fn build(executable: &Path, home: Option<&Path>) -> Result<Command, &'static str> {
    let (set, webspace) = prepare_storage(home, || {
        ruleset(executable).map_err(|_| CONFINEMENT_REFUSAL)
    })?;
    if let Some(root) = &webspace {
        const WRITE_FILE: u64 = 1 << 1;
        const REMOVE_FILE: u64 = 1 << 5;
        const MAKE_REG: u64 = 1 << 8;
        const TRUNCATE: u64 = 1 << 14;
        add_fd_rule(
            &set,
            root.directory.as_raw_fd(),
            READ_FILE | READ_DIR | WRITE_FILE | REMOVE_FILE | MAKE_REG | TRUNCATE,
        )
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    }
    let filters = filter(webspace.is_some());
    let mut command = Command::new(executable);
    command.env_clear();
    // Install only after stdio is mapped. CLOEXEC preserves Rust's private
    // error pipe until exec; a failed install cannot turn into a live provider.
    unsafe {
        command.pre_exec(move || {
            let program = libc::sock_fprog {
                len: filters.len() as u16,
                filter: filters.as_ptr().cast_mut(),
            };
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) < 0
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                || libc::syscall(libc::SYS_landlock_restrict_self, set.as_raw_fd(), 0) < 0
                || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command)
}
