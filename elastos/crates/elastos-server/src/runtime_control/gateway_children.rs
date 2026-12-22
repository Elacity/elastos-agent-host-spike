//! The gateway owns subordinate process groups, including launches from its PTY.
use super::*;
use crate::update_controller::child as process_ownership;
use anyhow::Context;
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
            data_dir: data_dir.to_path_buf(),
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
        anyhow::ensure!(
            coords.is_gateway_runtime()
                && coords.pid == pid
                && !update_generation.is_empty()
                && coords.generation == update_generation,
            "gateway owner generation mismatch"
        );
        Ok(Some(Self {
            data_dir: data_dir.to_path_buf(),
            pid,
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

fn process_start(pid: u32) -> Option<String> {
    process_ownership::process_start(pid)
}

fn signal_group(pid: u32, signal: i32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

/// Keeps startup cancellation from abandoning a newly spawned group.
pub(crate) struct StartingChild {
    pub child: Child,
    record: Option<PathBuf>,
    ready: bool,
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
        };
        if let Some(owner) = owner {
            anyhow::ensure!(owner.active(), "gateway owner stopped during runtime start");
            let directory = owner.directory();
            std::fs::create_dir_all(&directory)?;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
            let record = Record {
                pid: guard.child.id(),
                process_start: process_start(guard.child.id())
                    .ok_or_else(|| anyhow::anyhow!("managed runtime exited during start"))?,
                coords_path: coords_path.to_path_buf(),
            };
            let path = directory.join(format!("{}.json", record.pid));
            let temporary = path.with_extension("tmp");
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            serde_json::to_writer(file, &record)?;
            std::fs::rename(&temporary, &path)?;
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
}

impl Drop for StartingChild {
    fn drop(&mut self) {
        if !self.ready {
            let pid = self.child.id();
            if process_ownership::observe_exit(pid).is_ok() {
                signal_group(pid, libc::SIGKILL);
            }
            let deadline = std::time::Instant::now() + Duration::from_millis(200);
            while std::time::Instant::now() < deadline {
                match process_ownership::group_descendants(pid) {
                    Ok(members) if members.is_empty() => {
                        if matches!(self.child.try_wait(), Ok(Some(_))) {
                            if let Some(path) = &self.record {
                                let _ = std::fs::remove_file(path);
                            }
                            break;
                        }
                    }
                    Err(_) => break,
                    _ => {}
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Covers abrupt gateway loss and children started by a gateway-owned Terminal.
pub fn watch_gateway_owner() -> anyhow::Result<()> {
    let Ok(value) = std::env::var(OWNER_ENV) else {
        return Ok(());
    };
    let owner: Owner = serde_json::from_str(&value)?;
    std::thread::spawn(move || loop {
        if !owner.active() {
            // Reuse main's bounded process-group shutdown, including providers.
            unsafe {
                libc::kill(std::process::id() as i32, libc::SIGTERM);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    });
    Ok(())
}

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
}

/// The processes that this gateway's records name for `coords_path`, which says
/// their kind, and that still have the start time they had then, so that their
/// number was not given to another process.
fn recorded(owner: &Owner, coords_path: &Path) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(owner.directory()) else {
        return Vec::new();
    };
    entries
        .take(4096)
        .flatten()
        .filter_map(|entry| read_record(&entry.path()).ok())
        .filter(|record| {
            record.coords_path == coords_path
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

/// Whether Home may end the Runtime `pid` that it found through `coords_path`.
/// The gateway's records decide. The one exception is a Home without a gateway,
/// where none are kept: its file is absent, nobody holds the host lock, which a
/// gateway takes before anything else, and the coordinates are one of the two
/// files of this Home's own folder, not a path from the environment.
pub(super) fn may_end(data_dir: &Path, coords_path: &Path, pid: u32) -> bool {
    let gateway = std::fs::symlink_metadata(gateway_runtime_coord_path(data_dir));
    if gateway.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        let own = ["runtime-coords.json", "home-runtime-coords.json"];
        return own.iter().any(|name| coords_path == data_dir.join(name))
            && matches!(crate::host_lock::active_host_process(data_dir), Ok(None));
    }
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
    let record: Record = serde_json::from_slice(&bytes)?;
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
    Ok(record)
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
            checked_signal(&entry.record, libc::SIGKILL)
                .context("send managed runtime group KILL during settlement")?;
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

fn same_kernel_birth_format(current: &str, recorded: &str) -> bool {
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
    let helper_file = coords_path.with_extension("helper");
    let _ = std::fs::remove_file(&helper_file);
    let child = Command::new("sh")
        .args(["-c", "sleep 60 & helper=$!; echo $helper > \"$1\"; trap 'kill $helper 2>/dev/null; wait $helper 2>/dev/null; exit 0' TERM; wait $helper", "test"])
        .arg(&helper_file).process_group(0).spawn().unwrap();
    let guard = StartingChild::new(child, Some(owner), coords_path).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(pid) = std::fs::read_to_string(&helper_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return (guard, pid);
        }
        assert!(std::time::Instant::now() < deadline, "helper did not start");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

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

    /// Which of its children Home may stop is said by its records alone.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn only_a_recorded_runtime_of_the_same_kind_is_ever_stopped() {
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
        // Nor is anything of this Home kept from being replaced, as after an
        // update. Coordinates of another Home are not this one's.
        assert!(may_end(data, &home, unrecorded.id()));
        let elsewhere = tempfile::tempdir().unwrap();
        let theirs = managed_runtime_coord_path(elsewhere.path(), RUNTIME_KIND_MANAGED_HOME);
        assert!(!may_end(data, &theirs, unrecorded.id()));
        assert!(!may_end(
            data,
            &data.join("named-by-the-environment"),
            unrecorded.id()
        ));
        assert!(may_end(data, &chat, unrecorded.id()));
        // A gateway that has started and written nothing yet.
        let host = crate::host_lock::acquire_host_process_lock(data, "gateway", "127.0.0.1:1");
        assert!(!may_end(data, &home, unrecorded.id()));
        drop(host.unwrap());
        assert!(may_end(data, &home, unrecorded.id()));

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
        assert!(
            !gateway.exists(),
            "the gateway is gone, and its rule with it"
        );
        assert!(may_end(data, &home, unrecorded.id()));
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
        };
        let unrelated = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut unrelated =
            StartingChild::new(unrelated, None, &temp.path().join("unrelated.json")).unwrap();
        checked_signal(&entry.record, libc::SIGTERM).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while process_ownership::observe_exit(entry.record.pid)
            .unwrap()
            .is_none()
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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

    #[tokio::test]
    async fn failed_identity_preserves_its_record_while_other_groups_are_drained() {
        let temp = tempfile::tempdir().unwrap();
        let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
        let foreign = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut foreign = StartingChild::new(
            foreign,
            Some(&owner),
            &temp.path().join("foreign-coords.json"),
        )
        .unwrap();
        let foreign_path = foreign.record.clone().unwrap();
        let mut record = read_record(&foreign_path).unwrap();
        record.process_start = "another-generation".into();
        std::fs::write(&foreign_path, serde_json::to_vec(&record).unwrap()).unwrap();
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
        let shutdown_error = shutdown_with_limits(
            Some(owner.clone()),
            Duration::from_millis(20),
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
        assert!(foreign.child.try_wait().unwrap().is_none());
        assert!(foreign_path.exists());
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

    #[tokio::test]
    async fn early_start_exit_keeps_cleanup_ownership_until_the_group_is_empty() {
        for retained in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let (_published, owner) = fixture_owner(temp.path(), "gateway-fixture");
            let leader = Command::new("sleep")
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap();
            let mut leader =
                StartingChild::new(leader, Some(&owner), &temp.path().join("child-coords.json"))
                    .unwrap();
            let pid = leader.child.id();
            let birth = process_start(pid).unwrap();
            let record = leader.record.clone().unwrap();
            let record_bytes = std::fs::read(&record).unwrap();
            let mut helper = crate::api::server::HostHelperProcess {
                name: "failed-start group helper",
                child: Command::new("sleep")
                    .arg("60")
                    .process_group(pid as i32)
                    .spawn()
                    .unwrap(),
                executable: None,
            };
            let helper_pid = helper.child.id();
            let mut unrelated = crate::api::server::HostHelperProcess {
                name: "unrelated failed-start fixture",
                child: Command::new("sleep")
                    .arg("60")
                    .process_group(0)
                    .spawn()
                    .unwrap(),
                executable: None,
            };
            leader.child.kill().unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            let status = loop {
                if let Some(status) = leader.observed_exit().unwrap() {
                    break status;
                }
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            assert!(helper.child.try_wait().unwrap().is_none());
            assert_eq!(leader.observed_exit().unwrap(), Some(status));
            assert_eq!(leader.observed_exit().unwrap(), Some(status));
            if retained {
                // Reap our direct helper concurrently so cleanup can prove an
                // empty group while its exited leader still reserves the PID.
                let (started, running) = std::sync::mpsc::channel();
                let reaper = std::thread::spawn(move || {
                    started.send(()).unwrap();
                    let deadline = std::time::Instant::now() + Duration::from_millis(500);
                    while std::time::Instant::now() < deadline {
                        if let Some(status) = helper.child.try_wait().unwrap() {
                            return Some(status);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // The helper's guard owns fixture cleanup if group drain fails.
                    None
                });
                running.recv().unwrap();
                drop(leader);
                assert_eq!(
                    reaper.join().unwrap().unwrap().signal(),
                    Some(libc::SIGKILL)
                );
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
                drop(leader);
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
        let (guard, helper) = test_child(&owner, &path).await;
        let pid = guard.child.id();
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
