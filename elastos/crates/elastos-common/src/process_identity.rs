//! Process birth identity read from the kernel, and observation of one
//! process generation. A PID with its birth identity names exactly one process
//! generation, so a reused PID is never mistaken for an owned process.

use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

pub fn observe_exit(pid: u32) -> io::Result<Option<ExitStatus>> {
    use rustix::process::{waitid, Pid, WaitId, WaitIdOptions};

    let target = i32::try_from(pid).ok().and_then(Pid::from_raw);
    let target = target.ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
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
        } else if status.stopped() || status.trapped() || status.continued() {
            // macOS tells of these as well, although nobody asked. It still runs.
            return Ok(None);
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

/// The parent and the start time of a process that has not ended, or `None`.
#[cfg(target_os = "macos")]
pub fn live_process(pid: u32) -> Option<(u32, u64)> {
    let (bytes, info, _) = libproc::bsd_info(pid as libc::pid_t);
    let birth = (info.pbi_start_tvsec << 20) | info.pbi_start_tvusec;
    (bytes == libproc::BSD_INFO_BYTES && info.pbi_pid == pid && info.pbi_status != libc::SZOMB)
        .then_some((info.pbi_ppid, birth))
}

/// The parent and the start time of a process that has not ended, or `None`.
#[cfg(target_os = "linux")]
pub fn live_process(pid: u32) -> Option<(u32, u64)> {
    // The comm field is parenthesized and may contain spaces or ')' itself.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split_whitespace().collect();
    if matches!(fields.first(), Some(&"Z" | &"X")) {
        return None;
    }
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

/// Whether no process has this number. One that this program may not signal,
/// such as one outside its box, still counts as there.
pub fn process_is_absent(pid: u32) -> bool {
    use rustix::process::{test_kill_process, Pid};
    let target = i32::try_from(pid).ok().and_then(Pid::from_raw);
    target.is_some_and(|target| test_kill_process(target) == Err(rustix::io::Errno::SRCH))
}

/// Whether a program has ended, also one that its parent has not asked about
/// yet: its number stays taken until then. One that this program cannot look at
/// still runs. So in its box on Linux a helper finds its own ended children, and
/// that of another program only once that one has asked.
pub fn has_ended(pid: u32) -> bool {
    process_is_absent(pid) || is_unreaped(pid)
}

#[cfg(target_os = "macos")]
fn is_unreaped(pid: u32) -> bool {
    let (_, _, record, _) = libproc::kern_proc_prefix(pid as libc::pid_t);
    record
        .is_some_and(|(_, found, state)| found == pid as libc::pid_t && state as u32 == libc::SZOMB)
}

/// A program whose first thread alone has ended still runs: the state is
/// followed, 17 fields later, by the number of threads that are left. The box
/// of a helper hides both, so it asks as the parent first.
#[cfg(target_os = "linux")]
fn is_unreaped(pid: u32) -> bool {
    if matches!(observe_exit(pid), Ok(Some(_))) {
        return true;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ").is_some_and(|(_, fields)| {
        fields.starts_with('Z') && fields.split_whitespace().nth(17) == Some("1")
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_unreaped(_pid: u32) -> bool {
    false
}

/// Whether a program has ended or is ending. A large one needs a while to end,
/// and macOS describes it no more from the first moment of that.
#[cfg(target_os = "macos")]
pub fn is_ending(pid: u32) -> bool {
    let (bytes, _, error) = libproc::bsd_info(pid as libc::pid_t);
    has_ended(pid) || (bytes <= 0 && error.raw_os_error() == Some(libc::ESRCH))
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
        if process_is_absent(pid) {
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
    let Some((start, record_pid, _)) = prefix else {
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

    // From the SDK's sys/proc_info.h; libc exports the API.
    pub(super) const PROC_PGRP_ONLY: u32 = 2;
    pub(super) const PROC_PPID_ONLY: u32 = 6;

    /// `proc_listpids(kind, number)` into `pids`: the byte count and errno
    /// after the call.
    pub(super) fn list_pids(
        kind: u32,
        number: u32,
        pids: &mut [libc::pid_t],
    ) -> (libc::c_int, io::Error) {
        let buffer_size = std::mem::size_of_val(pids) as libc::c_int;
        errno::set_errno(errno::Errno(0));
        // SAFETY: the buffer is `pids`, valid, writable and exactly
        // `buffer_size` bytes long; libproc writes at most that many bytes.
        // User-approved exception 2026-11-12 (ADV-04).
        let bytes =
            unsafe { libc::proc_listpids(kind, number, pids.as_mut_ptr().cast(), buffer_size) };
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
    /// count, the record prefix (p_starttime, p_pid, p_stat) when complete, and errno.
    pub(super) fn kern_proc_prefix(
        pid: libc::pid_t,
    ) -> (
        libc::c_int,
        usize,
        Option<(libc::timeval, libc::pid_t, libc::c_char)>,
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
            (proc.start, proc.pid, proc.stat)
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
    processes_where(|pid, stat| {
        Ok(pid != leader && linux_stat_group(stat)? == leader as libc::pid_t)
    })
}

/// The children of `parent` that lead a process group of their own.
#[cfg(target_os = "linux")]
pub fn children_with_a_group(parent: u32) -> io::Result<Vec<u32>> {
    processes_where(|pid, stat| {
        let fields = stat.rsplit_once(')').map(|(_, fields)| fields);
        let of = fields.and_then(|fields| fields.split_whitespace().nth(1));
        Ok(
            of == Some(parent.to_string().as_str())
                && linux_stat_group(stat)? == pid as libc::pid_t,
        )
    })
}

/// The processes whose number and `/proc/<pid>/stat` line `keep` accepts.
#[cfg(target_os = "linux")]
fn processes_where(keep: impl Fn(u32, &str) -> io::Result<bool>) -> io::Result<Vec<u32>> {
    let mut found = Vec::new();
    for (index, entry) in std::fs::read_dir("/proc")?.enumerate() {
        if index >= 16_384 {
            return Err(io::Error::other("process scan exceeded its bound"));
        }
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if process_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        if keep(pid, &stat)? {
            found.push(pid);
        }
    }
    Ok(found)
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
    let listed = listed_groups(libproc::PROC_PGRP_ONLY, leader)?;
    // A member can exit between list and info. Keep it pending until the next
    // group list also proves that its PID has disappeared.
    let member = |&(pid, group): &(u32, Option<u32>)| {
        pid != leader && group.is_none_or(|group| group == leader)
    };
    Ok(listed
        .into_iter()
        .filter(member)
        .map(|(pid, _)| pid)
        .collect())
}

/// The children of `parent` that lead a process group of their own.
#[cfg(target_os = "macos")]
pub fn children_with_a_group(parent: u32) -> io::Result<Vec<u32>> {
    let listed = listed_groups(libproc::PROC_PPID_ONLY, parent)?;
    // An ended child says no group any more. What it led may go on.
    let leads = |&(pid, group): &(u32, Option<u32>)| group.is_none_or(|group| group == pid);
    Ok(listed
        .into_iter()
        .filter(leads)
        .map(|(pid, _)| pid)
        .collect())
}

/// The processes that `proc_listpids` names, each with its group. One that has
/// ended since then has none.
#[cfg(target_os = "macos")]
fn listed_groups(kind: u32, number: u32) -> io::Result<Vec<(u32, Option<u32>)>> {
    let mut pids = [0 as libc::pid_t; 4096];
    let buffer_size = std::mem::size_of_val(&pids) as libc::c_int;
    let (bytes, error) = libproc::list_pids(kind, number, &mut pids);
    if bytes < 0 || (bytes == 0 && error.raw_os_error() != Some(0)) {
        return Err(error);
    }
    if bytes >= buffer_size || !(bytes as usize).is_multiple_of(std::mem::size_of::<libc::pid_t>())
    {
        return Err(io::Error::other("process listing exceeded its bound"));
    }
    let mut listed = Vec::new();
    for &pid in &pids[..bytes as usize / std::mem::size_of::<libc::pid_t>()] {
        if pid <= 0 {
            continue;
        }
        let (bytes, info, error) = libproc::short_info(pid);
        if bytes == libproc::short_info_bytes() {
            listed.push((pid as u32, Some(info.pbsi_pgid)));
        } else if error.raw_os_error() == Some(libc::ESRCH) {
            listed.push((pid as u32, None));
        } else {
            return Err(if bytes == 0 && error.raw_os_error() != Some(0) {
                error
            } else {
                io::Error::other("incomplete listed process info")
            });
        }
    }
    Ok(listed)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn group_descendants(_leader: u32) -> io::Result<Vec<u32>> {
    Err(io::Error::other(
        "owned process group proof is unsupported on this platform",
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn children_with_a_group(_parent: u32) -> io::Result<Vec<u32>> {
    Err(io::Error::other(
        "a look at child processes is unsupported on this platform",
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

    #[test]
    fn only_a_number_without_a_process_is_absent() {
        assert!(!process_is_absent(std::process::id()));
        // Another user's process: a signal is refused, and it is there.
        assert!(!process_is_absent(1));
        let mut ended = std::process::Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        assert!(process_is_absent(ended.id()));
        assert!(!process_is_absent(0) && !process_is_absent(u32::MAX));
    }

    #[test]
    fn a_stopped_child_has_not_ended() {
        let mut child = std::process::Command::new("sleep");
        let mut child = child.arg("60").spawn().unwrap();
        let signal = |signal| unsafe { libc::kill(child.id() as libc::pid_t, signal) };
        assert_eq!(signal(libc::SIGSTOP), 0);
        // Waits for the stop, and leaves the news of it.
        let mut news = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let options = libc::WSTOPPED | libc::WNOWAIT;
        let told = unsafe { libc::waitid(libc::P_PID, child.id(), news.as_mut_ptr(), options) };
        let seen = observe_exit(child.id());
        let ended = has_ended(child.id());
        signal(libc::SIGKILL);
        child.wait().unwrap();
        assert_eq!(told, 0);
        assert!(matches!(seen, Ok(None)), "{seen:?}");
        assert!(!ended);
    }

    #[test]
    fn only_a_child_that_leads_a_group_is_a_child_with_a_group() {
        use std::os::unix::process::CommandExt as _;
        let start = |group| {
            let mut child = std::process::Command::new("sleep");
            child.arg("60").process_group(group).spawn().unwrap()
        };
        let mut leader = start(0);
        let mut member = start(leader.id() as i32);
        let found = children_with_a_group(std::process::id()).unwrap();
        let others = children_with_a_group(leader.id()).unwrap();
        leader.kill().unwrap();
        while !has_ended(leader.id()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let ended = children_with_a_group(std::process::id()).unwrap();
        leader.wait().unwrap();
        member.kill().unwrap();
        member.wait().unwrap();
        assert!(found.contains(&leader.id()) && !found.contains(&member.id()));
        assert!(others.is_empty());
        assert!(ended.contains(&leader.id()), "its group still has a member");
    }

    /// The number of an ended program stays taken until its parent asks.
    #[test]
    fn a_program_that_its_parent_never_asks_about_has_ended() {
        use std::io::{BufRead as _, BufReader};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let mut parent = Command::new("perl");
        let script =
            "$| = 1; my $child = fork // die; exec 'true' if !$child; print qq($child\n); sleep 60";
        parent.args(["-e", script]).stdout(Stdio::piped());
        let mut parent = parent.spawn().unwrap();
        let mut said = String::new();
        let mut answer = BufReader::new(parent.stdout.take().unwrap());
        answer.read_line(&mut said).unwrap();
        let others_child: u32 = said.trim().parse().unwrap();
        let mut own_child = Command::new("true").spawn().unwrap();
        for pid in [others_child, own_child.id()] {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !has_ended(pid) {
                assert!(Instant::now() < deadline, "{pid} still counts as running");
                std::thread::sleep(Duration::from_millis(5));
            }
            #[cfg(target_os = "macos")]
            assert!(is_ending(pid));
            assert!(!process_is_absent(pid), "nobody has asked about it");
        }
        // These run: this program, its child, and a program of another user.
        for pid in [std::process::id(), parent.id(), 1] {
            assert!(!has_ended(pid));
            #[cfg(target_os = "macos")]
            assert!(pid == 1 || !is_ending(pid));
        }
        assert!(!has_ended(0) && !has_ended(u32::MAX));
        own_child.wait().unwrap();
        assert!(has_ended(own_child.id()));
        parent.kill().unwrap();
        parent.wait().unwrap();
    }
}
