//! B3 provider filter programs, rendered without a kernel dependency.
use super::rights::AdmittedRights;
use super::rights_table::RuntimeProviderId;
use super::seccomp_list::{linux_seccomp_list, AuditArch};

type Instruction = [u32; 4]; // classic BPF: code, true jump, false jump, operand
const DENY: u32 = 0x0005_000d; // SECCOMP_RET_ERRNO | EACCES
const ALLOW: u32 = 0x7fff_0000;
const NUMBERS: &str = concat!(
    "arch_prctl:158:- close:3:57 epoll_create1:291:20 epoll_ctl:233:21 epoll_pwait:281:22 epoll_wait:232:- ",
    "eventfd2:290:19 execve:59:221 execveat:322:281 exit:60:93 exit_group:231:94 faccessat:269:48 ",
    "fchmod:91:52 fcntl:72:25 fdatasync:75:83 flock:73:32 fstat:5:80 fsync:74:82 ",
    "ftruncate:77:46 futex:202:98 getdents64:217:61 geteuid:107:175 getrandom:318:278 linkat:265:37 ",
    "lseek:8:62 mkdir:83:- mkdirat:258:34 mmap:9:222 mprotect:10:226 munmap:11:215 ",
    // `set_tid_address` is musl 1.2.5 `__init_tp` on both arches. It stores this
    // thread's clear_child_tid and returns the thread id. Localhost, object, and
    // chain list it. Model also needs it for release musl startup; Did and Wallet do without it.
    "set_tid_address:218:96 ",
    "newfstatat:262:79 openat:257:56 openat2:437:437 poll:7:- ppoll:271:73 pread64:17:67 ",
    "prlimit64:302:261 pwrite64:18:68 read:0:63 readlinkat:267:78 readv:19:65 rename:82:- ",
    "renameat:-:38 renameat2:316:276 rmdir:84:- rseq:334:293 rt_sigaction:13:134 socketpair:53:199 statx:332:291 ",
    "sysinfo:99:179 uname:63:160 unlink:87:- unlinkat:263:35 write:1:64 writev:20:66 ",
    "clone:56:220 clone3:435:435 prctl:157:167 getcwd:79:17 sigaltstack:131:132 rt_sigreturn:15:139 ",
    // libc 0.2.189 SYS_membarrier is 324 on x86_64 and 283 on aarch64, in both
    // gnu and musl. Only the worker argument rules admit it, and only for
    // commands 32 and 64 with flags 0. Other providers keep the default deny.
    "membarrier:324:283 ",
    // Rust 1.95 `std::thread::sleep` is `clock_nanosleep(CLOCK_MONOTONIC, 0)`.
    // libc 0.2.189 numbers: 230 on x86_64, 115 on aarch64, gnu and musl.
    // The worker rule admits that clock and relative flags only. `nanosleep`
    // stays denied: glibc 2.39 and musl implement it as `clock_nanosleep`.
    "clock_nanosleep:230:115 ",
    // Linux probe rows. The measured x86-only dup2, getpgrp, and readlink
    // have no AArch64 syscall or libc::SYS_* constant; '-' excludes each there.
    "accept:43:202 shutdown:48:210 accept4:288:242 bind:49:200 connect:42:203 dup2:33:- getpgrp:111:- getpid:39:172 getsockopt:55:209 kill:62:129 listen:50:201 pipe2:293:59 readlink:89:- recvfrom:45:207 rt_sigprocmask:14:135 sendto:44:206 setpgid:109:154 socket:41:198 waitid:247:95 ",
    // Chain network stack. `sendmmsg` is glibc DNS; `setsockopt` is argument-checked.
    // `open`, `stat`, and `lstat` are the x86_64 musl 1.2.5 forms of `openat`,
    // `statx`, and `newfstatat`. aarch64 musl has none of those three.
    // `recvmsg` is musl 1.2.5 `res_msend` (UDP and its TCP fallback, flags 0).
    // `restart_syscall` goes on with a timed wait after a stop. See `ENGINE_ONLY`.
    "sendmmsg:307:269 setsockopt:54:208 open:2:- stat:4:- lstat:6:- recvmsg:47:212 restart_syscall:219:128 ",
    "clock_gettime:228:113 nanosleep:35:101 gettid:186:178 sched_yield:24:124 set_robust_list:273:99",
);

// An absent cell excludes that call by policy on this architecture. An absent
// row is not admitted: the caller drops it, and the filter's default is deny.
pub(super) fn number(name: &str, arch: AuditArch) -> Option<u32> {
    let row = NUMBERS
        .split_whitespace()
        .find(|row| row.split(':').next() == Some(name))?;
    let cell = row
        .split(':')
        .nth(match arch {
            AuditArch::X86_64 => 1,
            AuditArch::Aarch64 => 2,
        })
        .unwrap();
    (cell != "-").then(|| cell.parse().expect("invalid syscall number"))
}

fn stmt(code: u32, k: u32) -> Instruction {
    [code, 0, 0, k]
}
fn jump(code: u32, k: u32, jt: u32, jf: u32) -> Instruction {
    [code, jt, jf, k]
}

// The model's measured argument rules, packed as code:jt:jf:k. Seven syscall
// operands are filled from NUMBERS below. The suffix is the measured program:
// clone tests CLONE_THREAD and then the exact measured vfork flags, fcntl admits F_GETFD,
// F_DUPFD_CLOEXEC, F_GETFL and F_SETFL, and socket admits AF_UNIX only.
const MODEL_RULES: &str = concat!(
    "0015000100000000 0006000000050026 0015000600000000 0020000000000010 0045000100010000 000600007fff0000 ",
    "0015000100004111 000600007fff0000 000600000005000d 0015000400000000 0020000000000010 0015000100000001 ",
    "000600007fff0000 000600000005000d 0015000700000000 0020000000000018 0015030000000001 0015020000000406 ",
    "0015010000000003 0015000100000004 000600007fff0000 000600000005000d 0015000a00000000 0020000000000010 ",
    "0015000700000000 0020000000000014 0015000500000000 0020000000000020 0015000300000000 0020000000000024 ",
    "0015000100000000 000600007fff0000 000600000005000d 0015000800000000 0020000000000018 00540000fffffe7f ",
    "0015030000000000 0015020000000001 0015010000000009 001500010000000a 000600007fff0000 000600000005000d ",
    "0015000400000000 0020000000000010 0015000100000001 000600007fff0000 000600000005000d 000600000005000d",
);

#[allow(dead_code)] // The unsupported-OS check compiles this file without the Linux installer.
#[rustfmt::skip]
pub(super) fn program(
    provider: RuntimeProviderId,
    admitted: &AdmittedRights,
    arch: AuditArch,
) -> Vec<Instruction> {
    let audit: u32 = match arch { AuditArch::X86_64 => 0xc000_003e, AuditArch::Aarch64 => 0xc000_00b7 };
    let mut code = vec![
        stmt(0x20, 4), jump(0x15, audit, 1, 0), stmt(6, DENY),
        stmt(0x20, 0), jump(0x35, 0x4000_0000, 0, 1), stmt(6, DENY),
    ];
    for name in linux_seccomp_list(provider, admitted, arch) {
        let nr = number(name, arch).expect("listed syscall needs an architecture number");
        code.extend([jump(0x15, nr, 0, 1), stmt(6, ALLOW)]);
    }
    // Every helper with files allows `openat`; x86_64 musl uses `open` for the same calls.
    if !matches!(provider, RuntimeProviderId::Worker) {
        code.extend(musl_open_rule(arch));
    }
    if matches!(provider, RuntimeProviderId::Worker) {
        code.extend(worker_argument_rules(arch));
    } else if matches!(provider, RuntimeProviderId::Model) {
        code.extend(thread_argument_rules(arch));
    } else if matches!(provider, RuntimeProviderId::Chain) {
        code.extend(chain_argument_rules(arch));
    } else {
        // Localhost and object `remove_dir_all` pass the directory fd to
        // `fdopendir`. Chain keeps its own fcntl commands.
        if matches!(
            provider,
            RuntimeProviderId::Localhost | RuntimeProviderId::Object
        ) {
            code.extend(object_directory_fcntl(arch));
        }
        if matches!(provider, RuntimeProviderId::Object) {
            code.extend(object_futex_wake(arch));
        }
        code.push(stmt(6, DENY));
    }
    code
}

// Worker-only argument rules: full-width prctl fields, thread-only clone.
// The flag mask covers glibc threads and musl threads with CLONE_DETACHED.
fn worker_argument_rules(arch: AuditArch) -> Vec<Instruction> {
    let nr = |name| number(name, arch).expect("worker syscall number");
    // Wasmtime 48.0.9 unix/signals.rs:184-192 returns from its handler after
    // changing ucontext to the trap continuation (:348). Linux rt_sigreturn
    // restores registers, signal mask and alternate stack from that frame.
    // It has no syscall arguments on either supported architecture; argument
    // registers hold arbitrary interrupted values. BPF cannot inspect the frame.
    let mut code = vec![
        jump(0x15, nr("rt_sigreturn"), 0, 1),
        stmt(6, ALLOW),
        jump(0x15, nr("clone3"), 0, 1),
        stmt(6, 0x0005_0026),
    ];
    // Wasmtime 48.0.9 publishes Linux aarch64 JIT code through membarrier
    // (wasmtime-internal-jit-icache-coherence-48.0.9/src/libc.rs:50-82).
    // Command 32 is PRIVATE_EXPEDITED_SYNC_CORE. On EPERM the process has not
    // registered, so Wasmtime calls command 64 and then 32 again. Flags are 0.
    // Command 1 is MEMBARRIER_CMD_GLOBAL, a system-wide barrier, and stays
    // refused. On a kernel without the sync-core commands, the worker fails
    // closed. That is acceptable. libc's syscall wrapper leaves unused
    // argument registers alone, so only the command and the flags are checked.
    code.extend([
        jump(0x15, nr("membarrier"), 0, 11),
        stmt(0x20, 16),
        jump(0x15, 32, 1, 0),
        jump(0x15, 64, 0, 7),
        stmt(0x20, 20),
        jump(0x15, 0, 0, 5),
        stmt(0x20, 24),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 28),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    code.extend([
        jump(0x15, nr("clone"), 0, 9),
        stmt(0x20, 20),
        jump(0x15, 0, 0, 6),
        stmt(0x20, 16),
        jump(0x45, 0x10000, 0, 4),
        stmt(0x54, !0x007d_0f00),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
        stmt(6, DENY),
    ]);
    // Query only our own limits, with a full-width null new_limit pointer.
    code.extend([
        jump(0x15, nr("prlimit64"), 0, 10),
        stmt(0x20, 16),
        jump(0x15, 0, 0, 7),
        stmt(0x20, 20),
        jump(0x15, 0, 0, 5),
        stmt(0x20, 32),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 36),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
        // WAIT, WAKE, WAIT_BITSET and WAKE_BITSET, optionally PRIVATE/CLOCK_REALTIME.
        jump(0x15, nr("futex"), 0, 8),
        stmt(0x20, 24),
        stmt(0x54, !0x180),
        jump(0x15, 0, 3, 0),
        jump(0x15, 1, 2, 0),
        jump(0x15, 9, 1, 0),
        jump(0x15, 10, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // Wasmtime 48 unix/signals.rs queries with (NULL, &old), then registers
    // and disables with (&stack, NULL). BPF cannot read stack_t through a
    // pointer. Admit only these one-way forms, checking both pointer halves;
    // the kernel validates stack flags and size. Other providers keep EACCES.
    code.extend([
        jump(0x15, nr("sigaltstack"), 0, 16),
        stmt(0x20, 16),
        jump(0x15, 0, 0, 8),
        stmt(0x20, 20),
        jump(0x15, 0, 0, 6),
        stmt(0x20, 24),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 28),
        jump(0x15, 0, 0, 1),
        stmt(6, DENY),
        stmt(6, ALLOW),
        stmt(0x20, 24),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 28),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // The Load reader can set only O_NONBLOCK on its own stdin pipe.
    // Check both halves of each argument, including the descriptor.
    // Musl's fcntl ORs O_LARGEFILE into F_SETFL (0x8800 on x86_64, 0x20800
    // on aarch64). That wider flag stays denied. The worker issues the
    // syscall directly so the kernel sees O_NONBLOCK alone.
    let mut stdin_nonblocking = Vec::new();
    for (word, expected) in [0, 0, 4, 0, 0x800, 0].into_iter().enumerate() {
        stdin_nonblocking.extend([
            stmt(0x20, 16 + word as u32 * 4),
            jump(0x15, expected, 1, 0),
            stmt(6, DENY),
        ]);
    }
    stdin_nonblocking.push(stmt(6, ALLOW));
    code.push(jump(0x15, nr("fcntl"), 0, stdin_nonblocking.len() as u32));
    code.extend(stdin_nonblocking);
    let mut prctl = Vec::new();
    for word in 0..10 {
        prctl.extend([
            stmt(0x20, 16 + word * 4),
            jump(0x15, if word == 0 { 4 } else { 0 }, 1, 0),
            stmt(6, DENY),
        ]);
    }
    prctl.push(stmt(6, ALLOW));
    code.push(jump(0x15, nr("prctl"), 0, prctl.len() as u32));
    code.extend(prctl);
    // Deadline ticker and the v2 stop grace: clock_nanosleep(CLOCK_MONOTONIC, 0).
    // Linux CLOCK_MONOTONIC is 1. Flags 0 is a relative sleep. TIMER_ABSTIME,
    // other clocks, and the high halves stay denied. The timespec pointers
    // are addresses, so they are not checked.
    let mut ticker_sleep = Vec::new();
    for (word, expected) in [1u32, 0, 0, 0].into_iter().enumerate() {
        ticker_sleep.extend([
            stmt(0x20, 16 + word as u32 * 4),
            jump(0x15, expected, 1, 0),
            stmt(6, DENY),
        ]);
    }
    ticker_sleep.push(stmt(6, ALLOW));
    code.push(jump(
        0x15,
        nr("clock_nanosleep"),
        0,
        ticker_sleep.len() as u32,
    ));
    code.extend(ticker_sleep);
    code.push(stmt(6, DENY));
    code
}

#[cfg(any(
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    test
))]
fn helper_number(name: &str, arch: AuditArch) -> Option<u32> {
    number(name, arch).or(match (name, arch) {
        // `brk` stays out of NUMBERS. Helpers still need it for the C heap.
        ("brk", AuditArch::X86_64) => Some(12),
        ("brk", AuditArch::Aarch64) => Some(214),
        ("ioctl", AuditArch::X86_64) => Some(16),
        ("ioctl", AuditArch::Aarch64) => Some(29),
        _ => None,
    })
}

#[cfg(any(
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    test
))]
const PR_SET_NAME: u32 = 15;

#[cfg(any(
    all(
        not(elastos_unsupported_os_check),
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    test
))]
pub(super) fn helper_program(
    network: super::helper_plan::NetworkPolicy,
    arch: AuditArch,
) -> Vec<Instruction> {
    let audit = match arch {
        AuditArch::X86_64 => 0xc000_003e,
        AuditArch::Aarch64 => 0xc000_00b7,
    };
    let mut code = vec![
        stmt(0x20, 4),
        jump(0x15, audit, 1, 0),
        stmt(6, DENY),
        stmt(0x20, 0),
        jump(0x35, 0x4000_0000, 0, 1),
        stmt(6, DENY),
    ];
    let mut names = String::from(
        "execve execveat read write close openat newfstatat fstat mmap mprotect munmap futex \
         rt_sigaction rt_sigprocmask rt_sigreturn sigaltstack exit exit_group set_tid_address \
         getcwd getrandom getpid geteuid fcntl poll ppoll unlink unlinkat clock_gettime nanosleep \
         clock_nanosleep gettid sched_yield set_robust_list statx readlinkat writev readv lseek \
         arch_prctl rseq getdents64 pread64 pwrite64 pipe2 brk stat lstat \
         bind listen accept accept4 connect uname sysinfo faccessat openat2 flock \
         epoll_create1 epoll_ctl epoll_pwait epoll_wait eventfd2 socketpair \
         mkdir mkdirat rename renameat fsync ftruncate dup2 restart_syscall",
    );
    let outbound = network == super::helper_plan::NetworkPolicy::Outbound;
    if outbound {
        names.push_str(" sendto sendmmsg recvfrom recvmsg setsockopt getsockopt shutdown");
        // TcpStream::connect_timeout toggles nonblocking mode. Check both
        // words of the ioctl request (arg 1) against Linux FIONBIO.
        code.extend([
            jump(0x15, helper_number("ioctl", arch).unwrap(), 0, 6),
            stmt(0x20, 24),
            jump(0x15, 0x5421, 0, 3),
            stmt(0x20, 28),
            jump(0x15, 0, 0, 1),
            stmt(6, ALLOW),
            stmt(6, DENY),
        ]);
    }
    // Unix sockets stay available for the helper relay. IP sockets need a
    // grant for outbound traffic. AF_NETLINK is glibc address lookup.
    if let Some(nr) = helper_number("socket", arch) {
        if !outbound {
            code.extend([
                jump(0x15, nr, 0, 4),
                stmt(0x20, 16),
                jump(0x15, 1, 0, 1),
                stmt(6, ALLOW),
                stmt(6, DENY),
            ]);
        } else {
            code.extend([
                jump(0x15, nr, 0, 7),
                stmt(0x20, 16),
                jump(0x15, 1, 3, 0),
                jump(0x15, 2, 2, 0),
                jump(0x15, 10, 1, 0),
                jump(0x15, 16, 0, 1),
                stmt(6, ALLOW),
                stmt(6, DENY),
            ]);
        }
    }
    // A thread may name itself. It may not undo what ties it to its owner.
    code.extend([
        jump(0x15, helper_number("prctl", arch).unwrap(), 0, 4),
        stmt(0x20, 16),
        jump(0x15, PR_SET_NAME, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // Reading its own limits only: process 0 (itself) and no new limit.
    code.extend([
        jump(0x15, helper_number("prlimit64", arch).unwrap(), 0, 8),
        stmt(0x20, 16),
        jump(0x15, 0, 0, 5),
        stmt(0x20, 32),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 36),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // glibc retries with clone only on ENOSYS. Permit thread creation only.
    code.extend([
        jump(0x15, number("clone3", arch).unwrap(), 0, 1),
        stmt(6, 0x0005_0026),
        jump(0x15, number("clone", arch).unwrap(), 0, 4),
        stmt(0x20, 16),
        jump(0x45, 0x10000, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    for name in names.split_whitespace() {
        if let Some(nr) = helper_number(name, arch) {
            code.extend([jump(0x15, nr, 0, 1), stmt(6, ALLOW)]);
        }
    }
    code.extend(musl_open_rule(arch));
    code.push(stmt(6, DENY));
    code
}

/// The model provider's measured program, without the calls that reach another
/// program's socket. A filter cannot see where a connection goes, so Runtime
/// opens each one and hands it over (`elastos_common::handed_socket`).
#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64"),
        not(elastos_unsupported_os_check)
    ),
    test
))]
pub(super) fn model_program(admitted: &AdmittedRights, arch: AuditArch) -> Vec<Instruction> {
    let nr = |name| number(name, arch).expect("model rule needs an architecture number");
    let mut code = program(RuntimeProviderId::Model, admitted, arch);
    let mut first = vec![
        jump(0x15, nr("connect"), 1, 0),
        jump(0x15, nr("socket"), 0, 1),
        stmt(6, DENY),
        jump(0x15, nr("recvmsg"), 0, 1),
        stmt(6, ALLOW),
    ];
    first.extend(null_peer_rule(nr("sendto")));
    // After the architecture check, before the first allowed name.
    code.splice(6..6, first);
    code
}

/// The engine keeps its frozen measured names independently of provider policy.
#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64"),
        not(elastos_unsupported_os_check)
    ),
    test
))]
pub(super) fn engine_program(admitted: &AdmittedRights, arch: AuditArch) -> Vec<Instruction> {
    let audit = match arch {
        AuditArch::X86_64 => 0xc000_003e,
        AuditArch::Aarch64 => 0xc000_00b7,
    };
    let mut code = vec![
        stmt(0x20, 4),
        jump(0x15, audit, 1, 0),
        stmt(6, DENY),
        stmt(0x20, 0),
        jump(0x35, 0x4000_0000, 0, 1),
        stmt(6, DENY),
    ];
    let mut names: Vec<_> = super::seccomp_list::BASELINE
        .split_whitespace()
        .chain(super::seccomp_list::ENGINE_ONLY.split_whitespace())
        .chain(
            admitted
                .rows()
                .iter()
                .flat_map(|row| row.linux_syscalls.split_whitespace()),
        )
        .filter_map(|name| number(name, arch))
        .collect();
    names.sort_unstable();
    names.dedup();
    for nr in names {
        code.extend([jump(0x15, nr, 0, 1), stmt(6, ALLOW)]);
    }
    // Socketpair is a measured provider rule, not engine authority.
    code.extend([
        jump(0x15, number("socketpair", arch).unwrap(), 0, 1),
        stmt(6, DENY),
    ]);
    // libc send/recv use sendto/recvfrom with no peer address.
    for name in ["sendto", "recvfrom"] {
        code.extend(null_peer_rule(number(name, arch).unwrap()));
    }
    // SOL_SOCKET: SO_ERROR for connection state; the four server options
    // cover address reuse and receive/send deadlines.
    code.extend([
        jump(0x15, number("getsockopt", arch).unwrap(), 0, 6),
        stmt(0x20, 24),
        jump(0x15, 1, 0, 3),
        stmt(0x20, 32),
        jump(0x15, 4, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    code.extend([
        jump(0x15, number("setsockopt", arch).unwrap(), 0, 9),
        stmt(0x20, 24),
        jump(0x15, 1, 0, 6),
        stmt(0x20, 32),
        jump(0x15, 2, 3, 0),
        jump(0x15, 15, 2, 0),
        jump(0x15, 20, 1, 0),
        jump(0x15, 21, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // Only a Unix stream socket can bind the admitted engine endpoint.
    // Reload the syscall number before the frozen thread/domain rules.
    code.extend([
        jump(0x15, number("socket", arch).unwrap(), 0, 6),
        stmt(0x20, 24),
        stmt(0x54, !0x80800),
        jump(0x15, 1, 0, 2),
        stmt(0x20, 32),
        jump(0x15, 0, 1, 0),
        stmt(6, DENY),
        stmt(0x20, 0),
    ]);
    // The engine's C++ library opens a folder to list it with `fdopendir`, which sets
    // FD_CLOEXEC on that descriptor. Refused, the folder looks empty to the engine, and it
    // finds no library for this processor. Every other `fcntl` meets the rules below.
    code.extend([
        jump(0x15, number("fcntl", arch).unwrap(), 0, 6),
        stmt(0x20, 24),
        jump(0x15, 2, 0, 3),
        stmt(0x20, 32),
        jump(0x15, 1, 0, 1),
        stmt(6, ALLOW),
        stmt(0x20, 0),
    ]);
    code.extend(thread_argument_rules(arch));
    code
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64"),
        not(elastos_unsupported_os_check)
    ),
    test
))]
fn null_peer_rule(nr: u32) -> Vec<Instruction> {
    let mut code = vec![jump(0x15, nr, 0, 13)];
    for offset in [48, 52, 56, 60] {
        code.extend([stmt(0x20, offset), jump(0x15, 0, 1, 0), stmt(6, DENY)]);
    }
    code.push(stmt(6, ALLOW));
    code
}

fn thread_argument_rules(arch: AuditArch) -> Vec<Instruction> {
    let mut rules = measured_argument_rules(arch);
    // Replace the entire measured clone block, including its vfork alternative.
    // Every jump stays within this block; later argument blocks keep their offsets.
    rules.splice(
        2..9,
        [
            jump(0x15, number("clone", arch).unwrap(), 0, 4),
            stmt(0x20, 16),
            jump(0x45, 0x10000, 0, 1),
            stmt(6, ALLOW),
            stmt(6, DENY),
        ],
    );
    rules
}

/// `fcntl` commands glibc `fdopendir` uses for Rust `remove_dir_all`.
///
/// On x86_64 and aarch64, glibc 2.35 and 2.39 and musl 1.2.5 `fdopendir` call
/// `F_GETFL`, then `F_SETFD` of `FD_CLOEXEC`.
/// Rust 1.95 `remove_dir_all` opens with `openat(O_DIRECTORY|O_NOFOLLOW)` and
/// passes that descriptor to `fdopendir`. `opendir` (list, and `rmdir` of an
/// empty directory) sets `close_fd` and does not call `fcntl`, which is why
/// trash of a directory already succeeds. The filter's deny is `EACCES` and
/// does not name the call. Landlock `REMOVE_DIR` is already on the storage
/// mask; this is not a path rule.
fn object_directory_fcntl(arch: AuditArch) -> Vec<Instruction> {
    let nr = number("fcntl", arch).expect("object fcntl rule needs a number");
    // F_GETFL = 3, F_SETFD = 2, FD_CLOEXEC = 1. Same numbers on both arches.
    vec![
        jump(0x15, nr, 0, 7),
        stmt(0x20, 24),
        jump(0x15, 3, 3, 0),
        jump(0x15, 2, 0, 3),
        stmt(0x20, 32),
        jump(0x15, 1, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]
}

/// Object seals a person's files with aws-lc, which sets itself up behind
/// `pthread_once`. glibc wakes the waiters of that with `FUTEX_WAKE` even when
/// there are none, and ends the program when the kernel refuses: a Home that was
/// built from its source on Linux could write no file. musl, which the releases
/// use, asks only when somebody waits. Object has one thread, so it never waits
/// itself, and every other futex command stays refused.
fn object_futex_wake(arch: AuditArch) -> Vec<Instruction> {
    let nr = number("futex", arch).expect("object futex rule needs a number");
    // FUTEX_WAKE = 1, with or without FUTEX_PRIVATE_FLAG = 128.
    vec![
        jump(0x15, nr, 0, 5),
        stmt(0x20, 24),
        stmt(0x54, !0x80),
        jump(0x15, 1, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]
}

/// The model's measured argument rules, with syscall numbers filled in.
/// Chain uses the fcntl, futex, and prlimit64 blocks, and those for threads.
/// They jump only inside themselves, so chain can place them in its order.
fn measured_argument_rules(arch: AuditArch) -> Vec<Instruction> {
    let mut rules: Vec<Instruction> = MODEL_RULES
        .split_whitespace()
        .map(|packed| {
            let bits = u64::from_str_radix(packed, 16).expect("model rule encoding");
            [
                (bits >> 48) as u32,
                ((bits >> 40) & 255) as u32,
                ((bits >> 32) & 255) as u32,
                bits as u32,
            ]
        })
        .collect();
    for (at, name) in [
        (0, "clone3"),
        (2, "clone"),
        (9, "socketpair"),
        (14, "fcntl"),
        (22, "prlimit64"),
        (33, "futex"),
        (42, "socket"),
    ] {
        rules[at][3] = number(name, arch).expect("measured rule needs an architecture number");
    }
    rules
}

/// Chain argument tail. Allow-list entries win on the first match, so these
/// names stay out of `measured_syscalls`. Pinned to reqwest 0.12.28, tokio
/// 1.52.1, mio 1.2.0, hyper-util 0.1.20, and socket2 0.6.3
/// (`chain_filter_names_the_pinned_network_stack`).
fn chain_argument_rules(arch: AuditArch) -> Vec<Instruction> {
    let measured = measured_argument_rules(arch);
    let nr = |name: &str| number(name, arch).expect("chain rule needs an architecture number");
    let mut code = Vec::new();
    // clone3 and clone for threads alone, then fcntl, futex, and prlimit64. Same
    // instructions as the model blocks. Chain's order is fcntl, futex, prlimit64.
    code.extend_from_slice(&thread_argument_rules(arch)[..7]);
    code.extend_from_slice(&measured[14..22]);
    code.extend_from_slice(&measured[33..42]);
    code.extend_from_slice(&measured[22..33]);
    // socket: AF_INET and AF_INET6. AF_UNIX and AF_NETLINK stay denied.
    code.extend([
        jump(0x15, nr("socket"), 0, 5),
        stmt(0x20, 16),
        jump(0x15, 2, 1, 0),
        jump(0x15, 10, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // setsockopt: IP_RECVERR, IPV6_RECVERR, and IPV6_V6ONLY. Musl 1.2.5
    // `res_msend` sets IPV6_V6ONLY to 0 on an AF_INET6 UDP socket before bind.
    // TCP_NODELAY and SO_KEEPALIVE stay denied.
    code.extend([
        jump(0x15, nr("setsockopt"), 0, 11),
        stmt(0x20, 24),
        jump(0x15, 0, 0, 3),
        stmt(0x20, 32),
        jump(0x15, 11, 0, 6),
        stmt(6, ALLOW),
        jump(0x15, 41, 0, 4),
        stmt(0x20, 32),
        jump(0x15, 25, 1, 0),
        jump(0x15, 26, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // getsockopt: SO_ERROR. take_error fails closed without it.
    code.extend([
        jump(0x15, nr("getsockopt"), 0, 6),
        stmt(0x20, 24),
        jump(0x15, 1, 0, 3),
        stmt(0x20, 32),
        jump(0x15, 4, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // Musl 1.2.5 `res_msend` binds an ephemeral UDP socket (addrlen 16 or 28),
    // sends with MSG_NOSIGNAL to that same length, and receives with flags 0.
    // listen, accept, and AF_UNIX stay denied. These three are chain only.
    code.extend(chain_dns_rules(&nr));
    code.push(stmt(6, DENY));
    code
}

/// `bind`, `sendto`, and `recvmsg` for chain DNS. Each block denies every
/// other shape of that syscall.
fn chain_dns_rules(nr: &dyn Fn(&str) -> u32) -> Vec<Instruction> {
    const MSG_NOSIGNAL: u32 = 0x4000;
    let mut code = Vec::new();
    // bind(fd, addr, addrlen): addrlen is 16 (IPv4) or 28 (IPv6).
    code.extend([
        jump(0x15, nr("bind"), 0, 5),
        stmt(0x20, 32),
        jump(0x15, 16, 1, 0),
        jump(0x15, 28, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // sendto(fd, buf, len, flags, addr, addrlen): flags MSG_NOSIGNAL, addrlen 16 or 28.
    code.extend([
        jump(0x15, nr("sendto"), 0, 7),
        stmt(0x20, 40),
        jump(0x15, MSG_NOSIGNAL, 0, 4),
        stmt(0x20, 56),
        jump(0x15, 16, 1, 0),
        jump(0x15, 28, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    // recvmsg(fd, msg, flags): musl passes flags 0.
    code.extend([
        jump(0x15, nr("recvmsg"), 0, 4),
        stmt(0x20, 32),
        jump(0x15, 0, 0, 1),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]);
    code
}

/// x86_64 musl `open` is the older form of `openat` for `AT_FDCWD`.
/// Rust 1.95.0's musl target is musl 1.2.5: `src/internal/syscall.h`
/// `__sys_open` uses `SYS_open` when that number exists, and ORs `O_LARGEFILE`
/// (0 on this check; the bit is allowed). aarch64 has no `open` and uses
/// `openat`, which these helpers already allow.
///
/// `O_PATH` (0x200000) and `__O_TMPFILE` (0x400000) are denied. Landlock does
/// not check `O_PATH`, and a tmpfile has no path for Landlock to check.
/// `O_CREAT` stays allowed: Landlock checks `MAKE_REG` on `open` the same way
/// it checks `openat`. This row lets the helper open a file the way musl
/// opens one on x86_64. It does not add a path Landlock does not already see.
fn musl_open_rule(arch: AuditArch) -> Vec<Instruction> {
    let Some(nr) = number("open", arch) else {
        return Vec::new();
    };
    const O_PATH: u32 = 0x0020_0000;
    const O_TMPFILE_BIT: u32 = 0x0040_0000;
    vec![
        jump(0x15, nr, 0, 5),
        stmt(0x20, 24),
        jump(0x45, O_PATH, 2, 0),
        jump(0x45, O_TMPFILE_BIT, 1, 0),
        stmt(6, ALLOW),
        stmt(6, DENY),
    ]
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    use super::super::rights::admit_committed;

    #[test]
    fn syscall_names_are_unique() {
        let mut names = std::collections::HashSet::new();
        for row in NUMBERS.split_whitespace() {
            let (name, _) = row.split_once(':').unwrap();
            assert!(names.insert(name), "duplicate syscall name: {name}");
        }
    }

    #[test]
    fn helper_filter_keeps_default_deny_and_checks_socket_domains() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            for policy in [Outbound, None, LoopbackOnly] {
                let code = helper_program(policy, arch);
                let check = |name, arg| interpret(&code, number(name, arch).unwrap(), [arg,0,0,0,0,0], audit);
                assert_eq!(check("kill", 0), DENY, "{arch:?} {policy:?}");
                assert_eq!(check("read", 0), ALLOW);
                assert_eq!(check("socket", 1), ALLOW);
                for domain in [2, 10, 16] {
                    assert_eq!(check("socket", domain), if policy == Outbound { ALLOW } else { DENY });
                }
                assert_eq!(check("socket", 17), DENY);
            }
        }
    }

    #[test]
    fn helper_filter_changes_no_limit_and_keeps_its_owner() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            for policy in [Outbound, None, LoopbackOnly] {
                let code = helper_program(policy, arch);
                let limit = |pid, new| interpret(&code, helper_number("prlimit64", arch).unwrap(), [pid, 7, new, 0x1234, 0, 0], audit);
                assert_eq!(limit(0, 0), ALLOW, "{arch:?} {policy:?}");
                for (pid, new) in [(0, 0x1234), (0, 0x1_0000_0000), (4321, 0), (4321, 0x1234)] {
                    assert_eq!(limit(pid, new), DENY, "{arch:?} {policy:?} {pid} {new:#x}");
                }
                let option = |name| interpret(&code, helper_number("prctl", arch).unwrap(), [name, 0, 0, 0, 0, 0], audit);
                assert_eq!(option(15), ALLOW, "a thread's name");
                for name in [1, 4, 22] {
                    assert_eq!(option(name), DENY, "{arch:?} {policy:?} {name}");
                }
            }
        }
    }

    #[test]
    fn helper_filter_limits_sendmmsg_to_outbound() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit, sendmmsg) in [(AuditArch::X86_64, 0xc000_003e, 307), (AuditArch::Aarch64, 0xc000_00b7, 269)] {
            for policy in [Outbound, None, LoopbackOnly] {
                let code = helper_program(policy, arch);
                let expected = if policy == Outbound { ALLOW } else { DENY };
                assert_eq!(interpret(&code, sendmmsg, [0; 6], audit), expected, "{arch:?} {policy:?}");
            }
        }
    }

    #[test]
    fn helper_filter_limits_fionbio_to_outbound() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit, ioctl) in [(AuditArch::X86_64, 0xc000_003e, 16), (AuditArch::Aarch64, 0xc000_00b7, 29)] {
            for policy in [Outbound, None, LoopbackOnly] {
                let code = helper_program(policy, arch);
                let check = |request| interpret(&code, ioctl, [7, request, 0x1234, 0, 0, 0], audit);
                assert_eq!(check(0x5421), if policy == Outbound { ALLOW } else { DENY }, "{arch:?} {policy:?}");
                for request in [0, 0x5420, 0x5422, 0x1_0000_5421, 0xffff_ffff_0000_5421] {
                    assert_eq!(check(request), DENY, "{arch:?} {policy:?} {request:#x}");
                }
            }
        }
    }

    #[test]
    fn helper_filter_allows_a_sleep_and_its_end_after_a_stop() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit, sleep, clock_sleep, restart) in [(AuditArch::X86_64, 0xc000_003e, 35, 230, 219), (AuditArch::Aarch64, 0xc000_00b7, 101, 115, 128)] {
            for policy in [Outbound, None, LoopbackOnly] {
                let code = helper_program(policy, arch);
                for nr in [sleep, clock_sleep, restart] {
                    assert_eq!(interpret(&code, nr, [0; 6], audit), ALLOW, "{arch:?} {policy:?} syscall {nr}");
                }
            }
        }
    }

    #[test]
    fn helper_filter_clone3_returns_enosys_for_pthread_fallback() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            for policy in [None, Outbound, LoopbackOnly] {
                let code = helper_program(policy, arch);
                let check = |name, arg| interpret(&code, number(name, arch).unwrap(), [arg,0,0,0,0,0], audit);
                assert_eq!(check("clone3", 0), 0x0005_0026);
                assert_eq!(check("clone", 0x3d_0f00), ALLOW);
                assert_eq!(check("clone", 0x11), DENY);
            }
        }
    }

    #[test]
    fn helper_filter_applies_musl_open_flags_for_every_policy() {
        use super::super::helper_plan::NetworkPolicy::{None, LoopbackOnly, Outbound};
        for policy in [None, Outbound, LoopbackOnly] {
            let code = helper_program(policy, AuditArch::X86_64);
            let open = |flags| interpret(&code, 2, [0,flags,0,0,0,0], 0xc000_003e);
            assert_eq!(open(0), ALLOW);
            assert_eq!(open(0x0020_0000), DENY);
            assert_eq!(open(0x0040_0000), DENY);
        }
    }

    #[test]
    fn s3_f_engine_filter_owns_bind_but_both_programs_deny_network_domains_and_kill() {
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../capsules/model-provider/capsule.json"))).unwrap();
        let engine = super::super::rights::admit_engine(&manifest.authority.unwrap()).unwrap();
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            let engine = engine_program(&engine, arch);
            let provider = program(RuntimeProviderId::Model, &admit_committed(RuntimeProviderId::Model), arch);
            for name in ["bind", "listen", "accept", "accept4", "setpgid", "waitid", "getpgrp", "dup2", "pipe2"] {
                if let Some(nr) = number(name, arch) { assert_eq!(interpret(&provider, nr, [0;6], audit), DENY, "provider {name}"); }
            }
            for name in ["dup2", "getpgrp", "pipe2", "setpgid", "waitid", "rename", "renameat"] {
                if let Some(nr) = number(name, arch) { assert_eq!(interpret(&engine, nr, [0;6], audit), DENY, "engine {name}"); }
            }
            for code in [&provider, &engine] {
                for domain in [2, 10, 16] { assert_eq!(interpret(code, number("socket", arch).unwrap(), [domain,1,0,0,0,0], audit), DENY); }
                assert_eq!(interpret(code, number("socket", arch).unwrap(), [1,1,0,0,0,0], audit), ALLOW);
                assert_eq!(interpret(code, number("kill", arch).unwrap(), [0;6], audit), DENY);
                assert_eq!(interpret(code, number("clone", arch).unwrap(), [0x4111,0,0,0,0,0], audit), DENY);
            }
            assert_eq!(interpret(&engine, number("bind", arch).unwrap(), [0;6], audit), ALLOW);
        }
    }

    #[test]
    fn s3_c_engine_and_provider_allow_threads_and_refuse_process_creation() {
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../capsules/model-provider/capsule.json"))).unwrap();
        let admitted = super::super::rights::admit_engine(&manifest.authority.unwrap()).unwrap();
        for (arch, audit, fork, vfork) in [(AuditArch::X86_64, 0xc000_003e, Some(57), Some(58)), (AuditArch::Aarch64, 0xc000_00b7, None, None)] {
            for code in [engine_program(&admitted, arch), program(RuntimeProviderId::Model, &admit_committed(RuntimeProviderId::Model), arch)] {
                for nr in [fork, vfork].into_iter().flatten() { assert_eq!(interpret(&code, nr, [0;6], audit), DENY); }
                for flags in [0, 17, 0x4111, 0x1000_0011, 0x1000_4011] {
                    assert_eq!(interpret(&code, number("clone", arch).unwrap(), [flags,0,0,0,0,0], audit), DENY);
                }
                assert_eq!(interpret(&code, number("clone3", arch).unwrap(), [0;6], audit), 0x0005_0026);
                assert_eq!(interpret(&code, number("clone", arch).unwrap(), [0x3d_0f00,0,0,0,0,0], audit), ALLOW);
            }
        }
    }

    #[test]
    fn r24_engine_has_no_outbound_socket_authority() {
        let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../capsules/model-provider/capsule.json"))).unwrap();
        let admitted = super::super::rights::admit_engine(&manifest.authority.unwrap()).unwrap();
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            let code = engine_program(&admitted, arch);
            for name in ["connect", "socketpair", "recvmsg"] {
                assert_eq!(interpret(&code, number(name, arch).unwrap(), [1, 1, 0, 0, 0, 0], audit), DENY, "{name}");
            }
            assert!(code.len() <= 256, "{arch:?}: {}", code.len());
            let restart = match arch { AuditArch::X86_64 => 219, AuditArch::Aarch64 => 128 };
            assert_eq!(interpret(&code, restart, [0;6], audit), ALLOW, "a stopped wait goes on");
            let sendmsg = match arch { AuditArch::X86_64 => 46, AuditArch::Aarch64 => 211 };
            assert_eq!(interpret(&code, sendmsg, [0;6], audit), DENY);
            for name in ["accept", "accept4", "shutdown"] {
                if let Some(nr) = number(name, arch) {
                    assert_eq!(interpret(&code, nr, [0;6], audit), ALLOW);
                }
            }
            for option in [2,15,20,21] {
                assert_eq!(interpret(&code, number("setsockopt", arch).unwrap(), [1,1,option,0,0,0], audit), ALLOW);
            }
            for (level, option) in [(1,26),(6,1)] {
                assert_eq!(interpret(&code, number("setsockopt", arch).unwrap(), [1,level,option,0,0,0], audit), DENY);
            }
            assert_eq!(interpret(&code, number("getsockopt", arch).unwrap(), [1,1,4,0,0,0], audit), ALLOW);
            for (level, option) in [(1,2),(6,4)] {
                assert_eq!(interpret(&code, number("getsockopt", arch).unwrap(), [1,level,option,0,0,0], audit), DENY);
            }
            for kind in [1, 1|0x800|0x80000] {
                assert_eq!(interpret(&code, number("socket", arch).unwrap(), [1,kind,0,0,0,0], audit), ALLOW);
            }
            // F_SETFD only to close on exec, and the other commands as for the provider.
            for (command, value, answer) in [(2,1,ALLOW), (2,0,DENY), (2,3,DENY), (1,0,ALLOW), (3,0,ALLOW), (0,0,DENY), (8,1,DENY), (1033,1,DENY)] {
                assert_eq!(interpret(&code, number("fcntl", arch).unwrap(), [7,command,value,0,0,0], audit), answer, "fcntl {command} {value}");
            }
            assert_eq!(interpret(&code, number("getcwd", arch).unwrap(), [0;6], audit), ALLOW);
            assert_eq!(interpret(&code, number("prlimit64", arch).unwrap(), [1,0,0,0,0,0], audit), DENY);
            assert_eq!(interpret(&code, number("socket", arch).unwrap(), [1,2,0,0,0,0], audit), DENY);
            assert_eq!(interpret(&code, number("socket", arch).unwrap(), [1,1,1,0,0,0], audit), DENY);
            for name in ["sendto", "recvfrom"] {
            let sendto = number(name, arch).unwrap();
            assert_eq!(interpret(&code, sendto, [0;6], audit), ALLOW);
            for index in [4,5] { for value in [1, 1 << 32] {
                let mut args = [0;6]; args[index] = value;
                assert_eq!(interpret(&code, sendto, args, audit), DENY, "{name} destination word {index} {value}");
            } }
            }
        }
    }

    #[test]
    fn r9_model_musl_startup_and_file_calls_are_admitted() {
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            let code = program(RuntimeProviderId::Model, &admit_committed(RuntimeProviderId::Model), arch);
            for name in ["set_tid_address", "openat", "newfstatat", "open", "stat", "lstat"] {
                if let Some(nr) = number(name, arch) {
                    assert_eq!(interpret(&code, nr, [0;6], audit), ALLOW, "{arch:?} {name}");
                }
            }
        }
    }

    fn golden(text: &str) -> Vec<Instruction> {
        text.lines().filter(|line| !line.starts_with('#') && !line.is_empty()).map(|line| {
            let fields: Vec<u32> = line.split('#').next().unwrap().split_whitespace().map(|word| {
                match word.strip_prefix("0x") {
                    Some(hex) => u32::from_str_radix(hex, 16).unwrap(),
                    None => word.parse().unwrap(),
                }
            }).collect();
            fields.try_into().unwrap_or_else(|_| panic!("invalid golden: {line}"))
        }).collect()
    }

    #[test]
    fn all_provider_programs_equal_committed_instruction_numbers() {
        macro_rules! check {
            ($file:literal, $arch:ident, $provider:ident) => {
                assert_eq!(program(RuntimeProviderId::$provider,
                    &admit_committed(RuntimeProviderId::$provider), AuditArch::$arch),
                    golden(include_str!(concat!(env!("CARGO_MANIFEST_DIR"),
                        "/../../../capsules/wallet-provider/tests/", $file))), $file);
            };
        }
        check!("did-seccomp-x86_64.golden", X86_64, Did);
        check!("wallet-seccomp-x86_64.golden", X86_64, Wallet);
        check!("model-seccomp-x86_64.golden", X86_64, Model);
        check!("did-seccomp-aarch64.golden", Aarch64, Did);
        check!("wallet-seccomp-aarch64.golden", Aarch64, Wallet);
        check!("model-seccomp-aarch64.golden", Aarch64, Model);
    }

    /// Whole-file pins for the reviewed M1a programs. These digests are
    /// independent of both builders and include every argument decision.
    #[test]
    fn model_whole_goldens_match_reviewed_pins() {
        use sha2::{Digest as _, Sha256};
        for (golden, expected) in [
            (include_bytes!("../../../../../capsules/wallet-provider/tests/model-seccomp-x86_64.golden").as_slice(), "5f8f9213d3436ab25eb371b81315aae95c4c4c54e8e04cc1c95e46f6a205392a"),
            (include_bytes!("../../../../../capsules/wallet-provider/tests/model-seccomp-aarch64.golden").as_slice(), "1c4ea6701a61a3a7f4f2bac98d900d92be8959694ccc439f5b12b3ea24a24119"),
        ] {
            assert_eq!(hex::encode(Sha256::digest(golden)), expected);
        }
    }

    #[test]
    fn an_unlisted_name_is_absent_and_does_not_panic() {
        assert_eq!(number("missing_call", AuditArch::Aarch64), None);
        assert_eq!(number("ioctl", AuditArch::X86_64), None);
        assert_eq!(number("ioctl", AuditArch::Aarch64), None);
    }

    /// Measured decisions on both architectures. A classic BPF interpreter
    /// runs the rendered program. The pin's unconditional baseline is separate.
    #[test]
    fn measured_filter_decides_the_argument_cases() {
        // label, syscall, args, allow
        let cases: [(&str, &str, [u64; 6], bool); 19] = [
            ("thread clone", "clone", [0x3d_0f00, 0, 0, 0, 0, 0], true),
            ("measured vfork", "clone", [0x4111, 0, 0, 0, 0, 0], false),
            ("plain fork", "clone", [0x11, 0, 0, 0, 0, 0], false),
            ("clone newuser", "clone", [0x1000_0011, 0, 0, 0, 0, 0], false),
            ("clone newuser vfork", "clone", [0x1000_4011, 0, 0, 0, 0, 0], false),
            ("futex", "futex", [0, 0, 0, 0, 0, 0], true),
            ("futex requeue", "futex", [0, 3, 0, 0, 0, 0], false),
            ("socketpair", "socketpair", [1, 1, 0, 0, 0, 0], true),
            ("socketpair inet", "socketpair", [2, 1, 0, 0, 0, 0], false),
            ("fcntl getfl", "fcntl", [3, 3, 0, 0, 0, 0], true),
            ("fcntl setfl", "fcntl", [3, 4, 0, 0, 0, 0], true),
            ("fcntl setfd", "fcntl", [3, 2, 0, 0, 0, 0], false),
            ("prlimit64", "prlimit64", [0, 0, 0, 0, 0, 0], true),
            ("prlimit64 other pid", "prlimit64", [1, 0, 0, 0, 0, 0], false),
            ("prlimit64 new limit", "prlimit64", [0, 0, 1, 0, 0, 0], false),
            ("socket unix", "socket", [1, 1, 0, 0, 0, 0], true),
            ("socket inet", "socket", [2, 1, 0, 0, 0, 0], false),
            ("socket inet6", "socket", [10, 1, 0, 0, 0, 0], false),
            ("kill other pid", "kill", [1, 9, 0, 0, 0, 0], false),
        ];
        for arch in [AuditArch::X86_64, AuditArch::Aarch64] {
            let audit = match arch { AuditArch::X86_64 => 0xc000_003e, AuditArch::Aarch64 => 0xc000_00b7 };
            let prog = program(RuntimeProviderId::Model, &admit_committed(RuntimeProviderId::Model), arch);
            for (label, name, args, allow) in cases {
                let nr = number(name, arch).expect(name);
                let got = interpret(&prog, nr, args, audit);
                let want = if allow { super::ALLOW } else { super::DENY };
                assert_eq!(got, want, "{arch:?} {label} returned {got:#x}");
            }
        }
    }

    /// The started model provider reaches no socket by itself. Everything else
    /// is decided as the measured program decides it.
    #[test]
    fn the_model_provider_opens_no_connection_of_its_own() {
        let admitted = admit_committed(RuntimeProviderId::Model);
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            let measured = program(RuntimeProviderId::Model, &admitted, arch);
            let started = model_program(&admitted, arch);
            assert!(started.len() <= 256, "{arch:?}: {}", started.len());
            let check = |name, args| interpret(&started, number(name, arch).unwrap(), args, audit);
            for (name, args) in [
                ("connect", [3, 0x10000, 110, 0, 0, 0]),
                ("socket", [1, 1, 0, 0, 0, 0]),
                ("socket", [2, 1, 0, 0, 0, 0]),
                ("sendto", [3, 0x10000, 1, 0, 0x10000, 110]),
                ("sendto", [3, 0x10000, 1, 0, 1 << 32, 0]),
                ("sendto", [3, 0x10000, 1, 0, 0, 110]),
            ] {
                assert_eq!(check(name, args), DENY, "{arch:?} {name} {args:?}");
            }
            assert_eq!(check("sendto", [3, 0x10000, 1, 0, 0, 0]), ALLOW);
            assert_eq!(check("recvmsg", [3, 0x10000, 0x4000_0000, 0, 0, 0]), ALLOW);
            let changed = ["connect", "socket", "sendto", "recvmsg"].map(|name| number(name, arch).unwrap());
            for nr in (0..600).filter(|nr| !changed.contains(nr)) {
                for args in [[0; 6], [1, 1, 0, 0, 0, 0], [3, 4, 0x800, 0, 0, 0], [0x3d_0f00, 0, 0, 0, 0, 0]] {
                    assert_eq!(interpret(&started, nr, args, audit), interpret(&measured, nr, args, audit), "{arch:?} {nr} {args:?}");
                }
            }
            assert_eq!(interpret(&started, number("read", arch).unwrap(), [0; 6], 1), DENY);
        }
    }

    #[test]
    fn provider_worker_filter_preserves_death_and_thread_boundaries() {
        use super::super::rights::admit_runtime_grant;
        for (arch, audit) in [(AuditArch::X86_64, 0xc000_003e), (AuditArch::Aarch64, 0xc000_00b7)] {
            let rights = admit_runtime_grant(RuntimeProviderId::Worker);
            assert!(rights.rows().is_empty());
            let code = program(RuntimeProviderId::Worker, &rights, arch);
            assert!(code.len() <= 256, "{} instructions", code.len());
            let check = |name, args| interpret(&code, number(name, arch).unwrap(), args, audit);
            // Wasmtime publishes JIT code by changing RW pages to R+X.
            // Exercise both architecture filters with PROT_READ | PROT_EXEC.
            assert_eq!(check("mprotect", [0x10000, 0x1000, 5, 0, 0, 0]), ALLOW);
            for args in [[0, 0x10000, 0, 0, 0, 0], [0, 1 << 32, 0, 0, 0, 0], [0x10000, 0, 0, 0, 0, 0], [1 << 32, 0, 0, 0, 0, 0]] {
                assert_eq!(check("sigaltstack", args), ALLOW, "{arch:?} query or update {args:?}");
            }
            assert_eq!(check("sigaltstack", [0; 6]), DENY);
            for stack in [0x10000, 1 << 32] {
                for old in [0x20000, 1 << 32] {
                    assert_eq!(check("sigaltstack", [stack, old, 0, 0, 0, 0]), DENY);
                }
            }
            for provider in [RuntimeProviderId::Did, RuntimeProviderId::Wallet, RuntimeProviderId::Model, RuntimeProviderId::Localhost, RuntimeProviderId::Object, RuntimeProviderId::Chain] {
                let other = program(provider, &admit_committed(provider), arch);
                assert_eq!(interpret(&other, number("sigaltstack", arch).unwrap(), [0, 0x10000, 0, 0, 0, 0], audit), DENY);
            }
            let nonblocking = [0, 4, 0x800, 0, 0, 0];
            assert_eq!(check("fcntl", nonblocking), ALLOW);
            for (index, value) in [(0, 1), (0, 1 << 32), (1, 3), (1, 4 | (1 << 32)), (2, 0), (2, 0xc00), (2, 0x800 | (1 << 32))] {
                let mut args = nonblocking;
                args[index] = value;
                assert_eq!(check("fcntl", args), DENY, "{arch:?} {args:?}");
            }
            // Musl 1.2.5 ORs O_LARGEFILE into F_SETFL: 0x8000 on x86_64, 0x20000 on aarch64.
            assert_eq!(
                check("fcntl", [0, 4, 0x8800, 0, 0, 0]),
                DENY,
                "{arch:?} musl x86_64 O_LARGEFILE"
            );
            assert_eq!(
                check("fcntl", [0, 4, 0x20800, 0, 0, 0]),
                DENY,
                "{arch:?} musl aarch64 O_LARGEFILE"
            );
            assert_eq!(check("prctl", [4, 0, 0, 0, 0, 0]), ALLOW);
            for args in [[1, 0, 0, 0, 0, 0], [4, 1, 0, 0, 0, 0], [4 | (1 << 32), 0, 0, 0, 0, 0], [4, 1 << 32, 0, 0, 0, 0]] {
                assert_eq!(check("prctl", args), DENY);
            }
            for index in 2..5 {
                for value in [1, 1 << 32] {
                    let mut args = [4, 0, 0, 0, 0, 0]; args[index] = value;
                    assert_eq!(check("prctl", args), DENY);
                }
            }
            assert_eq!(check("clone", [0x003d0f00, 0, 0, 0, 0, 0]), ALLOW);
            assert_eq!(check("clone", [0x007d0f00, 0, 0, 0, 0, 0]), ALLOW);
            for flags in [0, 17, 0x4111, 0x003d0f00 | (1 << 32), 0x003d0f00 | 0x800000] {
                assert_eq!(check("clone", [flags, 0, 0, 0, 0, 0]), DENY);
            }
            assert_eq!(check("clone3", [0; 6]), 0x0005_0026);
            assert_eq!(check("prlimit64", [0; 6]), ALLOW);
            for args in [[1,0,0,0,0,0], [1 << 32,0,0,0,0,0], [0,0,1,0,0,0], [0,0,1 << 32,0,0,0]] {
                assert_eq!(check("prlimit64", args), DENY);
            }
            for op in [0, 1, 9, 10, 128, 129, 137, 138, 256, 265] {
                assert_eq!(check("futex", [0,op,0,0,0,0]), ALLOW);
            }
            for op in [2, 3, 4, 5, 6, 7, 8, 11] {
                assert_eq!(check("futex", [0,op,0,0,0,0]), DENY);
            }
            // Real socket arguments, including the native worker plant's
            // AF_INET/SOCK_STREAM call. Worker rules end in EACCES for every
            // family rather than inheriting the model's AF_UNIX allowance.
            for (label, args) in [
                ("unix stream", [1, 1, 0, 0, 0, 0]),
                ("inet stream", [2, 1, 0, 0, 0, 0]),
                ("inet6 stream", [10, 1, 0, 0, 0, 0]),
                ("inet datagram", [2, 2, 0, 0, 0, 0]),
            ] {
                assert_eq!(check("socket", args), DENY, "{arch:?} socket {label}");
            }
            for name in ["socket", "socketpair", "kill", "waitid"] {
                assert_eq!(check(name, [0; 6]), DENY, "{name}");
            }
            let forbidden: &[u32] = match arch {
                AuditArch::X86_64 => &[57, 58, 101, 310], // fork, vfork, ptrace, process_vm_readv
                AuditArch::Aarch64 => &[117, 270], // ptrace, process_vm_readv
            };
            for nr in forbidden { assert_eq!(interpret(&code, *nr, [0; 6], audit), DENY); }
        }
    }

    #[test]
    fn worker_trap_signal_return_is_argumentless_and_worker_only() {
        use super::super::rights::admit_runtime_grant;
        // Linux rt_sigreturn reads the saved signal frame from SP, not the
        // syscall argument registers. Wasmtime 48.0.9 unix/signals.rs changes
        // that frame to its trap continuation before returning normally.
        for (arch, audit, nr) in [(AuditArch::X86_64, 0xc000_003e, 15), (AuditArch::Aarch64, 0xc000_00b7, 139)] {
            let code = program(RuntimeProviderId::Worker, &admit_runtime_grant(RuntimeProviderId::Worker), arch);
            for args in [[0; 6], [u64::MAX; 6], [1 << 32; 6], [1, 2, 3, 4, 5, 6]] {
                let action = interpret(&code, nr, args, audit);
                assert_eq!(action, ALLOW, "{arch:?} rt_sigreturn syscall {nr}, registers {args:?}, seccomp action {action:#x}");
                assert_eq!(number("rt_sigreturn", arch), Some(nr));
                assert_eq!(interpret(&code, nr, args, 0), DENY, "foreign audit architecture");
                assert_eq!(interpret(&code, nr | 0x4000_0000, args, audit), DENY, "foreign syscall ABI");
                for provider in [RuntimeProviderId::Did, RuntimeProviderId::Wallet, RuntimeProviderId::Model, RuntimeProviderId::Localhost, RuntimeProviderId::Object, RuntimeProviderId::Chain] {
                    let other = program(provider, &admit_runtime_grant(provider), arch);
                    assert_eq!(interpret(&other, nr, args, audit), DENY, "{provider:?} {arch:?} rt_sigreturn");
                }
            }
            // Re-raise and guard-page calls are absent from this recovery path.
            let refused = match arch {
                AuditArch::X86_64 => [234, 186, 28], // tgkill, gettid, madvise
                AuditArch::Aarch64 => [131, 178, 233],
            };
            for nr in refused {
                assert_eq!(interpret(&code, nr, [0; 6], audit), DENY, "{arch:?} syscall {nr}");
            }
        }
    }

    #[test]
    fn worker_membarrier_sync_core_is_argument_checked_and_worker_only() {
        use super::super::rights::admit_runtime_grant;
        // Wasmtime 48.0.9 libc.rs:50-82. Command 32 is
        // PRIVATE_EXPEDITED_SYNC_CORE. EPERM registers with command 64 and
        // then repeats 32. Flags are 0. Command 1 is GLOBAL and stays refused,
        // so a kernel without the sync-core commands fails the worker closed.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(libc::SYS_membarrier, 324);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        assert_eq!(libc::SYS_membarrier, 283);
        let denied_cmds = [
            0u64,
            1,
            2,
            16,
            31,
            33,
            63,
            65,
            96,
            128,
            1 << 32,
            32 | (1 << 32),
            64 | (1 << 32),
            u64::MAX,
        ];
        let denied_flags = [1u64, 2, 32, 64, 1 << 32, u64::MAX];
        for (arch, audit, nr) in [
            (AuditArch::X86_64, 0xc000_003e, 324u32),
            (AuditArch::Aarch64, 0xc000_00b7, 283u32),
        ] {
            let rights = admit_runtime_grant(RuntimeProviderId::Worker);
            let code = program(RuntimeProviderId::Worker, &rights, arch);
            assert!(
                code.len() <= 256,
                "{arch:?} worker filter is {} instructions",
                code.len()
            );
            assert_eq!(number("membarrier", arch), Some(nr));
            let names = super::linux_seccomp_list(RuntimeProviderId::Worker, &rights, arch);
            assert!(
                !names.contains(&"membarrier"),
                "{arch:?} membarrier stays out of the unconditional list"
            );
            for cmd in [32u64, 64] {
                let mut args = [0u64; 6];
                args[0] = cmd;
                let action = interpret(&code, nr, args, audit);
                assert_eq!(action, ALLOW, "{arch:?} membarrier cmd {cmd} flags 0");
                // libc syscall(2) does not clear unused argument registers.
                args[2] = u64::MAX;
                args[5] = 1;
                assert_eq!(
                    interpret(&code, nr, args, audit),
                    ALLOW,
                    "{arch:?} membarrier cmd {cmd} unused registers"
                );
                assert_eq!(
                    interpret(&code, nr, args, 0),
                    DENY,
                    "foreign audit architecture"
                );
                assert_eq!(
                    interpret(&code, nr | 0x4000_0000, args, audit),
                    DENY,
                    "foreign syscall ABI"
                );
            }
            for cmd in denied_cmds {
                let args = [cmd, 0, 0, 0, 0, 0];
                assert_eq!(
                    interpret(&code, nr, args, audit),
                    DENY,
                    "{arch:?} membarrier cmd {cmd:#x}"
                );
            }
            for cmd in [32u64, 64] {
                for flags in denied_flags {
                    let args = [cmd, flags, 0, 0, 0, 0];
                    assert_eq!(
                        interpret(&code, nr, args, audit),
                        DENY,
                        "{arch:?} membarrier cmd {cmd} flags {flags:#x}"
                    );
                }
            }
            for provider in [
                RuntimeProviderId::Did,
                RuntimeProviderId::Wallet,
                RuntimeProviderId::Model,
                RuntimeProviderId::Localhost,
                RuntimeProviderId::Object,
                RuntimeProviderId::Chain,
            ] {
                let other = program(provider, &admit_runtime_grant(provider), arch);
                for cmd in [0u64, 1, 32, 64] {
                    let args = [cmd, 0, 0, 0, 0, 0];
                    assert_eq!(
                        interpret(&other, nr, args, audit),
                        DENY,
                        "{provider:?} {arch:?} membarrier cmd {cmd}"
                    );
                }
            }
        }
    }

    #[test]
    fn worker_ticker_sleep_is_monotonic_and_worker_only() {
        use super::super::rights::admit_runtime_grant;
        // Linux CLOCK_MONOTONIC is 1. Flags 0 is relative. Rust 1.95
        // thread::sleep uses that pair. TIMER_ABSTIME is 1. nanosleep is
        // 35 on x86_64 and 101 on aarch64 and stays denied.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(libc::SYS_clock_nanosleep, 230);
            assert_eq!(libc::CLOCK_MONOTONIC, 1);
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            assert_eq!(libc::SYS_clock_nanosleep, 115);
            assert_eq!(libc::CLOCK_MONOTONIC, 1);
        }
        let providers = [
            RuntimeProviderId::Did,
            RuntimeProviderId::Wallet,
            RuntimeProviderId::Model,
            RuntimeProviderId::Localhost,
            RuntimeProviderId::Object,
            RuntimeProviderId::Chain,
        ];
        for (arch, audit, nanosleep) in [
            (AuditArch::X86_64, 0xc000_003e, 35u32),
            (AuditArch::Aarch64, 0xc000_00b7, 101u32),
        ] {
            let rights = admit_runtime_grant(RuntimeProviderId::Worker);
            let code = program(RuntimeProviderId::Worker, &rights, arch);
            assert!(code.len() <= 256, "{arch:?} {}", code.len());
            let nr = number("clock_nanosleep", arch).unwrap();
            let names = super::linux_seccomp_list(RuntimeProviderId::Worker, &rights, arch);
            assert!(
                !names.contains(&"clock_nanosleep"),
                "{arch:?} clock_nanosleep stays out of the unconditional list"
            );
            let ticker = [1u64, 0, 0x1000, 0x2000, 0xabcd, u64::MAX];
            assert_eq!(interpret(&code, nr, ticker, audit), ALLOW);
            let denied = [
                [0u64, 0, 0, 0, 0, 0],
                [2, 0, 0, 0, 0, 0],
                [1, 1, 0, 0, 0, 0],
                [1 | (1 << 32), 0, 0, 0, 0, 0],
                [1, 1 << 32, 0, 0, 0, 0],
            ];
            for args in denied {
                assert_eq!(
                    interpret(&code, nr, args, audit),
                    DENY,
                    "{arch:?} clock_nanosleep {args:?}"
                );
            }
            assert_eq!(interpret(&code, nr, ticker, 0), DENY);
            assert_eq!(interpret(&code, nr | 0x4000_0000, ticker, audit), DENY);
            assert_eq!(interpret(&code, nanosleep, [0; 6], audit), DENY);
            for provider in providers {
                let other = program(provider, &admit_runtime_grant(provider), arch);
                assert_eq!(interpret(&other, nr, ticker, audit), DENY, "{provider:?}");
                assert_eq!(
                    interpret(&other, nanosleep, [0; 6], audit),
                    DENY,
                    "{provider:?} nanosleep"
                );
            }
        }
    }

    fn interpret(prog: &[[u32; 4]], nr: u32, args: [u64; 6], arch: u32) -> u32 {
        let mut data = [0u8; 64];
        data[..4].copy_from_slice(&(nr as i32).to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        for (index, arg) in args.iter().enumerate() {
            let at = 16 + index * 8;
            data[at..at + 8].copy_from_slice(&arg.to_le_bytes());
        }
        let mut acc = 0u32;
        let mut pc = 0usize;
        for _ in 0..prog.len().saturating_mul(8) {
            let [code, jt, jf, k] = prog[pc];
            match code {
                0x20 => {
                    let off = k as usize;
                    acc = u32::from_le_bytes(data[off..off + 4].try_into().unwrap());
                    pc += 1;
                }
                0x54 => { acc &= k; pc += 1; }
                0x06 => return k,
                0x15 | 0x35 | 0x45 => {
                    let yes = match code {
                        0x15 => acc == k,
                        0x35 => acc >= k,
                        _ => acc & k != 0,
                    };
                    pc += 1 + if yes { jt as usize } else { jf as usize };
                }
                other => panic!("opcode {other:#x}"),
            }
        }
        panic!("filter did not return");
    }

    /// Localhost `write_file` opens, writes, and may `mkdirat`. It does not rename
    /// (`capsules/localhost-provider/src/main.rs` write path). Object's atomic write
    /// and chain's lifecycle file use `rename`, which is `renameat` on aarch64.
    /// `faccessat2` and `ioctl` are not those calls. Both stay denied.
    #[test]
    fn helper_operations_pass_the_filter_for_the_calls_they_make() {
        let arch = AuditArch::Aarch64;
        let audit = 0xc000_00b7_u32;
        let allow = ["openat", "write", "close", "mkdirat", "statx", "newfstatat", "readlinkat"];
        for provider in [RuntimeProviderId::Localhost, RuntimeProviderId::Object, RuntimeProviderId::Chain] {
            let admitted = super::super::rights::admit_runtime_grant(provider);
            let names = super::linux_seccomp_list(provider, &admitted, arch);
            assert!(!names.contains(&"ioctl"), "{provider:?}");
            assert!(!names.contains(&"faccessat2"), "{provider:?}");
            let prog = program(provider, &admitted, arch);
            for name in allow {
                let nr = number(name, arch).expect(name);
                assert_eq!(interpret(&prog, nr, [0; 6], audit), super::ALLOW, "{provider:?} {name}");
            }
            let renameat = number("renameat", arch).expect("renameat");
            let rename_allowed = matches!(provider, RuntimeProviderId::Object | RuntimeProviderId::Chain);
            assert_eq!(
                interpret(&prog, renameat, [0; 6], audit) == super::ALLOW,
                rename_allowed,
                "{provider:?} renameat"
            );
            // aarch64 ioctl is 29. faccessat2 is 439 on both arches. Neither name is listed.
            assert_eq!(interpret(&prog, 29, [0; 6], audit), super::DENY, "{provider:?} ioctl");
            assert_eq!(interpret(&prog, 439, [0; 6], audit), super::DENY, "{provider:?} faccessat2");
        }
        let x86 = AuditArch::X86_64;
        let x86_audit = 0xc000_003e_u32;
        for provider in [RuntimeProviderId::Localhost, RuntimeProviderId::Object, RuntimeProviderId::Chain] {
            let admitted = super::super::rights::admit_runtime_grant(provider);
            let prog = program(provider, &admitted, x86);
            // x86_64 ioctl is 16.
            assert_eq!(interpret(&prog, 16, [0; 6], x86_audit), super::DENY, "{provider:?} ioctl");
            assert_eq!(interpret(&prog, 439, [0; 6], x86_audit), super::DENY, "{provider:?} faccessat2");
        }
    }

    /// The pin's model golden, minus the post-pin rename pair, is the unconditional
    /// baseline. Measured probe names are dropped the same way. The argument tail
    /// is the interpreter row above, not this pin.
    #[test]
    fn model_golden_at_pin_d0dd5693_drops_rename_pairs() {
        const POST_PIN: &[&str] = &[
            "rename", "renameat", "accept4", "bind", "connect", "dup2", "getpgrp", "getpid",
            "getsockopt", "listen", "pipe2", "readlink", "recvfrom", "rt_sigprocmask",
            "sendto", "setpgid", "waitid", "set_tid_address", "stat", "lstat", "open",
        ];
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
        for arch in ["x86_64", "aarch64"] {
            let head = std::fs::read_to_string(format!("{root}/capsules/wallet-provider/tests/model-seccomp-{arch}.golden")).unwrap();
            let pin = super::super::rights::pinned(&format!("model-seccomp-{arch}.golden"));
            assert_eq!(baseline_words(&head, POST_PIN), baseline_words(&pin, POST_PIN), "pin d0dd5693 model {arch} golden baseline");
        }
    }

    fn baseline_words(text: &str, drop_names: &[&str]) -> Vec<[u32; 4]> {
        let lines: Vec<&str> = text.lines().collect();
        let mut out = Vec::new();
        let mut index = 0;
        while index < lines.len() {
            let line = lines[index];
            if line.contains("SYS_clone3") { break; }
            let body = line.split('#').next().unwrap().trim();
            if body.is_empty() || line.trim_start().starts_with('#') { index += 1; continue; }
            let name = line.split("# SYS_").nth(1).map(str::trim);
            if name.is_some_and(|name| drop_names.contains(&name)) {
                // The Model open row now checks flags before its allow/deny pair.
                index += if name == Some("open") && line.split_whitespace().nth(2) == Some("5") { 6 } else { 2 };
                continue;
            }
            let fields: Vec<u32> = body.split_whitespace().map(|word| match word.strip_prefix("0x") {
                Some(hex) => u32::from_str_radix(hex, 16).unwrap(),
                None => word.parse().unwrap(),
            }).collect();
            out.push(fields.try_into().unwrap());
            index += 1;
        }
        out
    }

    /// Did and wallet goldens arrived after the original lab pin.
    #[test]
    fn did_and_wallet_goldens_postdate_pin_d0dd5693() {
        let tree = super::super::rights::pinned("wallet-tests-tree.txt");
        let holds = |commit: &str, name: String| tree.lines().any(|line| line == format!("{commit} capsules/wallet-provider/tests/{name}"));
        for (provider, added) in [("did", "c2dc6ca08"), ("wallet", "51c503fe7")] {
            for arch in ["x86_64", "aarch64"] {
                assert!(!holds("d0dd5693", format!("{provider}-seccomp-{arch}.golden")), "{provider} golden is absent at pin d0dd5693; added at {added}");
            }
            assert!(holds(added, format!("{provider}-seccomp-x86_64.golden")), "{provider} golden is the post-pin addition at {added}");
        }
    }

    /// Chain's own argument rules. An unconditional allow of `socket` would
    /// accept AF_UNIX here, and a missing `clone3` rule would return EACCES.
    #[test]
    fn chain_filter_decides_the_argument_cases() {
        let admitted = super::super::rights::admit_runtime_grant(RuntimeProviderId::Chain);
        let cases: &[(&str, &str, [u64; 6], u32)] = &[
            ("thread clone", "clone", [0x3d_0f00, 0, 0, 0, 0, 0], super::ALLOW),
            ("vfork", "clone", [0x4111, 0, 0, 0, 0, 0], super::DENY),
            ("plain fork", "clone", [0x11, 0, 0, 0, 0, 0], super::DENY),
            ("clone3", "clone3", [0, 0, 0, 0, 0, 0], 0x0005_0026),
            ("fcntl getfd", "fcntl", [3, 1, 0, 0, 0, 0], super::ALLOW),
            ("fcntl dupfd_cloexec", "fcntl", [3, 0x406, 0, 0, 0, 0], super::ALLOW),
            ("fcntl getfl", "fcntl", [3, 3, 0, 0, 0, 0], super::ALLOW),
            ("fcntl setfl", "fcntl", [3, 4, 0, 0, 0, 0], super::ALLOW),
            ("fcntl setfd", "fcntl", [3, 2, 0, 0, 0, 0], super::DENY),
            ("futex wait", "futex", [0, 0, 0, 0, 0, 0], super::ALLOW),
            ("futex wake", "futex", [0, 1, 0, 0, 0, 0], super::ALLOW),
            ("futex lock", "futex", [0, 9, 0, 0, 0, 0], super::ALLOW),
            ("futex unlock", "futex", [0, 10, 0, 0, 0, 0], super::ALLOW),
            ("futex private wait", "futex", [0, 128, 0, 0, 0, 0], super::ALLOW),
            ("futex requeue", "futex", [0, 3, 0, 0, 0, 0], super::DENY),
            ("prlimit64", "prlimit64", [0, 0, 0, 0, 0, 0], super::ALLOW),
            ("prlimit64 other pid", "prlimit64", [1, 0, 0, 0, 0, 0], super::DENY),
            ("prlimit64 new limit", "prlimit64", [0, 0, 1, 0, 0, 0], super::DENY),
            ("socket inet", "socket", [2, 1, 0, 0, 0, 0], super::ALLOW),
            ("socket inet6", "socket", [10, 1, 0, 0, 0, 0], super::ALLOW),
            ("socket unix", "socket", [1, 1, 0, 0, 0, 0], super::DENY),
            ("socket netlink", "socket", [16, 3, 0, 0, 0, 0], super::DENY),
            ("setsockopt ip recverr", "setsockopt", [6, 0, 11, 0, 0, 0], super::ALLOW),
            ("setsockopt ipv6 recverr", "setsockopt", [6, 41, 25, 0, 0, 0], super::ALLOW),
            ("setsockopt keepalive", "setsockopt", [6, 1, 9, 0, 0, 0], super::DENY),
            // Denied on purpose. hyper-util sets TCP_NODELAY per connection,
            // logs the error, and continues with Nagle left on. Admitting it
            // would not change what the helper can reach.
            (
                "setsockopt tcp_nodelay denied on purpose",
                "setsockopt",
                [6, 6, 1, 0, 0, 0],
                super::DENY,
            ),
            ("setsockopt ipv6 v6only", "setsockopt", [6, 41, 26, 0, 0, 0], super::ALLOW),
            ("getsockopt so_error", "getsockopt", [6, 1, 4, 0, 0, 0], super::ALLOW),
            ("getsockopt other", "getsockopt", [6, 1, 7, 0, 0, 0], super::DENY),
            ("connect", "connect", [6, 0, 0, 0, 0, 0], super::ALLOW),
            ("sendmmsg", "sendmmsg", [6, 0, 0, 0, 0, 0], super::ALLOW),
            ("sendto", "sendto", [6, 0, 0, 0, 0, 0], super::DENY),
            ("sendto musl dns", "sendto", [6, 0, 0, 0x4000, 0, 16], super::ALLOW),
            ("sendto musl dns v6", "sendto", [6, 0, 0, 0x4000, 0, 28], super::ALLOW),
            ("sendto other length", "sendto", [6, 0, 0, 0x4000, 0, 110], super::DENY),
            ("bind ipv4", "bind", [6, 0, 16, 0, 0, 0], super::ALLOW),
            ("bind ipv6", "bind", [6, 0, 28, 0, 0, 0], super::ALLOW),
            ("bind other length", "bind", [6, 0, 110, 0, 0, 0], super::DENY),
            ("recvmsg flags 0", "recvmsg", [6, 0, 0, 0, 0, 0], super::ALLOW),
            ("recvmsg other flags", "recvmsg", [6, 0, 1, 0, 0, 0], super::DENY),
            ("listen", "listen", [6, 1, 0, 0, 0, 0], super::DENY),
            ("accept4", "accept4", [6, 0, 0, 0, 0, 0], super::DENY),
            ("pipe2", "pipe2", [0, 0, 0, 0, 0, 0], super::DENY),
        ];
        for arch in [AuditArch::X86_64, AuditArch::Aarch64] {
            let audit = match arch { AuditArch::X86_64 => 0xc000_003e, AuditArch::Aarch64 => 0xc000_00b7 };
            let prog = program(RuntimeProviderId::Chain, &admitted, arch);
            assert!(prog.len() <= 256, "{arch:?} chain filter is {} instructions", prog.len());
            for (label, name, args, want) in cases {
                let Some(nr) = number(name, arch) else { continue };
                let got = interpret(&prog, nr, *args, audit);
                assert_eq!(got, *want, "{arch:?} {label} returned {got:#x}");
            }
        }
    }

    /// The chain filter is coupled to these crate versions. A lockfile bump
    /// fails here instead of becoming EACCES inside a running helper.
    #[test]
    fn chain_filter_names_the_pinned_network_stack() {
        const PINNED: &[(&str, &str)] = &[
            ("reqwest", "0.12.28"),
            ("tokio", "1.52.1"),
            ("mio", "1.2.0"),
            ("hyper-util", "0.1.20"),
            ("socket2", "0.6.3"),
        ];
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/chain-provider/Cargo.lock"
        );
        let lock = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{path}: {err}"));
        for (name, version) in PINNED {
            let mut found = Vec::new();
            let mut lines = lock.lines();
            while let Some(line) = lines.next() {
                if line == "[[package]]" {
                    let crate_name = lines.next().unwrap_or("");
                    let crate_version = lines.next().unwrap_or("");
                    if crate_name == format!("name = \"{name}\"") {
                        found.push(
                            crate_version
                                .strip_prefix("version = \"")
                                .and_then(|rest| rest.strip_suffix('"'))
                                .unwrap_or(crate_version)
                                .to_string(),
                        );
                    }
                }
            }
            assert_eq!(found, vec![(*version).to_string()], "{name} left the pinned chain stack");
        }
    }

    /// Names the fcntl commands `remove_dir_all` needs. Seccomp's deny is
    /// EACCES and the kernel does not put the syscall number in that errno,
    /// so this interpreter is the name. Localhost uses the same two commands
    /// as object. Deleting `RuntimeProviderId::Localhost` from the fcntl arm
    /// turns the localhost allow red. `--nocapture` prints each decision.
    #[test]
    fn localhost_and_object_directory_delete_name_the_fdopendir_fcntl_commands() {
        let admitted = super::super::rights::admit_runtime_grant(RuntimeProviderId::Object);
        let local = super::super::rights::admit_runtime_grant(RuntimeProviderId::Localhost);
        let cases: &[(&str, [u64; 6], bool)] = &[
            ("fcntl F_GETFL", [7, 3, 0, 0, 0, 0], true),
            ("fcntl F_SETFD FD_CLOEXEC", [7, 2, 1, 0, 0, 0], true),
            ("fcntl F_SETFD other", [7, 2, 0, 0, 0, 0], false),
            ("fcntl F_GETFD", [7, 1, 0, 0, 0, 0], false),
            ("fcntl F_SETFL", [7, 4, 0, 0, 0, 0], false),
            ("fcntl F_DUPFD_CLOEXEC", [7, 0x406, 0, 0, 0, 0], false),
        ];
        for arch in [AuditArch::X86_64, AuditArch::Aarch64] {
            let audit = match arch {
                AuditArch::X86_64 => 0xc000_003e,
                AuditArch::Aarch64 => 0xc000_00b7,
            };
            let object = program(RuntimeProviderId::Object, &admitted, arch);
            let localhost = program(RuntimeProviderId::Localhost, &local, arch);
            assert!(
                object.len() <= 256,
                "{arch:?} object filter is {} instructions",
                object.len()
            );
            for (label, args, allow) in cases {
                let nr = number("fcntl", arch).expect("fcntl");
                let want = if *allow { super::ALLOW } else { super::DENY };
                for (who, prog) in [("object", &object), ("localhost", &localhost)] {
                    let got = interpret(prog, nr, *args, audit);
                    let decision = if got == super::ALLOW { "allow" } else { "deny" };
                    eprintln!("{arch:?} {who} {label}: {decision}");
                    assert_eq!(got, want, "{arch:?} {who} {label} returned {got:#x}");
                }
            }
            let unlinkat = number("unlinkat", arch).expect("unlinkat");
            assert_eq!(
                interpret(&object, unlinkat, [0; 6], audit),
                super::ALLOW,
                "{arch:?} unlinkat AT_REMOVEDIR stays allowed"
            );
            if let Some(rmdir) = number("rmdir", arch) {
                assert_eq!(
                    interpret(&object, rmdir, [0; 6], audit),
                    super::ALLOW,
                    "{arch:?} rmdir stays allowed"
                );
            }
        }
        for name in ["chmod", "fchmodat"] {
            assert!(
                !super::NUMBERS
                    .split_whitespace()
                    .any(|row| row.split(':').next() == Some(name)),
                "{name} is not a helper syscall number"
            );
        }
    }

    /// Falsifiers: leave the rule out of `program`; let it take every command.
    #[test]
    fn object_may_wake_a_futex_and_nothing_else_with_it() {
        let object = super::super::rights::admit_runtime_grant(RuntimeProviderId::Object);
        let local = super::super::rights::admit_runtime_grant(RuntimeProviderId::Localhost);
        for (arch, audit) in [
            (AuditArch::X86_64, 0xc000_003e),
            (AuditArch::Aarch64, 0xc000_00b7),
        ] {
            let nr = number("futex", arch).unwrap();
            let object = program(RuntimeProviderId::Object, &object, arch);
            let localhost = program(RuntimeProviderId::Localhost, &local, arch);
            for (label, command, wanted) in [
                ("wake", 1, super::ALLOW),
                ("private wake", 129, super::ALLOW),
                ("wait", 0, super::DENY),
                ("private wait", 128, super::DENY),
                ("requeue", 3, super::DENY),
                ("lock", 6, super::DENY),
                ("wake by another clock", 257, super::DENY),
            ] {
                let args = [0, command, 0x7fff_ffff, 0, 0, 0];
                assert_eq!(interpret(&object, nr, args, audit), wanted, "{arch:?} {label}");
                assert_eq!(interpret(&localhost, nr, args, audit), super::DENY, "{arch:?} {label}");
            }
        }
    }

    /// x86_64 musl `open` for every helper with files. `O_PATH` and
    /// `__O_TMPFILE` stay denied. `O_CREAT` stays allowed because Landlock
    /// checks it. aarch64 has no `open`. `stat` and `lstat` are the older
    /// metadata calls. The worker opens no file and gets none of the three.
    #[test]
    fn musl_open_stat_and_lstat_are_every_helper_with_files() {
        const O_CLOEXEC: u64 = 0x80000;
        const O_CREAT: u64 = 0x40;
        const O_PATH: u64 = 0x200000;
        const O_TMPFILE: u64 = 0x400000;
        let audit = 0xc000_003e;
        let chain = super::super::rights::admit_runtime_grant(RuntimeProviderId::Chain);
        let did = super::super::rights::admit_runtime_grant(RuntimeProviderId::Did);
        assert_eq!(number("open", AuditArch::Aarch64), None);
        assert_eq!(number("stat", AuditArch::Aarch64), None);
        assert_eq!(number("lstat", AuditArch::Aarch64), None);
        let open_nr = number("open", AuditArch::X86_64).unwrap();
        let shapes: &[(&str, [u64; 6], u32)] = &[
            ("read", [0, O_CLOEXEC, 0, 0, 0, 0], super::ALLOW),
            ("create", [0, O_CREAT | O_CLOEXEC, 0o644, 0, 0, 0], super::ALLOW),
            ("path", [0, O_PATH, 0, 0, 0, 0], super::DENY),
            ("tmpfile", [0, O_TMPFILE | 0x10000, 0o644, 0, 0, 0], super::DENY),
        ];
        for provider in [
            RuntimeProviderId::Localhost,
            RuntimeProviderId::Object,
            RuntimeProviderId::Chain,
            RuntimeProviderId::Model,
            RuntimeProviderId::Did,
            RuntimeProviderId::Wallet,
        ] {
            let admitted = super::super::rights::admit_runtime_grant(provider);
            let prog = program(provider, &admitted, AuditArch::X86_64);
            for (label, args, want) in shapes {
                assert_eq!(
                    interpret(&prog, open_nr, *args, audit),
                    *want,
                    "{provider:?} open {label}"
                );
            }
            for name in ["stat", "lstat"] {
                let nr = number(name, AuditArch::X86_64).unwrap();
                assert_eq!(
                    interpret(&prog, nr, [0; 6], audit),
                    super::ALLOW,
                    "{provider:?} {name}"
                );
            }
        }
        let chain_prog = program(RuntimeProviderId::Chain, &chain, AuditArch::X86_64);
        let did_prog = program(RuntimeProviderId::Did, &did, AuditArch::X86_64);
        // A service from another publisher has did's floor, here too.
        let bundle_prog = program(RuntimeProviderId::BundleProvider, &did, AuditArch::X86_64);
        assert_eq!(bundle_prog, did_prog);
        let worker = super::super::rights::admit_runtime_grant(RuntimeProviderId::Worker);
        let worker = program(RuntimeProviderId::Worker, &worker, AuditArch::X86_64);
        assert_eq!(
            interpret(&worker, open_nr, [0, O_CLOEXEC, 0, 0, 0, 0], audit),
            super::DENY
        );
        for name in ["stat", "lstat"] {
            let nr = number(name, AuditArch::X86_64).unwrap();
            assert_eq!(interpret(&worker, nr, [0; 6], audit), super::DENY, "worker {name}");
        }
        let bind_nr = number("bind", AuditArch::X86_64).unwrap();
        let recv_nr = number("recvmsg", AuditArch::X86_64).unwrap();
        assert_eq!(interpret(&chain_prog, bind_nr, [0; 6], audit), super::DENY);
        assert_eq!(interpret(&did_prog, bind_nr, [6, 0, 16, 0, 0, 0], audit), super::DENY);
        assert_eq!(interpret(&did_prog, recv_nr, [0; 6], audit), super::DENY);
        assert_eq!(interpret(&chain_prog, recv_nr, [6, 0, 1, 0, 0, 0], audit), super::DENY);
    }

    /// `set_tid_address` records this thread's id. `munmap` returns this
    /// process's mappings. Localhost, Object, Chain and Model need both
    /// on both architectures. DID and Wallet retain their smaller grants.
    #[test]
    fn helper_set_tid_address_and_munmap_follow_the_four_helper_grants() {
        for arch in [AuditArch::X86_64, AuditArch::Aarch64] {
            let audit = match arch {
                AuditArch::X86_64 => 0xc000_003e,
                AuditArch::Aarch64 => 0xc000_00b7,
            };
            let tid = number("set_tid_address", arch).expect("set_tid_address");
            let unmap = number("munmap", arch).expect("munmap");
            assert_eq!(
                (number("set_tid_address", AuditArch::X86_64), number("set_tid_address", AuditArch::Aarch64)),
                (Some(218), Some(96))
            );
            for provider in [
                RuntimeProviderId::Localhost,
                RuntimeProviderId::Object,
                RuntimeProviderId::Chain,
                RuntimeProviderId::Model,
            ] {
                let admitted = super::super::rights::admit_runtime_grant(provider);
                let prog = program(provider, &admitted, arch);
                assert_eq!(interpret(&prog, tid, [0; 6], audit), super::ALLOW, "{provider:?} set_tid_address");
                assert_eq!(interpret(&prog, unmap, [0; 6], audit), super::ALLOW, "{provider:?} munmap");
            }
            for provider in [RuntimeProviderId::Did, RuntimeProviderId::Wallet] {
                let admitted = super::super::rights::admit_runtime_grant(provider);
                let prog = program(provider, &admitted, arch);
                assert_eq!(interpret(&prog, tid, [0; 6], audit), super::DENY, "{provider:?} set_tid_address");
            }
            for provider in [RuntimeProviderId::Did, RuntimeProviderId::Wallet] {
                let admitted = super::super::rights::admit_runtime_grant(provider);
                let prog = program(provider, &admitted, arch);
                assert_eq!(interpret(&prog, unmap, [0; 6], audit), super::DENY, "{provider:?} munmap");
            }
            assert!(number("madvise", arch).is_none(), "madvise stays out of the number table");
            assert!(number("brk", arch).is_none(), "brk stays out of the number table");
        }
    }

    /// The helper filter must admit the post-seccomp `fexecve` pair. `brk`
    /// stays out of NUMBERS and is allowed only on the helper program.
    #[test]
    fn helper_filter_allows_execveat_and_helper_brk() {
        for arch in [AuditArch::X86_64, AuditArch::Aarch64] {
            let audit = match arch {
                AuditArch::X86_64 => 0xc000_003e,
                AuditArch::Aarch64 => 0xc000_00b7,
            };
            let prog = helper_program(super::super::helper_plan::NetworkPolicy::None, arch);
            let execve = number("execve", arch).expect("execve");
            let execveat = number("execveat", arch).expect("execveat");
            let brk = helper_number("brk", arch).expect("helper brk");
            assert_eq!(interpret(&prog, execve, [0; 6], audit), super::ALLOW);
            assert_eq!(interpret(&prog, execveat, [0; 6], audit), super::ALLOW);
            assert_eq!(interpret(&prog, brk, [0; 6], audit), super::ALLOW);
            assert!(number("brk", arch).is_none(), "brk stays out of the number table");
        }
    }
}
