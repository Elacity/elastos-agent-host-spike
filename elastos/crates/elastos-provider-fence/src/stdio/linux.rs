use super::{
    allowed_fcntl_commands, helper_stdio_syscalls, materialize, network_is_tcp_only,
    network_listens, network_needs_address_check, prepare_storage, provider_runtime_syscalls,
    thread_event_syscalls, Command, Network, Path, Role, CONFINEMENT_REFUSAL,
};
use std::os::{
    fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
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
    add_rule(&set, Path::new("/dev/null"), READ_FILE | WRITE_FILE)?;
    add_rule(&set, Path::new("/dev/urandom"), READ_FILE)?;
    Ok(set)
}

fn filter(writes: bool, role: &Role, supervisor: Option<i32>) -> Vec<libc::sock_filter> {
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let deny = bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EACCES as u32);
    let allow = bpf(6, 0, 0, libc::SECCOMP_RET_ALLOW);
    let notify = bpf(6, 0, 0, 0x7fc0_0000);
    let enosys = bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32);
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
    // clone3 must be ENOSYS. EACCES stops glibc from falling back to clone.
    program.extend([bpf(0x15, 0, 1, libc::SYS_clone3 as u32), enosys]);
    allow_named(&mut program, provider_runtime_syscalls(), allow);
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
        allow_named(&mut program, helper_stdio_syscalls(), allow);
    } else if role.threads {
        // A thread sets CLONE_THREAD. fork and vfork stay denied.
        push_clone_thread(&mut program, deny, allow);
    }
    // epoll and eventfd are not a privilege boundary. clone in this list is
    // skipped: children allow it above, and threads allow only CLONE_THREAD.
    allow_named(&mut program, thread_event_syscalls(), allow);
    let domains = socket_domains(role);
    if !domains.is_empty() {
        let check_address = network_needs_address_check(role.network);
        let mut calls = vec![
            libc::SYS_recvfrom,
            libc::SYS_recvmsg,
            libc::SYS_getsockname,
            libc::SYS_getpeername,
            libc::SYS_shutdown,
            libc::SYS_setsockopt,
            libc::SYS_getsockopt,
            libc::SYS_recvmmsg,
        ];
        if !check_address {
            calls.extend([
                libc::SYS_connect,
                libc::SYS_sendto,
                libc::SYS_sendmsg,
                libc::SYS_sendmmsg,
            ]);
            // Unix sockets bind and accept. IP listen is only Ipfs and
            // LoopbackBind. Exit and Availability do not listen.
            if network_listens(role.network) || !role.sockets.is_empty() {
                calls.extend([
                    libc::SYS_bind,
                    libc::SYS_listen,
                    libc::SYS_accept,
                    libc::SYS_accept4,
                ]);
            }
        } else {
            push_checked_syscall(&mut program, libc::SYS_connect, notify);
            push_checked_syscall(&mut program, libc::SYS_sendto, notify);
            push_sendmsg(&mut program, supervisor, allow, notify);
            if network_listens(role.network) {
                push_checked_syscall(&mut program, libc::SYS_bind, notify);
                calls.extend([libc::SYS_listen, libc::SYS_accept, libc::SYS_accept4]);
            }
        }
        for call in calls {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    push_fcntl(&mut program, deny, allow);
    // kill(pid, 0) is an existence check. Any other signal is denied.
    push_when_arg_is(&mut program, libc::SYS_kill, 24, &[0], deny, allow);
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
    push_socket_domain(&mut program, role, &domains, deny, allow);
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

fn allow_named(program: &mut Vec<libc::sock_filter>, names: &[&str], allow: libc::sock_filter) {
    for name in names {
        // clone is installed by the children block or by push_clone_thread.
        if *name == "clone" {
            continue;
        }
        let Some(number) = syscall_nr(name) else {
            continue;
        };
        program.extend([
            libc::sock_filter {
                code: 0x15,
                jt: 0,
                jf: 1,
                k: number as u32,
            },
            allow,
        ]);
    }
}

fn syscall_nr(name: &str) -> Option<i64> {
    let number = match name {
        "pipe2" => libc::SYS_pipe2,
        "dup" => libc::SYS_dup,
        "dup2" => libc::SYS_dup2,
        "dup3" => libc::SYS_dup3,
        "fsync" => libc::SYS_fsync,
        "fdatasync" => libc::SYS_fdatasync,
        "flock" => libc::SYS_flock,
        "getdents64" => libc::SYS_getdents64,
        "fstatfs" => libc::SYS_fstatfs,
        "statfs" => libc::SYS_statfs,
        "clock_nanosleep" => libc::SYS_clock_nanosleep,
        "nanosleep" => libc::SYS_nanosleep,
        "epoll_create1" => libc::SYS_epoll_create1,
        "epoll_ctl" => libc::SYS_epoll_ctl,
        "epoll_wait" => libc::SYS_epoll_wait,
        "epoll_pwait" => libc::SYS_epoll_pwait,
        "eventfd2" => libc::SYS_eventfd2,
        "sched_yield" => libc::SYS_sched_yield,
        "timerfd_create" => libc::SYS_timerfd_create,
        "timerfd_settime" => libc::SYS_timerfd_settime,
        "epoll_pwait2" => libc::SYS_epoll_pwait2,
        #[cfg(target_arch = "x86_64")]
        "pipe" => libc::SYS_pipe,
        _ => return None,
    };
    Some(number as i64)
}

fn push_clone_thread(
    program: &mut Vec<libc::sock_filter>,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    const CLONE_THREAD: u32 = 0x0001_0000;
    // Not clone: skip the block, including its deny. Clone without the bit
    // is denied here so it cannot fall through to a later allow.
    program.extend([
        bpf(0x15, 0, 5, libc::SYS_clone as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x54, 0, 0, CLONE_THREAD),
        bpf(0x15, 0, 1, CLONE_THREAD),
        allow,
        deny,
    ]);
}

fn push_checked_syscall(
    program: &mut Vec<libc::sock_filter>,
    call: i64,
    notify: libc::sock_filter,
) {
    program.extend([
        libc::sock_filter {
            code: 0x15,
            jt: 0,
            jf: 1,
            k: call as u32,
        },
        notify,
    ]);
}

fn push_sendmsg(
    program: &mut Vec<libc::sock_filter>,
    supervisor: Option<i32>,
    allow: libc::sock_filter,
    notify: libc::sock_filter,
) {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let Some(fd) = supervisor else {
        push_checked_syscall(program, libc::SYS_sendmsg, notify);
        return;
    };
    // The supervisor socket is allowed. Every other sendmsg is checked.
    program.extend([
        bpf(0x15, 0, 4, libc::SYS_sendmsg as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 0, 1, fd as u32),
        allow,
        notify,
    ]);
}

fn push_fcntl(
    program: &mut Vec<libc::sock_filter>,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let mut values = Vec::new();
    for name in allowed_fcntl_commands() {
        if let Some(value) = fcntl_command(name) {
            values.push(value);
        }
    }
    push_when_arg_is(program, libc::SYS_fcntl, 24, &values, deny, allow);
}

fn fcntl_command(name: &str) -> Option<u32> {
    let value = match name {
        "F_GETFD" => libc::F_GETFD,
        "F_SETFD" => libc::F_SETFD,
        "F_GETFL" => libc::F_GETFL,
        "F_SETFL" => libc::F_SETFL,
        "F_GETLK" => libc::F_GETLK,
        "F_SETLK" => libc::F_SETLK,
        "F_SETLKW" => libc::F_SETLKW,
        _ => return None,
    };
    Some(value as u32)
}

fn push_when_arg_is(
    program: &mut Vec<libc::sock_filter>,
    call: i64,
    offset: u32,
    values: &[u32],
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let Ok(skip) = u8::try_from(values.len() + 3) else {
        return;
    };
    program.push(bpf(0x15, 0, skip, call as u32));
    program.push(bpf(0x20, 0, 0, offset));
    for (index, value) in values.iter().enumerate() {
        let Ok(jt) = u8::try_from(values.len() - index) else {
            return;
        };
        program.push(bpf(0x15, jt, 0, *value));
    }
    program.push(deny);
    program.push(allow);
}

/// `socket` is allowed only for the role's address families and socket type.
/// A non-socket syscall falls through to the instruction after this block.
fn push_socket_domain(
    program: &mut Vec<libc::sock_filter>,
    role: &Role,
    domains: &[i32],
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    if domains.is_empty() {
        return;
    }
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let types: &[u32] = if network_is_tcp_only(role.network) {
        &[libc::SOCK_STREAM as u32]
    } else {
        &[libc::SOCK_STREAM as u32, libc::SOCK_DGRAM as u32]
    };
    let domain_count = domains.len();
    let type_count = types.len();
    // ld, domain checks, deny, ld, and, type checks, deny, allow.
    let tail = 1 + domain_count + 1 + 1 + 1 + type_count + 1 + 1;
    let Ok(skip) = u8::try_from(tail) else {
        return;
    };
    program.push(bpf(0x15, 0, skip, libc::SYS_socket as u32));
    program.push(bpf(0x20, 0, 0, 16));
    for (index, domain) in domains.iter().enumerate() {
        let Ok(jt) = u8::try_from(domain_count - index) else {
            return;
        };
        program.push(bpf(0x15, jt, 0, *domain as u32));
    }
    program.push(deny);
    program.push(bpf(0x20, 0, 0, 24));
    program.push(bpf(0x54, 0, 0, 0xf));
    for (index, sock_type) in types.iter().enumerate() {
        let Ok(jt) = u8::try_from(type_count - index) else {
            return;
        };
        program.push(bpf(0x15, jt, 0, *sock_type));
    }
    program.push(deny);
    program.push(allow);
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
    let supervisor = if network_needs_address_check(role.network) {
        Some(AddressSupervisor::start()?)
    } else {
        None
    };
    let filters = filter(writes, role, supervisor.as_ref().map(|_| SUPERVISOR_FD));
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
    let parent_read = supervisor.as_ref().map(|item| item.parent_read);
    let mut supervisor_write = supervisor.map(|item| item.write_fd);
    unsafe {
        command.pre_exec(move || {
            let program = libc::sock_fprog {
                len: filters.len() as u16,
                filter: filters.as_ptr().cast_mut(),
            };
            if let Some(read_fd) = parent_read {
                libc::close(read_fd);
            }
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) < 0
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                || libc::syscall(libc::SYS_landlock_restrict_self, set.as_raw_fd(), 0) < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(write_fd) = supervisor_write.take() {
                let raw = write_fd.into_raw_fd();
                // A fixed high descriptor keeps the one allowed sendmsg away
                // from the low numbers a provider opens after exec.
                if raw != SUPERVISOR_FD && libc::dup2(raw, SUPERVISOR_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if raw != SUPERVISOR_FD {
                    libc::close(raw);
                }
                install_notifying_filter(&program, SUPERVISOR_FD)?;
                libc::close(SUPERVISOR_FD);
            } else if libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command)
}

/// sendmsg on this descriptor hands the notification listener to the parent.
/// Every other sendmsg is checked. 1023 stays above the descriptors a
/// provider normally opens, so the one allowed sendmsg is not reused.
const SUPERVISOR_FD: i32 = 1023;

struct AddressSupervisor {
    parent_read: i32,
    write_fd: OwnedFd,
}

impl AddressSupervisor {
    fn start() -> Result<Self, &'static str> {
        if !notif_sizes_match() {
            return Err(CONFINEMENT_REFUSAL);
        }
        let mut pair = [0; 2];
        if unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                0,
                pair.as_mut_ptr(),
            )
        } < 0
        {
            return Err(CONFINEMENT_REFUSAL);
        }
        let read_fd = unsafe { OwnedFd::from_raw_fd(pair[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(pair[1]) };
        let parent_read = read_fd.as_raw_fd();
        std::thread::spawn(move || supervise_addresses(read_fd));
        Ok(Self {
            parent_read,
            write_fd,
        })
    }
}

fn notif_sizes_match() -> bool {
    #[repr(C)]
    struct Sizes {
        seccomp_notif: u16,
        seccomp_notif_resp: u16,
        seccomp_data: u16,
    }
    let mut sizes = Sizes {
        seccomp_notif: 0,
        seccomp_notif_resp: 0,
        seccomp_data: 0,
    };
    let rc = unsafe { libc::syscall(libc::SYS_seccomp, 3, 0, &mut sizes) };
    rc == 0
        && sizes.seccomp_notif == std::mem::size_of::<SeccompNotif>() as u16
        && sizes.seccomp_notif_resp == std::mem::size_of::<SeccompNotifResp>() as u16
        && sizes.seccomp_data == std::mem::size_of::<SeccompData>() as u16
}

#[repr(C)]
struct SeccompData {
    nr: libc::c_int,
    arch: u32,
    instruction_pointer: u64,
    args: [u64; 6],
}

#[repr(C)]
struct SeccompNotif {
    id: u64,
    pid: u32,
    flags: u32,
    data: SeccompData,
}

#[repr(C)]
struct SeccompNotifResp {
    id: u64,
    val: i64,
    error: u32,
    flags: u32,
}

fn install_notifying_filter(program: &libc::sock_fprog, write_fd: i32) -> std::io::Result<()> {
    let listener = unsafe { libc::syscall(libc::SYS_seccomp, 1, 8, program) };
    if listener < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let sent = send_listener(write_fd, listener as i32);
    unsafe { libc::close(listener as i32) };
    sent
}

fn send_listener(socket: i32, listener: i32) -> std::io::Result<()> {
    let mut dummy = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: dummy.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = [0u8; 24];
    control[..8].copy_from_slice(&20usize.to_ne_bytes());
    control[8..12].copy_from_slice(&(libc::SOL_SOCKET as i32).to_ne_bytes());
    control[12..16].copy_from_slice(&(libc::SCM_RIGHTS as i32).to_ne_bytes());
    control[16..20].copy_from_slice(&listener.to_ne_bytes());
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &mut iov;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    header.msg_controllen = control.len() as _;
    if unsafe { libc::sendmsg(socket, &header, libc::MSG_NOSIGNAL) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn supervise_addresses(read_fd: OwnedFd) {
    let Some(listener) = recv_listener(read_fd.as_raw_fd()) else {
        return;
    };
    let recv = seccomp_ioctl(0, std::mem::size_of::<SeccompNotif>());
    let send = seccomp_ioctl(1, std::mem::size_of::<SeccompNotifResp>());
    loop {
        let mut notif = SeccompNotif {
            id: 0,
            pid: 0,
            flags: 0,
            data: SeccompData {
                nr: 0,
                arch: 0,
                instruction_pointer: 0,
                args: [0; 6],
            },
        };
        let rc = unsafe { libc::ioctl(listener.as_raw_fd(), recv, &mut notif) };
        if rc < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        let allow = destination_is_loopback(&notif);
        let mut response = SeccompNotifResp {
            id: notif.id,
            val: 0,
            error: if allow { 0 } else { libc::EACCES as u32 },
            flags: if allow { 1 } else { 0 },
        };
        if unsafe { libc::ioctl(listener.as_raw_fd(), send, &mut response) } < 0 && allow {
            response.flags = 0;
            response.error = libc::EACCES as u32;
            unsafe { libc::ioctl(listener.as_raw_fd(), send, &mut response) };
        }
    }
}

fn seccomp_ioctl(number: u64, size: usize) -> libc::Ioctl {
    let request = (3u64 << 30) | ((size as u64) << 16) | ((b'!' as u64) << 8) | number;
    request as libc::Ioctl
}

fn recv_listener(socket: i32) -> Option<OwnedFd> {
    let mut dummy = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: dummy.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = [0u8; 64];
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &mut iov;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    header.msg_controllen = control.len() as _;
    let received = unsafe { libc::recvmsg(socket, &mut header, 0) };
    if received <= 0 {
        return None;
    }
    let raw = i32::from_ne_bytes(control[16..20].try_into().ok()?);
    if raw < 0 {
        return None;
    }
    Some(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn destination_is_loopback(notif: &SeccompNotif) -> bool {
    let nr = notif.data.nr as i64;
    if nr == libc::SYS_sendmsg as i64 {
        return sendmsg_is_loopback(notif);
    }
    if nr == libc::SYS_connect as i64 || nr == libc::SYS_bind as i64 {
        return sockaddr_is_loopback(notif.pid, notif.data.args[1], notif.data.args[2]);
    }
    if nr == libc::SYS_sendto as i64 {
        return sockaddr_is_loopback(notif.pid, notif.data.args[4], notif.data.args[5]);
    }
    false
}

fn sendmsg_is_loopback(notif: &SeccompNotif) -> bool {
    let Some(header) = read_remote(notif.pid, notif.data.args[1], 16) else {
        return false;
    };
    let name = u64::from_ne_bytes(header[0..8].try_into().unwrap_or([0; 8]));
    let len = u32::from_ne_bytes(header[8..12].try_into().unwrap_or([0; 4])) as u64;
    if name == 0 {
        // No destination: the socket is already connected through a checked call.
        return true;
    }
    sockaddr_is_loopback(notif.pid, name, len)
}

fn sockaddr_is_loopback(pid: u32, address: u64, len: u64) -> bool {
    if len < 2 || len > 128 {
        return false;
    }
    let Some(bytes) = read_remote(pid, address, len as usize) else {
        return false;
    };
    let family = u16::from_ne_bytes([bytes[0], bytes[1]]);
    if family == libc::AF_INET as u16 {
        return bytes.len() >= 8 && bytes[4] == 127;
    }
    if family == libc::AF_INET6 as u16 && bytes.len() >= 24 {
        return bytes[8..24] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    }
    false
}

fn read_remote(pid: u32, address: u64, len: usize) -> Option<Vec<u8>> {
    if address == 0 || len == 0 || len > 128 {
        return None;
    }
    let mut bytes = vec![0u8; len];
    let mut local = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: len,
    };
    let remote = libc::iovec {
        iov_base: address as usize as *mut libc::c_void,
        iov_len: len,
    };
    let read = unsafe { libc::process_vm_readv(pid as libc::pid_t, &mut local, 1, &remote, 1, 0) };
    if read == len as isize {
        Some(bytes)
    } else {
        None
    }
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
    for dir in &role.metadata_dirs {
        // Directory open only. File bytes under the Home stay denied.
        grant(set, dir, READ_DIR, true)?;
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
    use super::{filter, Network, Path, Role, SUPERVISOR_FD};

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
        jumps_stay_inside(&filter(false, &empty, None));
        jumps_stay_inside(&filter(true, &empty, None));
        let mut exit = Role {
            network: Network::Exit,
            ..Role::default()
        };
        exit.sockets.push(Path::new("/tmp/exit.sock").to_path_buf());
        exit.socket_dirs.push(Path::new("/tmp").to_path_buf());
        jumps_stay_inside(&filter(true, &exit, None));
        let ipfs = Role {
            network: Network::Ipfs,
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(true, &ipfs, None));
        let mut browser = Role {
            children: true,
            ..Role::default()
        };
        browser
            .sockets
            .push(Path::new("/tmp/browser.sock").to_path_buf());
        jumps_stay_inside(&filter(true, &browser, None));
        let loopback = Role {
            network: Network::Loopback,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &loopback, Some(7)));
        let media = Role {
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(true, &media, None));
        let availability = Role {
            network: Network::Exit,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &availability, None));
        let site = Role {
            network: Network::LoopbackBind,
            threads: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &site, Some(8)));
        let tunnel = Role {
            network: Network::Exit,
            children: true,
            ..Role::default()
        };
        jumps_stay_inside(&filter(false, &tunnel, None));
    }

    #[test]
    fn exit_filter_does_not_allow_bind_and_loopback_checks_the_address() {
        let exit = Role {
            network: Network::Exit,
            ..Role::default()
        };
        let program = filter(false, &exit, None);
        assert!(program.iter().all(|insn| insn.k != libc::SYS_bind as u32));
        assert!(program.iter().all(|insn| insn.k != libc::SYS_listen as u32));
        assert!(program.iter().all(|insn| insn.k != libc::SYS_accept as u32));
        let loopback = Role {
            network: Network::Loopback,
            ..Role::default()
        };
        let program = filter(false, &loopback, Some(SUPERVISOR_FD));
        assert!(program
            .iter()
            .any(|insn| insn.code == 0x54 && insn.k == 0xf));
        assert!(program.iter().any(|insn| insn.k == 0x7fc0_0000));
        assert!(program.iter().any(|insn| insn.k == SUPERVISOR_FD as u32));
        assert!(SUPERVISOR_FD > 256);
        let media = Role {
            children: true,
            ..Role::default()
        };
        let program = filter(true, &media, None);
        assert!(program.iter().any(|insn| insn.k == libc::SYS_pipe2 as u32));
        assert!(program.iter().any(|insn| insn.k == libc::SYS_dup2 as u32));
        let enosys = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
        assert!(program.iter().any(|insn| insn.k == enosys));
        let site = Role {
            network: Network::LoopbackBind,
            threads: true,
            ..Role::default()
        };
        let program = filter(false, &site, Some(8));
        assert!(program
            .iter()
            .any(|insn| insn.k == libc::SYS_epoll_create1 as u32));
        assert!(program.iter().any(|insn| insn.k == libc::F_SETFD as u32));
        assert!(program
            .iter()
            .any(|insn| insn.code == 0x54 && insn.k == 0x0001_0000));
        #[cfg(target_arch = "x86_64")]
        assert!(program.iter().all(|insn| insn.k != libc::SYS_fork as u32));
    }
}
