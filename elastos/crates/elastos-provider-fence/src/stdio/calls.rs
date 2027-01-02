//! The calls and connections a role may use.

use super::Network;

pub(crate) fn network_listens(network: Network) -> bool {
    matches!(network, Network::Ipfs | Network::LoopbackBind)
}

pub(crate) fn network_is_tcp_only(network: Network) -> bool {
    matches!(network, Network::Loopback | Network::LoopbackBind)
}

pub(crate) fn network_needs_address_check(network: Network) -> bool {
    network_is_tcp_only(network)
}

pub(crate) fn helper_stdio_syscalls() -> &'static [&'static str] {
    &["pipe", "pipe2", "dup", "dup2", "dup3"]
}

pub(crate) fn thread_event_syscalls() -> &'static [&'static str] {
    &[
        "clone",
        "epoll_create1",
        "epoll_ctl",
        "epoll_wait",
        "epoll_pwait",
        "epoll_pwait2",
        "eventfd2",
        "sched_yield",
        "timerfd_create",
        "timerfd_settime",
    ]
}

pub(crate) fn provider_runtime_syscalls() -> &'static [&'static str] {
    &[
        "fsync",
        "fdatasync",
        "flock",
        "getdents64",
        "fstatfs",
        "statfs",
        "clock_nanosleep",
        "nanosleep",
        // Linux goes on with a timed wait through this call after a stop.
        "restart_syscall",
    ]
}

pub(crate) fn allowed_fcntl_commands() -> &'static [&'static str] {
    // A second handle to a file that is already open opens nothing new.
    &[
        "F_GETFD",
        "F_SETFD",
        "F_GETFL",
        "F_SETFL",
        "F_GETLK",
        "F_SETLK",
        "F_SETLKW",
        "F_DUPFD_CLOEXEC",
    ]
}
