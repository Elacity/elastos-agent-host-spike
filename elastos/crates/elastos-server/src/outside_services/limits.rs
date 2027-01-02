//! What a service of another maker may take of this computer.
//!
//! The box decides what it can reach. Home watches how much it takes: the room
//! of its folder and its memory. One that takes more is stopped. It also gives
//! way to everything else when the processor is busy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use elastos_common::outside_service as names;
use elastos_runtime::provider::ProviderRegistry;

use crate::provider_install as install;
use crate::runtime::Runtime;

/// The room of its folder.
pub(crate) const MAX_SAVED: u64 = 256 << 20;
pub(crate) const MAX_MEMORY: u64 = 512 << 20;
const LOOK_EVERY: Duration = Duration::from_secs(5);

pub(crate) const TOO_FULL: &str = say!("server.it_keeps_more_files_than_a_service_may");
const TOO_MUCH_MEMORY: &str = say!("server.home_stopped_it_because_it_used_too_much");

type Notes = BTreeMap<(PathBuf, String), String>;

fn notes() -> MutexGuard<'static, Notes> {
    static NOTES: Mutex<Notes> = Mutex::new(BTreeMap::new());
    NOTES.lock().unwrap_or_else(|error| error.into_inner())
}

fn key(home: &Path, name: &str) -> (PathBuf, String) {
    let home = crate::auth_state_files::home_key(home);
    (home, name.to_owned())
}

/// Why Home stopped a service, for its owner.
pub(crate) fn note(home: &Path, name: &str, why: impl Into<String>) {
    let mut notes = notes();
    if notes.len() >= 4 * super::MAX_SERVICES {
        notes.clear();
    }
    notes.insert(key(home, name), why.into());
}

pub(crate) fn noted(home: &Path, name: &str) -> Option<String> {
    notes().get(&key(home, name)).cloned()
}

pub(crate) fn clear_note(home: &Path, name: &str) {
    notes().remove(&key(home, name));
}

/// Starting and running a service require the same successful measurement.
fn room_problem(home: &Path, name: &str) -> Option<&'static str> {
    let files = super::kept::files(home, name);
    match super::kept::size(&files, MAX_SAVED) {
        Ok(bytes) if bytes <= MAX_SAVED => None,
        Ok(_) => Some(TOO_FULL),
        Err(_) => Some(say!("server.this_service_cannot_run_until_home_can_check")),
    }
}

pub(crate) fn check_room(home: &Path, name: &str) -> anyhow::Result<()> {
    if let Some(why) = room_problem(home, name) {
        note(home, name, why);
        anyhow::bail!(why);
    }
    Ok(())
}

/// Looks at the running services now and then.
pub(crate) struct Watch {
    next: Instant,
    seen: Processes,
}

impl Watch {
    #[cfg(all(test, unix))]
    pub(super) fn due() -> Self {
        Self {
            next: Instant::now(),
            ..Self::new()
        }
    }

    pub(crate) fn new() -> Self {
        Self {
            next: Instant::now() + LOOK_EVERY,
            seen: Processes::default(),
        }
    }

    pub(crate) async fn look(
        &mut self,
        runtime: &Runtime,
        registry: &Arc<ProviderRegistry>,
        home: &Path,
    ) {
        if Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + LOOK_EVERY;
        let running = install::running_bundles(runtime).await;
        let running: Vec<_> = running
            .into_iter()
            .filter(|(name, _, _)| names::parse(name).is_some())
            .collect();
        if running.is_empty() {
            return;
        }
        let (home_, mut seen) = (home.to_path_buf(), std::mem::take(&mut self.seen));
        let looked = tokio::task::spawn_blocking(move || {
            let mut over = Vec::new();
            for (name, cid, program) in &running {
                if let Some(why) = room_problem(&home_, name) {
                    over.push((name.clone(), cid.clone(), why));
                } else if seen.memory_of(program) > MAX_MEMORY {
                    over.push((name.clone(), cid.clone(), TOO_MUCH_MEMORY));
                }
            }
            seen.forget_gone();
            (over, seen)
        });
        let Ok((over, seen)) = looked.await else {
            return;
        };
        self.seen = seen;
        for (name, cid, why) in over {
            tracing::warn!(service = %name, why, "Home stops a service");
            note(home, &name, why);
            if let Err(error) =
                install::stop_approved_provider_bundle(runtime, registry, &cid).await
            {
                tracing::warn!(%error, service = %name, "A service over its limit did not stop");
            }
        }
    }
}

/// The program that a service runs: its bytes say which process it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Program {
    pub length: u64,
    pub sha256: String,
}

/// The memory that the running copies of a program use now.
#[cfg(all(test, unix))]
pub(super) fn memory_now(program: &Program) -> u64 {
    Processes::default().memory_of(program)
}

/// The processes under this one, by the program that each runs. Home starts a
/// service from a private copy of its program, so the bytes tell which one it is.
#[derive(Default)]
struct Processes {
    known: BTreeMap<u32, Known>,
}

struct Known {
    born: String,
    length: Option<u64>,
    /// Read only when the length is the one of a service: it is work.
    sha256: Option<String>,
}

impl Processes {
    /// The memory of every process under this one that runs this program.
    fn memory_of(&mut self, program: &Program) -> u64 {
        let mut memory = 0u64;
        for pid in system::below_this_one() {
            if self.runs(pid, program) {
                memory = memory.saturating_add(system::memory(pid).unwrap_or(0));
            }
        }
        memory
    }

    fn runs(&mut self, pid: u32, program: &Program) -> bool {
        let Some(born) = system::born(pid) else {
            return false;
        };
        if self.known.get(&pid).is_none_or(|known| known.born != born) {
            let length = system::program_length(pid);
            self.known.insert(
                pid,
                Known {
                    born,
                    length,
                    sha256: None,
                },
            );
        }
        let Some(known) = self.known.get_mut(&pid) else {
            return false;
        };
        if known.length != Some(program.length) {
            return false;
        }
        if known.sha256.is_none() {
            known.sha256 = system::program_sha256(pid);
            if known.sha256.as_ref() == Some(&program.sha256) {
                system::give_way(pid);
            }
        }
        known.sha256.as_ref() == Some(&program.sha256)
    }

    fn forget_gone(&mut self) {
        self.known
            .retain(|pid, known| system::born(*pid).as_ref() == Some(&known.born));
    }
}

#[cfg(unix)]
mod system {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    pub(super) fn born(pid: u32) -> Option<String> {
        elastos_common::process_identity::process_identity(pid)
            .ok()
            .flatten()
    }

    /// The process gives way when others want the processor.
    pub(super) fn give_way(pid: u32) {
        // SAFETY: setpriority takes numbers only. The process is one of Home's.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, 10) };
    }

    pub(super) fn program_length(pid: u32) -> Option<u64> {
        Some(open_program(pid)?.metadata().ok()?.len())
    }

    pub(super) fn program_sha256(pid: u32) -> Option<String> {
        let mut file = open_program(pid)?;
        let (mut hash, mut chunk) = (Sha256::new(), vec![0; 64 * 1024]);
        loop {
            match file.read(&mut chunk).ok()? {
                0 => return Some(hex::encode(hash.finalize())),
                n => hash.update(&chunk[..n]),
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn open_program(pid: u32) -> Option<std::fs::File> {
        std::fs::File::open(format!("/proc/{pid}/exe")).ok()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn memory(pid: u32) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?;
        let kib: u64 = line.split_whitespace().next()?.parse().ok()?;
        Some(kib.saturating_mul(1024))
    }

    #[cfg(target_os = "linux")]
    fn parents() -> Vec<(u32, u32)> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let pids = entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
        pids.filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // The name may hold spaces and brackets, so the fields start after the last one.
            let fields = stat.rsplit_once(')')?.1;
            Some((pid, fields.split_whitespace().nth(1)?.parse().ok()?))
        })
        .collect()
    }

    #[cfg(target_os = "macos")]
    fn open_program(pid: u32) -> Option<std::fs::File> {
        use std::os::unix::ffi::OsStrExt;
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer has the length that is given.
        let length = unsafe {
            libc::proc_pidpath(
                pid as libc::c_int,
                path.as_mut_ptr().cast(),
                path.len() as u32,
            )
        };
        let path = path.get(..usize::try_from(length).ok().filter(|it| *it > 0)?)?;
        std::fs::File::open(std::ffi::OsStr::from_bytes(path)).ok()
    }

    #[cfg(target_os = "macos")]
    pub(super) fn memory(pid: u32) -> Option<u64> {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: the version that is asked for is the one of the buffer.
        let asked = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V2,
                usage.as_mut_ptr().cast(),
            )
        };
        // SAFETY: the call succeeded, so the buffer is filled.
        (asked == 0).then(|| unsafe { usage.assume_init() }.ri_phys_footprint)
    }

    #[cfg(target_os = "macos")]
    fn parents() -> Vec<(u32, u32)> {
        // SAFETY: a null buffer of no length only asks for the number.
        let many = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let Ok(many) = usize::try_from(many) else {
            return Vec::new();
        };
        let mut pids = vec![0 as libc::pid_t; many + 64];
        let bytes = pids.len() * std::mem::size_of::<libc::pid_t>();
        // SAFETY: the buffer has the length that is given.
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes as i32) };
        pids.truncate(usize::try_from(listed).unwrap_or(0));
        let parent = |pid: libc::pid_t| {
            let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
            // SAFETY: the buffer has the length that is given.
            let filled = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size,
                )
            };
            // SAFETY: the whole buffer was filled.
            (filled == size).then(|| (pid as u32, unsafe { info.assume_init() }.pbi_ppid))
        };
        pids.into_iter().filter_map(parent).collect()
    }

    /// The children of this process and theirs: on a Mac one more process of
    /// Home stands between Home and a service.
    pub(super) fn below_this_one() -> Vec<u32> {
        let parents = parents();
        let mut found = vec![std::process::id()];
        let mut at = 0;
        while let Some(parent) = found.get(at).copied() {
            at += 1;
            for (pid, of) in &parents {
                if *of == parent && !found.contains(pid) {
                    found.push(*pid);
                }
            }
        }
        found.split_off(1)
    }
}

#[cfg(not(unix))]
mod system {
    pub(super) fn born(_: u32) -> Option<String> {
        None
    }
    pub(super) fn give_way(_: u32) {}
    pub(super) fn program_length(_: u32) -> Option<u64> {
        None
    }
    pub(super) fn program_sha256(_: u32) -> Option<String> {
        None
    }
    pub(super) fn memory(_: u32) -> Option<u64> {
        None
    }
    pub(super) fn below_this_one() -> Vec<u32> {
        Vec::new()
    }
}
