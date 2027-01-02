//! What a provider may do with its own limits.

/// Permit reading the caller's own limits: process 0 and no new limit. Another
/// process of the same user is refused, and so is every change.
pub(super) fn push_own_limits(
    program: &mut Vec<libc::sock_filter>,
    call: i64,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    program.extend([
        bpf(0x15, 0, 8, call as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 0, 5, 0),
        bpf(0x20, 0, 0, 32),
        bpf(0x15, 0, 3, 0),
        bpf(0x20, 0, 0, 36),
        bpf(0x15, 0, 1, 0),
        allow,
        deny,
    ]);
}

/// Lets a provider tighten itself and nothing more: change its own core and
/// descriptor limits, which `pin_limits` keeps from rising, refuse dumps, and
/// add a filter of its own, which can only refuse more.
pub(super) fn push_tightening(
    program: &mut Vec<libc::sock_filter>,
    deny: libc::sock_filter,
    allow: libc::sock_filter,
) {
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    program.extend([
        // prctl: only these two options, each with its one value.
        bpf(0x15, 0, 10, libc::SYS_prctl as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 0, 3, libc::PR_SET_DUMPABLE as u32),
        bpf(0x20, 0, 0, 24),
        bpf(0x15, 0, 5, 0),
        allow,
        bpf(0x15, 0, 3, libc::PR_SET_SECCOMP as u32),
        bpf(0x20, 0, 0, 24),
        bpf(0x15, 0, 1, libc::SECCOMP_MODE_FILTER),
        allow,
        deny,
        // prlimit64 on this process for the two pinned limits. Every other
        // request goes on to `push_own_limits`.
        bpf(0x15, 0, 9, libc::SYS_prlimit64 as u32),
        bpf(0x20, 0, 0, 16),
        bpf(0x15, 0, 6, 0),
        bpf(0x20, 0, 0, 20),
        bpf(0x15, 0, 4, 0),
        bpf(0x20, 0, 0, 24),
        bpf(0x15, 1, 0, libc::RLIMIT_CORE as _),
        bpf(0x15, 0, 1, libc::RLIMIT_NOFILE as _),
        allow,
        bpf(0x20, 0, 0, 0),
    ]);
}

/// Takes away the right to raise a limit, so that a pinned limit stays.
fn give_up_raising_limits() -> std::io::Result<()> {
    const CAP_SYS_RESOURCE: u32 = 24;
    const BIT: u32 = 1 << CAP_SYS_RESOURCE;
    // The header and the two halves of version 3 of the capability calls.
    let mut header = [0x2008_0522_u32, 0];
    let mut held = [[0_u32; 3]; 2];
    let failed = || Err(std::io::Error::last_os_error());
    unsafe {
        if libc::syscall(libc::SYS_capget, header.as_mut_ptr(), held.as_mut_ptr()) < 0 {
            return failed();
        }
        // Root gets back at exec what its bounding set still holds.
        let right = libc::c_ulong::from(CAP_SYS_RESOURCE);
        let returns =
            libc::getuid() == 0 && libc::prctl(libc::PR_CAPBSET_READ, right, 0, 0, 0) != 0;
        if returns && libc::prctl(libc::PR_CAPBSET_DROP, right, 0, 0, 0) < 0 {
            return failed();
        }
        if held[0].iter().all(|set| set & BIT == 0) {
            return Ok(());
        }
        for set in &mut held[0] {
            *set &= !BIT;
        }
        if libc::syscall(libc::SYS_capset, header.as_mut_ptr(), held.as_ptr()) < 0 {
            return failed();
        }
    }
    Ok(())
}

/// Before the filter: no core file, and no more descriptors than now. At 1
/// Linux hands no crash to a crash program either.
pub(super) fn pin_limits() -> std::io::Result<()> {
    give_up_raising_limits()?;
    for (resource, most) in [
        (libc::RLIMIT_CORE, 1),
        (libc::RLIMIT_NOFILE, libc::RLIM_INFINITY),
    ] {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::getrlimit(resource, &mut limit) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        limit.rlim_max = limit.rlim_cur.min(most);
        limit.rlim_cur = limit.rlim_max;
        if unsafe { libc::setrlimit(resource, &limit) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A native provider with only its pipes may tighten itself.
pub(super) fn tightens(role: &super::Role) -> bool {
    role.tightens && role.script.is_none()
}
