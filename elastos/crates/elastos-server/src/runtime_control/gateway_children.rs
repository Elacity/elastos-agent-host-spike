//! The gateway owns subordinate process groups, including launches from its PTY.
use super::*;
use crate::update_controller::child as process_ownership;
use anyhow::Context;
use elastos_common::process_identity::{
    children_with_a_group, has_ended, same_kernel_birth_format,
};
use std::process::{Child, Command};

const OWNER_ENV: &str = "ELASTOS_MANAGED_GATEWAY_OWNER";

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Owner {
    data_dir: PathBuf,
    pid: u32,
    generation: String,
}

impl Owner {
    pub(crate) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        let coords = read_private_runtime_coords(&gateway_runtime_coord_path(data_dir))
            .ok_or_else(|| anyhow::anyhow!("gateway owner coordinates unavailable"))?;
        anyhow::ensure!(coords.is_gateway_runtime(), "gateway owner kind mismatch");
        Ok(Self {
            data_dir: real_folder(data_dir),
            pid: coords.pid,
            generation: sha256_bytes(&serde_json::to_vec(&coords)?),
        })
    }

    pub(crate) fn read_for_generation(
        data_dir: &Path,
        pid: u32,
        update_generation: &str,
    ) -> anyhow::Result<Option<Self>> {
        let path = gateway_runtime_coord_path(data_dir);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let coords = read_private_runtime_coords(&path)
            .ok_or_else(|| anyhow::anyhow!("gateway owner coordinates are invalid or changed"))?;
        let expected = coords.pid == pid && coords.generation == update_generation;
        // A gateway that was killed leaves its file until the next one writes its
        // own. Its process must be gone; the file stays, for only a gateway that
        // holds the host lock may change it.
        anyhow::ensure!(
            coords.is_gateway_runtime()
                && !update_generation.is_empty()
                && (expected || process_ended(coords.pid, &coords.process_start)?),
            "gateway owner generation mismatch"
        );
        Ok(Some(Self {
            data_dir: real_folder(data_dir),
            pid: coords.pid,
            generation: sha256_bytes(&serde_json::to_vec(&coords)?),
        }))
    }

    fn active(&self) -> bool {
        read_private_runtime_coords(&gateway_runtime_coord_path(&self.data_dir)).is_some_and(
            |coords| {
                coords.pid == self.pid
                    && sha256_bytes(
                        &serde_json::to_vec(&coords).expect("runtime coordinates serialize"),
                    ) == self.generation
            },
        ) && pid_is_alive(self.pid)
    }

    fn end(&self) -> Option<elastos_runtime::provider::ProcessEnd> {
        let pid = libc::pid_t::try_from(self.pid).ok()?;
        elastos_runtime::provider::ProcessEnd::of(pid)
            .ok()
            .flatten()
    }

    /// Another process, named by update generation and kernel start together.
    /// A live pid with either missing is a recycled name, not this owner.
    pub(crate) fn names_another_live_process(&self) -> bool {
        if self.pid == std::process::id() {
            return false;
        }
        let Some(coords) = read_private_runtime_coords(&gateway_runtime_coord_path(&self.data_dir))
        else {
            return false;
        };
        coords.pid == self.pid
            && pid_is_alive(self.pid)
            && !coords.generation.is_empty()
            && !coords.process_start.is_empty()
            && process_start(coords.pid).as_deref() == Some(coords.process_start.as_str())
            && sha256_bytes(&serde_json::to_vec(&coords).expect("runtime coordinates serialize"))
                == self.generation
    }

    pub(crate) fn configure(&self, command: &mut Command) -> anyhow::Result<()> {
        command.env(OWNER_ENV, serde_json::to_string(self)?);
        Ok(())
    }

    pub(crate) fn lock(&self) -> anyhow::Result<crate::host_lock::FileLock> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.data_dir.join("gateway-runtime-ownership.lock"))?;
        crate::host_lock::FileLock::exclusive(file).context("lock gateway runtime ownership")
    }

    pub(crate) fn lock_start(&self) -> anyhow::Result<crate::host_lock::FileLock> {
        let lock = self.lock()?;
        anyhow::ensure!(self.active(), "gateway owner stopped during runtime start");
        Ok(lock)
    }

    fn directory(&self) -> PathBuf {
        self.data_dir
            .join("gateway-owned-runtimes")
            .join(&self.generation)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    pid: u32,
    process_start: String,
    coords_path: PathBuf,
}

/// `file` in its real folder. An owner and every record that is read name real
/// folders, so that they agree whichever way a caller came to Home's folder.
fn in_real_folder(file: &Path) -> PathBuf {
    match (file.parent(), file.file_name()) {
        (Some(folder), Some(name)) => real_folder(folder).join(name),
        _ => file.to_path_buf(),
    }
}

/// Whether the process that wrote its number and start into a file is gone. A
/// process with that number and no recorded start may still be it.
pub(super) fn process_ended(pid: u32, recorded: &str) -> anyhow::Result<bool> {
    Ok(match process_ownership::process_identity(pid)? {
        None => true,
        Some(start) => !pid_is_alive(pid) || (!recorded.is_empty() && start != recorded),
    })
}

pub(super) fn process_start(pid: u32) -> Option<String> {
    process_ownership::process_start(pid)
}

fn signal_group(pid: u32, signal: i32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

/// The helper programs of a Runtime that was killed. Each leads a process group
/// of its own, so the kill of the Runtime's group misses them. Most end when the
/// Runtime is gone, but the file store's helper does not listen while it starts
/// Kubo, and both would run on without a Home. What is left when this value goes
/// is killed.
#[derive(Default)]
pub(super) struct HelperGroups {
    leaders: Vec<(u32, String)>,
    killed: Option<std::time::Instant>,
}

/// How long a helper may take to end in order when its Runtime was killed.
pub(super) const HELPER_GRACE: Duration = Duration::from_secs(1);

impl HelperGroups {
    /// Notes the helpers of `runtime` and calls `kill`. The Runtime is stopped
    /// before that, so that it starts no more of them. If it may not be killed, it
    /// goes on, and so do its helpers.
    pub(super) fn of_killed(
        runtime: u32,
        kill: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        let signal = |signal| unsafe { libc::kill(runtime as libc::pid_t, signal) };
        signal(libc::SIGSTOP);
        let noted = children_with_a_group(runtime);
        let noted = noted.unwrap_or_else(|error| {
            tracing::warn!(runtime, %error, "the helpers of a Runtime that is ended are not known");
            Vec::new()
        });
        let named = |pid| Some((pid, process_start(pid)?));
        let leaders = noted.into_iter().filter_map(named).collect();
        kill().inspect_err(|_| {
            signal(libc::SIGCONT);
        })?;
        Ok(Self {
            leaders,
            killed: Some(std::time::Instant::now()),
        })
    }

    /// Whether no helper is left. One that has not ended in `grace` is killed.
    pub(super) fn gone(&self, grace: Duration) -> bool {
        let late = self.killed.is_none_or(|killed| killed.elapsed() >= grace);
        let mut gone = true;
        for (leader, start) in &self.leaders {
            // A group keeps its number for as long as it has a program, also when
            // its leader has ended. What cannot be read is not gone.
            let now = process_ownership::process_identity(*leader);
            let another = matches!(&now, Ok(Some(now)) if now != start);
            let ended = || {
                has_ended(*leader)
                    && process_ownership::group_descendants(*leader)
                        .is_ok_and(|left| left.into_iter().all(has_ended))
            };
            if another || ended() {
                continue;
            }
            gone = false;
            if late && now.is_ok() {
                signal_group(*leader, libc::SIGKILL);
            }
        }
        gone
    }
}

impl Drop for HelperGroups {
    fn drop(&mut self) {
        self.gone(Duration::ZERO);
    }
}

/// Keeps startup cancellation from abandoning a newly spawned group.
pub(crate) struct StartingChild {
    pub child: Child,
    record: Option<PathBuf>,
    ready: bool,
    #[cfg(test)]
    cleanup_clock: Option<tests::CleanupClock>,
}

impl StartingChild {
    pub(crate) fn new(
        child: Child,
        owner: Option<&Owner>,
        coords_path: &Path,
    ) -> anyhow::Result<Self> {
        let mut guard = Self {
            child,
            record: None,
            ready: false,
            #[cfg(test)]
            cleanup_clock: None,
        };
        if let Some(owner) = owner {
            anyhow::ensure!(owner.active(), "gateway owner stopped during runtime start");
            let directory = owner.directory();
            std::fs::create_dir_all(&directory)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
            let record = Record {
                pid: guard.child.id(),
                process_start: process_start(guard.child.id())
                    .ok_or_else(|| anyhow::anyhow!("managed runtime exited during start"))?,
                coords_path: in_real_folder(coords_path),
            };
            let path = directory.join(format!("{}.json", record.pid));
            // An update reads every such record, and stops at a torn one.
            elastos_common::durable_file::create_new(&path, &serde_json::to_vec(&record)?)?;
            guard.record = Some(path);
        }
        Ok(guard)
    }

    pub(crate) fn ready(&mut self) {
        self.ready = true;
    }

    /// Keep the unreaped leader available for failed-start group cleanup.
    pub(crate) fn observed_exit(&self) -> std::io::Result<Option<ExitStatus>> {
        process_ownership::observe_exit(self.child.id())
    }

    fn cleanup_now(&self) -> std::time::Instant {
        #[cfg(test)]
        if let Some(clock) = &self.cleanup_clock {
            return clock.now;
        }
        std::time::Instant::now()
    }

    fn cleanup_wait(&mut self, step: Duration) {
        #[cfg(test)]
        if let Some(clock) = &mut self.cleanup_clock {
            clock.advance(step);
            return;
        }
        std::thread::sleep(step);
    }
}

impl Drop for StartingChild {
    fn drop(&mut self) {
        if !self.ready {
            let pid = self.child.id();
            let mut helpers = HelperGroups::default();
            if process_ownership::observe_exit(pid).is_ok() {
                let kill = || {
                    signal_group(pid, libc::SIGKILL);
                    Ok(())
                };
                helpers = HelperGroups::of_killed(pid, kill).unwrap_or_default();
            }
            let deadline = self.cleanup_now() + Duration::from_millis(200);
            let mut ended = false;
            while !ended && self.cleanup_now() < deadline {
                match process_ownership::group_descendants(pid) {
                    Ok(members) => {
                        ended = members.is_empty() && matches!(self.child.try_wait(), Ok(Some(_)));
                    }
                    Err(_) => break,
                }
                if !ended {
                    self.cleanup_wait(Duration::from_millis(5));
                }
            }
            // Most helpers have ended by now. One that is at work may finish it.
            let deadline = self.cleanup_now() + HELPER_GRACE + Duration::from_millis(200);
            while !helpers.gone(HELPER_GRACE) {
                if self.cleanup_now() >= deadline {
                    return;
                }
                self.cleanup_wait(Duration::from_millis(5));
            }
            if let (true, Some(path)) = (ended, &self.record) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Ends the Runtime `pid` with its group if this very process started it, and
/// waits until it is gone. It may close in order first: `serve` ends itself by
/// force after 15 seconds.
pub(super) async fn end_own_child(pid: u32) -> anyhow::Result<()> {
    let Some(process_start) = process_start(pid) else {
        return Ok(());
    };
    let record = Record {
        pid,
        process_start,
        coords_path: PathBuf::new(),
    };
    if !direct_child_anchor(&record)? {
        return Ok(());
    }
    tell_error!("cli.closing_home");
    checked_signal(&record, libc::SIGTERM)?;
    let mut entry = Pending {
        path: PathBuf::new(),
        record,
        anchored: true,
        killed: false,
        helpers: HelperGroups::default(),
    };
    let force = tokio::time::Instant::now() + Duration::from_secs(17);
    loop {
        let now = tokio::time::Instant::now();
        if settle_record(&mut entry, now >= force)?.is_some() {
            return Ok(());
        }
        anyhow::ensure!(
            now < force + Duration::from_secs(2),
            say!("cli.homes_program_for_this_terminal_did_not_stop"),
            pid = pid
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Covers abrupt gateway loss and children started by a gateway-owned Terminal.
pub fn watch_gateway_owner() -> anyhow::Result<()> {
    let Ok(value) = std::env::var(OWNER_ENV) else {
        return Ok(());
    };
    let owner: Owner = serde_json::from_str(&value)?;
    std::thread::spawn(move || {
        // Taken before the first check, which proves that the number is the owner's.
        let mut end = owner.end();
        while owner.active() {
            match end.as_ref().map(|end| end.wait(OWNER_CHECK)) {
                Some(Ok(true)) => break,
                Some(Ok(false)) => {}
                // Without the event, look as often as it takes to miss nothing.
                Some(Err(_)) => end = None,
                None => std::thread::sleep(OWNER_LOOK),
            }
        }
        // Reuse main's bounded process-group shutdown, including providers.
        unsafe {
            libc::kill(std::process::id() as i32, libc::SIGTERM);
        }
    });
    Ok(())
}

/// The owner's end is an event. Its record is read again this often as well.
const OWNER_CHECK: Duration = Duration::from_secs(1);
const OWNER_LOOK: Duration = Duration::from_millis(100);

pub(crate) async fn shutdown(owner: Option<Owner>) -> anyhow::Result<()> {
    shutdown_with_limits(owner, Duration::from_secs(3), Duration::from_secs(10)).await
}

async fn shutdown_with_limits(
    owner: Option<Owner>,
    grace: Duration,
    total: Duration,
) -> anyhow::Result<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    let started = tokio::time::Instant::now();
    let deadline = started + total;
    let kill_deadline = (started + grace).min(deadline);
    let directory = owner.directory();
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut failures = Vec::new();
    let mut pending = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= 4096 || tokio::time::Instant::now() >= deadline {
            failures.push("ownership record scan exceeded its bound".to_owned());
            break;
        }
        let result: anyhow::Result<_> = (|| {
            let path = entry?.path();
            if let Some(pid) = unfinished_record(&path)? {
                retire_unfinished_record(&path, pid, |record| {
                    classify_stale_record(
                        record,
                        &process_ownership::process_identity,
                        &process_ownership::observe_exit,
                        &process_ownership::group_descendants,
                    )
                })?;
                return Ok(None);
            }
            let record = read_record(&path)?;
            anyhow::ensure!(
                record.coords_path.starts_with(&owner.data_dir),
                "managed runtime coordinates are outside their owner data root"
            );
            if matches!(
                inspect_record_birth(&record)
                    .context("validate managed runtime birth before capture")?,
                RecordBirth::PidReused
            ) {
                retire_verified_record(
                    &owner.data_dir,
                    &path,
                    &record,
                    StaleReason::PidReused,
                    || {
                        Ok(classify_stale_record(
                            &record,
                            &process_ownership::process_identity,
                            &process_ownership::observe_exit,
                            &process_ownership::group_descendants,
                        )? == Some(StaleReason::PidReused))
                    },
                )?;
                return Ok(None);
            }
            let anchored = direct_child_anchor(&record)
                .context("capture managed runtime direct child and group")?;
            if anchored {
                checked_signal(&record, libc::SIGTERM)
                    .context("send managed runtime group TERM")?;
            }
            Ok(Some(Pending {
                path,
                record,
                anchored,
                killed: false,
                helpers: HelperGroups::default(),
            }))
        })();
        match result {
            Ok(Some(record)) => pending.push(record),
            Ok(None) => {}
            Err(error) => failures.push(format!("{error:#}")),
        }
    }
    while !pending.is_empty() {
        let mut retained = Vec::new();
        for mut entry in pending {
            if tokio::time::Instant::now() >= deadline {
                retained.push(entry);
                continue;
            }
            match settle_record(&mut entry, tokio::time::Instant::now() >= kill_deadline) {
                Ok(Some(reason)) => {
                    if let Err(error) = retire_record(&owner.data_dir, entry, reason) {
                        failures.push(format!("{error:#}"));
                    }
                }
                Ok(None) => retained.push(entry),
                Err(error) => failures.push(format!("{error:#}")),
            }
        }
        pending = retained;
        if pending.is_empty() {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            failures.push(format!(
                "{} managed runtime groups remain at shutdown deadline",
                pending.len()
            ));
            break;
        }
        tokio::time::sleep_until(
            (tokio::time::Instant::now() + Duration::from_millis(20)).min(deadline),
        )
        .await;
    }
    if failures.is_empty() {
        std::fs::remove_dir(directory)?;
        Ok(())
    } else {
        anyhow::bail!(
            "gateway owned group cleanup incomplete: {}",
            failures.join("; ")
        )
    }
}

struct Pending {
    path: PathBuf,
    record: Record,
    anchored: bool,
    killed: bool,
    helpers: HelperGroups,
}

/// The processes that this gateway's records name for `coords_path`, which says
/// their kind, and that still have the start time they had then, so that their
/// number was not given to another process. A record that a copied Home brought
/// along names a path in the original's folder and does not count here.
fn recorded(owner: &Owner, coords_path: &Path) -> Vec<u32> {
    recorded_in(&owner.data_dir, &owner.directory(), coords_path)
}

fn recorded_in(data_dir: &Path, generation: &Path, coords_path: &Path) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(generation) else {
        return Vec::new();
    };
    let (data_dir, coords_path) = (real_folder(data_dir), in_real_folder(coords_path));
    entries
        .take(4096)
        .flatten()
        .filter_map(|entry| read_record(&entry.path()).ok())
        .filter(|record| {
            record.coords_path == coords_path
                && record.coords_path.starts_with(&data_dir)
                && process_start(record.pid).as_ref() == Some(&record.process_start)
        })
        .map(|record| record.pid)
        .collect()
}

/// Those that are children of this very process and have not ended.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn own_running(data_dir: &Path, coords_path: &Path) -> Vec<u32> {
    let Ok(owner) = Owner::read(data_dir) else {
        return Vec::new();
    };
    let mut running = recorded(&owner, coords_path);
    running.retain(|pid| matches!(process_ownership::observe_exit(*pid), Ok(None)));
    running
}

/// Whether any gateway of this folder recorded the Runtime `pid` as one it
/// started. A gateway asks this before it has records of its own, so what it
/// finds is from an earlier one.
pub(super) fn an_earlier_gateway_started(data_dir: &Path, coords_path: &Path, pid: u32) -> bool {
    let Ok(generations) = std::fs::read_dir(data_dir.join("gateway-owned-runtimes")) else {
        return false;
    };
    generations
        .take(4096)
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .any(|generation| recorded_in(data_dir, &generation.path(), coords_path).contains(&pid))
}

/// Whether Home may end the Runtime `pid` that it found through `coords_path`:
/// only if its gateway's records name it. Coordinates alone prove nothing. A
/// copied Home folder, for one, still names the Runtime of the original.
pub(super) fn may_end(data_dir: &Path, coords_path: &Path, pid: u32) -> bool {
    Owner::read(data_dir).is_ok_and(|owner| recorded(&owner, coords_path).contains(&pid))
}

fn read_record(path: &Path) -> anyhow::Result<Record> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.mode() & 0o777 == 0o600
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.len() <= 64 * 1024,
        "invalid managed runtime ownership record"
    );
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= 64 * 1024,
        "managed runtime record exceeded its bound"
    );
    let mut record: Record = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        path.file_name().and_then(|name| name.to_str())
            == Some(format!("{}.json", record.pid).as_str())
            && !record.process_start.is_empty()
            && record.process_start.len() <= 256
            && record.coords_path.is_absolute()
            && !record
                .coords_path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir)),
        "managed runtime ownership record is incomplete"
    );
    record.coords_path = in_real_folder(&record.coords_path);
    Ok(record)
}

/// The process number of a record that a stop left without its content: an empty
/// `<pid>.json`, or the second file that was to become it. A record with any
/// other content is not ours to judge and stays refused.
fn unfinished_record(path: &Path) -> anyhow::Result<Option<u32>> {
    let name = path.file_name().and_then(|name| name.to_str());
    let name = name.unwrap_or_default();
    let digits = name.strip_prefix('.').unwrap_or(name);
    let Some((pid, rest)) = digits.split_once('.') else {
        return Ok(None);
    };
    let Some(pid) = pid
        .parse::<u32>()
        .ok()
        .filter(|pid| elastos_common::process_identity::valid_pid(*pid).is_ok())
    else {
        return Ok(None);
    };
    if rest == "tmp" || (rest.starts_with("json.") && rest.ends_with(".tmp")) {
        return Ok(Some(pid));
    }
    let empty = std::fs::symlink_metadata(path)?;
    let empty = empty.is_file() && empty.len() == 0;
    Ok((empty && rest == "json").then_some(pid))
}

/// Without its content the record cannot tell a reused process number apart.
/// So it goes only when no process and no group has that number.
fn retire_unfinished_record(
    path: &Path,
    pid: u32,
    classify: impl Fn(&Record) -> anyhow::Result<Option<StaleReason>>,
) -> anyhow::Result<()> {
    let unknown = Record {
        pid,
        process_start: String::new(),
        coords_path: PathBuf::new(),
    };
    anyhow::ensure!(
        classify(&unknown)? == Some(StaleReason::ProcessGone),
        "gateway owned groups still need reconciliation"
    );
    std::fs::remove_file(path)?;
    tracing::info!(pid, path = %path.display(), "retired an unfinished gateway-owned runtime record");
    Ok(())
}

enum RecordBirth {
    MatchesOrAbsent,
    PidReused,
}

fn inspect_record_birth(record: &Record) -> anyhow::Result<RecordBirth> {
    if let Some(current) = process_ownership::process_identity(record.pid)? {
        if current != record.process_start {
            if same_kernel_birth_format(&current, &record.process_start) {
                return Ok(RecordBirth::PidReused);
            }
            // Legacy lstart records remain readable. Their whole-second birth has
            // insufficient precision for a live signal claim, so recovery keeps them.
            anyhow::bail!(
                "managed runtime {} birth differs or is a live legacy record; preserving ownership record", record.pid);
        }
    }
    Ok(RecordBirth::MatchesOrAbsent)
}

fn validate_record_birth(record: &Record) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(inspect_record_birth(record)?, RecordBirth::MatchesOrAbsent),
        "managed runtime {} birth differs or is a live legacy record; preserving ownership record",
        record.pid
    );
    Ok(())
}

fn direct_child_anchor(record: &Record) -> anyhow::Result<bool> {
    match process_ownership::observe_exit(record.pid) {
        Ok(_) => {
            anyhow::ensure!(
                process_ownership::process_group(record.pid)? == Some(record.pid),
                "managed runtime group differs from its ownership record"
            );
            Ok(true)
        }
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn checked_signal(record: &Record, signal: i32) -> anyhow::Result<()> {
    // The caller already proved this direct child's birth and process group.
    // Its unreaped PID keeps that anchor when macOS hides its exited birth.
    observe_anchored_exit(
        || {
            process_ownership::observe_exit(record.pid)
                .context("observe managed runtime exit before group signal")
        },
        || {
            validate_record_birth(record)
                .context("validate live managed runtime birth before signal")?;
            let group = process_ownership::process_group(record.pid)
                .context("read live managed runtime group before signal")?;
            let Some(group) = group else {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH))
                    .context("live managed runtime group became unavailable before signal");
            };
            anyhow::ensure!(
                group == record.pid,
                "managed runtime group differs from its ownership record"
            );
            Ok(())
        },
    )?
    .require_observed()?;
    process_ownership::signal_group(record.pid, signal).context("signal managed runtime group")?;
    Ok(())
}

#[derive(Debug)]
enum AnchoredExit {
    Observed(Option<ExitStatus>),
    AwaitingExit(anyhow::Error),
}

impl AnchoredExit {
    fn require_observed(self) -> anyhow::Result<Option<ExitStatus>> {
        match self {
            Self::Observed(exited) => Ok(exited),
            Self::AwaitingExit(error) => Err(error),
        }
    }
}

/// The caller retains a direct child with a previously proved birth and group.
fn observe_anchored_exit(
    mut observe: impl FnMut() -> anyhow::Result<Option<ExitStatus>>,
    inspect_live: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<AnchoredExit> {
    let exited = observe()?;
    if exited.is_some() {
        return Ok(AnchoredExit::Observed(exited));
    }
    if let Err(error) = inspect_live() {
        if cfg!(any(target_os = "macos", test))
            && error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.raw_os_error() == Some(libc::ESRCH))
        {
            // Darwin can hide the birth/group after the preceding live event.
            return match observe()
                .context("reobserve retained managed runtime child after ESRCH")?
            {
                Some(exited) => Ok(AnchoredExit::Observed(Some(exited))),
                None => Ok(AnchoredExit::AwaitingExit(error)),
            };
        }
        return Err(error);
    }
    Ok(AnchoredExit::Observed(None))
}

fn settle_record(entry: &mut Pending, force: bool) -> anyhow::Result<Option<StaleReason>> {
    settle_record_with_observer(entry, force, |record| {
        observe_anchored_exit(
            || {
                process_ownership::observe_exit(record.pid)
                    .context("observe managed runtime exit during settlement")
            },
            || {
                validate_record_birth(record)
                    .context("validate live managed runtime birth during settlement")
            },
        )
    })
}

fn settle_record_with_observer(
    entry: &mut Pending,
    force: bool,
    observe: impl FnOnce(&Record) -> anyhow::Result<AnchoredExit>,
) -> anyhow::Result<Option<StaleReason>> {
    if entry.anchored {
        let exited = match observe(&entry.record)? {
            AnchoredExit::Observed(exited) => exited,
            AnchoredExit::AwaitingExit(_) => return Ok(None),
        };
        if force && !entry.killed {
            entry.helpers = HelperGroups::of_killed(entry.record.pid, || {
                checked_signal(&entry.record, libc::SIGKILL)
                    .context("send managed runtime group KILL during settlement")
            })?;
            entry.killed = true;
        }
        if exited.is_some()
            && process_ownership::group_descendants(entry.record.pid)
                .context("inspect managed runtime descendants during settlement")?
                .is_empty()
        {
            let result = unsafe {
                libc::waitpid(
                    entry.record.pid as libc::pid_t,
                    std::ptr::null_mut(),
                    libc::WNOHANG,
                )
            };
            if result < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("reap managed runtime during settlement");
            }
            if result == 0 {
                return Ok(None);
            }
            entry.anchored = false;
        } else {
            return Ok(None);
        }
    }
    // The store is free, and the record may go, only when no helper is left.
    if !entry.helpers.gone(HELPER_GRACE) {
        return Ok(None);
    }
    let reason = classify_stale_record(
        &entry.record,
        &process_ownership::process_identity,
        &process_ownership::observe_exit,
        &process_ownership::group_descendants,
    )?;
    if reason.is_none() {
        validate_record_birth(&entry.record)
            .context("validate unanchored managed runtime birth during settlement")?;
    }
    Ok(reason)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaleReason {
    ProcessGone,
    PidReused,
}

fn classify_stale_record(
    record: &Record,
    identity: &impl Fn(u32) -> std::io::Result<Option<String>>,
    observe_exit: &impl Fn(u32) -> std::io::Result<Option<std::process::ExitStatus>>,
    group_descendants: &impl Fn(u32) -> std::io::Result<Vec<u32>>,
) -> anyhow::Result<Option<StaleReason>> {
    for inspection in 0..2 {
        if let Some(current) = identity(record.pid)? {
            return Ok((current != record.process_start
                && same_kernel_birth_format(&current, &record.process_start))
            .then_some(StaleReason::PidReused));
        }
        // A hidden or reaped leader can leave a reserved PID or live helpers.
        // Match generation_gone's two observations around the group scan.
        match observe_exit(record.pid) {
            Ok(_) => return Ok(None),
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {}
            Err(error) => return Err(error.into()),
        }
        if inspection == 0 && !group_descendants(record.pid)?.is_empty() {
            return Ok(None);
        }
    }
    Ok(Some(StaleReason::ProcessGone))
}

fn retire_verified_record(
    data_dir: &Path,
    path: &Path,
    record: &Record,
    reason: StaleReason,
    recheck: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    // Preserve a record which a concurrent owner replaced during inspection.
    let current = read_record(path)?;
    anyhow::ensure!(
        current.pid == record.pid
            && current.process_start == record.process_start
            && current.coords_path == record.coords_path,
        "managed runtime ownership record changed during cleanup"
    );
    anyhow::ensure!(
        recheck()?,
        "managed runtime generation remains during record retirement"
    );
    if reason == StaleReason::ProcessGone
        && record.coords_path.starts_with(data_dir)
        && read_private_runtime_coords(&record.coords_path)
            .is_some_and(|coords| coords.pid == record.pid)
    {
        match std::fs::remove_file(&record.coords_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    std::fs::remove_file(path)?;
    tracing::info!(pid = record.pid, reason = ?reason, path = %path.display(), "retired dead gateway-owned runtime record");
    Ok(())
}

fn retire_record(data_dir: &Path, entry: Pending, reason: StaleReason) -> anyhow::Result<()> {
    retire_verified_record(data_dir, &entry.path, &entry.record, reason, || {
        Ok(classify_stale_record(
            &entry.record,
            &process_ownership::process_identity,
            &process_ownership::observe_exit,
            &process_ownership::group_descendants,
        )? == Some(reason))
    })
}

/// Removes the records that a copied or moved Home brought along from its old
/// place. The Home there may still run, so none of their processes is looked up
/// or ended. A record that names this folder or cannot be read stays for the
/// check below.
pub(crate) fn drop_records_from_elsewhere(data_dir: &Path) -> anyhow::Result<()> {
    let data_dir = real_folder(data_dir);
    let is_folder = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let root = data_dir.join("gateway-owned-runtimes");
    if !is_folder(&root) {
        return Ok(());
    }
    for generation in std::fs::read_dir(root)?.take(4096) {
        let generation = generation?.path();
        if !is_folder(&generation) {
            continue;
        }
        for entry in std::fs::read_dir(&generation)?.take(4096) {
            let path = entry?.path();
            if read_record(&path).is_ok_and(|record| !record.coords_path.starts_with(&data_dir)) {
                std::fs::remove_file(&path)?;
            }
        }
        std::fs::File::open(&generation)?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn refuse_unreconciled_groups(data_dir: &Path) -> anyhow::Result<()> {
    refuse_unreconciled_groups_with_probe(
        data_dir,
        process_ownership::process_identity,
        process_ownership::observe_exit,
        process_ownership::group_descendants,
    )
}

fn refuse_unreconciled_groups_with_probe(
    data_dir: &Path,
    identity: impl Fn(u32) -> std::io::Result<Option<String>>,
    observe_exit: impl Fn(u32) -> std::io::Result<Option<std::process::ExitStatus>>,
    group_descendants: impl Fn(u32) -> std::io::Result<Vec<u32>>,
) -> anyhow::Result<()> {
    let data_dir = &real_folder(data_dir);
    let root = data_dir.join("gateway-owned-runtimes");
    let metadata = match std::fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(metadata.is_dir(), "invalid gateway ownership root");
    let mut failures = Vec::new();
    for (index, generation) in std::fs::read_dir(root)?.enumerate() {
        anyhow::ensure!(index < 4096, "gateway ownership scan exceeded its bound");
        let generation = generation?;
        anyhow::ensure!(
            generation.file_type()?.is_dir(),
            "gateway ownership entry needs reconciliation"
        );
        let mut failed = false;
        for (index, entry) in std::fs::read_dir(generation.path())?.enumerate() {
            anyhow::ensure!(
                index < 4096,
                "gateway ownership record scan exceeded its bound"
            );
            let result: anyhow::Result<()> = (|| {
                let entry = entry?;
                anyhow::ensure!(
                    entry.file_type()?.is_file(),
                    "invalid gateway ownership entry"
                );
                let path = entry.path();
                if let Some(pid) = unfinished_record(&path)? {
                    return retire_unfinished_record(&path, pid, |record| {
                        classify_stale_record(record, &identity, &observe_exit, &group_descendants)
                    });
                }
                let record = read_record(&path)?;
                anyhow::ensure!(
                    record.coords_path.starts_with(data_dir),
                    "managed runtime coordinates are outside their owner data root"
                );
                let reason =
                    classify_stale_record(&record, &identity, &observe_exit, &group_descendants)?
                        .ok_or_else(|| {
                        anyhow::anyhow!("gateway owned groups still need reconciliation")
                    })?;
                retire_verified_record(data_dir, &path, &record, reason, || {
                    Ok(classify_stale_record(
                        &record,
                        &identity,
                        &observe_exit,
                        &group_descendants,
                    )? == Some(reason))
                })
            })();
            if let Err(error) = result {
                failed = true;
                failures.push(format!("{error:#}"));
            }
        }
        if !failed {
            match std::fs::remove_dir(generation.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    anyhow::ensure!(
        failures.is_empty(),
        "gateway owned group reconciliation incomplete: {}",
        failures.join("; ")
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn test_child(owner: &Owner, coords_path: &Path) -> (StartingChild, u32) {
    use std::os::unix::process::CommandExt;
    // It names its helper last, when it can also be ended by TERM.
    let child = Command::new("sh")
        .args(["-c", "sleep 60 >/dev/null & helper=$!; trap 'kill $helper 2>/dev/null; wait $helper 2>/dev/null; exit 0' TERM; echo $helper; wait $helper"])
        .stdout(std::process::Stdio::piped()).process_group(0).spawn().unwrap();
    let mut guard = StartingChild::new(child, Some(owner), coords_path).unwrap();
    let mut said = std::io::BufReader::new(guard.child.stdout.take().unwrap());
    let mut helper = String::new();
    std::io::BufRead::read_line(&mut said, &mut helper).unwrap();
    let helper = helper.trim().parse().expect("the helper started");
    (guard, helper)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // EOF releases each fixture even if a group signal is missing.
    fn held_child(group: libc::pid_t) -> Child {
        Command::new("cat")
            .stdin(Stdio::piped())
            .process_group(group)
            .spawn()
            .unwrap()
    }

    // The caller has already signalled the child or closed its input. Leave
    // the exit event for the real ownership checks and the final reap.
    fn wait_for_exit(child: &StartingChild) -> ExitStatus {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        // SAFETY: waitid writes one siginfo_t to the supplied storage.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.child.id() as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(result, 0, "waitid: {}", std::io::Error::last_os_error());
        child.observed_exit().unwrap().unwrap()
    }

    pub(super) struct CleanupClock {
        pub(super) now: std::time::Instant,
        ticks: Arc<AtomicUsize>,
        first_wait: Option<Box<dyn FnOnce() + Send + Sync>>,
    }

    impl CleanupClock {
        /// A drop gives a group that it has killed 200 ms to go. This clock
        /// stands still until it has gone, however busy the machine is.
        fn once_ended(leader: u32) -> Self {
            let ended = move || {
                // Its programs would end by themselves only after 60 seconds.
                let began = std::time::Instant::now();
                while !process_ownership::group_descendants(leader)
                    .is_ok_and(|left| left.is_empty())
                    || process_ownership::observe_exit(leader).unwrap().is_none()
                {
                    assert!(
                        began.elapsed() < Duration::from_secs(50),
                        "the group was not killed"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            Self {
                now: std::time::Instant::now(),
                ticks: Arc::default(),
                first_wait: Some(Box::new(ended)),
            }
        }

        pub(super) fn advance(&mut self, step: Duration) {
            assert_eq!(step, Duration::from_millis(5));
            assert!(self.ticks.fetch_add(1, Ordering::Relaxed) < 40);
            if let Some(release) = self.first_wait.take() {
                release();
            }
            self.now += step;
        }
    }

    fn fixture_owner(data: &Path, generation: &str) -> (GatewayRuntimeCoordsGuard, Owner) {
        let coords = RuntimeCoords {
            api_url: "http://127.0.0.1:1".into(),
            attach_secret: "test".into(),
            pid: std::process::id(),
            runtime_kind: RUNTIME_KIND_GATEWAY.into(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: generation.into(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let published = publish_gateway_runtime_coords(data, coords).unwrap();
        let owner = Owner::read(data).unwrap();
        (published, owner)
    }

    fn write_child_coords(data: &Path, path: &Path, pid: u32) -> Vec<u8> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut coords = read_private_runtime_coords(&gateway_runtime_coord_path(data)).unwrap();
        coords.pid = pid;
        let bytes = serde_json::to_vec(&coords).unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        serde_json::to_writer(file, &coords).unwrap();
        bytes
    }

    #[derive(Clone)]
    struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// After an unclean end Home starts again. It ends the apps' Runtime that
    /// the earlier gateway recorded, and leaves one that nobody recorded.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_new_gateway_ends_only_what_an_earlier_one_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let home = managed_runtime_coord_path(data, RUNTIME_KIND_MANAGED_HOME);
        let start = || {
            Command::new("/bin/sleep")
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let (published, owner) = fixture_owner(data, "earlier");
        let mut recorded = StartingChild::new(start(), Some(&owner), &home).unwrap();
        recorded.ready();
        let mut unrecorded = start();
        // The earlier gateway is gone and left its records behind. The new one
        // holds the lock and has published nothing yet.
        drop(published);
        let _host =
            crate::host_lock::acquire_host_process_lock(data, "gateway", "127.0.0.1:1").unwrap();
        for (child, ends) in [(&mut unrecorded, false), (&mut recorded.child, true)] {
            let coords = RuntimeCoords {
                api_url: "http://127.0.0.1:1".into(),
                attach_secret: "test".into(),
                pid: child.id(),
                runtime_kind: RUNTIME_KIND_MANAGED_HOME.into(),
                binary_sha256: String::new(),
                policy_sha256: String::new(),
                dependency_sha256: String::new(),
                generation: String::new(),
                process_start: String::new(),
                home_url: String::new(),
            };
            std::fs::write(&home, b"coordinates").unwrap();
            let stop = stop_if_recorded_earlier(data, &coords, &home);
            let reap = async {
                // A test is the parent here, so it collects its child, for as
                // long as the stop takes.
                loop {
                    child.try_wait().unwrap();
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::select! {
                () = stop => {}
                () = reap => {}
            }
            assert_eq!(child.try_wait().unwrap().is_some(), ends);
            assert_eq!(home.exists(), !ends);
        }
        unrecorded.kill().unwrap();
        unrecorded.wait().unwrap();
    }

    /// A folder above Home is a link. The records name the real folder, so a
    /// later start still ends the apps' Runtime the earlier one recorded.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_folder_above_home_that_is_a_link_still_ends_the_earlier_runtime() {
        use std::io::{Read, Write};
        let real = tempfile::tempdir().unwrap();
        let folder = real.path().join("elastos");
        std::fs::create_dir(&folder).unwrap();
        let links = tempfile::tempdir().unwrap();
        let above = links.path().join("above");
        std::os::unix::fs::symlink(real.path(), &above).unwrap();
        let data = above.join("elastos");
        let start = |data: PathBuf| async move {
            let bound = crate::api::gateway::bind_gateway("127.0.0.1:0")
                .await
                .unwrap();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(crate::api::gateway::serve_gateway(
                bound,
                Some(std::sync::Arc::new(
                    elastos_runtime::provider::ProviderRegistry::new(),
                )),
                crate::api::gateway::GatewayCollaborationContext::default(),
                data.join("cache"),
                data,
                None,
                async move {
                    let _ = stopped.await;
                },
            ));
            (task, stop)
        };
        let wait_owner = |data: PathBuf| async move {
            let path = gateway_runtime_coord_path(&data);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !path.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "Home did not publish its owner"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Owner::read(&data).unwrap()
        };
        let (first, stop_first) = start(data.clone()).await;
        // Its owner names the real folder. The test records with that path and
        // does not resolve the link itself.
        let taken = wait_owner(data.clone()).await.data_dir;
        assert_ne!(taken, data);
        assert!(!taken.starts_with(&above));
        let owner = Owner::read(&taken).unwrap();
        let home = managed_runtime_coord_path(&owner.data_dir, RUNTIME_KIND_MANAGED_HOME);
        let sleep = Command::new("/bin/sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut recorded = StartingChild::new(sleep, Some(&owner), &home).unwrap();
        recorded.ready();
        let record: Record = read_record(
            &owner
                .directory()
                .join(format!("{}.json", recorded.child.id())),
        )
        .unwrap();
        assert_eq!(record.coords_path, home);
        // It still answers for Home's apps.
        let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", api.local_addr().unwrap());
        std::thread::spawn(move || {
            for connection in api.incoming().take(4) {
                let mut connection = connection.unwrap();
                let _ = connection.read(&mut [0; 4096]);
                let _ = connection.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                );
            }
        });
        let coords = serde_json::json!({
            "api_url": api_url, "attach_secret": "test", "pid": recorded.child.id(),
            "runtime_kind": RUNTIME_KIND_MANAGED_HOME,
        });
        std::fs::write(&home, coords.to_string()).unwrap();
        // The first Home ends without stopping what it recorded.
        first.abort();
        let _ = first.await;
        drop(stop_first);
        let child = &mut recorded.child;
        let reap = async {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (second, stop_second) = start(data.clone()).await;
        reap.await;
        let ended = child.try_wait().unwrap().is_some();
        if !ended {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(ended, "it was left running");
        assert!(!home.exists());
        let _ = stop_second.send(());
        let _ = tokio::time::timeout(Duration::from_secs(5), second).await;
    }

    /// Home was started by one way to its folder and the terminal by another.
    /// Home knows the Runtime that the terminal started, and ends it when it
    /// stops, also one that an earlier build recorded by the link.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_runtime_started_by_a_link_ends_with_home() {
        let real = tempfile::tempdir().unwrap();
        let data = real.path().canonicalize().unwrap().join("elastos");
        std::fs::create_dir(&data).unwrap();
        let links = tempfile::tempdir().unwrap();
        let above = links.path().join("above");
        std::os::unix::fs::symlink(real.path(), &above).unwrap();
        let link = above.join("elastos");
        let sleep = || {
            Command::new("/bin/sleep")
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap()
        };
        for (homes, terminals) in [(&data, &link), (&link, &data)] {
            for earlier_build in [false, true] {
                let (_published, owner) = fixture_owner(homes, "started");
                let theirs = Owner::read(terminals).unwrap();
                let coords = managed_runtime_coord_path(terminals, RUNTIME_KIND_MANAGED_HOME);
                let mut started = StartingChild::new(sleep(), Some(&theirs), &coords).unwrap();
                started.ready();
                let path = started.record.clone().unwrap();
                let mut record: Record =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert!(record.coords_path.starts_with(&data));
                if earlier_build {
                    record.coords_path = coords.clone();
                    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                }
                for way in [&data, &link] {
                    let coords = managed_runtime_coord_path(way, RUNTIME_KIND_MANAGED_HOME);
                    assert!(may_end(way, &coords, started.child.id()));
                }
                let ended = shutdown(Some(owner.clone())).await;
                if ended.is_err() {
                    let _ = started.child.kill();
                }
                ended.unwrap();
                assert!(!owner.directory().exists());
            }
        }
        // The record of one that has ended is cleared by the link too.
        let (_published, owner) = fixture_owner(&data, "left");
        let coords = managed_runtime_coord_path(&data, RUNTIME_KIND_MANAGED_HOME);
        let mut left = StartingChild::new(sleep(), Some(&owner), &coords).unwrap();
        left.ready();
        left.child.kill().unwrap();
        left.child.wait().unwrap();
        refuse_unreconciled_groups(&link).unwrap();
        assert!(!owner.directory().exists());
    }

    /// Which of its children Home may stop is said by its records alone.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn only_a_recorded_runtime_of_the_same_kind_is_ever_stopped() {
        use elastos_common::test_process::TestCommand as _;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let home = managed_runtime_coord_path(data, RUNTIME_KIND_MANAGED_HOME);
        let chat = managed_runtime_coord_path(data, RUNTIME_KIND_MANAGED_CHAT);
        assert_ne!(home, chat);
        // All are alike, and run from a folder like Home's private copy.
        let start = || {
            let folder = tempfile::Builder::new()
                .prefix("elastos-exec-")
                .tempdir()
                .unwrap();
            let program = folder.path().join("sleep");
            std::os::unix::fs::symlink("/bin/sleep", &program).unwrap();
            let child = Command::new(&program)
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap();
            // The folder is gone from here on, as after a clean-up.
            drop(folder);
            assert!(!program.exists());
            child
        };
        let running = |child: &mut Child| child.try_wait().unwrap().is_none();

        // Without a gateway there are no records, so nothing is ours.
        let mut unrecorded = start();
        assert!(own_running(data, &home).is_empty());
        assert!(!may_end(data, &home, unrecorded.id()));

        let (published, owner) = fixture_owner(data, "records");
        let record = |coords_path: &Path| {
            let mut child = StartingChild::new(start(), Some(&owner), coords_path).unwrap();
            child.ready();
            child
        };
        let mut leftover = record(&home);
        let mut kept = record(&home);
        let mut chatting = record(&chat);
        let mut reused = record(&home);
        // The same number, but the process that had it started at another time.
        let path = reused.record.clone().unwrap();
        let mut stale = read_record(&path).unwrap();
        let last = stale.process_start.pop().unwrap();
        stale
            .process_start
            .push(if last == '1' { '2' } else { '1' });
        std::fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();

        let mut found = own_running(data, &home);
        found.sort_unstable();
        let mut expected = [leftover.child.id(), kept.child.id()];
        expected.sort_unstable();
        assert_eq!(found, expected);
        assert_eq!(own_running(data, &chat), [chatting.child.id()]);
        assert!(may_end(data, &home, leftover.child.id()));
        assert!(may_end(data, &chat, chatting.child.id()));
        for pid in [chatting.child.id(), reused.child.id(), unrecorded.id()] {
            assert!(!may_end(data, &home, pid));
        }
        // A copy of this folder, records and all, is another Home.
        let copy = tempfile::tempdir().unwrap();
        let copied = Command::new("/bin/cp")
            .arg("-Rp")
            .arg(data.join("."))
            .arg(copy.path())
            .test_status();
        assert!(copied.unwrap().success());
        let theirs = managed_runtime_coord_path(copy.path(), RUNTIME_KIND_MANAGED_HOME);
        assert!(Owner::read(copy.path()).is_ok());
        assert!(!may_end(copy.path(), &theirs, leftover.child.id()));
        // Also not when the environment points the copy at the original.
        assert!(!may_end(copy.path(), &home, leftover.child.id()));
        // A gateway file that cannot be read allows nothing.
        let gateway = gateway_runtime_coord_path(data);
        let bytes = std::fs::read(&gateway).unwrap();
        std::fs::write(&gateway, b"damaged").unwrap();
        assert!(!may_end(data, &home, leftover.child.id()));
        // Nor does one that a gateway left behind.
        let mut left: RuntimeCoords = serde_json::from_slice(&bytes).unwrap();
        left.generation = "earlier".into();
        std::fs::write(&gateway, serde_json::to_vec(&left).unwrap()).unwrap();
        assert!(!may_end(data, &home, leftover.child.id()));
        assert!(!may_end(data, &home, unrecorded.id()));
        std::fs::write(&gateway, bytes).unwrap();

        terminate_sibling_managed_runtime_children(
            data,
            RUNTIME_KIND_MANAGED_HOME,
            kept.child.id(),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let ended = loop {
            match leftover.child.try_wait().unwrap() {
                Some(ended) => break ended,
                None if std::time::Instant::now() < deadline => std::thread::yield_now(),
                None => {
                    leftover.child.kill().unwrap();
                    panic!("the leftover was not stopped");
                }
            }
        };
        assert_eq!(ended.signal(), Some(libc::SIGTERM));
        for child in [
            &mut kept.child,
            &mut chatting.child,
            &mut reused.child,
            &mut unrecorded,
        ] {
            assert!(running(child));
        }

        // One that ended by itself is no longer found, collected or not.
        kept.child.kill().unwrap();
        while process_ownership::observe_exit(kept.child.id())
            .unwrap()
            .is_none()
        {
            std::thread::yield_now();
        }
        assert!(own_running(data, &home).is_empty());
        kept.child.wait().unwrap();
        assert!(own_running(data, &home).is_empty());
        drop(published);
        assert!(!gateway.exists());
        assert!(!may_end(data, &home, chatting.child.id()));
        assert!(!may_end(data, &chat, chatting.child.id()));
        for child in [&mut chatting.child, &mut reused.child, &mut unrecorded] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    fn sweep_fixture(data: &Path) -> PathBuf {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = data.join("gateway-owned-runtimes/old-generation");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("42.json");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        serde_json::to_writer(
            file,
            &Record {
                pid: 42,
                process_start: "linux:boot:1".into(),
                coords_path: data.join("child-coords.json"),
            },
        )
        .unwrap();
        path
    }

    fn no_child(_: u32) -> std::io::Result<Option<std::process::ExitStatus>> {
        Err(std::io::Error::from_raw_os_error(libc::ECHILD))
    }

    /// Every stop while a child is recorded, and what an older version left.
    /// The next update finds nothing in its way once those processes are gone.
    #[test]
    fn an_unfinished_child_record_blocks_an_update_only_while_its_process_lives() {
        use elastos_common::durable_file::stop_after;
        for steps in 0.. {
            assert!(steps < 20, "the record has no place to stop it");
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let child = Command::new("sleep").arg("60").process_group(0).spawn();
            let child = child.unwrap();
            let pid = child.id();
            let coords = temp.path().join("child-coords.json");
            let mut done = stop_after(steps, || StartingChild::new(child, Some(&owner), &coords));
            // Dropped without `ready`, the child ends and is waited for. On a
            // busy machine that can take longer than the drop itself waits.
            if let Some(Ok(started)) = &mut done {
                started.cleanup_clock = Some(CleanupClock::once_ended(pid));
            }
            drop(done);
            // SAFETY: the child of this test; no status is asked for. An error
            // says that the drop has collected it already.
            unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), 0) };
            let left = std::fs::read_dir(owner.directory()).unwrap().count();
            refuse_unreconciled_groups(temp.path()).unwrap();
            if left == 0 {
                assert!(steps >= 4);
                break;
            }
        }
        for name in ["42.tmp", "42.json", ".42.json.0123456789abcdef.tmp"] {
            for content in ["", "{\"pid\":42,\"process"] {
                let temp = tempfile::tempdir().unwrap();
                let whole = sweep_fixture(temp.path());
                std::fs::write(&whole, content).unwrap();
                let path = whole.with_file_name(name);
                std::fs::rename(&whole, &path).unwrap();
                let check = |alive: bool| {
                    refuse_unreconciled_groups_with_probe(
                        temp.path(),
                        |_| Ok(alive.then(|| "linux:boot:2".to_string())),
                        no_child,
                        |_| Ok(Vec::new()),
                    )
                };
                check(true).unwrap_err();
                assert!(path.exists(), "{name}");
                let refused = name == "42.json" && !content.is_empty();
                assert_eq!(check(false).is_err(), refused, "{name}");
                assert_eq!(path.exists(), refused, "{name}");
            }
        }
    }

    /// The recovery of an update stops that Home's children first, and reads the
    /// same records. An unfinished one must not stop it there either.
    #[tokio::test]
    async fn an_unfinished_child_record_does_not_stop_the_shutdown_of_its_home() {
        // A child that has ended and was waited for has no process any more.
        let mut child = Command::new("true").spawn().unwrap();
        let gone = child.id();
        elastos_common::test_process::finish(&mut child, None).unwrap();
        for name in [
            format!("{gone}.tmp"),
            format!("{gone}.json"),
            format!(".{gone}.json.0123456789abcdef.tmp"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let directory = owner.directory();
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(&name), b"").unwrap();
            shutdown(Some(owner)).await.unwrap();
            assert!(!directory.exists(), "{name}");
        }
        // One whose process lives stays, and so does the refusal.
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let path = owner
            .directory()
            .join(format!("{}.tmp", std::process::id()));
        std::fs::create_dir_all(owner.directory()).unwrap();
        std::fs::write(&path, b"").unwrap();
        shutdown(Some(owner)).await.unwrap_err();
        assert!(path.exists());
    }

    /// A number that no process can have is no record of ours.
    #[test]
    fn an_unfinished_record_needs_a_possible_process_number() {
        for pid in ["0", "4294967295"] {
            for name in [
                format!("{pid}.tmp"),
                format!("{pid}.json"),
                format!(".{pid}.json.0123456789abcdef.tmp"),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let path = sweep_fixture(temp.path()).with_file_name(&name);
                std::fs::rename(path.with_file_name("42.json"), &path).unwrap();
                std::fs::write(&path, b"").unwrap();
                assert!(unfinished_record(&path).unwrap().is_none(), "{name}");
                let gone = |_| Ok(Vec::new());
                refuse_unreconciled_groups_with_probe(temp.path(), |_| Ok(None), no_child, gone)
                    .unwrap_err();
                assert!(path.exists(), "{name}");
            }
        }
    }

    #[test]
    fn restart_preserves_live_process_record() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child =
            StartingChild::new(child, Some(&owner), &temp.path().join("child-coords.json"))
                .unwrap();
        let path = child.record.clone().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(refuse_unreconciled_groups(temp.path()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(child.child.try_wait().unwrap().is_none());
    }

    #[test]
    fn restart_preserves_records_on_probe_errors() {
        for error in [libc::EACCES, libc::EPERM] {
            for failing_probe in 0..3 {
                let temp = tempfile::tempdir().unwrap();
                let path = sweep_fixture(temp.path());
                let bytes = std::fs::read(&path).unwrap();
                let result = refuse_unreconciled_groups_with_probe(
                    temp.path(),
                    |_| {
                        if failing_probe == 0 {
                            Err(std::io::Error::from_raw_os_error(error))
                        } else {
                            Ok(None)
                        }
                    },
                    |_| {
                        if failing_probe == 1 {
                            Err(std::io::Error::from_raw_os_error(error))
                        } else {
                            no_child(42)
                        }
                    },
                    |_| {
                        if failing_probe == 2 {
                            Err(std::io::Error::from_raw_os_error(error))
                        } else {
                            Ok(Vec::new())
                        }
                    },
                );
                assert!(result.is_err());
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn restart_requires_comparable_kernel_births_for_live_mismatch() {
        for (current, recorded, comparable) in [
            ("linux:boot:2", "linux:boot:1", true),
            ("linux:2", "linux:1", true),
            ("macos:2:3", "macos:1:3", true),
            ("linux:boot:2", "linux:1", false),
            ("linux:boot:2", "macos:1:3", false),
            ("macos:2:3", "Fri Oct  2 00:00:00 2026", false),
            ("linux:boot:2", "another-generation", false),
            ("linux:boot:2", "linux:boot:bad", false),
            ("linux:boot:2", "linux::1", false),
            ("macos:2:3", "macos:1:-3", false),
            ("linux:boot:2", "linux:boot:1:2", false),
            ("macos:2:3", "macos:1:18446744073709551616", false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = sweep_fixture(temp.path());
            let mut record = read_record(&path).unwrap();
            record.process_start = recorded.into();
            std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
            assert_eq!(same_kernel_birth_format(current, recorded), comparable);
            let result = refuse_unreconciled_groups_with_probe(
                temp.path(),
                |_| Ok(Some(current.into())),
                |_| panic!("a present PID needs no exit probe"),
                |_| panic!("a present PID needs no group probe"),
            );
            assert_eq!(result.is_ok(), comparable, "{current} / {recorded}");
            assert_eq!(path.exists(), !comparable);
        }
    }

    #[test]
    fn restart_preserves_hidden_zombie_or_reaped_leaders_with_helpers() {
        let mut results = Vec::new();
        for state in ["zombie", "reserved", "reaped-with-helpers"] {
            let temp = tempfile::tempdir().unwrap();
            let path = sweep_fixture(temp.path());
            let bytes = std::fs::read(&path).unwrap();
            let result = refuse_unreconciled_groups_with_probe(
                temp.path(),
                |_| Ok(None),
                |_| match state {
                    "zombie" => Ok(Some(std::process::ExitStatus::from_raw(0))),
                    "reserved" => Ok(None),
                    _ => no_child(42),
                },
                |_| {
                    Ok(if state == "reaped-with-helpers" {
                        vec![43]
                    } else {
                        Vec::new()
                    })
                },
            );
            results.push((
                state,
                result.is_err() && std::fs::read(&path).is_ok_and(|current| current == bytes),
            ));
        }
        assert_eq!(
            results,
            vec![
                ("zombie", true),
                ("reserved", true),
                ("reaped-with-helpers", true)
            ]
        );
    }

    #[test]
    fn restart_rechecks_identity_and_record_before_retirement() {
        for change_record in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let path = sweep_fixture(temp.path());
            let calls = std::cell::Cell::new(0);
            assert!(refuse_unreconciled_groups_with_probe(
                temp.path(),
                |_| {
                    let call = calls.get();
                    calls.set(call + 1);
                    if call == 1 && change_record {
                        let mut record = read_record(&path).unwrap();
                        record.coords_path = temp.path().join("replacement.json");
                        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                    }
                    if call >= 2 && !change_record {
                        Ok(Some("linux:boot:1".into()))
                    } else {
                        Ok(None)
                    }
                },
                no_child,
                |_| Ok(Vec::new()),
            )
            .is_err());
            assert!(path.exists());
        }
    }

    #[test]
    fn restart_rejects_invalid_record_paths_and_root() {
        use std::os::unix::fs::symlink;
        for invalid in [
            "record-symlink",
            "generation-symlink",
            "root-symlink",
            "corrupt",
            "outside-root",
            "parent-dir",
            "directory",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = sweep_fixture(temp.path());
            let root = temp.path().join("gateway-owned-runtimes");
            match invalid {
                "record-symlink" => {
                    let target = temp.path().join("target");
                    std::fs::rename(&path, &target).unwrap();
                    symlink(target, &path).unwrap();
                }
                "generation-symlink" => {
                    let target = temp.path().join("target");
                    std::fs::rename(path.parent().unwrap(), &target).unwrap();
                    symlink(target, path.parent().unwrap()).unwrap();
                }
                "root-symlink" => {
                    let target = temp.path().join("target");
                    std::fs::rename(&root, &target).unwrap();
                    symlink(target, &root).unwrap();
                }
                "corrupt" => std::fs::write(&path, b"{").unwrap(),
                "outside-root" => {
                    let mut record = read_record(&path).unwrap();
                    record.coords_path = temp.path().parent().unwrap().join("outside.json");
                    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                }
                "parent-dir" => {
                    let mut record = read_record(&path).unwrap();
                    record.coords_path = temp.path().join("..").join("outside.json");
                    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                }
                "directory" => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(
                refuse_unreconciled_groups_with_probe(
                    temp.path(),
                    |_| Ok(None),
                    no_child,
                    |_| Ok(Vec::new())
                )
                .is_err(),
                "{invalid}"
            );
            assert!(path.exists(), "{invalid}");
        }
    }

    #[test]
    fn restart_sweeps_dead_process_record_and_empty_generation() {
        let captured = CapturedLog(std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
        let writer = captured.clone();
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child =
            StartingChild::new(child, Some(&owner), &temp.path().join("child-coords.json"))
                .unwrap();
        let path = child.record.clone().unwrap();
        let coords = read_record(&path).unwrap().coords_path;
        write_child_coords(temp.path(), &coords, child.child.id());
        child.child.kill().unwrap();
        child.child.wait().unwrap();
        child.ready();
        let _isolated = crate::isolated_test_subscriber::with_isolated_test_subscriber(
            tracing_subscriber::fmt()
                .without_time()
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .with_writer(move || writer.clone())
                .finish(),
        );
        // Model a sibling test retiring a record on a subscriber-less thread.
        let sibling = tempfile::tempdir().unwrap();
        sweep_fixture(sibling.path());
        std::thread::spawn(move || {
            refuse_unreconciled_groups_with_probe(
                sibling.path(),
                |_| Ok(None),
                no_child,
                |_| Ok(Vec::new()),
            )
        })
        .join()
        .unwrap()
        .unwrap();
        refuse_unreconciled_groups(temp.path()).unwrap();
        assert!(!path.exists());
        assert!(!coords.exists());
        assert!(!owner.directory().exists());
        let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("retired dead gateway-owned runtime record"),
            "{log}"
        );
        assert!(log.contains("reason=ProcessGone"), "{log}");
        assert!(log.contains(&format!("pid={}", child.child.id())), "{log}");
        assert!(!log.contains("pid=42 "), "{log}");
    }

    #[test]
    fn restart_sweeps_reused_pid_without_touching_live_process_or_coords() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let coords = temp.path().join("child-coords.json");
        let mut child = StartingChild::new(child, Some(&owner), &coords).unwrap();
        let path = child.record.clone().unwrap();
        let mut record = read_record(&path).unwrap();
        let (prefix, ticks) = record.process_start.rsplit_once(':').unwrap();
        record.process_start = format!("{prefix}:{}", ticks.parse::<u64>().unwrap() + 1);
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        let bytes = write_child_coords(temp.path(), &coords, child.child.id());
        refuse_unreconciled_groups(temp.path()).unwrap();
        assert!(!path.exists());
        assert!(!owner.directory().exists());
        assert!(child.child.try_wait().unwrap().is_none());
        assert_eq!(std::fs::read(&coords).unwrap(), bytes);
    }

    #[test]
    fn exact_gateway_generation_is_required_before_shutdown_capture() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            Owner::read_for_generation(temp.path(), std::process::id(), "gateway-fixture")
                .unwrap()
                .is_none()
        );
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        assert!(
            Owner::read_for_generation(temp.path(), owner.pid, "gateway-fixture")
                .unwrap()
                .is_some()
        );
        assert!(Owner::read_for_generation(temp.path(), owner.pid + 1, "gateway-fixture").is_err());
        assert!(Owner::read_for_generation(temp.path(), owner.pid, "another-generation").is_err());
        assert!(Owner::read_for_generation(temp.path(), owner.pid, "").is_err());
        // A killed gateway's file stops nobody, and nobody removes it: another
        // gateway may have started and written its own at any moment.
        let path = gateway_runtime_coord_path(temp.path());
        let mut coords = read_private_runtime_coords(&path).unwrap();
        coords.process_start = "another start".into();
        write_private_runtime_coords_atomically(&path, &coords).unwrap();
        let stale = Owner::read_for_generation(temp.path(), owner.pid, "another-generation")
            .unwrap()
            .unwrap();
        coords.process_start = process_start(owner.pid).unwrap();
        coords.generation = "started-in-between".into();
        write_private_runtime_coords_atomically(&path, &coords).unwrap();
        let running = std::fs::read(&path).unwrap();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(shutdown(Some(stale)))
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), running);
        assert!(Owner::read(temp.path()).unwrap().active());
        assert!(Owner::read_for_generation(temp.path(), owner.pid, "another-generation").is_err());
        std::fs::write(
            gateway_runtime_coord_path(temp.path()),
            b"invalid coordinates",
        )
        .unwrap();
        assert!(Owner::read_for_generation(temp.path(), owner.pid, "gateway-fixture").is_err());
    }

    #[test]
    fn ended_ownership_lock_is_free_while_a_command_spawned_under_it_runs() {
        use crate::host_lock::test_support::{lock_is_free, SpawnedWhileOpen};

        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let lock = owner.lock().unwrap();
        let path = temp.path().join("gateway-runtime-ownership.lock");
        let _command = SpawnedWhileOpen::new(&path);
        drop(lock);
        assert!(
            lock_is_free(&path),
            "runtime starts must not wait for a command spawned under the last owner lock"
        );
    }

    #[test]
    fn retained_anchor_retries_only_lost_darwin_visibility_with_an_exited_child() {
        let io_error = |errno| anyhow::Error::from(std::io::Error::from_raw_os_error(errno));
        for case in [
            "already exited",
            "valid live child",
            "birth vanished during exit",
            "group vanished during exit",
            "birth mismatch",
            "group mismatch",
            "permission denied",
            "other lookup failure",
            "lookup lost child ownership",
            "still live after ESRCH",
            "reaped after ESRCH",
            "uncertain after ESRCH",
            "initial child ownership lost",
            "initial exit uncertain",
            "initial ESRCH",
        ] {
            let status = ExitStatus::from_raw(15);
            let before = match case {
                "already exited" => Ok(Some(status)),
                "initial child ownership lost" => Err(io_error(libc::ECHILD)),
                "initial exit uncertain" => Err(io_error(libc::EPERM)),
                "initial ESRCH" => Err(io_error(libc::ESRCH)),
                _ => Ok(None),
            };
            let after = match case {
                "still live after ESRCH" => Ok(None),
                "reaped after ESRCH" => Err(io_error(libc::ECHILD)),
                "uncertain after ESRCH" => Err(io_error(libc::EPERM)),
                _ => Ok(Some(status)),
            };
            let inspection = match case {
                "valid live child" => Ok(()),
                "birth mismatch" => Err(anyhow::anyhow!("managed runtime birth differs")),
                "group mismatch" => Err(anyhow::anyhow!("managed runtime group differs")),
                "permission denied" => Err(io_error(libc::EPERM)),
                "other lookup failure" => Err(io_error(libc::EACCES)),
                "lookup lost child ownership" => Err(io_error(libc::ECHILD)),
                _ => Err(io_error(libc::ESRCH)),
            };
            let mut observations = vec![after, before];
            let mut observed = 0;
            let mut inspected = false;
            let result = observe_anchored_exit(
                || {
                    observed += 1;
                    observations.pop().unwrap()
                },
                || {
                    inspected = true;
                    inspection.context("inspect retained live child")
                },
            )
            .and_then(AnchoredExit::require_observed);
            match case {
                "already exited" | "birth vanished during exit" | "group vanished during exit" => {
                    assert_eq!(result.unwrap(), Some(status), "{case}");
                }
                "valid live child" => assert!(result.unwrap().is_none(), "{case}"),
                _ => assert!(result.is_err(), "{case}"),
            }
            let retry = matches!(
                case,
                "birth vanished during exit"
                    | "group vanished during exit"
                    | "still live after ESRCH"
                    | "reaped after ESRCH"
                    | "uncertain after ESRCH"
            );
            assert_eq!(observed, if retry { 2 } else { 1 }, "{case}");
            assert_eq!(
                inspected,
                !matches!(
                    case,
                    "already exited"
                        | "initial child ownership lost"
                        | "initial exit uncertain"
                        | "initial ESRCH"
                ),
                "{case}"
            );
        }
    }

    #[test]
    fn delayed_exit_preserves_the_signal_error_until_an_exit_is_observed() {
        let status = ExitStatus::from_raw(15);
        let mut events = [None, None, None, Some(status)].into_iter();
        let mut sample = || {
            observe_anchored_exit(
                || Ok(events.next().unwrap()),
                || {
                    Err(std::io::Error::from_raw_os_error(libc::ESRCH))
                        .context("inspect retained live child birth")
                },
            )
            .unwrap()
        };
        let awaiting = sample();
        assert!(matches!(&awaiting, AnchoredExit::AwaitingExit(_)));
        let error = awaiting.require_observed().unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(format!("{error:#}").starts_with("inspect retained live child birth:"));
        assert_eq!(sample().require_observed().unwrap(), Some(status));
    }

    #[test]
    fn awaiting_exit_retains_the_record_and_anchor_across_forced_settlement_retries() {
        use std::os::unix::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        // A synthetic absent PID makes any accidental signal path refuse.
        let pid = libc::pid_t::MAX as u32;
        let path = temp.path().join(format!("{pid}.json"));
        let record = Record {
            pid,
            process_start: "macos:fixture:retained-anchor".into(),
            coords_path: temp.path().join("child-coords.json"),
        };
        let bytes = serde_json::to_vec(&record).unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        serde_json::to_writer(file, &record).unwrap();
        let mut entry = Pending {
            path: path.clone(),
            record,
            anchored: true,
            killed: false,
            helpers: HelperGroups::default(),
        };
        for force in [false, true, true] {
            assert!(settle_record_with_observer(&mut entry, force, |_| {
                observe_anchored_exit(
                    || Ok(None),
                    || {
                        Err(std::io::Error::from_raw_os_error(libc::ESRCH))
                            .context("inspect retained live child birth")
                    },
                )
            })
            .unwrap()
            .is_none());
            assert!(entry.anchored);
            assert!(!entry.killed);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(
                read_record(&path).unwrap().process_start,
                entry.record.process_start
            );
        }
    }

    #[tokio::test]
    async fn anchored_exited_group_retires_after_kernel_hides_birth() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child =
            StartingChild::new(child, Some(&owner), &temp.path().join("child-coords.json"))
                .unwrap();
        let path = child.record.clone().unwrap();
        let record = read_record(&path).unwrap();
        validate_record_birth(&record).unwrap();
        assert!(direct_child_anchor(&record).unwrap());
        let mut entry = Pending {
            path: path.clone(),
            record,
            anchored: true,
            killed: false,
            helpers: HelperGroups::default(),
        };
        let unrelated = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut unrelated =
            StartingChild::new(unrelated, None, &temp.path().join("unrelated.json")).unwrap();
        checked_signal(&entry.record, libc::SIGTERM).unwrap();
        assert_eq!(wait_for_exit(&child).signal(), Some(libc::SIGTERM));
        #[cfg(target_os = "macos")]
        {
            // A new cleanup scan still refuses the now hidden birth identity.
            assert!(shutdown(Some(owner)).await.is_err());
            assert!(path.exists());
        }
        assert_eq!(
            settle_record(&mut entry, true).unwrap(),
            Some(StaleReason::ProcessGone)
        );
        assert!(!entry.anchored);
        retire_record(temp.path(), entry, StaleReason::ProcessGone).unwrap();
        child.ready();
        assert!(!path.exists());
        assert!(unrelated.child.try_wait().unwrap().is_none());
    }

    #[test]
    fn unanchored_settlement_retires_reused_pid_without_signal_authority() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let coords = temp.path().join("child-coords.json");
        let mut child = StartingChild::new(child, Some(&owner), &coords).unwrap();
        let path = child.record.clone().unwrap();
        let mut record = read_record(&path).unwrap();
        let (prefix, ticks) = record.process_start.rsplit_once(':').unwrap();
        record.process_start = format!("{prefix}:{}", ticks.parse::<u64>().unwrap() + 1);
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        let bytes = write_child_coords(temp.path(), &coords, child.child.id());
        assert!(validate_record_birth(&record).is_err());
        assert!(checked_signal(&record, libc::SIGTERM).is_err());
        let mut entry = Pending {
            path: path.clone(),
            record,
            anchored: false,
            killed: false,
            helpers: HelperGroups::default(),
        };
        assert_eq!(
            settle_record_with_observer(&mut entry, true, |_| panic!(
                "unanchored settlement has no child authority"
            ))
            .unwrap(),
            Some(StaleReason::PidReused)
        );
        retire_record(temp.path(), entry, StaleReason::PidReused).unwrap();
        assert!(!path.exists());
        assert!(child.child.try_wait().unwrap().is_none());
        assert_eq!(std::fs::read(&coords).unwrap(), bytes);
        child.child.kill().unwrap();
        child.child.wait().unwrap();
        child.ready();
    }

    #[tokio::test]
    async fn shutdown_retires_reused_pid_in_own_generation_without_signalling_or_removing_coords() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let unrelated = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let coords = temp.path().join("unrelated-coords.json");
        let mut unrelated = StartingChild::new(unrelated, Some(&owner), &coords).unwrap();
        let path = unrelated.record.clone().unwrap();
        let mut record = read_record(&path).unwrap();
        let (prefix, ticks) = record.process_start.rsplit_once(':').unwrap();
        record.process_start = format!("{prefix}:{}", ticks.parse::<u64>().unwrap() + 1);
        std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        let bytes = write_child_coords(temp.path(), &coords, unrelated.child.id());
        let valid = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut valid =
            StartingChild::new(valid, Some(&owner), &temp.path().join("valid-coords.json"))
                .unwrap();
        let valid_pid = valid.child.id();
        let valid_birth = process_start(valid_pid).unwrap();
        let valid_path = valid.record.clone().unwrap();
        shutdown(Some(owner.clone())).await.unwrap();
        assert!(!path.exists());
        assert!(!valid_path.exists());
        assert!(!owner.directory().exists());
        assert!(process_ownership::generation_gone(valid_pid, &valid_birth).unwrap());
        valid.ready();
        assert!(unrelated.child.try_wait().unwrap().is_none());
        assert_eq!(std::fs::read(&coords).unwrap(), bytes);
        refuse_unreconciled_groups(temp.path()).unwrap();
        unrelated.child.kill().unwrap();
        unrelated.child.wait().unwrap();
        unrelated.ready();
    }

    #[tokio::test(start_paused = true)]
    async fn failed_identity_preserves_its_record_while_other_groups_are_drained() {
        let started = tokio::time::Instant::now();
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let mut foreign = StartingChild::new(
            held_child(0),
            Some(&owner),
            &temp.path().join("foreign-coords.json"),
        )
        .unwrap();
        let foreign_path = foreign.record.clone().unwrap();
        let mut record = read_record(&foreign_path).unwrap();
        record.process_start = "another-generation".into();
        let foreign_bytes = serde_json::to_vec(&record).unwrap();
        std::fs::write(&foreign_path, &foreign_bytes).unwrap();

        // Announce readiness after installing the TERM handler. Both paths
        // wait for EOF, but only TERM followed by release gives status 42.
        let valid = Command::new("sh")
            .args([
                "-c",
                "trap 'read -r release; exit 42' TERM; printf R; read -r release; exit 1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut valid =
            StartingChild::new(valid, Some(&owner), &temp.path().join("valid-coords.json"))
                .unwrap();
        let valid_pid = valid.child.id();
        let valid_birth = process_start(valid_pid).unwrap();
        let valid_path = valid.record.clone().unwrap();
        let mut ready = [0];
        valid
            .child
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(ready, [b'R']);
        assert_eq!(
            started.elapsed(),
            Duration::ZERO,
            "fixture ran the shutdown clock"
        );
        let grace = Duration::from_millis(20);
        let mut drain = std::pin::pin!(shutdown_with_limits(
            Some(owner.clone()),
            grace,
            Duration::from_millis(500),
        ));
        assert!(futures_util::poll!(&mut drain).is_pending());
        assert!(valid_path.exists());
        assert!(valid.observed_exit().unwrap().is_none());
        assert_eq!(std::fs::read(&foreign_path).unwrap(), foreign_bytes);
        drop(valid.child.stdin.take());
        assert_eq!(wait_for_exit(&valid).code(), Some(42));
        assert_eq!(started.elapsed(), Duration::ZERO);
        tokio::time::advance(grace).await;
        let shutdown_error = drain.await.unwrap_err();
        assert_eq!(started.elapsed(), grace);
        assert_eq!(
            shutdown_error.to_string(),
            format!(
                "gateway owned group cleanup incomplete: validate managed runtime birth before capture: managed runtime {} birth differs or is a live legacy record; preserving ownership record",
                foreign.child.id()
            )
        );
        assert!(foreign.child.try_wait().unwrap().is_none());
        assert_eq!(std::fs::read(&foreign_path).unwrap(), foreign_bytes);
        assert!(
            !valid_path.exists(),
            "valid ownership record remains after cleanup: {shutdown_error:#}"
        );
        assert!(process_ownership::generation_gone(valid_pid, &valid_birth).unwrap());
        valid.ready();
        assert!(refuse_unreconciled_groups(temp.path()).is_err());
        foreign.child.kill().unwrap();
        foreign.child.wait().unwrap();
        foreign.ready();
        shutdown(Some(owner)).await.unwrap();
        refuse_unreconciled_groups(temp.path()).unwrap();
    }

    fn write_fixture_record(directory: &Path, record: &Record) -> PathBuf {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        std::fs::create_dir_all(directory).unwrap();
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.join(format!("{}.json", record.pid));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        serde_json::to_writer(file, record).unwrap();
        path
    }

    #[test]
    fn reconciliation_retires_a_finished_process_record_and_empty_generation() {
        let temp = tempfile::tempdir().unwrap();
        let generation = temp
            .path()
            .join("gateway-owned-runtimes")
            .join("earlier-run");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child = StartingChild::new(child, None, &temp.path().join("unused.json")).unwrap();
        let pid = child.child.id();
        let process_start = process_start(pid).unwrap();
        child.child.kill().unwrap();
        child.child.wait().unwrap();
        child.ready();

        let record = write_fixture_record(
            &generation,
            &Record {
                pid,
                process_start,
                coords_path: temp.path().join("finished-coords.json"),
            },
        );

        refuse_unreconciled_groups(temp.path()).unwrap();
        assert!(!record.exists());
        assert!(!generation.exists());
    }

    #[test]
    fn reconciliation_preserves_a_matching_live_process_record() {
        let temp = tempfile::tempdir().unwrap();
        let generation = temp
            .path()
            .join("gateway-owned-runtimes")
            .join("earlier-run");
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child = StartingChild::new(child, None, &temp.path().join("unused.json")).unwrap();
        let pid = child.child.id();
        let record = write_fixture_record(
            &generation,
            &Record {
                pid,
                process_start: process_start(pid).unwrap(),
                coords_path: temp.path().join("live-coords.json"),
            },
        );

        assert!(refuse_unreconciled_groups(temp.path()).is_err());
        assert!(record.exists());
        child.child.kill().unwrap();
        child.child.wait().unwrap();
        child.ready();
    }

    #[test]
    fn reconciliation_retires_a_reused_pid_record_without_touching_the_process() {
        let temp = tempfile::tempdir().unwrap();
        let generation = temp
            .path()
            .join("gateway-owned-runtimes")
            .join("earlier-run");
        let pid = std::process::id();
        let current = process_start(pid).unwrap();
        // Only a start of the same kind says that this is another process.
        let reused_start = match current.strip_prefix("linux:") {
            Some(linux) => match linux.rsplit_once(':') {
                Some((boot, _)) => format!("linux:{boot}:0"),
                None => "linux:0".into(),
            },
            None => "macos:0:0".into(),
        };
        assert_ne!(current, reused_start);
        let coords_path = temp.path().join("reused-coords.json");
        write_runtime_coords(
            &coords_path,
            &RuntimeCoords {
                api_url: "http://127.0.0.1:1".into(),
                attach_secret: "unrelated".into(),
                pid,
                runtime_kind: RUNTIME_KIND_MANAGED_HOME.into(),
                binary_sha256: String::new(),
                policy_sha256: String::new(),
                dependency_sha256: String::new(),
                generation: "unrelated-live-process".into(),
                home_url: String::new(),
                process_start: String::new(),
            },
        )
        .unwrap();
        let record = write_fixture_record(
            &generation,
            &Record {
                pid,
                process_start: reused_start,
                coords_path: coords_path.clone(),
            },
        );

        refuse_unreconciled_groups(temp.path()).unwrap();
        assert!(!record.exists());
        assert!(!generation.exists());
        assert!(pid_is_alive(pid));
        assert!(
            coords_path.exists(),
            "unrelated live coordinates were removed"
        );
    }

    #[tokio::test]
    async fn legacy_absent_records_retire_and_live_legacy_records_remain_blocked() {
        use std::os::unix::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        std::fs::create_dir_all(owner.directory()).unwrap();
        let write = |pid| {
            let path = owner.directory().join(format!("{pid}.json"));
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            serde_json::to_writer(
                file,
                &Record {
                    pid,
                    process_start: "Fri Oct  2 00:00:00 2026".into(),
                    coords_path: temp.path().join("legacy-coords.json"),
                },
            )
            .unwrap();
            path
        };
        let absent = write(i32::MAX as u32);
        let live = write(std::process::id());
        assert!(shutdown(Some(owner)).await.is_err());
        assert!(!absent.exists());
        assert!(live.exists());
        assert!(refuse_unreconciled_groups(temp.path()).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn early_start_exit_keeps_cleanup_ownership_until_the_group_is_empty() {
        for retained in [true, false] {
            let started = tokio::time::Instant::now();
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let mut leader = StartingChild::new(
                held_child(0),
                Some(&owner),
                &temp.path().join("child-coords.json"),
            )
            .unwrap();
            let pid = leader.child.id();
            let birth = process_start(pid).unwrap();
            let record = leader.record.clone().unwrap();
            let record_bytes = std::fs::read(&record).unwrap();
            let mut helper = crate::api::server::HostHelperProcess {
                name: "failed-start group helper",
                child: held_child(pid as i32).into(),
            };
            let helper_pid = helper.child.id();
            let mut unrelated = crate::api::server::HostHelperProcess {
                name: "unrelated failed-start fixture",
                child: held_child(0).into(),
            };
            leader.child.kill().unwrap();
            let status = wait_for_exit(&leader);
            assert_eq!(status.signal(), Some(libc::SIGKILL));
            assert!(helper.child.try_wait().unwrap().is_none());
            assert_eq!(leader.observed_exit().unwrap(), Some(status));
            assert_eq!(leader.observed_exit().unwrap(), Some(status));
            assert_eq!(
                started.elapsed(),
                Duration::ZERO,
                "leader exit ran the shutdown clock"
            );
            let ticks = Arc::new(AtomicUsize::new(0));
            let mut clock = CleanupClock {
                now: started.into_std(),
                ticks: ticks.clone(),
                first_wait: None,
            };
            if retained {
                // Leave the helper unreaped through the first group scan.
                // Drop must still own the record and the leader at that wait.
                let path = record.clone();
                clock.first_wait = Some(Box::new(move || {
                    assert_eq!(std::fs::read(path).unwrap(), record_bytes);
                    assert_eq!(process_ownership::observe_exit(pid).unwrap(), Some(status));
                    // wait closes stdin, so a missing KILL gives a normal exit.
                    assert_eq!(helper.child.wait().unwrap().signal(), Some(libc::SIGKILL));
                }));
                leader.cleanup_clock = Some(clock);
                drop(leader);
                assert_eq!(ticks.load(Ordering::Relaxed), 1);
                assert!(!record.exists());
                assert!(process_ownership::generation_gone(pid, &birth).unwrap());
                assert!(process_ownership::group_descendants(pid)
                    .unwrap()
                    .is_empty());
            } else {
                // Loss of the direct-child anchor retains the ownership record.
                assert_eq!(leader.child.try_wait().unwrap(), Some(status));
                assert_eq!(
                    leader.observed_exit().unwrap_err().raw_os_error(),
                    Some(libc::ECHILD)
                );
                leader.cleanup_clock = Some(clock);
                drop(leader);
                // A live helper consumes the full 200 ms in 5 ms steps.
                assert_eq!(ticks.load(Ordering::Relaxed), 40);
                assert!(helper.child.try_wait().unwrap().is_none());
                assert_eq!(std::fs::read(&record).unwrap(), record_bytes);
                assert!(refuse_unreconciled_groups(temp.path()).is_err());
                drop(helper);
                shutdown(Some(owner)).await.unwrap();
                assert!(!record.exists());
            }
            assert_eq!(unsafe { libc::kill(helper_pid as i32, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
            assert!(unrelated.child.try_wait().unwrap().is_none());
        }
    }

    /// A Runtime that does not end when asked, and its helper with a program of
    /// the helper. The helper leads a group of its own. It does what `on_end` says
    /// when the Runtime has gone, and does not listen before that.
    fn runtime_with_a_helper(on_end: &str) -> (Child, impl std::io::BufRead + Send, [u32; 2]) {
        const RUNTIME: &str = r#"
            $| = 1; $SIG{TERM} = 'IGNORE'; pipe(my $runs, my $held);
            my $helper = fork // die;
            if ($helper) { close $runs; while (<STDIN>) { print } sleep 60; exit }
            setpgrp(0, 0); close $held; close STDIN;
            my $program = fork // die;
            exec 'sleep', '60' if !$program;
            print "$$ $program\n"; <$runs>;
        "#;
        let mut runtime = Command::new("perl")
            .args(["-e", &format!("{RUNTIME} {on_end}")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut said = std::io::BufReader::new(runtime.stdout.take().unwrap());
        let mut line = String::new();
        std::io::BufRead::read_line(&mut said, &mut line).unwrap();
        let programs: Vec<u32> = line.split(' ').map(|n| n.trim().parse().unwrap()).collect();
        let [helper, program] = programs[..] else {
            panic!("the helper names itself and its program: {line}")
        };
        assert_eq!(
            process_ownership::process_group(program).unwrap(),
            Some(helper)
        );
        (runtime, said, [helper, program])
    }

    fn all_ended(programs: [u32; 2]) -> bool {
        let ended = programs.map(has_ended);
        if ended != [true; 2] {
            signal_group(programs[0], libc::SIGKILL);
        }
        ended == [true; 2]
    }

    /// Home closes while the Runtime of its apps still starts, or that Runtime
    /// does not end when asked, or an earlier Home left it. Its helper that is
    /// starting Kubo does not listen. When Home has ended the Runtime, neither
    /// runs any more, and only then is the record gone.
    #[tokio::test]
    async fn a_killed_runtime_leaves_no_helper_and_no_program_of_a_helper() {
        for way in ["cancelled", "closed", "earlier"] {
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let (mut runtime, _said, programs) = runtime_with_a_helper("sleep 60;");
            let mut unrelated = held_child(0);
            let coords = temp.path().join("c.json");
            if way == "earlier" {
                let named = write_child_coords(temp.path(), &coords, runtime.id());
                let named = serde_json::from_slice(&named).unwrap();
                end_named_runtime(&named, &coords).await;
                runtime.wait().unwrap();
            } else {
                let started = StartingChild::new(runtime, Some(&owner), &coords);
                let mut started = started.unwrap();
                let record = started.record.clone().unwrap();
                assert!(record.exists());
                if way == "cancelled" {
                    drop(started);
                } else {
                    started.ready();
                    let grace = Duration::from_millis(20);
                    shutdown_with_limits(Some(owner), grace, Duration::from_secs(10))
                        .await
                        .unwrap();
                }
                assert!(!record.exists(), "{way}");
            }
            assert!(all_ended(programs), "{way}: a program goes on");
            assert!(unrelated.try_wait().unwrap().is_none());
            unrelated.kill().unwrap();
            unrelated.wait().unwrap();
        }
    }

    /// A helper that has seen the end of its Runtime brings its work to an end.
    /// Home waits for that and takes nothing away from it.
    #[tokio::test]
    async fn a_helper_ends_in_order_when_its_runtime_was_killed() {
        for way in ["cancelled", "closed"] {
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let written = temp.path().join("written");
            let work = format!(
                "select(undef, undef, undef, 0.3); kill 'KILL', $program; waitpid $program, 0; open(my $f, '>', '{}');",
                written.display()
            );
            let (runtime, _said, programs) = runtime_with_a_helper(&work);
            let started = StartingChild::new(runtime, Some(&owner), &temp.path().join("c.json"));
            let mut started = started.unwrap();
            let record = started.record.clone().unwrap();
            let closed = if way == "cancelled" {
                drop(started);
                Ok(())
            } else {
                started.ready();
                let grace = Duration::from_millis(20);
                shutdown_with_limits(Some(owner), grace, Duration::from_secs(10)).await
            };
            assert!(all_ended(programs), "{way}");
            closed.unwrap();
            assert!(written.exists(), "{way}: the helper was cut off");
            assert!(!record.exists(), "{way}");
        }
    }

    /// A Runtime that may not be killed goes on, and so do its helpers.
    #[test]
    fn a_runtime_that_may_not_be_killed_keeps_its_helpers() {
        use std::io::{BufRead, Write};
        let (mut runtime, mut said, programs) = runtime_with_a_helper("sleep 60;");
        let mut entry = Pending {
            path: PathBuf::new(),
            record: Record {
                pid: runtime.id(),
                process_start: "another program".into(),
                coords_path: PathBuf::new(),
            },
            anchored: true,
            killed: false,
            helpers: HelperGroups::default(),
        };
        let settled =
            settle_record_with_observer(&mut entry, true, |_| Ok(AnchoredExit::Observed(None)));
        assert!(settled.is_err());
        drop(entry);
        runtime.stdin.as_mut().unwrap().write_all(b"on\n").unwrap();
        let (send, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            said.read_line(&mut line).unwrap();
            send.send(line)
        });
        let answer = answer.recv_timeout(Duration::from_secs(10));
        let running = programs.map(|pid| !has_ended(pid));
        signal_group(programs[0], libc::SIGKILL);
        runtime.kill().unwrap();
        runtime.wait().unwrap();
        assert_eq!((answer.as_deref(), running), (Ok("on\n"), [true; 2]));
    }

    /// Where nobody asks how a helper ended, its number stays taken.
    #[test]
    fn a_helper_that_nobody_asks_about_has_gone() {
        let mut helper = held_child(0);
        let helpers = HelperGroups {
            leaders: vec![(helper.id(), process_start(helper.id()).unwrap())],
            killed: Some(std::time::Instant::now()),
        };
        assert!(!helpers.gone(Duration::from_secs(60)));
        drop(helper.stdin.take());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !helpers.gone(Duration::from_secs(60)) {
            assert!(std::time::Instant::now() < deadline, "it has ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        helper.wait().unwrap();
    }

    /// A Home that has ended is no other Home at work, also while the program
    /// that started it has not asked about its end.
    #[test]
    fn an_ended_gateway_that_nobody_asked_about_is_not_another_live_one() {
        let temp = tempfile::tempdir().unwrap();
        let mut gateway = Command::new("sleep").arg("60").spawn().unwrap();
        let coords: RuntimeCoords = serde_json::from_value(serde_json::json!({
            "api_url": "http://127.0.0.1:1", "attach_secret": "test",
            "pid": gateway.id(), "runtime_kind": RUNTIME_KIND_GATEWAY,
            "generation": "an earlier Home",
            "process_start": process_start(gateway.id()).unwrap(),
        }))
        .unwrap();
        let path = gateway_runtime_coord_path(temp.path());
        write_private_runtime_coords_atomically(&path, &coords).unwrap();
        let owner = Owner::read(temp.path()).unwrap();
        assert!(owner.names_another_live_process());
        gateway.kill().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while owner.names_another_live_process() {
            assert!(std::time::Instant::now() < deadline, "it has ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        gateway.wait().unwrap();
    }

    #[tokio::test]
    async fn cancelled_start_reaps_group_and_other_gateway_generation_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let coords = RuntimeCoords {
            api_url: "http://127.0.0.1:1".into(),
            attach_secret: "test".into(),
            pid: std::process::id(),
            runtime_kind: RUNTIME_KIND_GATEWAY.into(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        };
        let _published = publish_gateway_runtime_coords(temp.path(), coords).unwrap();
        let owner = Owner::read(temp.path()).unwrap();
        let path = temp.path().join("child.json");
        let (mut guard, helper) = test_child(&owner, &path).await;
        let pid = guard.child.id();
        guard.cleanup_clock = Some(CleanupClock::once_ended(pid));
        let mut other = owner.clone();
        other.generation = "another-generation".into();
        shutdown(Some(other)).await.unwrap();
        assert!(pid_is_alive(pid));
        assert!(pid_is_alive(helper));
        drop(guard);
        assert!(!pid_is_alive(pid));
        assert_eq!(std::fs::read_dir(owner.directory()).unwrap().count(), 0);

        // A reaped leader leaves a group whose live members need reconciliation.
        let child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut guard = StartingChild::new(child, Some(&owner), &path).unwrap();
        let mut helper = Command::new("sleep")
            .arg("60")
            .process_group(guard.child.id() as i32)
            .spawn()
            .unwrap();
        guard.child.kill().unwrap();
        guard.child.wait().unwrap();
        guard.ready();
        drop(guard);
        assert!(pid_is_alive(helper.id()));
        assert!(shutdown_with_limits(
            Some(owner.clone()),
            Duration::from_millis(20),
            Duration::from_millis(100)
        )
        .await
        .is_err());
        assert!(refuse_unreconciled_groups(temp.path()).is_err());
        helper.kill().unwrap();
        helper.wait().unwrap();
        shutdown(Some(owner.clone())).await.unwrap();
        refuse_unreconciled_groups(temp.path()).unwrap();

        // A launcher waiting on registration cannot spawn after owner retirement.
        let lock = owner.lock().unwrap();
        let (started, waiting) = std::sync::mpsc::channel();
        let launcher = std::thread::spawn(move || {
            started.send(()).unwrap();
            owner.lock_start()
        });
        waiting.recv().unwrap();
        drop(_published);
        drop(lock);
        assert!(launcher.join().unwrap().is_err());
    }
}
