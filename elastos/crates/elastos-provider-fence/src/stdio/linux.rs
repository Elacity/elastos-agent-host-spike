use super::{materialize, prepare_storage, Command, Network, Path, Role, CONFINEMENT_REFUSAL};
use std::os::{
    fd::{AsRawFd, FromRawFd, OwnedFd},
    unix::{ffi::OsStrExt, process::CommandExt},
};

const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const REMOVE_DIR: u64 = 1 << 4;
const REMOVE_FILE: u64 = 1 << 5;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_REG: u64 = 1 << 8;
const MAKE_SOCK: u64 = 1 << 11;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const ABI3_ACCESS: u64 = (1 << 15) - 1;
const DIR_WRITE: u64 = READ_FILE
    | READ_DIR
    | WRITE_FILE
    | REMOVE_FILE
    | REMOVE_DIR
    | MAKE_DIR
    | MAKE_REG
    | MAKE_SOCK
    | TRUNCATE
    | REFER;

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

fn filter(writes: bool, role: &Role) -> Vec<libc::sock_filter> {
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
    if writes {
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
    if role.children {
        let mut calls = vec![
            libc::SYS_clone,
            libc::SYS_vfork,
            libc::SYS_wait4,
            libc::SYS_waitid,
        ];
        #[cfg(target_arch = "x86_64")]
        calls.push(libc::SYS_fork);
        for call in calls {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    let domains = socket_domains(role);
    if !domains.is_empty() {
        let mut calls = vec![
            libc::SYS_connect,
            libc::SYS_sendto,
            libc::SYS_recvfrom,
            libc::SYS_sendmsg,
            libc::SYS_recvmsg,
            libc::SYS_getsockname,
            libc::SYS_getpeername,
            libc::SYS_shutdown,
            libc::SYS_setsockopt,
            libc::SYS_getsockopt,
        ];
        // Loopback HTTP connects. It does not listen. Classic BPF still
        // cannot see the destination address, so other hosts stay possible
        // on Linux until a later network ABI.
        if role.network != Network::Loopback {
            calls.extend([
                libc::SYS_bind,
                libc::SYS_listen,
                libc::SYS_accept,
                libc::SYS_accept4,
            ]);
        }
        for call in calls {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
        for call in [libc::SYS_sendmmsg, libc::SYS_recvmmsg] {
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
    push_socket_domain(&mut program, &domains, deny, allow);
    program.push(deny);
    program
}

fn socket_domains(role: &Role) -> Vec<i32> {
    let mut domains = Vec::new();
    if !role.sockets.is_empty() {
        domains.push(libc::AF_UNIX);
    }
    if role.network != Network::None {
        domains.push(libc::AF_INET);
        domains.push(libc::AF_INET6);
    }
    domains
}

/// `socket` is allowed only for the role's address families. A non-socket
/// syscall falls through to the instruction after this block.
fn push_socket_domain(
    program: &mut Vec<libc::sock_filter>,
    domains: &[i32],
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    if domains.is_empty() {
        return;
    }
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let count = domains.len();
    // A jump that does not fit stays out of the program, so `socket` hits the
    // final deny. The three address families this crate names always fit.
    let Ok(skip) = u8::try_from(count + 3) else {
        return;
    };
    let mut block = vec![
        bpf(0x15, 0, skip, libc::SYS_socket as u32),
        bpf(0x20, 0, 0, 16),
    ];
    for (index, domain) in domains.iter().enumerate() {
        let Ok(jt) = u8::try_from(count - index) else {
            return;
        };
        block.push(bpf(0x15, jt, 0, *domain as u32));
    }
    block.push(deny);
    block.push(allow);
    program.extend(block);
}

pub(super) fn build(
    executable: &Path,
    home: Option<&Path>,
    role: &Role,
) -> Result<Command, &'static str> {
    let (set, webspace) = prepare_storage(home, || {
        ruleset(executable).map_err(|_| CONFINEMENT_REFUSAL)
    })?;
    materialize(role)?;
    if let Some(root) = &webspace {
        add_fd_rule(
            &set,
            root.directory.as_raw_fd(),
            READ_FILE | READ_DIR | WRITE_FILE | REMOVE_FILE | MAKE_REG | TRUNCATE,
        )
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    }
    grant_role(&set, role)?;
    let writes = webspace.is_some()
        || !role.writable_dirs.is_empty()
        || !role.existing_writes.is_empty()
        || !role.files.is_empty()
        || !role.socket_dirs.is_empty();
    let filters = filter(writes, role);
    if filters.len() > u16::MAX as usize {
        return Err(CONFINEMENT_REFUSAL);
    }
    let mut command = Command::new(executable);
    command.env_clear();
    if role.network == Network::Ipfs {
        if let Some(kubo) = role.executables.first() {
            command.env("ELASTOS_IPFS_KUBO_PATH", kubo);
        }
    }
    for (name, value) in &role.preserved_env {
        command.env(name, value);
    }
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

fn grant_role(set: &OwnedFd, role: &Role) -> Result<(), &'static str> {
    for dir in role.writable_dirs.iter().chain(role.existing_writes.iter()) {
        grant(set, dir, DIR_WRITE, true)?;
    }
    for file in &role.files {
        grant(set, file, READ_FILE | WRITE_FILE | TRUNCATE, true)?;
    }
    for dir in &role.socket_dirs {
        grant(set, dir, MAKE_SOCK | REMOVE_FILE | READ_DIR, true)?;
    }
    for path in &role.executables {
        grant(set, path, EXECUTE | READ_FILE, false)?;
    }
    for dir in &role.executable_trees {
        grant(set, dir, EXECUTE | READ_FILE | READ_DIR, true)?;
    }
    for dir in &role.read_dirs {
        grant(set, dir, READ_FILE | READ_DIR, false)?;
    }
    for dir in &role.required_read_dirs {
        grant(set, dir, READ_FILE | READ_DIR, true)?;
    }
    for file in &role.read_files {
        grant(set, file, READ_FILE, true)?;
    }
    if matches!(role.network, Network::Exit | Network::Ipfs) {
        for path in ["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf"] {
            grant(set, Path::new(path), READ_FILE, false)?;
        }
        for path in [
            "/etc/ssl",
            "/etc/ssl/certs",
            "/etc/pki",
            "/etc/pki/tls/certs",
        ] {
            grant(set, Path::new(path), READ_FILE | READ_DIR, false)?;
        }
    }
    Ok(())
}

fn grant(set: &OwnedFd, path: &Path, access: u64, required: bool) -> Result<(), &'static str> {
    match add_rule(set, path, access) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !required => Ok(()),
        Err(_) => Err(CONFINEMENT_REFUSAL),
    }
}

#[cfg(test)]
mod tests {
    use super::{filter, Network, Path, Role};

    fn jumps_stay_inside(program: &[libc::sock_filter]) {
        assert!(program.len() <= u16::MAX as usize);
        for (index, instruction) in program.iter().enumerate() {
            if instruction.code & 0x07 != 0x05 {
                continue;
            }
            let next = index + 1;
            assert!(
                next + instruction.jt as usize < program.len(),
                "jt leaves the program at {index}"
            );
            assert!(
                next + instruction.jf as usize < program.len(),
                "jf leaves the program at {index}"
            );
        }
    }

    #[test]
    fn role_filters_keep_every_jump_inside_the_program() {
        let empty = Role::default();
        jumps_stay_inside(&filter(false, &empty));
        jumps_stay_inside(&filter(true, &empty));
        let mut exit = Role {
            network: Network::Exit,
            ..Role::default()
        };
        exit.sockets.push(Path::new("/tmp/exit.sock").to_path_buf());
        exit.socket_dirs.push(Path::new("/tmp").to_path_buf());
        jumps_stay_inside(&filter(true, &exit));
        let ipfs = Role {
            network: Network::Ipfs,
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(true, &ipfs));
        let mut browser = Role {
            children: true,
            ..Role::default()
        };
        browser
            .sockets
            .push(Path::new("/tmp/browser.sock").to_path_buf());
        jumps_stay_inside(&filter(true, &browser));
        let loopback = Role {
            network: Network::Loopback,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &loopback));
        let media = Role {
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(true, &media));
        let availability = Role {
            network: Network::Exit,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &availability));
        let site = Role {
            network: Network::LoopbackBind,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &site));
        let tunnel = Role {
            network: Network::Exit,
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &tunnel));
    }
}
