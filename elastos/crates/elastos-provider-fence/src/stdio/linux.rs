use super::{
    allowed_fcntl_commands, helper_stdio_syscalls, materialize, network_is_tcp_only,
    network_listens, network_needs_address_check, prepare_storage, provider_runtime_syscalls,
    thread_event_syscalls, Command, Network, Path, Role, ScriptRole, CONFINEMENT_REFUSAL,
};
use std::os::{
    fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    unix::{ffi::OsStrExt, process::CommandExt},
};

mod limits;
use limits::push_own_limits;

const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const REMOVE_DIR: u64 = 1 << 4;
const REMOVE_FILE: u64 = 1 << 5;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_REG: u64 = 1 << 8;
const MAKE_SOCK: u64 = 1 << 9;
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

mod shown;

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

/// The box of the Browser's own virtual machine. Its machine program and its
/// `bwrap` helper both build their own mount view, and no process under Landlock
/// may mount. So this box is a private mount view: an empty folder or file covers
/// every Home secret, or the start fails. The user namespace maps only this user, so
/// nothing inside can take a cover away or look through another process. It gains
/// no privilege by starting a program, and a short list of calls is refused.
pub(super) fn build_vm_host(
    executable: &Path,
    secrets: &[std::path::PathBuf],
    home: &Path,
) -> Result<Command, &'static str> {
    use std::ffi::CString;
    let closed = libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    let mut covers = Vec::new();
    for secret in secrets {
        // A missing folder cannot be covered, and may hold a secret later.
        if !secret.exists() {
            super::ensure_private_dir(secret)?;
        }
        let real = secret.canonicalize().map_err(|_| CONFINEMENT_REFUSAL)?;
        let flags = [closed, libc::MS_BIND][usize::from(real.is_file())];
        let real = CString::new(real.as_os_str().as_bytes()).map_err(|_| CONFINEMENT_REFUSAL)?;
        super::push_unique(&mut covers, (real, flags));
    }
    let release = shown::ShownRelease::of(home)?;
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let maps = [
        (c"/proc/self/setgroups", "deny".to_owned()),
        (c"/proc/self/uid_map", format!("{uid} {uid} 1")),
        (c"/proc/self/gid_map", format!("{gid} {gid} 1")),
    ];
    let refused = vm_host_filter();
    let mut command = Command::new(executable);
    command.env_clear();
    unsafe {
        command.pre_exec(move || {
            let check = |result: libc::c_int| match result {
                0.. => Ok(result),
                _ => Err(std::io::Error::last_os_error()),
            };
            check(libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) as libc::c_int)?;
            check(libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS))?;
            for (file, text) in &maps {
                let fd = check(libc::open(file.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC))?;
                let written = libc::write(fd, text.as_ptr().cast(), text.len());
                let error = std::io::Error::last_os_error();
                libc::close(fd);
                if written != text.len() as isize {
                    return Err(error);
                }
            }
            check(libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ))?;
            let shown = release.take()?;
            for (cover, flags) in &covers {
                check(libc::mount(
                    c"/dev/null".as_ptr(), // Covers a file. A folder gets a tmpfs of its own.
                    cover.as_ptr(),
                    c"tmpfs".as_ptr(),
                    *flags,
                    c"size=4k,mode=0555".as_ptr().cast(),
                ))?;
            }
            release.show(shown, closed)?;
            let program = libc::sock_fprog {
                len: refused.len() as u16,
                filter: refused.as_ptr().cast_mut(),
            };
            check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))?;
            check(libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program,
            ))?;
            Ok(())
        });
    }
    Ok(command)
}

/// What the Browser machine never needs: another process's memory and open
/// files, the kernel's key store, and changes to the kernel itself.
fn vm_host_filter() -> Vec<libc::sock_filter> {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let deny = bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32);
    let mut program = vec![bpf(0x20, 0, 0, 4), bpf(0x15, 1, 0, ARCH), deny];
    program.push(bpf(0x20, 0, 0, 0));
    #[cfg(target_arch = "x86_64")]
    program.extend([bpf(0x35, 0, 1, 0x4000_0000), deny]); // The x32 calls.
    for call in [
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_pidfd_getfd,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_open_by_handle_at,
        libc::SYS_kexec_load,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
    ] {
        program.extend([bpf(0x15, 0, 1, call as u32), deny]);
    }
    program.push(bpf(6, 0, 0, libc::SECCOMP_RET_ALLOW));
    program
}

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

fn filter(writes: bool, role: &Role, supervisor: Option<i32>) -> Vec<libc::sock_filter> {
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
    // The older names of calls that stand above. On this processor the library
    // of a release program asks about a file with `stat` or `lstat`.
    #[cfg(target_arch = "x86_64")]
    let calls = calls.into_iter().chain([
        libc::SYS_arch_prctl,
        libc::SYS_open,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_readlink,
        libc::SYS_poll,
    ]);
    for call in calls {
        program.extend([bpf(0x15, 0, 1, call as u32), allow]);
    }
    if role.script.is_some() {
        for call in [libc::SYS_getcwd, libc::SYS_umask] {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    for call in [libc::SYS_faccessat, libc::SYS_faccessat2] {
        if role.script.is_some() {
            // Landlock checks open, not access. Keep shell existence and
            // command lookups, but never report a DAC-only read/write grant.
            push_when_arg_is(
                &mut program,
                call,
                32,
                &[libc::F_OK as u32, libc::X_OK as u32],
                deny,
                allow,
            );
        } else {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    // clone3 must be ENOSYS. EACCES stops glibc from falling back to clone.
    program.extend([bpf(0x15, 0, 1, libc::SYS_clone3 as u32), enosys]);
    allow_named(&mut program, provider_runtime_syscalls(), allow);
    if writes {
        // create_dir_all needs EEXIST for the preflighted root. Landlock
        // still handles and denies MAKE_DIR for paths that do not exist.
        let mut calls = vec![
            libc::SYS_renameat2,
            libc::SYS_unlinkat,
            libc::SYS_mkdirat,
            libc::SYS_linkat,
        ];
        if let Some(number) = super::linux_syscall_number("renameat", std::env::consts::ARCH) {
            calls.push(number);
        }
        #[cfg(target_arch = "x86_64")]
        calls.extend([
            libc::SYS_rename,
            libc::SYS_unlink,
            libc::SYS_mkdir,
            libc::SYS_rmdir,
        ]);
        for call in calls {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    }
    if role.children {
        let mut calls = vec![libc::SYS_clone, libc::SYS_wait4, libc::SYS_waitid];
        if let Some(number) = super::linux_syscall_number("vfork", std::env::consts::ARCH) {
            calls.push(number);
        }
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
    let control = role.script == Some(ScriptRole::BrowserWithNode) && !role.sockets.is_empty();
    if control {
        // libuv reads and writes the stream with ordinary file I/O. Only
        // the listener handoff uses sendmsg. Check both pathname operations.
        for call in [libc::SYS_bind, libc::SYS_connect] {
            push_checked_syscall(&mut program, call, notify);
        }
        if let Some(fd) = supervisor {
            push_when_arg_is(
                &mut program,
                libc::SYS_sendmsg,
                16,
                &[fd as u32],
                deny,
                allow,
            );
        }
        for call in [libc::SYS_listen, libc::SYS_accept4, libc::SYS_shutdown] {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
    } else if !domains.is_empty() {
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
    if role.script == Some(ScriptRole::BrowserWithNode) {
        // The Browser service has its own session and inherits the Runtime
        // lifetime pipe. libuv uses a private socket pair for cancellation.
        for call in [
            libc::SYS_uname, // Node loads node:os through libuv's uv_os_uname.
            // Node's mutex code calls pthread_getschedparam.
            libc::SYS_sched_getparam,
            libc::SYS_sched_getscheduler,
            libc::SYS_setsid,
            libc::SYS_getsockname,
            libc::SYS_getsockopt,
        ] {
            program.extend([bpf(0x15, 0, 1, call as u32), allow]);
        }
        // Node checks both launch files with fs.existsSync before spawning
        // the service. glibc uses access on x86_64 and faccessat on aarch64.
        #[cfg(target_arch = "x86_64")]
        push_when_arg_is(
            &mut program,
            libc::SYS_access,
            24,
            &[libc::F_OK as u32],
            deny,
            allow,
        );
        push_when_arg_is(
            &mut program,
            libc::SYS_ioctl,
            24,
            &[libc::FIONBIO as u32],
            deny,
            allow,
        );
    }
    if role.program {
        push_program(&mut program, role, deny, allow);
    } else if role.children && !control {
        // Rust reads a child's two outputs together without blocking on one.
        push_when_arg_is(
            &mut program,
            libc::SYS_ioctl,
            24,
            &[libc::FIONBIO as u32],
            deny,
            allow,
        );
    }
    if role.storage {
        // The storage engine asks for mode 0600 on the configuration file it
        // has just created with mode 0600. A filter cannot see which file is
        // meant, so nothing is changed: that one request is answered as done,
        // and every other mode is refused. The price: a program that asks for
        // 0600 on a more open file is wrongly told that it worked. The mask set
        // at the start, which it cannot change, keeps it from making one.
        let unchanged = bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO);
        push_when_arg_is(
            &mut program,
            libc::SYS_fchmodat,
            32,
            &[0o600],
            deny,
            unchanged,
        );
    }
    let mut pairs = Vec::new();
    if role.program || role.script == Some(ScriptRole::BrowserWithNode) {
        pairs.push(libc::SOCK_STREAM as u32);
    }
    let mut options = Vec::new();
    if role.children {
        // A child may name the signal it gets when its parent thread ends. A
        // helper stops its own children that way, and signals nothing else.
        options.push(libc::PR_SET_PDEATHSIG as u32);
        // Rust starts such a child over a private pair between the two.
        pairs.push(libc::SOCK_SEQPACKET as u32);
    }
    if supervisor.is_some() {
        // For `close_the_hand_over`, whose filter then refuses this one too.
        options.push(libc::PR_SET_SECCOMP as u32);
    }
    if limits::tightens(role) {
        limits::push_tightening(&mut program, deny, allow);
    } else if !options.is_empty() {
        push_when_arg_is(&mut program, libc::SYS_prctl, 16, &options, deny, allow);
    }
    if !pairs.is_empty() {
        push_socket_domain(
            &mut program,
            libc::SYS_socketpair,
            &[libc::AF_UNIX],
            &pairs,
            deny,
            allow,
        );
    }
    push_fcntl(&mut program, role.script.is_some(), deny, allow);
    // kill(pid, 0) is an existence check. Any other signal is denied.
    push_when_arg_is(&mut program, libc::SYS_kill, 24, &[0], deny, allow);
    push_own_limits(&mut program, libc::SYS_prlimit64, deny, allow);
    let types: &[u32] = if control || network_is_tcp_only(role.network) {
        &[libc::SOCK_STREAM as u32]
    } else {
        &[libc::SOCK_STREAM as u32, libc::SOCK_DGRAM as u32]
    };
    push_socket_domain(&mut program, libc::SYS_socket, &domains, types, deny, allow);
    program.push(deny);
    program
}

/// Calls an ordinary program makes at startup that a protocol provider does
/// not: a private socket pair for its own signals, host facts, and terminal
/// modes. TIOCSTI is absent, so it cannot type into the owner's terminal.
fn push_program(
    program: &mut Vec<libc::sock_filter>,
    role: &Role,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let mut calls = vec![
        libc::SYS_uname,
        libc::SYS_getcwd,
        libc::SYS_sched_getparam,
        libc::SYS_sched_getscheduler,
        // Node asks for its own capabilities and wakes its loop by a pipe.
        libc::SYS_capget,
        libc::SYS_pipe2,
    ];
    #[cfg(target_arch = "x86_64")]
    calls.extend([libc::SYS_access, libc::SYS_stat, libc::SYS_lstat]);
    if role.network == Network::None {
        calls.extend([libc::SYS_getsockopt, libc::SYS_getsockname]);
    }
    calls.sort_unstable();
    for call in calls {
        program.extend([
            libc::sock_filter {
                code: 0x15,
                jt: 0,
                jf: 1,
                k: call as u32,
            },
            allow,
        ]);
    }
    let mut ioctls = vec![libc::FIONBIO as u32];
    if role.terminal.is_some() {
        // TCGETS, TCSETS, TCSETSW, TCSETSF, TIOCGWINSZ, TCGETS2, TCSETS2.
        ioctls.extend([
            0x5401,
            0x5402,
            0x5403,
            0x5404,
            0x5413,
            0x802c_542a,
            0x402c_542b,
        ]);
    }
    if !role.devices.is_empty() {
        ioctls.push(0xae00); // KVM_GET_API_VERSION, a read-only question.
    }
    push_when_arg_is(program, libc::SYS_ioctl, 24, &ioctls, deny, allow);
}

fn socket_domains(role: &Role) -> Vec<i32> {
    let mut domains = Vec::new();
    if !role.sockets.is_empty() {
        domains.push(libc::AF_UNIX);
    }
    if role.network != Network::None && role.script != Some(ScriptRole::BrowserWithNode) {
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
        "dup2" => return super::linux_syscall_number("dup2", std::env::consts::ARCH),
        "dup3" => libc::SYS_dup3,
        "fsync" => libc::SYS_fsync,
        "fdatasync" => libc::SYS_fdatasync,
        "flock" => libc::SYS_flock,
        "getdents64" => libc::SYS_getdents64,
        "fstatfs" => libc::SYS_fstatfs,
        "statfs" => libc::SYS_statfs,
        "clock_nanosleep" => libc::SYS_clock_nanosleep,
        "nanosleep" => libc::SYS_nanosleep,
        "restart_syscall" => libc::SYS_restart_syscall,
        "epoll_create1" => libc::SYS_epoll_create1,
        "epoll_ctl" => libc::SYS_epoll_ctl,
        "epoll_wait" => return super::linux_syscall_number("epoll_wait", std::env::consts::ARCH),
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
    Some(number)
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
    script: bool,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let mut values = Vec::new();
    for name in allowed_fcntl_commands() {
        if let Some(value) = fcntl_command(name) {
            values.push(value);
        }
    }
    if script {
        // dash saves the open script above fd 9 before reading line one.
        // Its savefd uses this command or its close-on-exec form.
        values.push(libc::F_DUPFD as u32);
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
        "F_DUPFD_CLOEXEC" => libc::F_DUPFD_CLOEXEC,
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

/// Check the family and base type of socket or socketpair, ignoring type flags.
fn push_socket_domain(
    program: &mut Vec<libc::sock_filter>,
    call: i64,
    domains: &[i32],
    types: &[u32],
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    if domains.is_empty() {
        return;
    }
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let domain_count = domains.len();
    let type_count = types.len();
    // ld, domain checks, deny, ld, and, type checks, deny, allow.
    let tail = 1 + domain_count + 1 + 1 + 1 + type_count + 1 + 1;
    let Ok(skip) = u8::try_from(tail) else {
        return;
    };
    program.push(bpf(0x15, 0, skip, call as u32));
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
    let controls = grant_role(&set, role)?;
    let writes = webspace.is_some()
        || !role.writable_dirs.is_empty()
        || !role.existing_writes.is_empty()
        || !role.files.is_empty()
        || !role.socket_dirs.is_empty();
    let supervisor = if !controls.is_empty() || network_needs_address_check(role.network) {
        Some(AddressSupervisor::start(controls)?)
    } else {
        None
    };
    let filters = filter(writes, role, supervisor.as_ref().map(|_| SUPERVISOR_FD));
    if filters.len() > u16::MAX as usize {
        return Err(CONFINEMENT_REFUSAL);
    }
    let mut command = Command::new(executable);
    command.env_clear();
    if role.storage {
        if let Some(kubo) = role.executables.first() {
            command.env("ELASTOS_IPFS_KUBO_PATH", kubo);
        }
    }
    for (name, value) in &role.preserved_env {
        command.env(name, value);
    }
    // Nothing the storage helper or its engine makes is open to others, so the
    // engine's request for mode 0600 can be answered without a change.
    let owner_only = role.storage;
    let tightens = limits::tightens(role);
    // Install only after stdio is mapped. CLOEXEC preserves Rust's private
    // error pipe until exec; a failed install cannot turn into a live provider.
    let parent_read = supervisor.as_ref().map(|item| item.parent_read);
    let mut supervisor_write = supervisor.map(|item| item.write_fd);
    unsafe {
        command.pre_exec(move || {
            if owner_only {
                // Before the filter, which refuses any later change.
                libc::umask(0o077);
            }
            if tightens {
                limits::pin_limits()?;
            }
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
                close_the_hand_over()?;
            } else if libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command)
}

/// sendmsg on this descriptor hands the notification listener to the parent.
/// Every other sendmsg is checked. `close_the_hand_over` then takes back both
/// this allowance and its own, before the provider's program starts.
const SUPERVISOR_FD: i32 = 1023;

/// Adds a second filter, which can only refuse more: no sendmsg on the
/// hand-over's number, whatever the provider opens there, and no more filters.
fn close_the_hand_over() -> std::io::Result<()> {
    let mut last = closing_filter();
    let program = libc::sock_fprog {
        len: last.len() as u16,
        filter: last.as_mut_ptr(),
    };
    if unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn closing_filter() -> [libc::sock_filter; 9] {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    [
        bpf(0x20, 0, 0, 0),
        bpf(0x15, 0, 2, libc::SYS_sendmsg as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 4, 3, SUPERVISOR_FD as u32),
        bpf(0x15, 0, 2, libc::SYS_prctl as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 1, 0, libc::PR_SET_SECCOMP as u32),
        bpf(6, 0, 0, libc::SECCOMP_RET_ALLOW),
        bpf(6, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EACCES as u32),
    ]
}

struct AddressSupervisor {
    parent_read: i32,
    write_fd: OwnedFd,
}

impl AddressSupervisor {
    fn start(controls: Vec<ControlSocket>) -> Result<Self, &'static str> {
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
        std::thread::spawn(move || supervise_addresses(read_fd, controls));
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
    error: i32,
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

/// What stands before the one descriptor of a message: its length and kind.
fn listener_head() -> [u8; 16] {
    let mut head = [0; 16];
    head[..8].copy_from_slice(&20usize.to_ne_bytes());
    head[8..12].copy_from_slice(&libc::SOL_SOCKET.to_ne_bytes());
    head[12..].copy_from_slice(&libc::SCM_RIGHTS.to_ne_bytes());
    head
}

fn send_listener(socket: i32, listener: i32) -> std::io::Result<()> {
    let mut dummy = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: dummy.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = [0u8; 24];
    control[..16].copy_from_slice(&listener_head());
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

fn supervise_addresses(read_fd: OwnedFd, controls: Vec<ControlSocket>) {
    let Some(listener) = recv_listener(read_fd.as_raw_fd()) else {
        return;
    };
    drop(read_fd);
    let recv = seccomp_ioctl(0, std::mem::size_of::<SeccompNotif>());
    let send = seccomp_ioctl(1, std::mem::size_of::<SeccompNotifResp>());
    // The end of the box ends this. Waiting in the question itself misses it on many kernels.
    while crate::process_end::ready(&listener, -1).is_ok_and(|news| news & libc::POLLIN != 0) {
        // SAFETY: plain numbers, and the kernel wants them all zero.
        let mut notif: SeccompNotif = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::ioctl(listener.as_raw_fd(), recv, &mut notif) };
        if rc < 0 {
            let error = std::io::Error::last_os_error().raw_os_error();
            // ENOENT: who asked has ended meanwhile. Others of the box may go on.
            if matches!(error, Some(libc::EINTR | libc::ENOENT)) {
                continue;
            }
            break;
        }
        let reply = if controls.is_empty() {
            let action = loopback_action(&notif);
            let result = if action == super::LoopbackAction::Emulate {
                emulate_loopback(&listener, &notif)
            } else {
                0
            };
            super::loopback_reply(action, result)
        } else {
            let result =
                emulate_control(&listener, &notif, &controls).unwrap_or_else(loopback_denied);
            super::loopback_reply(super::LoopbackAction::Emulate, result)
        };
        let mut response = SeccompNotifResp {
            id: notif.id,
            val: reply.val,
            error: reply.error,
            flags: reply.flags,
        };
        if unsafe { libc::ioctl(listener.as_raw_fd(), send, &mut response) } < 0
            && response.flags == super::LOOPBACK_CONTINUE
        {
            let denied = super::loopback_reply(super::LoopbackAction::Deny, 0);
            response.val = denied.val;
            response.error = denied.error;
            response.flags = denied.flags;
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
    let received = loop {
        let received = unsafe { libc::recvmsg(socket, &mut header, libc::MSG_CMSG_CLOEXEC) };
        if received >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break received;
        }
    };
    // Without a listener the space stays empty, and its number would be ours.
    if received <= 0 || control[..16] != listener_head() {
        return None;
    }
    let raw = i32::from_ne_bytes(control[16..20].try_into().ok()?);
    if raw < 0 {
        return None;
    }
    Some(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn loopback_action(notif: &SeccompNotif) -> super::LoopbackAction {
    let sendto = notif.data.nr as i64 == libc::SYS_sendto;
    super::loopback_notification_action(super::LoopbackCall {
        number: notif.data.nr as i64,
        connect: libc::SYS_connect,
        bind: libc::SYS_bind,
        sendto: libc::SYS_sendto,
        sendmsg: libc::SYS_sendmsg,
        address: if sendto {
            notif.data.args[4]
        } else {
            notif.data.args[1]
        },
        length: if sendto {
            notif.data.args[5]
        } else {
            notif.data.args[2]
        },
    })
}

const LOOPBACK_MAX_PAYLOAD: usize = 16 * 1024 * 1024;

fn loopback_denied() -> i64 {
    -(libc::EACCES as i64)
}

fn syscall_rc(rc: libc::c_int) -> i64 {
    if rc >= 0 {
        return i64::from(rc);
    }
    negated_errno()
}

// sendto and sendmsg return ssize_t (isize). On Linux x86_64 and aarch64
// that is 64 bits, the same width as c_long and wider than c_int. A byte
// count above i32::MAX stays intact. A value that does not fit in i64 is
// an error, not a shortened count.
fn syscall_ssize(rc: libc::ssize_t) -> i64 {
    let widened = match i64::try_from(rc) {
        Ok(value) => value,
        Err(_) => return -i64::from(libc::EOVERFLOW),
    };
    if widened >= 0 {
        return widened;
    }
    negated_errno()
}

fn negated_errno() -> i64 {
    let errno = std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EACCES);
    -(errno as i64)
}

/// The caller's descriptor `fd`. The caller still waits for this answer after
/// its memory and descriptor were copied, so its number was not reused and
/// both belong to it.
fn caller_socket(listener: &OwnedFd, notif: &SeccompNotif, fd: i32) -> Option<OwnedFd> {
    let socket = provider_socket(notif.pid, fd)?;
    // SECCOMP_IOCTL_NOTIF_ID_VALID.
    let valid = ((1u64 << 30) | (8 << 16) | ((b'!' as u64) << 8) | 2) as libc::Ioctl;
    (unsafe { libc::ioctl(listener.as_raw_fd(), valid, &notif.id) } == 0).then_some(socket)
}

/// `thread` is the calling thread, and any thread of an engine may call. A
/// descriptor is fetched from its process, which Linux names by the first one.
fn provider_socket(thread: u32, fd: i32) -> Option<OwnedFd> {
    let status = std::fs::read_to_string(format!("/proc/{thread}/status")).ok()?;
    let process: u32 = status
        .lines()
        .find_map(|line| line.strip_prefix("Tgid:"))?
        .trim()
        .parse()
        .ok()?;
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, process, 0) };
    if pidfd < 0 {
        return None;
    }
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd as i32) };
    let duped = unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd.as_raw_fd(), fd, 0) };
    if duped < 0 {
        return None;
    }
    Some(unsafe { OwnedFd::from_raw_fd(duped as i32) })
}

fn emulate_loopback(listener: &OwnedFd, notif: &SeccompNotif) -> i64 {
    let nr = notif.data.nr as i64;
    if nr == libc::SYS_connect {
        return emulate_address(listener, notif, AddressCall::Connect);
    }
    if nr == libc::SYS_bind {
        return emulate_address(listener, notif, AddressCall::Bind);
    }
    if nr == libc::SYS_sendto {
        return emulate_sendto(listener, notif);
    }
    if nr == libc::SYS_sendmsg {
        return emulate_sendmsg(listener, notif);
    }
    loopback_denied()
}

enum AddressCall {
    Connect,
    Bind,
}

// Landlock ABI 3 checks creation, but cannot limit Unix connect by path.
// Keep the same private directory inode for Landlock and the supervisor.
struct ControlSocket {
    path: std::path::PathBuf,
    directory: std::fs::File,
}

impl ControlSocket {
    fn grant(set: &OwnedFd, path: &Path) -> Result<Self, &'static str> {
        let directory = super::open_dir_nofollow(path.parent().ok_or(CONFINEMENT_REFUSAL)?, false)?;
        super::require_owner_mode(&directory, 0o700)?;
        add_fd_rule(set, directory.as_raw_fd(), MAKE_SOCK | REMOVE_FILE)
            .map_err(|_| CONFINEMENT_REFUSAL)?;
        Ok(Self {
            path: path.to_owned(),
            directory,
        })
    }

    fn call(&self, socket: &OwnedFd, call: AddressCall) -> Option<i64> {
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        let mut target =
            std::path::PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()))
                .join(self.path.file_name()?);
        // Bind creates a fresh leaf. For connect, pin the socket itself so
        // a replacement or a symlink cannot redirect the checked operation.
        let leaf;
        if matches!(call, AddressCall::Connect) {
            leaf = match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(&target)
            {
                Ok(file) => file,
                Err(error) => return Some(-i64::from(error.raw_os_error()?)),
            };
            if !leaf.metadata().ok()?.file_type().is_socket() {
                return None;
            }
            target = format!("/proc/self/fd/{}", leaf.as_raw_fd()).into();
        }
        let mut bytes = (libc::AF_UNIX as u16).to_ne_bytes().to_vec();
        bytes.extend_from_slice(target.as_os_str().as_bytes());
        bytes.push(0);
        if bytes.len() > std::mem::size_of::<libc::sockaddr_un>() {
            return None;
        }
        Some(call_address(socket, call, &bytes))
    }
}

fn control_path_matches(path: &Path, address: &[u8]) -> bool {
    let Some(name) = address.strip_prefix(&(libc::AF_UNIX as u16).to_ne_bytes()) else {
        return false;
    };
    // libuv may supply a full sockaddr_un or only the used bytes.
    let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
    name == path.as_os_str().as_bytes()
}

fn emulate_control(
    listener: &OwnedFd,
    notif: &SeccompNotif,
    controls: &[ControlSocket],
) -> Option<i64> {
    let call = match i64::from(notif.data.nr) {
        libc::SYS_bind => AddressCall::Bind,
        libc::SYS_connect => AddressCall::Connect,
        _ => return None,
    };
    let [fd, address, len, ..] = notif.data.args;
    if len > std::mem::size_of::<libc::sockaddr_un>() as u64 {
        return None;
    }
    let bytes = read_remote(notif.pid, address, len as usize)?;
    let control = controls
        .iter()
        .find(|entry| control_path_matches(&entry.path, &bytes))?;
    let socket = caller_socket(listener, notif, fd as i32)?;
    control.call(&socket, call)
}

fn copied_loopback(pid: u32, address: u64, len: u64) -> Option<Vec<u8>> {
    if address == 0 || !(2..=128).contains(&len) {
        return None;
    }
    let bytes = read_remote(pid, address, len as usize)?;
    if super::sockaddr_bytes_are_loopback(&bytes) {
        Some(bytes)
    } else {
        None
    }
}

fn emulate_address(listener: &OwnedFd, notif: &SeccompNotif, call: AddressCall) -> i64 {
    let Some(bytes) = copied_loopback(notif.pid, notif.data.args[1], notif.data.args[2]) else {
        return loopback_denied();
    };
    let Some(socket) = caller_socket(listener, notif, notif.data.args[0] as i32) else {
        return loopback_denied();
    };
    call_address(&socket, call, &bytes)
}

fn call_address(socket: &OwnedFd, call: AddressCall, bytes: &[u8]) -> i64 {
    let rc = unsafe {
        let fd = socket.as_raw_fd();
        let ptr = bytes.as_ptr().cast();
        let len = bytes.len() as libc::socklen_t;
        match call {
            AddressCall::Connect => libc::connect(fd, ptr, len),
            AddressCall::Bind => libc::bind(fd, ptr, len),
        }
    };
    syscall_rc(rc)
}

fn emulate_sendto(listener: &OwnedFd, notif: &SeccompNotif) -> i64 {
    let Some(payload) = read_payload(notif.pid, notif.data.args[1], notif.data.args[2] as usize)
    else {
        return loopback_denied();
    };
    let Some(address) = copied_loopback(notif.pid, notif.data.args[4], notif.data.args[5]) else {
        return loopback_denied();
    };
    let Some(socket) = caller_socket(listener, notif, notif.data.args[0] as i32) else {
        return loopback_denied();
    };
    let rc = unsafe {
        libc::sendto(
            socket.as_raw_fd(),
            payload.as_ptr().cast(),
            payload.len(),
            notif.data.args[3] as libc::c_int,
            address.as_ptr().cast(),
            address.len() as libc::socklen_t,
        )
    };
    syscall_ssize(rc)
}

fn emulate_sendmsg(listener: &OwnedFd, notif: &SeccompNotif) -> i64 {
    let header_len = std::mem::size_of::<libc::msghdr>();
    let Some(raw) = read_remote_limited(notif.pid, notif.data.args[1], header_len, header_len)
    else {
        return loopback_denied();
    };
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    unsafe {
        std::ptr::copy_nonoverlapping(
            raw.as_ptr(),
            (&mut header as *mut libc::msghdr).cast(),
            header_len,
        );
    }
    if header.msg_controllen != 0 {
        return loopback_denied();
    }
    let name = header.msg_name as usize as u64;
    let name_len = header.msg_namelen as u64;
    let name_bytes = if name == 0 {
        if name_len != 0 {
            return loopback_denied();
        }
        None
    } else {
        let Some(bytes) = copied_loopback(notif.pid, name, name_len) else {
            return loopback_denied();
        };
        Some(bytes)
    };
    // An int in musl: a negative count becomes a huge one and is refused here.
    let iov_count: usize = header.msg_iovlen as _;
    if iov_count > 1024 {
        return loopback_denied();
    }
    let iov_size = std::mem::size_of::<libc::iovec>();
    let Some(table_len) = iov_count.checked_mul(iov_size) else {
        return loopback_denied();
    };
    let table = if iov_count == 0 {
        Vec::new()
    } else {
        let Some(bytes) = read_remote_limited(
            notif.pid,
            header.msg_iov as usize as u64,
            table_len,
            table_len,
        ) else {
            return loopback_denied();
        };
        bytes
    };
    let mut payloads = Vec::with_capacity(table.len() / iov_size);
    let mut total = 0usize;
    for chunk in table.chunks_exact(iov_size) {
        let mut iov: libc::iovec = unsafe { std::mem::zeroed() };
        unsafe {
            std::ptr::copy_nonoverlapping(
                chunk.as_ptr(),
                (&mut iov as *mut libc::iovec).cast(),
                iov_size,
            );
        }
        if total.saturating_add(iov.iov_len) > LOOPBACK_MAX_PAYLOAD {
            return loopback_denied();
        }
        total += iov.iov_len;
        let Some(payload) = read_payload(notif.pid, iov.iov_base as usize as u64, iov.iov_len)
        else {
            return loopback_denied();
        };
        payloads.push(payload);
    }
    let mut local_iov: Vec<libc::iovec> = payloads
        .iter_mut()
        .map(|buf| libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        })
        .collect();
    let mut local: libc::msghdr = unsafe { std::mem::zeroed() };
    if let Some(bytes) = name_bytes.as_ref() {
        local.msg_name = bytes.as_ptr() as *mut libc::c_void;
        local.msg_namelen = bytes.len() as libc::socklen_t;
    }
    if !local_iov.is_empty() {
        local.msg_iov = local_iov.as_mut_ptr();
        local.msg_iovlen = local_iov.len() as _;
    }
    let Some(socket) = caller_socket(listener, notif, notif.data.args[0] as i32) else {
        return loopback_denied();
    };
    let rc = unsafe {
        libc::sendmsg(
            socket.as_raw_fd(),
            &local,
            notif.data.args[2] as libc::c_int,
        )
    };
    syscall_ssize(rc)
}

fn read_payload(pid: u32, address: u64, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if address == 0 || len > LOOPBACK_MAX_PAYLOAD {
        return None;
    }
    read_remote_limited(pid, address, len, LOOPBACK_MAX_PAYLOAD)
}

fn read_remote(pid: u32, address: u64, len: usize) -> Option<Vec<u8>> {
    read_remote_limited(pid, address, len, 128)
}

fn read_remote_limited(pid: u32, address: u64, len: usize, max: usize) -> Option<Vec<u8>> {
    if address == 0 || len == 0 || len > max {
        return None;
    }
    let mut bytes = vec![0u8; len];
    let local = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: len,
    };
    let remote = libc::iovec {
        iov_base: address as usize as *mut libc::c_void,
        iov_len: len,
    };
    let read = unsafe { libc::process_vm_readv(pid as libc::pid_t, &local, 1, &remote, 1, 0) };
    if read == len as isize {
        Some(bytes)
    } else {
        None
    }
}

pub(super) fn uses_system_node(role: &Role) -> bool {
    super::resolved_executable(Path::new("/usr/bin/node"))
        .is_ok_and(|node| role.executables.contains(&node))
}

fn grant_role(set: &OwnedFd, role: &Role) -> Result<Vec<ControlSocket>, &'static str> {
    // Landlock does not restrict stat. A directory rule on an ancestor would
    // cover the Home, and a later deny cannot punch that hole. An empty
    // literal is not a directory inode, so it refuses the plan.
    if role
        .metadata_literals
        .iter()
        .chain(&role.metadata_dirs)
        .any(|path| path.as_os_str().is_empty())
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    let browser = role.script == Some(ScriptRole::BrowserWithNode);
    let write_access = if browser {
        DIR_WRITE & !MAKE_SOCK
    } else {
        DIR_WRITE
    };
    // Reading a file and listing a folder are separate rights. An unlisted
    // folder and everything below it gets no right to list.
    let without_listing = |dir: &std::path::PathBuf, access: u64| {
        if role.unlisted_dirs.contains(dir) {
            access & !READ_DIR
        } else {
            access
        }
    };
    for dir in role.writable_dirs.iter().chain(role.existing_writes.iter()) {
        grant(set, dir, without_listing(dir, write_access), true)?;
    }
    for file in &role.files {
        grant(set, file, READ_FILE | WRITE_FILE | TRUNCATE, true)?;
    }
    let mut controls = Vec::new();
    if browser {
        // Node initializes OpenSSL even for a local control stream. Its
        // default configuration is optional and independent of Node's prefix.
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open("/etc/ssl/openssl.cnf")
        {
            Ok(file) if file.metadata().is_ok_and(|meta| meta.is_file()) => {
                add_fd_rule(set, file.as_raw_fd(), READ_FILE).map_err(|_| CONFINEMENT_REFUSAL)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(CONFINEMENT_REFUSAL),
        }
        for path in &role.sockets {
            controls.push(ControlSocket::grant(set, path)?);
        }
    } else {
        for dir in &role.socket_dirs {
            grant(set, dir, MAKE_SOCK | REMOVE_FILE | READ_DIR, true)?;
        }
    }
    for path in &role.executables {
        grant(set, path, EXECUTE | READ_FILE, false)?;
    }
    for dir in &role.executable_trees {
        grant(set, dir, EXECUTE | READ_FILE | READ_DIR, true)?;
    }
    for dir in &role.read_dirs {
        grant(set, dir, without_listing(dir, READ_FILE | READ_DIR), false)?;
    }
    for dir in &role.required_read_dirs {
        grant(set, dir, READ_FILE | READ_DIR, true)?;
    }
    for file in &role.read_files {
        grant(set, file, READ_FILE, true)?;
    }
    for file in &role.literal_reads {
        grant(set, file, READ_FILE, false)?;
    }
    for file in role.terminal.iter().chain(&role.devices) {
        grant(set, file, READ_FILE | WRITE_FILE, true)?;
    }
    if browser && uses_system_node(role) {
        // Distribution builds of Node load these built-ins from disk.
        for path in [
            "/usr/share/nodejs/acorn/dist/acorn.js",
            "/usr/share/nodejs/acorn-walk/dist/walk.js",
            "/usr/share/nodejs/cjs-module-lexer/lexer.js",
            "/usr/share/nodejs/cjs-module-lexer/dist/lexer.js",
            "/usr/share/nodejs/undici/undici-fetch.js",
        ] {
            grant(set, Path::new(path), READ_FILE, false)?;
        }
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
    Ok(controls)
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
    use super::{filter, Network, Path, Role, ScriptRole, SUPERVISOR_FD};

    // Evaluate the emitted instructions so a comparison in the wrong
    // argument slot or a jump past a denial also fails the test.
    fn permits(program: &[libc::sock_filter], nr: i64, args: [u32; 3]) -> bool {
        verdict(program, nr, args) == libc::SECCOMP_RET_ALLOW
    }

    fn verdict(program: &[libc::sock_filter], nr: i64, args: [u32; 3]) -> u32 {
        wide_verdict(program, nr, args.map(u64::from))
    }

    fn wide_verdict(program: &[libc::sock_filter], nr: i64, args: [u64; 3]) -> u32 {
        let mut words = [0u32; 16];
        words[0] = nr as u32;
        words[1] = if cfg!(target_arch = "aarch64") {
            0xc000_00b7
        } else {
            0xc000_003e
        };
        for (index, value) in args.into_iter().enumerate() {
            words[4 + index * 2] = value as u32;
            words[5 + index * 2] = (value >> 32) as u32;
        }
        let mut pc = 0;
        let mut acc = 0;
        loop {
            let op = &program[pc];
            pc += 1;
            match op.code {
                0x20 => acc = words[op.k as usize / 4],
                0x15 => pc += usize::from(if acc == op.k { op.jt } else { op.jf }),
                0x54 => acc &= op.k,
                0x06 => return op.k,
                _ => panic!("unsupported filter opcode {}", op.code),
            }
        }
    }

    #[test]
    fn only_browser_node_reads_the_openssl_config_among_local_scripts() {
        let config = "/etc/ssl/openssl.cnf";
        let certificates = "/etc/ssl/certs/ca-certificates.crt";
        for script in [ScriptRole::Shell, ScriptRole::BrowserWithNode] {
            let role = Role {
                script: Some(script),
                children: true,
                ..Role::default()
            };
            let can_open = |path: &str| {
                let output = super::build(Path::new("/bin/sh"), None, &role)
                    .unwrap()
                    .args(["-c", "printf ready; : < \"$1\"", "sh", path])
                    .output()
                    .unwrap();
                assert_eq!(output.stdout, b"ready");
                output.status.success()
            };
            assert_eq!(
                can_open(config),
                role.script == Some(ScriptRole::BrowserWithNode) && Path::new(config).is_file()
            );
            assert!(!can_open(certificates));
        }
    }

    #[test]
    fn browser_control_address_matches_only_the_configured_unix_path() {
        let path = Path::new("/tmp/private/control.sock");
        let matches = |family: i32, name: &[u8]| {
            let mut bytes = (family as u16).to_ne_bytes().to_vec();
            bytes.extend_from_slice(name);
            super::control_path_matches(path, &bytes)
        };
        assert!(matches(libc::AF_UNIX, b"/tmp/private/control.sock"));
        assert!(matches(libc::AF_UNIX, b"/tmp/private/control.sock\0\0"));
        assert!(!matches(libc::AF_INET, b"/tmp/private/control.sock"));
        assert!(!matches(libc::AF_INET6, b"/tmp/private/control.sock"));
        assert!(!matches(libc::AF_UNIX, b"\0/tmp/private/control.sock"));
        assert!(!matches(libc::AF_UNIX, b"/tmp/other/control.sock"));
        assert!(!matches(libc::AF_UNIX, b"/tmp/private/control.sock.extra"));
        assert!(!matches(libc::AF_UNIX, b"control.sock"));
    }

    #[test]
    fn browser_control_stream_requires_a_plan_and_checked_addresses() {
        let mut role = Role {
            script: Some(ScriptRole::BrowserWithNode),
            children: true,
            ..Role::default()
        };
        let empty = filter(true, &role, None);
        let denied = libc::SECCOMP_RET_ERRNO | libc::EACCES as u32;
        let stream = (libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC) as u32;
        let unix = [libc::AF_UNIX as u32, stream, 0];
        assert_eq!(verdict(&empty, libc::SYS_socket, unix), denied);
        role.sockets.push("/tmp/private/control.sock".into());
        role.socket_dirs.push("/tmp/private".into());
        let program = filter(true, &role, Some(SUPERVISOR_FD));
        jumps_stay_inside(&program);
        assert!(permits(&program, libc::SYS_socket, unix));
        for family in [libc::AF_INET, libc::AF_INET6] {
            assert_eq!(
                verdict(&program, libc::SYS_socket, [family as u32, stream, 0]),
                denied
            );
        }
        assert_eq!(
            verdict(
                &program,
                libc::SYS_socket,
                [unix[0], libc::SOCK_DGRAM as u32, 0]
            ),
            denied
        );
        for call in [libc::SYS_connect, libc::SYS_bind] {
            assert_eq!(verdict(&empty, call, [0; 3]), denied);
            assert_eq!(
                verdict(&program, call, [0; 3]),
                libc::SECCOMP_RET_USER_NOTIF
            );
        }
        for call in [libc::SYS_listen, libc::SYS_accept4, libc::SYS_shutdown] {
            assert_eq!(verdict(&empty, call, [0; 3]), denied);
            assert!(permits(&program, call, [0; 3]));
        }
        assert!(permits(
            &program,
            libc::SYS_sendmsg,
            [SUPERVISOR_FD as u32, 0, 0]
        ));
        for call in [
            libc::SYS_sendmsg,
            libc::SYS_sendto,
            libc::SYS_sendmmsg,
            libc::SYS_setsockopt,
        ] {
            assert_eq!(verdict(&program, call, [3, 0, 0]), denied);
        }
    }

    #[test]
    fn script_start_and_browser_pipe_calls_are_scoped_to_their_roles() {
        for script in [
            None,
            Some(ScriptRole::Shell),
            Some(ScriptRole::BrowserWithNode),
        ] {
            let shell = script.is_some();
            let browser = script == Some(ScriptRole::BrowserWithNode);
            let role = Role {
                script,
                children: true,
                ..Role::default()
            };
            let program = filter(true, &role, None);
            jumps_stay_inside(&program);
            let allows = |nr, args| permits(&program, nr, args);
            assert_eq!(allows(libc::SYS_getcwd, [0; 3]), shell);
            assert_eq!(
                allows(libc::SYS_fcntl, [3, libc::F_DUPFD as u32, 10]),
                shell
            );
            // Every helper may hold a second handle to its own open file.
            assert!(allows(
                libc::SYS_fcntl,
                [3, libc::F_DUPFD_CLOEXEC as u32, 10]
            ));
            assert_eq!(allows(libc::SYS_umask, [0; 3]), shell);
            assert!(allows(libc::SYS_fcntl, [3, libc::F_SETFD as u32, 0]));
            assert!(!allows(libc::SYS_fcntl, [3, libc::F_SETOWN as u32, 0]));
            for call in [libc::SYS_faccessat, libc::SYS_faccessat2] {
                assert!(allows(call, [0, 1, libc::F_OK as u32]));
                assert!(allows(call, [0, 0, libc::X_OK as u32]));
                assert_eq!(allows(call, [0, 0, libc::R_OK as u32]), !shell);
            }
            let pair = [
                libc::AF_UNIX as u32,
                (libc::SOCK_STREAM | libc::SOCK_CLOEXEC) as u32,
                0,
            ];
            assert_eq!(allows(libc::SYS_socketpair, pair), browser);
            assert!(!allows(
                libc::SYS_socketpair,
                [libc::AF_INET as u32, pair[1], 0]
            ));
            assert!(!allows(
                libc::SYS_socketpair,
                [pair[0], libc::SOCK_DGRAM as u32, 0]
            ));
            assert!(!allows(libc::SYS_socket, pair));
            assert_eq!(allows(libc::SYS_setsid, [0; 3]), browser);
            assert_eq!(allows(libc::SYS_uname, [0; 3]), browser);
            #[cfg(target_arch = "x86_64")]
            {
                assert_eq!(allows(libc::SYS_access, [1, libc::F_OK as u32, 0]), browser);
                for mode in [libc::R_OK, libc::W_OK, libc::X_OK] {
                    assert!(!allows(libc::SYS_access, [1, mode as u32, 0]));
                }
            }
            for call in [libc::SYS_sched_getparam, libc::SYS_sched_getscheduler] {
                assert_eq!(allows(call, [0; 3]), browser, "syscall {call}");
            }
            for call in [
                libc::SYS_sched_setparam,
                libc::SYS_sched_setscheduler,
                libc::SYS_sched_setattr,
                libc::SYS_sched_setaffinity,
                libc::SYS_setpriority,
            ] {
                assert!(!allows(call, [0; 3]), "syscall {call}");
            }
            // A helper with child programs reads their outputs without waiting.
            let waits = [3, libc::FIONBIO as u32, 0];
            assert!(allows(libc::SYS_ioctl, waits));
            let childless = Role {
                children: false,
                script: None,
                ..Role::default()
            };
            assert!(!permits(
                &filter(true, &childless, None),
                libc::SYS_ioctl,
                waits
            ));
            assert!(!allows(libc::SYS_ioctl, [3, 0, 0]));
            assert!(!allows(libc::SYS_fchmodat, [0; 3]));
            assert!(!allows(libc::SYS_kill, [1, libc::SIGTERM as u32, 0]));
        }
    }

    #[test]
    fn the_storage_engines_mode_request_is_answered_and_changes_nothing() {
        let ipfs = Role {
            network: Network::Ipfs,
            storage: true,
            children: true,
            ..Role::default()
        };
        let program = filter(true, &ipfs, None);
        jumps_stay_inside(&program);
        let done = libc::SECCOMP_RET_ERRNO;
        let refused = libc::SECCOMP_RET_ERRNO | libc::EACCES as u32;
        for mode in 0..=0o7777 {
            let expected = if mode == 0o600 { done } else { refused };
            assert_eq!(
                verdict(&program, libc::SYS_fchmodat, [0, 0, mode]),
                expected
            );
        }
        assert_eq!(verdict(&program, libc::SYS_fchmod, [3, 0o600, 0]), refused);
        let parent_ends = [libc::PR_SET_PDEATHSIG as u32, libc::SIGTERM as u32, 0];
        assert!(permits(&program, libc::SYS_prctl, parent_ends));
        assert!(!permits(
            &program,
            libc::SYS_prctl,
            [libc::PR_SET_DUMPABLE as u32, 0, 0]
        ));
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            assert!(!permits(&program, libc::SYS_kill, [1, signal as u32, 0]));
        }
        let kind = (libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC) as u32;
        let pair = [libc::AF_UNIX as u32, kind, 0];
        assert!(permits(&program, libc::SYS_socketpair, pair));
        assert!(!permits(&program, libc::SYS_socket, pair));
        let other = filter(true, &Role::default(), None);
        assert_eq!(verdict(&other, libc::SYS_fchmodat, [0, 0, 0o600]), refused);
    }

    /// The address of a new limit can hold the number of `socket` in its upper
    /// half. No rule after the limits rule may take it for that call.
    #[test]
    fn only_the_own_limits_are_read_and_none_is_changed() {
        let bpf = |code, k| libc::sock_filter {
            code,
            jt: 0,
            jf: 0,
            k,
        };
        let allow = bpf(0x06, libc::SECCOMP_RET_ALLOW);
        let deny = bpf(0x06, libc::SECCOMP_RET_ERRNO | libc::EACCES as u32);
        let domains = [libc::AF_UNIX, libc::AF_INET, libc::AF_INET6];
        let types = [libc::SOCK_STREAM as u32, libc::SOCK_DGRAM as u32];
        let check = |program: &[libc::sock_filter], limits: i64, socket: i64| {
            jumps_stay_inside(program);
            let answer = |args| wide_verdict(program, limits, args);
            let own = [0, libc::RLIMIT_NOFILE as u64, 0];
            assert_eq!(answer(own), allow.k);
            for pid in [0, 1, 2, 10, 4242] {
                for resource in 0..16 {
                    for new in [1, 0xffff_0000, 1 << 32, (socket as u64) << 32] {
                        assert_eq!(answer([pid, resource, new]), deny.k);
                    }
                    if pid != 0 {
                        assert_eq!(answer([pid, resource, 0]), deny.k);
                    }
                }
            }
        };
        // prlimit64 and socket on x86_64 and on aarch64.
        for (limits, socket) in [(302, 41), (261, 198)] {
            let mut program = vec![bpf(0x20, 0)];
            super::push_own_limits(&mut program, limits, deny, allow);
            super::push_socket_domain(&mut program, socket, &domains, &types, deny, allow);
            program.push(deny);
            check(&program, limits, socket);
        }
        for network in [Network::None, Network::Exit, Network::Ipfs] {
            let mut role = Role {
                network,
                ..Role::default()
            };
            for sockets in [vec![], vec!["/tmp/private/control.sock".into()]] {
                role.sockets = sockets;
                let program = filter(true, &role, None);
                check(&program, libc::SYS_prlimit64, libc::SYS_socket);
            }
        }
    }

    #[test]
    fn a_stdio_provider_only_tightens_its_own_limits() {
        let role = Role {
            tightens: true,
            ..Role::default()
        };
        let program = filter(false, &role, None);
        jumps_stay_inside(&program);
        let limits = |pid, resource: u32, new| {
            wide_verdict(
                &program,
                libc::SYS_prlimit64,
                [pid, u64::from(resource), new],
            ) == libc::SECCOMP_RET_ALLOW
        };
        let files: u32 = libc::RLIMIT_NOFILE as _;
        let core: u32 = libc::RLIMIT_CORE as _;
        let size: u32 = libc::RLIMIT_FSIZE as _;
        assert!(limits(0, files, 0x1000) && limits(0, core, 0x1000));
        assert!(limits(0, size, 0));
        assert!(!limits(0, size, 0x1000));
        assert!(!limits(1, files, 0x1000) && !limits(1 << 32, files, 0x1000));
        let prctl =
            |option: i32, value| permits(&program, libc::SYS_prctl, [option as u32, value, 0]);
        assert!(prctl(libc::PR_SET_DUMPABLE, 0));
        assert!(!prctl(libc::PR_SET_DUMPABLE, 1));
        assert!(prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER));
        assert!(!prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_STRICT));
        assert!(!prctl(libc::PR_SET_PDEATHSIG, 0));
        assert!(!permits(&program, libc::SYS_seccomp, [1, 0, 0]));
        assert!(!permits(
            &program,
            libc::SYS_socket,
            [libc::AF_INET as u32, 1, 0]
        ));
    }

    #[test]
    fn the_hand_over_is_closed_before_the_provider_starts() {
        let last = super::closing_filter();
        jumps_stay_inside(&last);
        let sendmsg = |fd| permits(&last, libc::SYS_sendmsg, [fd, 0, 0]);
        assert!(!sendmsg(SUPERVISOR_FD as u32));
        assert!(sendmsg(3));
        let option = |name: i32| permits(&last, libc::SYS_prctl, [name as u32, 2, 0]);
        assert!(!option(libc::PR_SET_SECCOMP));
        assert!(option(libc::PR_SET_PDEATHSIG));
        assert!(permits(&last, libc::SYS_read, [SUPERVISOR_FD as u32, 0, 0]));
    }

    #[test]
    fn only_a_handed_over_listener_is_taken() {
        use std::os::{fd::AsRawFd, unix::thread::JoinHandleExt};
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        std::io::Write::write_all(&mut &theirs, b"x").unwrap();
        assert!(super::recv_listener(ours.as_raw_fd()).is_none());

        // A signal that this thread handles does not end the wait.
        extern "C" fn handled(_: libc::c_int) {}
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handled as *const () as libc::sighandler_t;
            let old = std::ptr::null_mut();
            assert_eq!(libc::sigaction(libc::SIGUSR2, &action, old), 0);
        }
        let wait = std::thread::spawn(move || super::recv_listener(ours.as_raw_fd()).is_some());
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            unsafe { libc::pthread_kill(wait.as_pthread_t() as _, libc::SIGUSR2) };
        }
        let file = std::fs::File::open("/dev/null").unwrap();
        let sent = super::send_listener(theirs.as_raw_fd(), file.as_raw_fd());
        assert!(wait.join().unwrap());
        sent.unwrap();
    }

    fn jumps_stay_inside(program: &[libc::sock_filter]) {
        assert!(program.len() <= u16::MAX as usize);
        for (index, instruction) in program.iter().enumerate() {
            if instruction.code & 0x07 != 0x05 {
                continue;
            }
            let next = index + 1;
            assert!(
                next + (instruction.jt as usize) < program.len(),
                "jt leaves the program at {index}"
            );
            assert!(
                next + (instruction.jf as usize) < program.len(),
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
            storage: true,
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
        const { assert!(SUPERVISOR_FD > 256) };
        let media = Role {
            children: true,
            ..Role::default()
        };
        let program = filter(true, &media, None);
        assert!(program.iter().any(|insn| insn.k == libc::SYS_pipe2 as u32));
        match super::super::linux_syscall_number("dup2", std::env::consts::ARCH) {
            Some(dup2) => {
                assert!(program.iter().any(|insn| insn.k == dup2 as u32));
                #[cfg(target_arch = "x86_64")]
                assert_eq!(dup2, libc::SYS_dup2);
            }
            None => assert!(program.iter().all(|insn| insn.k != 33)),
        }
        let renameat =
            super::super::linux_syscall_number("renameat", std::env::consts::ARCH).unwrap();
        assert!(program.iter().any(|insn| insn.k == renameat as u32));
        assert!(program.iter().any(|insn| insn.k == libc::SYS_linkat as u32));
        #[cfg(target_arch = "x86_64")]
        assert_eq!(renameat, libc::SYS_renameat);
        if let Some(vfork) = super::super::linux_syscall_number("vfork", std::env::consts::ARCH) {
            assert!(program.iter().any(|insn| insn.k == vfork as u32));
            #[cfg(target_arch = "x86_64")]
            assert_eq!(vfork, libc::SYS_vfork);
        }
        assert!(program.iter().any(|insn| insn.k == libc::SYS_dup3 as u32));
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
        // Asking about a file opens nothing, so every helper may, by each name.
        #[cfg(target_arch = "x86_64")]
        for call in [libc::SYS_stat, libc::SYS_lstat, libc::SYS_newfstatat] {
            assert!(program.iter().any(|insn| insn.k == call as u32), "{call}");
        }
    }

    #[test]
    fn linux_address_families_match_the_loopback_bytes() {
        assert_eq!(libc::AF_INET as u16, 2);
        assert_eq!(libc::AF_INET6 as u16, 10);
    }
}
