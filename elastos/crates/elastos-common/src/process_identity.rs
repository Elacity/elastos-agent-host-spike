//! Process birth identity read from the kernel, and observation of one
//! process generation. A PID with its birth identity names exactly one process
//! generation, so a reused PID is never mistaken for an owned process.

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

pub fn observe_exit(pid: u32) -> io::Result<Option<ExitStatus>> {
    use rustix::process::{waitid, Pid, WaitId, WaitIdOptions};

    let target =
        Pid::from_raw(pid as i32).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
    loop {
        let status = match waitid(
            WaitId::Pid(target),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) => status,
            Ok(None) => return Ok(None),
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(error) => return Err(error.into()),
        };
        let raw_status = if status.exited() {
            status.exit_status().unwrap_or_default() << 8
        } else if status.killed() {
            status.terminating_signal().unwrap_or_default()
        } else if status.dumped() {
            status.terminating_signal().unwrap_or_default() | 0x80
        } else {
            return Err(io::Error::other("unexpected owned child exit event"));
        };
        return Ok(Some(ExitStatus::from_raw(raw_status)));
    }
}

/// Whether two births come from the same kernel reader. Only such births say by
/// their difference that they belong to two processes.
pub fn same_kernel_birth_format(current: &str, recorded: &str) -> bool {
    fn format(birth: &str) -> Option<u8> {
        let fields: Vec<_> = birth.split(':').collect();
        let numeric = |value: &str| {
            !value.is_empty()
                && value.bytes().all(|byte| byte.is_ascii_digit())
                && value.parse::<u64>().is_ok()
        };
        match fields.as_slice() {
            ["linux", ticks] if numeric(ticks) => Some(1),
            ["linux", boot, ticks] if !boot.is_empty() && numeric(ticks) => Some(2),
            ["macos", seconds, micros] if numeric(seconds) && numeric(micros) => Some(3),
            _ => None,
        }
    }
    format(current).is_some_and(|current| Some(current) == format(recorded))
}

/// Recovery observes an old generation; it gives signal authority only to owners.
/// The kernel gives a PID to a new process only when the old one and its whole
/// group are gone, so a reused PID proves the end. A birth that cannot be compared
/// or an incomplete kernel view keeps restoration blocked.
pub fn generation_gone(pid: u32, start: &str) -> io::Result<bool> {
    for inspection in 0..2 {
        if let Some(current) = process_identity(pid)? {
            if current == start {
                return Ok(false);
            }
            if same_kernel_birth_format(&current, start) {
                return Ok(true);
            }
            return Err(io::Error::other(
                "update child process ID belongs to another generation",
            ));
        }
        // macOS hides zombie birth records from libproc. A direct-child event
        // still proves that this process has a reserved PID and needs reaping.
        match observe_exit(pid) {
            Ok(_) => return Ok(false),
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {}
            Err(error) => return Err(error),
        }
        if inspection == 0 && !group_descendants(pid)?.is_empty() {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn valid_pid(pid: u32) -> io::Result<()> {
    if pid == 0 || pid > libc::pid_t::MAX as u32 {
        return Err(io::Error::other("invalid update child process ID"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn process_identity(pid: u32) -> io::Result<Option<String>> {
    valid_pid(pid)?;
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if process_vanished(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let start = linux_stat_start(&stat)?;
    Ok(Some(match boot_identity() {
        Some(boot) => format!("linux:{boot}:{start}"),
        None => format!("linux:{start}"),
    }))
}

/// Names this start of the computer: it stays until the computer starts again,
/// also when its clock is set. `None` when the system does not say.
#[cfg(target_os = "linux")]
pub fn boot_identity() -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(boot.trim().to_owned()).filter(|boot| !boot.is_empty())
}

#[cfg(target_os = "macos")]
pub fn boot_identity() -> Option<String> {
    let mut text = [0u8; 64];
    let mut size = text.len();
    // SAFETY: `text` is valid, writable and `size` bytes long; sysctl writes at
    // most `size` bytes and updates it.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            text.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let text = std::ffi::CStr::from_bytes_until_nul(&text).ok()?;
    let text = text.to_str().ok().filter(|text| !text.is_empty())?;
    (result == 0).then(|| text.to_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn boot_identity() -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
pub fn process_identity(pid: u32) -> io::Result<Option<String>> {
    valid_pid(pid)?;
    let (bytes, info, error) = libproc::bsd_info(pid as libc::pid_t);
    if bytes == libproc::BSD_INFO_BYTES && info.pbi_pid == pid {
        return Ok(Some(format!(
            "macos:{}:{}",
            info.pbi_start_tvsec, info.pbi_start_tvusec
        )));
    }
    // libproc removes the birth record as a child exits, even while its PID
    // remains reserved until wait. KERN_PROC_PID still reports that zombie.
    if let Some(start) = macos_sysctl_birth(pid)? {
        return Ok(Some(start));
    }
    if bytes == 0 && error.raw_os_error() == Some(libc::ESRCH) {
        // An inaccessible or unreaped process is ambiguous even if libproc
        // cannot supply its birth record. Signal zero is an existence check.
        let gone = rustix::process::Pid::from_raw(pid as i32).is_some_and(|target| {
            rustix::process::test_kill_process(target) == Err(rustix::io::Errno::SRCH)
        });
        if gone {
            return Ok(None);
        }
    }
    Err(if error.raw_os_error() != Some(0) {
        error
    } else {
        io::Error::other("incomplete update child birth record")
    })
}

/// The birth of `pid` from `sysctl(KERN_PROC_PID)`, which still reports an
/// exited child whose PID stays reserved until it is reaped.
#[cfg(target_os = "macos")]
pub fn macos_sysctl_birth(pid: u32) -> io::Result<Option<String>> {
    valid_pid(pid)?;
    let (result, size, prefix, error) = libproc::kern_proc_prefix(pid as libc::pid_t);
    if result != 0 {
        if error.raw_os_error() == Some(libc::ESRCH) || error.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        return Err(error);
    }
    if size == 0 {
        return Ok(None);
    }
    let Some((start, record_pid)) = prefix else {
        return Err(io::Error::other("incomplete update child sysctl record"));
    };
    if record_pid != pid as libc::pid_t {
        return Err(io::Error::other("update child sysctl PID mismatch"));
    }
    Ok(Some(format!("macos:{}:{}", start.tv_sec, start.tv_usec)))
}

/// The macOS process reads: the only `unsafe` here beside `boot_identity`.
/// User-approved exception 2026-11-12 (ADV-04). Each read clears errno
/// first and returns it as the call left it, so callers can tell an empty
/// answer from a failure.
#[cfg(target_os = "macos")]
mod libproc {
    use std::io;

    pub(super) const BSD_INFO_BYTES: libc::c_int =
        std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    const SHORT_INFO_BYTES: libc::c_int =
        std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;

    /// `proc_pidinfo(PROC_PIDTBSDINFO)`: the byte count, the record (the
    /// process start time) and errno after the call.
    pub(super) fn bsd_info(pid: libc::pid_t) -> (libc::c_int, libc::proc_bsdinfo, io::Error) {
        // SAFETY: `proc_bsdinfo` is a C struct of integers and byte arrays,
        // for which all-zero bytes are a valid value.
        // User-approved exception 2026-11-12 (ADV-04).
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        errno::set_errno(errno::Errno(0));
        // SAFETY: the buffer is `info`, valid, writable and exactly
        // `BSD_INFO_BYTES` long; libproc writes at most that many bytes.
        // User-approved exception 2026-11-12 (ADV-04).
        let bytes = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                BSD_INFO_BYTES,
            )
        };
        (bytes, info, io::Error::last_os_error())
    }

    /// `proc_listpids(PROC_PGRP_ONLY, leader)` into `pids`: the byte count
    /// and errno after the call.
    pub(super) fn group_pids(leader: u32, pids: &mut [libc::pid_t]) -> (libc::c_int, io::Error) {
        // PROC_PGRP_ONLY from the SDK's sys/proc_info.h; libc exports the API.
        const PROC_PGRP_ONLY: u32 = 2;
        let buffer_size = std::mem::size_of_val(pids) as libc::c_int;
        errno::set_errno(errno::Errno(0));
        // SAFETY: the buffer is `pids`, valid, writable and exactly
        // `buffer_size` bytes long; libproc writes at most that many bytes.
        // User-approved exception 2026-11-12 (ADV-04).
        let bytes = unsafe {
            libc::proc_listpids(
                PROC_PGRP_ONLY,
                leader,
                pids.as_mut_ptr().cast(),
                buffer_size,
            )
        };
        (bytes, io::Error::last_os_error())
    }

    /// `proc_pidinfo(PROC_PIDT_SHORTBSDINFO)`: the byte count, the record
    /// (the process group) and errno after the call.
    pub(super) fn short_info(
        pid: libc::pid_t,
    ) -> (libc::c_int, libc::proc_bsdshortinfo, io::Error) {
        // SAFETY: `proc_bsdshortinfo` is a C struct of integers and byte
        // arrays, for which all-zero bytes are a valid value.
        // User-approved exception 2026-11-12 (ADV-04).
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        errno::set_errno(errno::Errno(0));
        // SAFETY: the buffer is `info`, valid, writable and exactly
        // `SHORT_INFO_BYTES` long; libproc writes at most that many bytes.
        // User-approved exception 2026-11-12 (ADV-04).
        let bytes = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdshortinfo).cast(),
                SHORT_INFO_BYTES,
            )
        };
        (bytes, info, io::Error::last_os_error())
    }

    pub(super) const fn short_info_bytes() -> libc::c_int {
        SHORT_INFO_BYTES
    }

    /// `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)`: the result, the byte
    /// count, the record prefix (p_starttime, p_pid) when complete, and errno.
    pub(super) fn kern_proc_prefix(
        pid: libc::pid_t,
    ) -> (
        libc::c_int,
        usize,
        Option<(libc::timeval, libc::pid_t)>,
        io::Error,
    ) {
        // The first fields of sys/proc.h's extern_proc: p_starttime, two
        // pointers, p_flag, p_stat and p_pid.
        #[repr(C)]
        struct ProcPrefix {
            start: libc::timeval,
            vmspace: *mut libc::c_void,
            sigacts: *mut libc::c_void,
            flag: libc::c_int,
            stat: libc::c_char,
            pid: libc::pid_t,
        }
        let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
        let mut buffer = [0u64; 512];
        let mut size = std::mem::size_of_val(&buffer);
        errno::set_errno(errno::Errno(0));
        // SAFETY: `buffer` is valid, writable and `size` bytes long; sysctl
        // writes at most `size` bytes and updates it. Same exception as above.
        let result = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        let error = io::Error::last_os_error();
        let prefix = (result == 0 && size >= std::mem::size_of::<ProcPrefix>()).then(|| {
            // SAFETY: at least one ProcPrefix of initialised bytes was written.
            let proc = unsafe { buffer.as_ptr().cast::<ProcPrefix>().read_unaligned() };
            (proc.start, proc.pid)
        });
        (result, size, prefix, error)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_identity(_pid: u32) -> io::Result<Option<String>> {
    Err(io::Error::other(
        "update process birth proof is unsupported on this platform",
    ))
}

#[cfg(target_os = "linux")]
pub fn group_descendants(leader: u32) -> io::Result<Vec<u32>> {
    let mut members = Vec::new();
    for (index, entry) in std::fs::read_dir("/proc")?.enumerate() {
        if index >= 16_384 {
            return Err(io::Error::other("process group scan exceeded its bound"));
        }
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == leader {
            continue;
        }
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if process_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        if linux_stat_group(&stat)? == leader as libc::pid_t {
            members.push(pid);
        }
    }
    Ok(members)
}

/// A process can exit between listing and reading its stat: open then reports
/// ENOENT or ESRCH, and read reports ESRCH.
#[cfg(target_os = "linux")]
fn process_vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// The process group field of a Linux `/proc/<pid>/stat` line.
pub fn linux_stat_group(stat: &str) -> io::Result<libc::pid_t> {
    // A process name can contain spaces and closing parentheses. A dead task
    // that is still listed reports group -1.
    let group = stat
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(2));
    group
        .and_then(|group| group.parse().ok())
        .ok_or_else(|| io::Error::other("invalid process group in proc stat"))
}

/// The start-time field of a Linux `/proc/<pid>/stat` line.
pub fn linux_stat_start(stat: &str) -> io::Result<u64> {
    stat.rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|start| start.parse().ok())
        .ok_or_else(|| io::Error::other("invalid process birth in proc stat"))
}

#[cfg(target_os = "macos")]
pub fn group_descendants(leader: u32) -> io::Result<Vec<u32>> {
    let mut pids = [0 as libc::pid_t; 4096];
    let buffer_size = std::mem::size_of_val(&pids) as libc::c_int;
    let (bytes, error) = libproc::group_pids(leader, &mut pids);
    if bytes < 0 || (bytes == 0 && error.raw_os_error() != Some(0)) {
        return Err(error);
    }
    if bytes >= buffer_size || !(bytes as usize).is_multiple_of(std::mem::size_of::<libc::pid_t>())
    {
        return Err(io::Error::other(
            "owned process group listing exceeded its bound",
        ));
    }
    let mut members = Vec::new();
    for &pid in &pids[..bytes as usize / std::mem::size_of::<libc::pid_t>()] {
        if pid <= 0 || pid as u32 == leader {
            continue;
        }
        let (bytes, info, error) = libproc::short_info(pid);
        if bytes != libproc::short_info_bytes() {
            if error.raw_os_error() == Some(libc::ESRCH) {
                // A member can exit between list and info. Keep it pending until
                // the next group list also proves that its PID has disappeared.
                members.push(pid as u32);
                continue;
            }
            return Err(if bytes == 0 && error.raw_os_error() != Some(0) {
                error
            } else {
                io::Error::other("incomplete owned process group member info")
            });
        }
        if info.pbsi_pgid == leader {
            members.push(pid as u32);
        }
    }
    Ok(members)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn group_descendants(_leader: u32) -> io::Result<Vec<u32>> {
    Err(io::Error::other(
        "owned process group proof is unsupported on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_process_keeps_its_birth_identity() {
        let pid = std::process::id();
        let birth = process_identity(pid).unwrap().unwrap();
        assert_eq!(
            process_identity(pid).unwrap().as_deref(),
            Some(birth.as_str())
        );
        assert!(!generation_gone(pid, &birth).unwrap());
        assert!(generation_gone(pid, "another-generation").is_err());
        assert!(process_identity(0).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn this_start_of_the_computer_keeps_the_name_the_system_gives_it() {
        let said = if cfg!(target_os = "macos") {
            std::process::Command::new("/usr/sbin/sysctl")
                .args(["-n", "kern.bootsessionuuid"])
                .output()
                .unwrap()
                .stdout
        } else {
            std::fs::read("/proc/sys/kernel/random/boot_id").unwrap()
        };
        let said = String::from_utf8(said).unwrap();
        assert_eq!(said.trim().len(), 36);
        assert_eq!(boot_identity().as_deref(), Some(said.trim()));
    }

    /// This process has the number that an earlier one had.
    #[test]
    fn a_reused_number_with_a_comparable_birth_proves_the_end() {
        let pid = std::process::id();
        let birth = process_identity(pid).unwrap().unwrap();
        let (reader, last) = birth.rsplit_once(':').unwrap();
        let earlier = format!("{reader}:{}", last.parse::<u64>().unwrap() + 1);
        assert!(generation_gone(pid, &earlier).unwrap());
        assert!(generation_gone(pid, &format!("{birth}:0")).is_err());
    }
}
