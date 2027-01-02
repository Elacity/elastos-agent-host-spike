//! What Home and every program it started hold in memory, by the same measure
//! as `scripts/perf-gate.py`: the physical footprint on a Mac; on Linux the
//! proportional set, or the resident set, which is never smaller, for a program
//! that hides its page map. Both Linux readings include pages in swap.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The program every sealed app runs in.
const HELPER: &str = "elastos-component-worker";
/// The program in which a model answers an app on this computer.
const MODEL: &str = "llama-server";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub name: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

fn uses_rss(name: &str) -> bool {
    name == HELPER
}

/// Every program of one Home, the largest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Weight {
    pub programs: Vec<Program>,
}

impl Weight {
    pub fn of_helpers(&self) -> impl Iterator<Item = &Program> {
        self.programs
            .iter()
            .filter(|program| program.name == HELPER)
    }

    pub fn helpers(&self) -> usize {
        self.of_helpers().count()
    }

    /// An idle desktop is part of Home. Every other worker and every model
    /// makes it busy. Include the desktop in the total.
    pub fn at_rest(&self, desktop: Option<u32>) -> bool {
        self.programs
            .iter()
            .all(|program| match program.name.as_str() {
                HELPER => desktop.is_some() && program.pid == desktop,
                MODEL => false,
                _ => true,
            })
            && self.helpers() == usize::from(desktop.is_some())
    }

    pub fn total(&self) -> u64 {
        self.programs.iter().map(|program| program.bytes).sum()
    }
}

/// Weighs this process, the ones above it that belong to Home, and everything
/// below. A program that ends meanwhile is left out; one that runs on and
/// cannot be read makes the whole weight unreadable, because a sum without it
/// would look too good.
pub fn weigh(home: &Path) -> io::Result<Weight> {
    let parents = system::parents()?;
    let own = std::process::id();
    let root = topmost(own, &parents, |pid| is_home(pid, own));
    let names = installed(home);
    let mut programs = Vec::new();
    for pid in family(root, &parents) {
        let path = system::program(pid);
        let name = name_of(path.as_deref(), &names);
        let measured = if uses_rss(&name) {
            system::rss(pid)
        } else {
            system::memory(pid)
        };
        let bytes = match measured {
            Ok(bytes) => bytes,
            Err(_) if system::parents()?.contains_key(&pid) => {
                return Err(io::Error::other("the memory of a program is unreadable"));
            }
            Err(_) => continue,
        };
        programs.push(Program {
            name,
            bytes,
            pid: Some(pid),
        });
    }
    programs.sort_by_key(|program| std::cmp::Reverse(program.bytes));
    Ok(Weight { programs })
}

/// Home is started by one program and run by another. Both belong to it; the
/// terminal or the service manager above them does not.
fn topmost(own: u32, parents: &HashMap<u32, u32>, is_home: impl Fn(u32) -> bool) -> u32 {
    let mut top = own;
    for _ in 0..8 {
        match parents.get(&top) {
            Some(&above) if above > 1 && is_home(above) => top = above,
            _ => break,
        }
    }
    top
}

fn family(root: u32, parents: &HashMap<u32, u32>) -> Vec<u32> {
    let mut found = HashSet::from([root]);
    let mut line = vec![root];
    let mut next = 0;
    while let Some(&above) = line.get(next) {
        next += 1;
        for (&pid, &parent) in parents {
            if parent == above && found.insert(pid) {
                line.push(pid);
            }
        }
    }
    line
}

fn is_home(pid: u32, own: u32) -> bool {
    let Some(path) = system::program(pid) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    if crate::setup::verified_executable::private_exec_dir(&path).is_some() {
        return true;
    }
    // Linux names a program that an update replaced "elastos (deleted)".
    let named = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "elastos" || name == "elastos (deleted)");
    let length = |pid| system::length(pid);
    named || length(pid).is_some() && length(pid) == length(own)
}

/// The installed programs by their length. Home runs some from private copies
/// with another name, and a copy is as long as its original.
fn installed(home: &Path) -> HashMap<u64, Option<String>> {
    let entries = std::fs::read_dir(home.join("bin")).into_iter().flatten();
    let mut programs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    models(&home.join("libexec/llama.cpp"), 3, &mut programs);
    let mut names = HashMap::new();
    for program in programs {
        let (Ok(meta), Some(name)) = (std::fs::metadata(&program), program.file_name()) else {
            continue;
        };
        let name = name.to_string_lossy().into_owned();
        // Two of the same length cannot be told apart this way.
        let same = names.entry(meta.len()).or_insert(Some(name.clone()));
        if same.as_ref() != Some(&name) {
            *same = None;
        }
    }
    names
}

/// The program that runs models. It lies in a folder of its version and system.
fn models(folder: &Path, deep: usize, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_name() == MODEL {
            found.push(entry.path());
        } else if deep > 0 && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            models(&entry.path(), deep - 1, found);
        }
    }
}

fn name_of(path: Option<&Path>, names: &HashMap<u64, Option<String>>) -> String {
    let Some(path) = path else {
        return "unnamed".into();
    };
    let own = path
        .file_name()
        .map(|name| {
            name.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned()
        })
        .unwrap_or_else(|| "unnamed".into());
    if names.values().flatten().any(|name| *name == own) {
        return own;
    }
    let length = std::fs::metadata(path).ok().map(|meta| meta.len());
    let known = length.and_then(|length| names.get(&length).cloned().flatten());
    #[cfg(target_os = "macos")]
    if known.is_none() && crate::setup::verified_executable::private_exec_dir(path).is_some() {
        return "elastos".into();
    }
    known.unwrap_or(own)
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    pub(super) fn parents() -> io::Result<HashMap<u32, u32>> {
        let mut parents = HashMap::new();
        for entry in std::fs::read_dir("/proc")? {
            let name = entry?.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue; // it ended
            };
            // A program's name can hold spaces and parentheses.
            let mut fields = stat
                .rsplit_once(')')
                .map(|(_, rest)| rest.split_whitespace())
                .into_iter()
                .flatten();
            // One that ended and is not collected yet holds no memory.
            if matches!(fields.next(), None | Some("Z" | "X")) {
                continue;
            }
            if let Some(parent) = fields.next().and_then(|field| field.parse().ok()) {
                parents.insert(pid, parent);
            }
        }
        Ok(parents)
    }

    fn field(text: &str, name: &str) -> io::Result<u64> {
        let line = text.lines().find_map(|line| line.strip_prefix(name));
        let kib = line.and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok());
        kib.map(|kib| kib * 1024)
            .ok_or_else(|| io::Error::other("no memory line"))
    }

    fn footprint(text: &str, held: &str, swap: &str) -> io::Result<u64> {
        // Kernels without swap can omit the second field.
        let moved = if text.lines().any(|line| line.starts_with(swap)) {
            field(text, swap)?
        } else {
            0
        };
        Ok(field(text, held)? + moved)
    }

    #[test]
    fn linux_counts_swap_for_home_and_keeps_helper_rss_separate() {
        let pages = "Pss: 100 kB\nSwap: 80 kB\nSwapPss: 40 kB";
        let status = "VmRSS: 300 kB\nVmSwap: 50 kB";
        assert_eq!(footprint(pages, "Pss:", "SwapPss:").unwrap(), 140 * 1024);
        assert_eq!(footprint(status, "VmRSS:", "VmSwap:").unwrap(), 350 * 1024);
        assert_eq!(field(status, "VmRSS:").unwrap(), 300 * 1024);
        assert_eq!(footprint("Pss: 8 kB", "Pss:", "SwapPss:").unwrap(), 8192);
        assert!(footprint("SwapPss: 8 kB", "Pss:", "SwapPss:").is_err());
    }

    pub(super) fn memory(pid: u32) -> io::Result<u64> {
        match std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
            Ok(text) => footprint(&text, "Pss:", "SwapPss:"),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let text = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
                footprint(&text, "VmRSS:", "VmSwap:")
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn rss(pid: u32) -> io::Result<u64> {
        field(
            &std::fs::read_to_string(format!("/proc/{pid}/status"))?,
            "VmRSS:",
        )
    }

    pub(super) fn program(pid: u32) -> Option<PathBuf> {
        if let Ok(path) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            return Some(path);
        }
        // It hides its file. The first word of its command stays readable.
        let command = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let first = command.split(|byte| *byte == 0).next()?;
        (!first.is_empty()).then(|| PathBuf::from(String::from_utf8_lossy(first).into_owned()))
    }

    pub(super) fn length(pid: u32) -> Option<u64> {
        let file = std::fs::metadata(format!("/proc/{pid}/exe")).ok()?;
        Some(file.len())
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    pub(super) fn parents() -> io::Result<HashMap<u32, u32>> {
        // SAFETY: without a buffer the call only returns the count.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids = vec![0 as libc::pid_t; count as usize + 256];
        // SAFETY: the buffer is `pids`, valid and exactly this many bytes long.
        let count = unsafe {
            libc::proc_listallpids(
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(pids.as_slice()) as libc::c_int,
            )
        };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        pids.truncate(count as usize);
        let own = |pid: libc::pid_t| Some((pid as u32, parent(pid)?));
        Ok(pids
            .into_iter()
            .filter(|pid| *pid > 0)
            .filter_map(own)
            .collect())
    }

    /// `None` for a process of another user, which is never one of Home's, and
    /// for one that ended.
    fn parent(pid: libc::pid_t) -> Option<u32> {
        // SAFETY: the record is a C struct of integers and byte arrays.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: the buffer is `info`, valid, writable and `size` bytes long.
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        (got == size).then_some(info.pbi_ppid)
    }

    fn rusage(pid: u32) -> io::Result<libc::rusage_info_v0> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
        // SAFETY: the buffer has the type of the asked version.
        let failed = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V0,
                usage.as_mut_ptr().cast(),
            )
        };
        if failed != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, and the record holds only integers.
        Ok(unsafe { usage.assume_init() })
    }

    pub(super) fn memory(pid: u32) -> io::Result<u64> {
        Ok(rusage(pid)?.ri_phys_footprint)
    }

    pub(super) fn rss(pid: u32) -> io::Result<u64> {
        Ok(rusage(pid)?.ri_resident_size)
    }

    pub(super) fn program(pid: u32) -> Option<PathBuf> {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is `path`, valid, writable and that long.
        let length = unsafe {
            libc::proc_pidpath(
                pid as libc::c_int,
                path.as_mut_ptr().cast(),
                path.len() as u32,
            )
        };
        path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
        Some(std::ffi::OsString::from_vec(path).into())
    }

    pub(super) fn length(pid: u32) -> Option<u64> {
        Some(std::fs::metadata(program(pid)?).ok()?.len())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod system {
    use super::*;

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "memory is not read on this system",
        )
    }

    pub(super) fn parents() -> io::Result<HashMap<u32, u32>> {
        Err(unsupported())
    }

    pub(super) fn memory(_pid: u32) -> io::Result<u64> {
        Err(unsupported())
    }

    pub(super) fn rss(_pid: u32) -> io::Result<u64> {
        Err(unsupported())
    }

    pub(super) fn program(_pid: u32) -> Option<PathBuf> {
        None
    }

    pub(super) fn length(_pid: u32) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(name: &str, bytes: u64) -> Program {
        Program {
            name: name.into(),
            bytes,
            pid: None,
        }
    }

    #[test]
    fn a_home_that_runs_an_app_is_not_at_rest() {
        let of = |programs: &[(&str, u64)]| Weight {
            programs: programs.iter().map(|of| program(of.0, of.1)).collect(),
        };
        let rest = of(&[("elastos", 50), ("wallet-provider", 5)]);
        assert_eq!((rest.at_rest(None), rest.total()), (true, 55));
        assert_eq!(rest.helpers(), 0);
        let open = of(&[("elastos", 50), (HELPER, 7), (HELPER, 9)]);
        assert!(!open.at_rest(None));
        let bytes = open.of_helpers().map(|program| program.bytes);
        assert_eq!((open.helpers(), bytes.max()), (2, Some(9)));
        assert!(!of(&[("elastos", 50), (MODEL, 4000)]).at_rest(None));
    }

    #[test]
    fn only_the_desktop_worker_counts_as_idle() {
        let mut desktop = program(HELPER, 7);
        desktop.pid = Some(42);
        let mut weight = Weight {
            programs: vec![desktop],
        };
        assert!(weight.at_rest(Some(42)));
        assert_eq!(weight.total(), 7);
        assert!(!weight.at_rest(Some(41)));
        weight.programs.push(program(HELPER, 3));
        assert!(!weight.at_rest(Some(42)));
    }

    #[test]
    fn home_is_what_started_it_and_everything_below_it() {
        // 1 init, 10 terminal, 20 `elastos home`, 21 controller, 22 pages, 23 app Runtime, 30 provider, 31 other.
        let parents = HashMap::from([
            (10, 1),
            (20, 10),
            (21, 20),
            (22, 21),
            (23, 22),
            (30, 23),
            (31, 10),
        ]);
        let root = topmost(22, &parents, |pid| [20, 21].contains(&pid));
        assert_eq!(root, 20);
        let mut found = family(root, &parents);
        found.sort();
        assert_eq!(found, [20, 21, 22, 23, 30]);
        assert_eq!(topmost(22, &parents, |_| false), 22);
    }

    #[test]
    fn a_copy_is_named_after_the_installed_program_of_its_length() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        for (name, bytes) in [("a-provider", "12345"), ("b", "1234567"), ("c", "7654321")] {
            std::fs::write(bin.join(name), bytes).unwrap();
        }
        let names = installed(home.path());
        let copy = home.path().join("provider");
        std::fs::write(&copy, "54321").unwrap();
        assert_eq!(name_of(Some(&copy), &names), "a-provider");
        assert_eq!(name_of(Some(&bin.join("b")), &names), "b");
        // Nobody can tell which of two equally long programs this is.
        std::fs::write(&copy, "1111111").unwrap();
        assert_eq!(name_of(Some(&copy), &names), "provider");
        assert_eq!(name_of(None, &names), "unnamed");
    }

    /// On a Mac a model runs from a private copy, whose name says nothing.
    #[test]
    fn a_home_whose_model_runs_from_a_copy_is_not_at_rest() {
        let home = tempfile::tempdir().unwrap();
        let engine = home.path().join("libexec/llama.cpp/b1/darwin-arm64");
        std::fs::create_dir_all(&engine).unwrap();
        std::fs::write(engine.join(MODEL), "an engine").unwrap();
        let copy = home.path().join("provider");
        std::fs::write(&copy, "the copy!").unwrap();
        let names = installed(home.path());
        let running = program(&name_of(Some(&copy), &names), 4000);
        assert!(!Weight {
            programs: vec![running]
        }
        .at_rest(None));
        std::fs::write(&copy, "another program").unwrap();
        assert_eq!(name_of(Some(&copy), &names), "provider");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_running_child_is_weighed_and_an_ended_one_is_not() {
        let home = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let weight = weigh(home.path());
        let below = family(std::process::id(), &system::parents().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        let weight = weight.unwrap();
        assert!(below.contains(&child.id()));
        assert!(weight
            .programs
            .iter()
            .any(|program| program.name == "sleep"));
        assert!(weight.programs.iter().all(|program| program.bytes > 0));
        assert!(!system::parents().unwrap().contains_key(&child.id()));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn helper_uses_rss_and_records_pid() {
        let home = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let weight = weigh(home.path());
        child.kill().unwrap();
        child.wait().unwrap();
        let weight = weight.unwrap();
        let found = weight
            .programs
            .iter()
            .find(|program| program.pid == Some(pid))
            .expect("weighed child");
        assert_eq!(found.name, "sleep");
        assert!(uses_rss(HELPER));
        assert!(!uses_rss("elastos"));
        assert!(system::rss(std::process::id()).unwrap() > 0);
    }
}
