//! Installed release-file transaction. Journal schemas bind their fixed destinations.
//! Updates stage all five release files; the installer leaves components to setup.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
    publisher_release_head_path, publisher_release_manifest_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod spare;
use spare::require_update_space;
pub(crate) use spare::{require_controller_update_space, volume_space};
mod support;
pub(crate) use support::validate_support_path;

const INSTALL_LOCK: &str = ".elastos.install.lock";
const JOURNAL: &str = ".elastos.update-journal.json";

/// `InstallationGuard::acquire` lost the race for `.elastos.install.lock`.
///
/// The display text stays the sentence callers already match. Waiters use this
/// type. A different lock error is not this race.
#[derive(Debug)]
pub(crate) struct InstallationLockBusy;

impl std::fmt::Display for InstallationLockBusy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("another writer owns the installation lock")
    }
}

impl std::error::Error for InstallationLockBusy {}

/// The cutover test holds the updater's installation lock until repair may run.
#[cfg(all(debug_assertions, unix))]
pub struct HeldInstallationLock {
    _guard: InstallationGuard,
}

#[cfg(all(debug_assertions, unix))]
impl HeldInstallationLock {
    pub fn acquire(binary_parent: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            _guard: InstallationGuard::acquire(binary_parent)?,
        })
    }
}
const JOURNAL_TMP: &str = ".elastos.update-journal.tmp";
const STAGE: &str = ".elastos.update-stage";
const ROLLBACK: &str = ".elastos.update-rollback";
// A full CLI rollback with optional components and cached archives needs
// about 24 KiB. Leave room for longer paths and additional components.
const MAX_JOURNAL: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReleaseFile {
    RuntimeBinary,
    Components,
    Sources,
    ReleaseHead,
    ReleaseManifest,
}

impl ReleaseFile {
    const ALL: [Self; 5] = [
        Self::RuntimeBinary,
        Self::Components,
        Self::Sources,
        Self::ReleaseHead,
        Self::ReleaseManifest,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::RuntimeBinary => "runtime_binary",
            Self::Components => "components",
            Self::Sources => "sources",
            Self::ReleaseHead => "release_head",
            Self::ReleaseManifest => "release_manifest",
        }
    }

    /// Installer transactions omit components, which Runtime setup installs.
    fn complete_set(ids: impl Iterator<Item = Self>) -> bool {
        let mut count = 0;
        let ids = ids.inspect(|_| count += 1).collect::<BTreeSet<_>>();
        ids.len() == count
            && (ids.len() == Self::ALL.len()
                || ids.len() == Self::ALL.len() - 1 && !ids.contains(&Self::Components))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Staging,
    Prepared,
    Committing,
    Committed,
    Recovering,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: ReleaseFile,
    original_sha256: Option<String>,
    original_mode: Option<u32>,
    staged_sha256: String,
    staged_mode: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    schema: String,
    transaction_id: String,
    data_dir: PathBuf,
    binary_basename: String,
    phase: Phase,
    entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restart: Option<RestartRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    support: Vec<support::Entry>,
    // Older CLI writers deny unknown fields. Keep them from retiring the
    // journal until a writer that records individual capsule CIDs finishes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pending_capsule_records: bool,
}

impl Journal {
    /// Nothing is activated and no restart is planned, or the updater was already
    /// going back from there.
    fn before_restart(&self) -> bool {
        self.restart.is_none()
            && matches!(
                self.phase,
                Phase::Staging | Phase::Prepared | Phase::Recovering
            )
    }

    /// The restart phase, or before a restart is planned the phase of the files.
    #[cfg(all(test, unix))]
    pub(crate) fn state(&self) -> String {
        match &self.restart {
            Some(restart) => serde_json::to_value(restart.phase),
            None => serde_json::to_value(self.phase),
        }
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
    }

    /// The one answer to who can finish this journal. The hand-off to the update
    /// controller and every sentence for the owner follow it.
    fn recovery(&self, has_active_request: bool) -> Recovery {
        match self.restart.as_ref() {
            Some(restart) if restart.start_may_run_unrecorded() => Recovery::ByHand,
            Some(_) => Recovery::Home,
            // Only a consumed request distinguishes Home's update from the CLI's here.
            None if self.before_restart() && has_active_request => Recovery::Home,
            None if self
                .entries
                .iter()
                .all(|entry| entry.id != ReleaseFile::Components) =>
            {
                Recovery::Installer
            }
            None => Recovery::CommandLine,
        }
    }

    /// What the owner must do to finish it: the command that works, after moving
    /// aside a folder that would stop it.
    fn recovery_sentence(&self) -> String {
        let requested = crate::update_controller::has_active_request(&self.data_dir);
        let step = match self.recovery(requested) {
            // Every file stays where it is, also one in the way of a clean-up.
            Recovery::ByHand
                if self
                    .restart
                    .as_ref()
                    .is_some_and(|restart| restart.boot.is_some()) =>
            {
                return "A Home start is not recorded yet. If the terminal that runs Home is still open, let it finish. If not, restart this computer, then run `elastos home --browser`.".into()
            }
            Recovery::ByHand => return concat!("A Home start is not recorded yet. If the terminal that runs Home is still open, let it finish. If not, keep all recovery files: no command can finish this update. Ask for help at ", help_address!(), ".").into(),
            Recovery::Home => self
                .restart
                .as_ref()
                // A Home recorded as ready only waits for the last clean-up.
                .filter(|restart| {
                    !matches!(
                        restart.phase,
                        RestartPhase::CandidateReady | RestartPhase::PreviousReady
                    )
                })
                .and_then(|restart| {
                    crate::update_controller::previous_start_limit(
                        &self.data_dir,
                        &restart.plan.request_id,
                    )
                })
                .unwrap_or_else(|| {
                    "Home restart recovery is pending. Run `elastos home --browser` to finish it."
                        .into()
                }),
            Recovery::Installer => "An interrupted installation requires recovery. Run install.sh again before starting Home.".into(),
            Recovery::CommandLine => "An interrupted command-line update requires recovery. Run `elastos update` again. It first finishes that update or puts the version from before back, also without a connection. Then run `elastos home --browser`.".into(),
        };
        match support::cleanup_obstacle(&self.data_dir, self) {
            Some(path) => format!("First move \"{}\" to another place. {step}", path.display()),
            None => step,
        }
    }
}

/// Who can finish a pending journal.
enum Recovery {
    /// The retained update controller, through `elastos home --browser`.
    Home,
    CommandLine,
    Installer,
    ByHand,
}

/// What an owner must do about the update pending beside `binary`, if any.
pub(crate) fn recovery_instruction(binary: &Path) -> Option<String> {
    match read_journal_file(&binary.parent()?.join(JOURNAL)) {
        Ok(journal) => journal.map(|journal| journal.recovery_sentence()),
        Err(_) => Some(
            concat!("This version cannot read the record of an interrupted update. Keep all recovery files and ask for help at ", help_address!(), ".").into(),
        ),
    }
}

/// Whether another program holds the installation lock beside `binary`. The
/// caller does not hold it.
#[cfg(unix)]
pub(crate) fn another_writer_works(binary: &Path) -> bool {
    binary.parent().is_some_and(|parent| {
        InstallationGuard::acquire_within(parent, std::time::Duration::from_secs(1))
            .is_err_and(|error| error.is::<WriterUnavailable>())
    })
}

#[cfg(windows)]
pub(crate) fn another_writer_works(_binary: &Path) -> bool {
    false
}

/// Whether the update open beside `binary` is this Home's. Another Home can use
/// that program's folder. A record that cannot be read may be ours, so it counts.
pub(crate) fn has_own_pending_recovery(data_dir: &Path, binary: &Path) -> bool {
    let Some(parent) = binary.parent() else {
        return false;
    };
    match read_journal_file(&parent.join(JOURNAL)) {
        Ok(None) => false,
        Ok(Some(journal)) => {
            fs::canonicalize(data_dir).is_ok_and(|data| data == journal.data_dir)
                && binary
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy() == journal.binary_basename)
        }
        Err(_) => true,
    }
}

/// Put that instruction first in an error that leaves an update pending.
pub(crate) fn explain_recovery(binary: &Path, error: anyhow::Error) -> anyhow::Error {
    match recovery_instruction(binary) {
        Some(sentence) if !format!("{error:#}").contains(&sentence) => error.context(sentence),
        _ => error,
    }
}

/// A restart controller keeps this record and the verified rollback until Home is ready.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestartPlan {
    pub request_id: String,
    pub controller_sha256: String,
    pub launch_plan_sha256: String,
    pub support_sha256: String,
    // An older installed controller writes plans without this field; the
    // candidate it starts must still read that journal.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub support_paths: BTreeSet<PathBuf>,
    pub previous_version: String,
    pub candidate_version: String,
    pub previous_binary_sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RestartPhase {
    CandidatePending,
    CandidateStartClaimed,
    CandidateRunning,
    /// The candidate proved itself ready. Whether it still runs with this record
    /// on disk is not decided, so a start that finds it goes back. An updater
    /// that does not know this word refuses the journal and keeps every file.
    CandidateUndecided,
    /// Decided: the candidate is good, and its rollback copy may go.
    CandidateReady,
    Restoring,
    Restored,
    PreviousStartClaimed,
    PreviousRunning,
    PreviousReady,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestartRecord {
    pub plan: RestartPlan,
    pub phase: RestartPhase,
    pub generation: String,
    pub pid: Option<u32>,
    pub process_start: Option<String>,
    /// The start of the computer in which this Home start was claimed, until its
    /// process is recorded. The updater of an earlier release does not write it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
}

impl RestartRecord {
    /// A claimed start without its process number may run unseen, until the
    /// computer has restarted. When that cannot be told, it may still run.
    pub(crate) fn start_may_run_unrecorded(&self) -> bool {
        self.start_may_run_unrecorded_in(crate::update_controller::child::boot_identity())
    }

    fn start_may_run_unrecorded_in(&self, now: Option<String>) -> bool {
        matches!(
            self.phase,
            RestartPhase::CandidateStartClaimed | RestartPhase::PreviousStartClaimed
        ) && (self.boot.is_none() || now.is_none() || self.boot == now)
    }

    /// No Home start is claimed any more.
    fn clear_claim(&mut self) {
        self.generation.clear();
        self.pid = None;
        self.process_start = None;
        self.boot = None;
    }
}

/// The updater found this running Home ready and is ending the update. Nothing
/// starts from that record. The journal goes when the updater is done.
#[derive(Debug)]
pub(crate) struct UpdateEnding;

impl std::fmt::Display for UpdateEnding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("installation is not ready for a claimed Home start")
    }
}

impl std::error::Error for UpdateEnding {}

/// Conditions that can clear as the previous controller finishes a restart.
#[derive(Debug)]
pub(crate) enum WriterUnavailable {
    #[cfg(unix)]
    Busy,
    /// With what the owner must do.
    PendingRecovery(String),
}

impl std::fmt::Display for WriterUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(unix)]
            Self::Busy => f.write_str("another writer owns the installation lock"),
            Self::PendingRecovery(instruction) => write!(
                f,
                "A signed update requires recovery; preserve its release files and support. {instruction}"
            ),
        }
    }
}

/// Serializes installation writers at an absolute, resolved binary parent.
/// Writers resolve the parent once and use the same path for their destinations.
/// The lock path stays in place after the guard releases the flock and closes its file.
pub(crate) struct InstallationGuard {
    _lock: crate::host_lock::FileLock,
    #[cfg(unix)]
    binary_parent: PathBuf,
}

impl InstallationGuard {
    #[cfg(unix)]
    pub(crate) fn acquire(binary_parent: &Path) -> anyhow::Result<Self> {
        Self::acquire_with_busy(binary_parent, std::time::Duration::ZERO, |_| {
            InstallationLockBusy.into()
        })
    }

    /// A program that starts at this moment shares every open lock until it
    /// runs, so a lock just let go can look taken for some milliseconds.
    #[cfg(unix)]
    pub(crate) fn acquire_within(
        binary_parent: &Path,
        wait: std::time::Duration,
    ) -> anyhow::Result<Self> {
        Self::acquire_with_busy(binary_parent, wait, |err| {
            anyhow::Error::new(err).context(WriterUnavailable::Busy)
        })
    }

    // Home repair waits on a typed lock race. Archive publication also needs
    // the original WouldBlock error when its deadline expires.
    #[cfg(unix)]
    fn acquire_with_busy(
        binary_parent: &Path,
        wait: std::time::Duration,
        busy: fn(std::io::Error) -> anyhow::Error,
    ) -> anyhow::Result<Self> {
        if !binary_parent.is_absolute() {
            bail!("installation binary parent must be an absolute existing path");
        }
        check_installation_root(binary_parent)?;
        let lock_path = binary_parent.join(INSTALL_LOCK);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&lock_path)
            .context("open installation lock")?;
        check_file(&lock, &lock_path, true)?;
        let lock = crate::host_lock::FileLock::exclusive_within(lock, wait).map_err(|err| {
            if err.kind() == std::io::ErrorKind::WouldBlock {
                busy(err)
            } else {
                anyhow::Error::new(err).context("lock installation")
            }
        })?;
        Ok(Self {
            _lock: lock,
            binary_parent: binary_parent.to_path_buf(),
        })
    }

    #[cfg(windows)]
    pub(crate) fn acquire(_binary_parent: &Path) -> anyhow::Result<Self> {
        Err(unsupported_windows(
            "installation writer lock and file custody",
        ))
    }

    #[cfg(unix)]
    pub(crate) fn require_binary(&self, binary: &Path) -> anyhow::Result<()> {
        if !binary.is_absolute()
            || binary.parent().context("installed binary parent missing")?
                != self.binary_parent.as_path()
        {
            bail!("installed release writer owns a different binary parent");
        }
        check_installation_root(&self.binary_parent)?;
        let path = self.binary_parent.join(INSTALL_LOCK);
        check_file(&self._lock, &path, true)?;
        let held = self._lock.metadata()?;
        let current = fs::symlink_metadata(path)?;
        if !current.is_file() || held.dev() != current.dev() || held.ino() != current.ino() {
            bail!("installed release writer lock identity changed");
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn require_binary(&self, _binary: &Path) -> anyhow::Result<()> {
        Err(unsupported_windows("installation writer lock identity"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReleaseLayout {
    LegacyPublisher,
    Consumed,
}

fn journal_layout(journal: &Journal) -> anyhow::Result<ReleaseLayout> {
    match (journal.schema.as_str(), journal.restart.is_some()) {
        ("elastos.install-transaction/v1", false) | ("elastos.install-transaction/v2", true) => {
            Ok(ReleaseLayout::LegacyPublisher)
        }
        ("elastos.install-transaction/v3", false) | ("elastos.install-transaction/v4", true) => {
            Ok(ReleaseLayout::Consumed)
        }
        _ => bail!("installation journal schema is incompatible with this writer"),
    }
}

// An atomic journal replacement can unlink an already-open descriptor. Only
// this specific refusal is retried; each attempt checks the newly opened file.
fn read_journal_file(path: &Path) -> anyhow::Result<Option<Journal>> {
    for attempt in 0..3 {
        match read_journal_file_once(path) {
            Err(error) if attempt < 2 && error.is::<UnlinkedInstallationFile>() => continue,
            result => return result,
        }
    }
    unreachable!("the final journal read returns its result")
}

#[derive(Debug)]
struct UnlinkedInstallationFile(PathBuf);

impl std::fmt::Display for UnlinkedInstallationFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "installation file is unsafe: {}",
            self.0.display()
        )
    }
}

impl std::error::Error for UnlinkedInstallationFile {}

fn read_journal_file_once(path: &Path) -> anyhow::Result<Option<Journal>> {
    let file = match open_read(path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    check_file(&file, path, true)?;
    if file.metadata()?.len() > MAX_JOURNAL {
        bail!("installation journal exceeds size limit");
    }
    let mut bytes = Vec::new();
    file.take(MAX_JOURNAL + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL {
        bail!("installation journal exceeds size limit");
    }
    let journal: Journal = serde_json::from_slice(&bytes)?;
    journal_layout(&journal)?;
    Ok(Some(journal))
}

/// Ordinary installed writers use the persisted binary location, so replacing source
/// settings cannot redirect them away from a retained transaction or its lock.
/// A fresh source has no installation yet; installer/bootstrap ownership covers that path.
pub(crate) fn acquire_installed_writer(
    data_dir: &Path,
) -> anyhow::Result<Option<InstallationGuard>> {
    acquire_installed_writer_within(data_dir, std::time::Duration::ZERO)
}

/// [`acquire_installed_writer`], waiting this long for another writer to end.
pub(crate) fn acquire_installed_writer_within(
    data_dir: &Path,
    wait: std::time::Duration,
) -> anyhow::Result<Option<InstallationGuard>> {
    let Some(binary) = installed_binary(
        data_dir,
        crate::update_controller::installed_writer_binary(data_dir)?,
    )?
    else {
        return Ok(None);
    };
    let parent = binary.parent().context("installed writer parent missing")?;
    let parent = match fs::canonicalize(parent) {
        Ok(parent) => parent,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    #[cfg(unix)]
    let guard = InstallationGuard::acquire_within(&parent, wait)?;
    #[cfg(windows)]
    let guard = {
        let _ = wait;
        InstallationGuard::acquire(&parent)?
    };
    match fs::symlink_metadata(parent.join(JOURNAL)) {
        Ok(_) => bail!(WriterUnavailable::PendingRecovery(
            recovery_instruction(&binary).unwrap_or_default()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(Some(guard))
}

pub(crate) fn installed_binary(
    data_dir: &Path,
    retained: Option<PathBuf>,
) -> anyhow::Result<Option<PathBuf>> {
    let binary = match retained {
        Some(binary) => binary,
        None => {
            let sources = crate::sources::load_trusted_sources(data_dir)?;
            let Some(source) = sources
                .default_source()
                .filter(|source| !source.install_path.is_empty())
            else {
                return Ok(None);
            };
            PathBuf::from(&source.install_path)
        }
    };
    if !binary.is_absolute() {
        bail!("installed writer binary path must be absolute");
    }
    Ok(Some(binary))
}

pub(crate) struct InstallTransaction {
    _guard: InstallationGuard,
    data_dir: PathBuf,
    binary: PathBuf,
    destinations: BTreeMap<ReleaseFile, PathBuf>,
    layout: ReleaseLayout,
}

/// Borrows the writer that activated this CLI release while migration is pending.
/// Its private identity admits only the principal-root migration host lock.
pub(crate) struct SupportActivation<'a> {
    transaction: &'a InstallTransaction,
    journal_sha256: String,
}

impl SupportActivation<'_> {
    pub(crate) fn authorize_principal_root_migration(&self, data_dir: &Path) -> anyhow::Result<()> {
        let transaction = self.transaction;
        transaction._guard.require_binary(&transaction.binary)?;
        if fs::canonicalize(data_dir)? != transaction.data_dir {
            bail!("principal-root migration belongs to a different update Home");
        }
        let journal = transaction
            .read_journal()?
            .context("principal-root migration activation journal missing")?;
        if journal.schema != "elastos.install-transaction/v3"
            || journal.phase != Phase::Committing
            || journal.restart.is_some()
            || sha256(&serde_json::to_vec(&journal)?) != self.journal_sha256
        {
            bail!("principal-root migration requires its own pending CLI activation");
        }
        transaction.validate_scratch(&journal)?;
        support::require_installed(transaction, &journal.support, false)?;
        for entry in &journal.entries {
            transaction.check_metadata_custody(entry.id)?;
            let activated = matches!(
                entry.id,
                ReleaseFile::RuntimeBinary | ReleaseFile::Components
            );
            transaction.require_state(
                entry.id,
                if activated {
                    Some(&entry.staged_sha256)
                } else {
                    entry.original_sha256.as_deref()
                },
                if activated {
                    Some(entry.staged_mode)
                } else {
                    entry.original_mode
                },
            )?;
            let stage = transaction.scratch(entry.id, STAGE);
            let rollback = transaction.scratch(entry.id, ROLLBACK);
            check_private_directory(stage.parent().unwrap())?;
            check_private_directory(rollback.parent().unwrap())?;
            if !state_matches(
                &file_state(&stage)?,
                if activated {
                    None
                } else {
                    Some(&entry.staged_sha256)
                },
                if activated {
                    None
                } else {
                    Some(entry.staged_mode)
                },
            ) || !state_matches(
                &file_state(&rollback)?,
                entry.original_sha256.as_deref(),
                entry.original_mode,
            ) {
                bail!("principal-root migration activation custody changed; retain recovery files");
            }
        }
        Ok(())
    }
}

impl InstallTransaction {
    pub(crate) fn pending_recovery_path(binary: &Path) -> Option<PathBuf> {
        Some(binary.parent()?.join(JOURNAL))
    }

    pub(crate) fn has_pending_recovery(binary: &Path) -> bool {
        Self::pending_recovery_path(binary).is_some_and(|path| match fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        })
    }
    pub(crate) fn acquire(data_dir: &Path, binary: &Path) -> anyhow::Result<Self> {
        if !data_dir.is_absolute() || !binary.is_absolute() {
            bail!("update paths must be absolute installed paths");
        }
        let data_dir = fs::canonicalize(data_dir).context("resolve update data directory")?;
        check_installation_root(&data_dir)?;
        let bin_parent = fs::canonicalize(binary.parent().context("binary parent missing")?)?;
        check_installation_root(&bin_parent)?;
        let basename = binary
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid binary basename")?;
        if basename.starts_with(".elastos.") {
            bail!("binary path conflicts with installation transaction state");
        }
        let binary = bin_parent.join(basename);
        file_state(&binary)?;
        let guard = InstallationGuard::acquire(&bin_parent)?;
        let layout = read_journal_file(&bin_parent.join(JOURNAL))?
            .as_ref()
            .map(journal_layout)
            .transpose()?
            .unwrap_or(ReleaseLayout::Consumed);
        let destinations = BTreeMap::from([
            (ReleaseFile::RuntimeBinary, binary.clone()),
            (ReleaseFile::Components, data_dir.join("components.json")),
            (ReleaseFile::Sources, data_dir.join("sources.json")),
            (
                ReleaseFile::ReleaseHead,
                match layout {
                    ReleaseLayout::LegacyPublisher => publisher_release_head_path(&data_dir),
                    ReleaseLayout::Consumed => installation_release_head_path(&data_dir),
                },
            ),
            (
                ReleaseFile::ReleaseManifest,
                match layout {
                    ReleaseLayout::LegacyPublisher => publisher_release_manifest_path(&data_dir),
                    ReleaseLayout::Consumed => installation_release_manifest_path(&data_dir),
                },
            ),
        ]);
        if destinations.values().collect::<BTreeSet<_>>().len() != ReleaseFile::ALL.len() {
            bail!("release destinations overlap");
        }
        let tx = Self {
            _guard: guard,
            data_dir,
            binary,
            destinations,
            layout,
        };
        // Check every destination and parent before the journal can authorize writes.
        for (&id, destination) in &tx.destinations {
            tx.check_parent(destination.parent().unwrap(), false)?;
            tx.check_metadata_custody(id)?;
            file_state(destination)?;
        }
        Ok(tx)
    }

    #[cfg(unix)]
    fn check_metadata_custody(&self, id: ReleaseFile) -> anyhow::Result<()> {
        if self.uses_consumed_layout()
            && matches!(id, ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest)
        {
            let destination = &self.destinations[&id];
            match fs::symlink_metadata(destination.parent().unwrap()) {
                Ok(metadata) if metadata.mode() & 0o7777 != 0o700 => {
                    bail!("Consumed release inputs require an owner-only directory.")
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into())
                }
                _ => {}
            }
            match open_read(destination) {
                Ok(file) if file.metadata()?.mode() & 0o7777 != 0o600 => {
                    bail!("Consumed release inputs require owner-only files.")
                }
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_none_or(|error| error.kind() != std::io::ErrorKind::NotFound) =>
                {
                    return Err(error)
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_metadata_custody(&self, _id: ReleaseFile) -> anyhow::Result<()> {
        Err(unsupported_windows("installation metadata custody"))
    }

    pub(crate) fn binary_path(&self) -> &Path {
        &self.binary
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Recovery reads the same metadata namespace selected by the journal schema.
    pub(crate) fn release_manifest_path(&self) -> &Path {
        &self.destinations[&ReleaseFile::ReleaseManifest]
    }

    pub(crate) fn release_head_path(&self) -> &Path {
        &self.destinations[&ReleaseFile::ReleaseHead]
    }

    pub(crate) fn writer_guard(&self) -> &InstallationGuard {
        &self._guard
    }

    pub(crate) fn uses_consumed_layout(&self) -> bool {
        self.layout == ReleaseLayout::Consumed
    }

    #[cfg(test)]
    pub(crate) fn staged_binary(&self) -> PathBuf {
        self.scratch(ReleaseFile::RuntimeBinary, STAGE)
    }

    fn journal_path(&self) -> PathBuf {
        self.binary.parent().unwrap().join(JOURNAL)
    }

    fn scratch(&self, id: ReleaseFile, directory: &str) -> PathBuf {
        self.destinations[&id]
            .parent()
            .unwrap()
            .join(directory)
            .join(id.name())
    }

    pub(crate) fn excluded_paths(&self) -> BTreeSet<PathBuf> {
        let mut paths = BTreeSet::from([
            self.binary.clone(),
            self.journal_path(),
            self.binary.parent().unwrap().join(JOURNAL_TMP),
            self.binary.parent().unwrap().join(INSTALL_LOCK),
        ]);
        paths.extend(self.spares());
        for parent in self.parents() {
            paths.insert(parent.join(STAGE));
            paths.insert(parent.join(ROLLBACK));
        }
        paths.insert(self.data_dir.join(support::SCRATCH));
        // Other publishers' apps are no part of a release: an update places none,
        // Home checks each at its start, and one can arrive while Home restarts.
        paths.insert(crate::bundle_admission::by_cid(&self.data_dir));
        if let Ok(Some(journal)) = self.read_journal() {
            paths.extend(
                journal
                    .support
                    .iter()
                    .map(|entry| self.data_dir.join(&entry.path)),
            );
        }
        // The last step of an update writes these about the folders it placed.
        // A stop right after that must not look like changed support. The
        // folders themselves stay in the check.
        let apps = fs::read_dir(self.data_dir.join("capsules"));
        paths.extend(apps.into_iter().flatten().flatten().filter_map(|entry| {
            let record = crate::setup::is_install_record(entry.file_name().to_str()?);
            (record && entry.file_type().ok()?.is_file()).then(|| entry.path())
        }));
        paths
    }

    fn partial(&self, id: ReleaseFile, directory: &str) -> PathBuf {
        self.scratch(id, directory)
            .with_file_name(format!(".{}.partial", id.name()))
    }

    fn parents(&self) -> BTreeSet<PathBuf> {
        self.destinations
            .values()
            .map(|path| path.parent().unwrap().to_path_buf())
            .collect()
    }

    fn check_parent(&self, parent: &Path, create: bool) -> anyhow::Result<()> {
        if parent == self.binary.parent().unwrap() {
            return check_installation_root(parent);
        }
        check_installation_root(&self.data_dir)?;
        let relative = parent
            .strip_prefix(&self.data_dir)
            .context("release parent escapes data root")?;
        let mut path = self.data_dir.clone();
        for part in relative.components() {
            if !matches!(part, std::path::Component::Normal(_)) {
                bail!("unsafe release parent");
            }
            path.push(part);
            match fs::symlink_metadata(&path) {
                Ok(_) if path == self.binary.parent().unwrap() => {
                    check_installation_root(&path)?;
                }
                Ok(_) => check_directory(&path)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                    create_private_directory(&path)?;
                    sync_directory(path.parent().unwrap())?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub(crate) fn recover(&self) -> anyhow::Result<()> {
        self.recover_inner(false)
    }

    fn recover_inner(&self, rollback_committed: bool) -> anyhow::Result<()> {
        let Some(mut journal) = self.read_journal()? else {
            // Unjournalled scratch belongs to reconciliation, not a new update.
            self.require_empty_scratch()?;
            return Ok(());
        };
        if journal.restart.is_some() && !rollback_committed {
            bail!("{}", journal.recovery_sentence());
        }
        // Every finalized scratch file is hash/mode bound before any release
        // restoration. Partial writes have distinct names and only staging owns them.
        self.validate_scratch(&journal)?;
        if journal.phase == Phase::Staging {
            support::require_original(self, &journal.support)?;
            for entry in &journal.entries {
                self.require_state(
                    entry.id,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                )?;
            }
            return self.cleanup(&journal);
        }
        if journal.phase == Phase::Committed && !rollback_committed {
            // Commit already verified the installed set. Cleanup owns only the
            // journal and scratch; later safe owner changes belong to the live set.
            for entry in &journal.entries {
                self.check_metadata_custody(entry.id)?;
                if file_state(&self.destinations[&entry.id])?.is_none() {
                    bail!(
                        "release file {} is missing; retain journal for recovery",
                        entry.id.name()
                    );
                }
            }
            support::require_installed(self, &journal.support, false)?;
        } else {
            // Validate the complete restore plan before changing a release file.
            for entry in &journal.entries {
                let current = file_state(&self.destinations[&entry.id])?;
                if !state_matches(
                    &current,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                ) && !state_matches(
                    &current,
                    Some(&entry.staged_sha256),
                    Some(entry.staged_mode),
                ) {
                    bail!(
                        "release file {} has foreign changes; retain the journal for recovery",
                        entry.id.name()
                    );
                }
                if !state_matches(
                    &current,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                ) && entry.original_sha256.is_some()
                {
                    require_hash(
                        &self.scratch(entry.id, ROLLBACK),
                        entry.original_sha256.as_deref().unwrap(),
                    )?;
                }
            }
            support::validate_restore(self, &journal.support)?;
            self.release_spare();
            journal.phase = Phase::Recovering;
            journal.pending_capsule_records = false;
            if let Some(restart) = &mut journal.restart {
                restart.phase = RestartPhase::Restoring;
                restart.clear_claim();
            }
            self.write_journal(&journal)?;
            support::restore(self, &journal.support)?;
            for entry in &journal.entries {
                let current = file_state(&self.destinations[&entry.id])?;
                if state_matches(
                    &current,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                ) {
                    continue;
                }
                if !state_matches(
                    &current,
                    Some(&entry.staged_sha256),
                    Some(entry.staged_mode),
                ) {
                    bail!("release file changed during recovery");
                }
                if let Some(original) = &entry.original_sha256 {
                    let backup = self.scratch(entry.id, ROLLBACK);
                    require_hash(&backup, original)?;
                    fs::rename(&backup, &self.destinations[&entry.id])?;
                } else {
                    fs::remove_file(&self.destinations[&entry.id])?;
                }
                sync_directory(self.destinations[&entry.id].parent().unwrap())?;
                self.require_state(
                    entry.id,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                )?;
            }
        }
        if let Some(restart) = &mut journal.restart {
            restart.phase = RestartPhase::Restored;
            restart.clear_claim();
            return self.write_journal(&journal);
        }
        self.cleanup(&journal)
    }

    /// Check all refusal-only preparation gates before publishing migrated custody.
    pub(crate) fn preflight_prepare(
        &self,
        files: &[(ReleaseFile, &[u8])],
        previous_head: &[u8],
        previous_release: &[u8],
    ) -> anyhow::Result<()> {
        if !self.uses_consumed_layout() {
            bail!("Legacy recovery must finish before preparing a new installed release.");
        }
        self.require_empty_scratch()?;
        if files.len() != ReleaseFile::ALL.len()
            || files.iter().map(|item| item.0).collect::<BTreeSet<_>>()
                != ReleaseFile::ALL.into_iter().collect()
        {
            bail!("release transaction requires exactly five release files");
        }
        let mut allocations = BTreeMap::new();
        for &(id, bytes) in files {
            self.check_parent(self.destinations[&id].parent().unwrap(), false)?;
            self.check_metadata_custody(id)?;
            let state = file_state(&self.destinations[&id])?;
            let old_metadata = match id {
                ReleaseFile::ReleaseHead => previous_head.len() as u64,
                ReleaseFile::ReleaseManifest => previous_release.len() as u64,
                _ => 0,
            };
            let original = state.as_ref().map(|state| state.2).unwrap_or(old_metadata);
            // An absent pair first needs its migration copy as well as rollback.
            let migration = if state.is_none() { old_metadata } else { 0 };
            allocations.insert(id, bytes.len() as u64 + original + migration);
        }
        self.check_disk(&allocations)
    }

    pub(crate) fn prepare(&self, files: &[(ReleaseFile, &[u8])]) -> anyhow::Result<()> {
        if self.layout == ReleaseLayout::LegacyPublisher {
            bail!("Legacy recovery must finish before preparing a new installed release.");
        }
        self.require_empty_scratch()?;
        if !ReleaseFile::complete_set(files.iter().map(|item| item.0)) {
            bail!("release transaction requires the complete release file set");
        }
        let mut entries = Vec::new();
        let mut allocations = BTreeMap::new();
        for &(id, bytes) in files {
            self.check_metadata_custody(id)?;
            let state = file_state(&self.destinations[&id])?;
            let original_mode = state.as_ref().map(|item| item.1);
            let staged_mode = if id == ReleaseFile::RuntimeBinary {
                0o755
            } else {
                original_mode.unwrap_or(0o600)
            };
            let original_size = state.as_ref().map(|item| item.2).unwrap_or(0);
            allocations.insert(id, bytes.len() as u64 + original_size);
            entries.push(Entry {
                id,
                original_sha256: state.map(|item| item.0),
                original_mode,
                staged_sha256: sha256(bytes),
                staged_mode,
            });
        }
        self.check_disk(&allocations)?;
        for parent in self.parents() {
            self.check_parent(&parent, true)?;
        }
        let mut journal = Journal {
            schema: "elastos.install-transaction/v3".to_string(),
            transaction_id: hex::encode(rand::random::<[u8; 16]>()),
            data_dir: self.data_dir.clone(),
            binary_basename: self
                .binary
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_string(),
            phase: Phase::Staging,
            entries,
            restart: None,
            support: Vec::new(),
            pending_capsule_records: false,
        };
        self.write_journal(&journal)?;
        // A program that did not know this room can have left it.
        self.release_spare();
        let result = (|| {
            self.set_spare_aside()?;
            for parent in self.parents() {
                for directory in [STAGE, ROLLBACK] {
                    create_private_directory(&parent.join(directory))?;
                }
                sync_directory(&parent)?;
            }
            for entry in &journal.entries {
                let bytes = files.iter().find(|item| item.0 == entry.id).unwrap().1;
                let stage_partial = self.partial(entry.id, STAGE);
                write_new(&stage_partial, bytes, entry.staged_mode)?;
                self.publish_scratch(entry.id, STAGE, &entry.staged_sha256, entry.staged_mode)?;
                if let Some(original) = &entry.original_sha256 {
                    let mut input = open_read(&self.destinations[&entry.id])?;
                    let backup = self.partial(entry.id, ROLLBACK);
                    let mut output = open_new(&backup, entry.original_mode.unwrap())?;
                    let mut buffer = [0; 64 * 1024];
                    loop {
                        let count = input.read(&mut buffer)?;
                        if count == 0 {
                            break;
                        }
                        let (total, available) = disk_space(backup.parent().unwrap())?;
                        require_update_space(total, available, count as u128)?;
                        output.write_all(&buffer[..count])?;
                    }
                    output.sync_all()?;
                    self.publish_scratch(
                        entry.id,
                        ROLLBACK,
                        original,
                        entry.original_mode.unwrap(),
                    )?;
                }
                sync_directory(self.scratch(entry.id, STAGE).parent().unwrap())?;
                sync_directory(self.scratch(entry.id, ROLLBACK).parent().unwrap())?;
                self.require_state(
                    entry.id,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                )?;
            }
            journal.phase = Phase::Prepared;
            self.write_journal(&journal)
        })();
        self.restore_on_error(result)
    }

    pub(crate) fn prepare_release_support(
        &self,
        paths: &[(PathBuf, PathBuf)],
        admission: Option<&crate::capsule_record::Admission>,
    ) -> anyhow::Result<()> {
        // A new root is walked when staging its ledger. Apply the same
        // admission check to individual folders before allocating scratch.
        #[cfg(unix)]
        for (relative, source) in paths {
            if support::is_capsule_folder(relative, source) {
                if let Err(error) = crate::setup::walk_install_bundle(source) {
                    support::verify_archive(&self.data_dir, source, admission, error.into())?;
                }
            }
        }
        support::prepare(self, paths, admission)
    }

    pub(crate) fn verify_support(&self, previous: bool) -> anyhow::Result<()> {
        let journal = self.read_journal()?.context("release journal missing")?;
        support::require_installed(self, &journal.support, previous)
    }

    /// Call only after the restart owner proves the recorded Home generation gone.
    pub(crate) fn repair_restart_support(&self, previous: bool) -> anyhow::Result<()> {
        let journal = self.read_journal()?.context("release journal missing")?;
        let restart = journal.restart.as_ref().context("restart record missing")?;
        anyhow::ensure!(
            if previous {
                matches!(
                    restart.phase,
                    RestartPhase::PreviousReady
                        | RestartPhase::PreviousStartClaimed
                        | RestartPhase::PreviousRunning
                )
            } else {
                restart.phase == RestartPhase::CandidateReady
            },
            "support repair requires the stopped restart generation"
        );
        self.validate_scratch(&journal)?;
        support::repair_installed(self, &journal.support, previous)
    }

    pub(crate) fn abort_pre_activation_restart(&self) -> anyhow::Result<()> {
        let mut journal = self.read_journal()?.context("release journal missing")?;
        anyhow::ensure!(
            journal.phase == Phase::Prepared
                && journal
                    .restart
                    .as_ref()
                    .is_some_and(|restart| restart.phase == RestartPhase::CandidatePending),
            "activation already has recovery ownership"
        );
        journal.restart = None;
        journal.schema = "elastos.install-transaction/v3".into();
        self.write_journal(&journal)?;
        self.abort()
    }

    pub(crate) fn abort(&self) -> anyhow::Result<()> {
        self.recover()
    }

    #[cfg(test)]
    pub(crate) fn commit(&self) -> anyhow::Result<()> {
        self.commit_with(|_| Ok(()), || Ok(()))
    }

    pub(crate) fn commit_checked(
        &self,
        check: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.commit_with(|_| Ok(()), check)
    }

    pub(crate) fn prepare_restart(&self, plan: RestartPlan) -> anyhow::Result<()> {
        if self.layout == ReleaseLayout::LegacyPublisher {
            bail!("Legacy recovery must finish before preparing a new Home restart.");
        }
        validate_restart_plan(&plan)?;
        let mut journal = self
            .read_journal()?
            .context("prepared release journal missing")?;
        if journal.phase != Phase::Prepared || journal.restart.is_some() {
            bail!("release is not prepared for a new restart");
        }
        if journal
            .entries
            .iter()
            .any(|entry| entry.original_sha256.is_none())
            || journal
                .entries
                .iter()
                .find(|entry| entry.id == ReleaseFile::RuntimeBinary)
                .and_then(|entry| entry.original_sha256.as_deref())
                != Some(&plan.previous_binary_sha256)
        {
            bail!("automatic recovery requires a verified previous complete release");
        }
        journal.schema = "elastos.install-transaction/v4".into();
        journal.restart = Some(RestartRecord {
            plan,
            phase: RestartPhase::CandidatePending,
            generation: String::new(),
            pid: None,
            process_start: None,
            boot: None,
        });
        self.write_journal(&journal)
    }

    pub(crate) fn restart_record(&self) -> anyhow::Result<RestartRecord> {
        self.restart_record_if_any()?
            .context("restart journal missing")
    }

    pub(crate) fn restart_record_if_any(&self) -> anyhow::Result<Option<RestartRecord>> {
        Ok(self.read_journal()?.and_then(|journal| journal.restart))
    }

    /// Controller loss before restart planning can leave an unchanged CLI staging journal.
    /// Recover only pre-activation state in its schema-bound namespace.
    pub(crate) fn recover_before_restart(&self) -> anyhow::Result<bool> {
        let Some(journal) = self.read_journal()? else {
            return Ok(false);
        };
        if journal.restart.is_some() {
            return Ok(false);
        }
        if !journal.before_restart() {
            bail!(
                "Pending release has no controller restart receipt. {}",
                journal.recovery_sentence()
            );
        }
        self.recover()?;
        Ok(true)
    }

    pub(crate) fn claim_start(&self, previous: bool) -> anyhow::Result<RestartRecord> {
        let mut journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_mut().context("restart record missing")?;
        let expected = if previous {
            RestartPhase::Restored
        } else {
            RestartPhase::CandidatePending
        };
        if restart.phase != expected || (!previous && journal.phase != Phase::Committed) {
            bail!("restart start claim already consumed or release is not activated");
        }
        restart.phase = if previous {
            RestartPhase::PreviousStartClaimed
        } else {
            RestartPhase::CandidateStartClaimed
        };
        restart.clear_claim();
        restart.generation = hex::encode(rand::random::<[u8; 16]>());
        restart.boot = crate::update_controller::child::boot_identity();
        let record = restart.clone();
        self.write_journal(&journal)?;
        Ok(record)
    }

    pub(crate) fn record_started(
        &self,
        generation: &str,
        pid: u32,
        process_start: String,
    ) -> anyhow::Result<()> {
        let mut journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_mut().context("restart record missing")?;
        if restart.generation != generation
            || pid == 0
            || process_start.is_empty()
            || process_start.len() > 128
        {
            bail!("restart process identity is invalid");
        }
        restart.phase = match restart.phase {
            RestartPhase::CandidateStartClaimed => RestartPhase::CandidateRunning,
            RestartPhase::PreviousStartClaimed => RestartPhase::PreviousRunning,
            _ => bail!("restart start claim is not available"),
        };
        restart.pid = Some(pid);
        restart.process_start = Some(process_start);
        restart.boot = None;
        self.write_journal(&journal)
    }

    /// The first of a candidate's two records. It changes nothing for a later
    /// start: that still goes back.
    pub(crate) fn record_undecided(&self, generation: &str, pid: u32) -> anyhow::Result<()> {
        self.advance_ready(
            generation,
            pid,
            &[(
                RestartPhase::CandidateRunning,
                RestartPhase::CandidateUndecided,
            )],
        )
    }

    pub(crate) fn record_ready(&self, generation: &str, pid: u32) -> anyhow::Result<()> {
        self.advance_ready(
            generation,
            pid,
            &[
                (
                    RestartPhase::CandidateUndecided,
                    RestartPhase::CandidateReady,
                ),
                (RestartPhase::PreviousRunning, RestartPhase::PreviousReady),
            ],
        )
    }

    fn advance_ready(
        &self,
        generation: &str,
        pid: u32,
        steps: &[(RestartPhase, RestartPhase)],
    ) -> anyhow::Result<()> {
        let mut journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_mut().context("restart record missing")?;
        if restart.generation != generation || restart.pid != Some(pid) {
            bail!("ready Home differs from the claimed generation");
        }
        let Some((_, next)) = steps.iter().find(|(from, _)| *from == restart.phase) else {
            bail!("restart process is not awaiting readiness");
        };
        restart.phase = *next;
        self.write_journal(&journal)
    }

    /// The Home ended after all. Take a record that says ready back, so any later
    /// step, also a new controller, treats it as a start that failed.
    pub(crate) fn withdraw_ready(&self) -> anyhow::Result<()> {
        let mut journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_mut().context("restart record missing")?;
        restart.phase = match restart.phase {
            RestartPhase::CandidateReady => RestartPhase::CandidateUndecided,
            RestartPhase::PreviousReady => RestartPhase::PreviousRunning,
            _ => return Ok(()),
        };
        self.write_journal(&journal)
    }

    /// [`Self::restore_for_restart`], then check the restored support.
    pub(crate) fn auto_rollback_failed_generation(&self) -> anyhow::Result<()> {
        self.restore_for_restart()?;
        crate::update::verify_restart_support(self)
    }

    /// Caller first stops and reaps its exact candidate generation and acquires the host lock.
    pub(crate) fn restore_for_restart(&self) -> anyhow::Result<()> {
        let record = self.restart_record()?;
        if matches!(
            record.phase,
            RestartPhase::CandidateReady
                | RestartPhase::PreviousStartClaimed
                | RestartPhase::PreviousRunning
                | RestartPhase::PreviousReady
        ) {
            bail!(
                "restart restoration is unavailable after readiness or a previous-host start claim"
            );
        }
        self.recover_inner(true)
    }

    /// Caller proved the claimed previous generation gone and holds the host lock.
    /// The restored previous release stays installed; a new claim starts it again.
    pub(crate) fn retire_previous_start(&self) -> anyhow::Result<()> {
        let mut journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_mut().context("restart record missing")?;
        if journal.phase != Phase::Recovering
            || !matches!(
                restart.phase,
                RestartPhase::PreviousStartClaimed | RestartPhase::PreviousRunning
            )
        {
            bail!("only a failed start of the restored previous Home can be retried");
        }
        for entry in &journal.entries {
            self.require_state(
                entry.id,
                entry.original_sha256.as_deref(),
                entry.original_mode,
            )?;
        }
        support::require_installed(self, &journal.support, true)?;
        restart.phase = RestartPhase::Restored;
        restart.clear_claim();
        self.write_journal(&journal)
    }

    pub(crate) fn finish_restart(&self) -> anyhow::Result<()> {
        let journal = self.read_journal()?.context("restart journal missing")?;
        let restart = journal.restart.as_ref().context("restart record missing")?;
        let previous = match restart.phase {
            RestartPhase::CandidateReady => false,
            RestartPhase::PreviousReady => true,
            _ => bail!("retain rollback until the claimed Home is ready"),
        };
        for entry in &journal.entries {
            self.require_state(
                entry.id,
                if previous {
                    entry.original_sha256.as_deref()
                } else {
                    Some(&entry.staged_sha256)
                },
                if previous {
                    entry.original_mode
                } else {
                    Some(entry.staged_mode)
                },
            )?;
        }
        support::require_installed(self, &journal.support, previous)?;
        if previous {
            // The previous Home is verified and ready. This record informs the
            // owner; losing it must not keep that Home from starting again.
            if let Err(error) =
                crate::update_controller::record_automatic_rollback(&self.data_dir, restart)
            {
                eprintln!("Home returned to its previous version, but could not save a record of it: {error:#}");
            }
        }
        // The release is final here: support verification is done and no
        // rollback can follow, so each support folder that is a component
        // capsule keeps this release's walk CID.
        self.cleanup(&journal)
    }

    /// Normal setup needs the admitted candidate components while it refreshes support.
    /// Keep original backups and the committing journal until the final metadata save.
    pub(crate) fn activate_artifacts_for_support(&self) -> anyhow::Result<SupportActivation<'_>> {
        let mut journal = self
            .read_journal()?
            .context("prepared release journal missing")?;
        if !self.uses_consumed_layout()
            || journal.phase != Phase::Prepared
            || journal.restart.is_some()
        {
            bail!("support activation requires a prepared consumed CLI release");
        }
        self.validate_scratch(&journal)?;
        support::require_original(self, &journal.support)?;
        for entry in &journal.entries {
            self.require_state(
                entry.id,
                entry.original_sha256.as_deref(),
                entry.original_mode,
            )?;
        }
        journal.phase = Phase::Committing;
        self.write_journal(&journal)?;
        let result = (|| {
            for id in [ReleaseFile::RuntimeBinary, ReleaseFile::Components] {
                let entry = journal
                    .entries
                    .iter()
                    .find(|entry| entry.id == id)
                    .context("support activation requires all five release files")?;
                fs::rename(self.scratch(id, STAGE), &self.destinations[&id])?;
                sync_directory(self.destinations[&id].parent().unwrap())?;
                self.require_state(id, Some(&entry.staged_sha256), Some(entry.staged_mode))?;
            }
            support::activate(self, &journal.support)
        })();
        self.restore_on_error(result)?;
        Ok(SupportActivation {
            transaction: self,
            journal_sha256: sha256(&serde_json::to_vec(&journal)?),
        })
    }

    fn commit_with(
        &self,
        mut after_rename: impl FnMut(ReleaseFile) -> anyhow::Result<()>,
        after_activation: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut journal = self
            .read_journal()?
            .context("prepared release journal missing")?;
        if !matches!(journal.phase, Phase::Prepared | Phase::Committing) {
            bail!("release transaction is not prepared");
        }
        self.validate_scratch(&journal)?;
        // A resumed writer can finish only a contiguous, admitted activation prefix.
        let mut original_suffix = false;
        for entry in &journal.entries {
            check_private_directory(self.scratch(entry.id, STAGE).parent().unwrap())?;
            check_private_directory(self.scratch(entry.id, ROLLBACK).parent().unwrap())?;
            let state = file_state(&self.destinations[&entry.id])?;
            let original = state_matches(
                &state,
                entry.original_sha256.as_deref(),
                entry.original_mode,
            );
            let candidate =
                state_matches(&state, Some(&entry.staged_sha256), Some(entry.staged_mode));
            if !(original || journal.phase == Phase::Committing && candidate && !original_suffix) {
                bail!("release activation prefix changed; retain journal for recovery");
            }
            if original && !candidate {
                original_suffix = true;
            }
            if !candidate {
                require_hash(&self.scratch(entry.id, STAGE), &entry.staged_sha256)?;
            }
            if let Some(original) = &entry.original_sha256 {
                require_hash(&self.scratch(entry.id, ROLLBACK), original)?;
            }
        }
        let cli_activated = journal.phase == Phase::Committing && journal.restart.is_none();
        support::require_installed(self, &journal.support, !cli_activated)?;
        let result = (|| {
            journal.phase = Phase::Committing;
            self.write_journal(&journal)?;
            for entry in &journal.entries {
                self.check_parent(self.destinations[&entry.id].parent().unwrap(), false)?;
                if state_matches(
                    &file_state(&self.destinations[&entry.id])?,
                    Some(&entry.staged_sha256),
                    Some(entry.staged_mode),
                ) {
                    continue;
                }
                self.require_state(
                    entry.id,
                    entry.original_sha256.as_deref(),
                    entry.original_mode,
                )?;
                fs::rename(self.scratch(entry.id, STAGE), &self.destinations[&entry.id])?;
                sync_directory(self.destinations[&entry.id].parent().unwrap())?;
                after_rename(entry.id)?;
                self.require_state(
                    entry.id,
                    Some(&entry.staged_sha256),
                    Some(entry.staged_mode),
                )?;
            }
            if cli_activated {
                support::require_installed(self, &journal.support, false)?;
            } else {
                support::activate(self, &journal.support)?;
            }
            after_activation()?;
            journal.phase = Phase::Committed;
            journal.pending_capsule_records = journal.restart.is_none()
                && journal.support.iter().any(|entry| {
                    support::is_capsule_folder(&entry.path, &self.data_dir.join(&entry.path))
                });
            self.write_journal(&journal)
        })();
        self.restore_on_error(result)?;
        if journal.restart.is_some() {
            Ok(())
        } else {
            self.cleanup(&journal)
        }
    }

    fn restore_on_error(&self, result: anyhow::Result<()>) -> anyhow::Result<()> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => match self.recover_inner(true) {
                Ok(()) => {
                    Err(error.context("release transaction refused; previous release restored"))
                }
                Err(recovery) => Err(error.context(format!(
                    "release recovery required; retained journal: {recovery:#}"
                ))),
            },
        }
    }

    fn require_state(
        &self,
        id: ReleaseFile,
        expected: Option<&str>,
        mode: Option<u32>,
    ) -> anyhow::Result<()> {
        let actual = file_state(&self.destinations[&id])?;
        if !state_matches(&actual, expected, mode) {
            bail!("release file {} changed; recovery required", id.name());
        }
        Ok(())
    }

    fn require_empty_scratch(&self) -> anyhow::Result<()> {
        for parent in self.parents() {
            for name in [STAGE, ROLLBACK] {
                if fs::symlink_metadata(parent.join(name)).is_ok() {
                    bail!("unresolved installation scratch requires recovery");
                }
            }
        }
        if fs::symlink_metadata(self.journal_path()).is_ok() {
            bail!("unresolved installation journal requires recovery");
        }
        Ok(())
    }

    fn read_journal(&self) -> anyhow::Result<Option<Journal>> {
        let Some(journal) = read_journal_file(&self.journal_path())? else {
            return Ok(None);
        };
        if journal_layout(&journal)? != self.layout {
            bail!("installation journal layout changed during recovery");
        }
        if journal.data_dir != self.data_dir
            || journal.binary_basename != self.binary.file_name().unwrap().to_str().unwrap()
            || journal.transaction_id.len() != 32
            || !journal
                .transaction_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
            || !ReleaseFile::complete_set(journal.entries.iter().map(|entry| entry.id))
        {
            bail!("installation journal identity is incompatible with this writer");
        }
        support::validate_entries(self, &journal.support)?;
        validate_restart_record(&journal)?;
        for entry in &journal.entries {
            if !valid_hash(&entry.staged_sha256)
                || entry
                    .original_sha256
                    .as_ref()
                    .is_some_and(|hash| !valid_hash(hash))
                || entry.original_sha256.is_some() != entry.original_mode.is_some()
                || entry
                    .original_mode
                    .is_some_and(|mode| mode & !0o777 != 0 || mode & 0o022 != 0)
                || entry.staged_mode & !0o777 != 0
                || entry.staged_mode & 0o022 != 0
                || (self.uses_consumed_layout()
                    && matches!(
                        entry.id,
                        ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest
                    )
                    && (entry.staged_mode != 0o600
                        || entry.original_mode.is_some_and(|mode| mode != 0o600)))
            {
                bail!("installation journal entry is invalid");
            }
        }
        Ok(Some(journal))
    }

    fn write_journal(&self, journal: &Journal) -> anyhow::Result<()> {
        self.with_spare_room(|| self.save_journal(journal))
    }

    fn save_journal(&self, journal: &Journal) -> anyhow::Result<()> {
        let temporary = self.binary.parent().unwrap().join(JOURNAL_TMP);
        if let Ok(file) = open_read(&temporary) {
            check_file(&file, &temporary, true)?;
            fs::remove_file(&temporary)?;
        }
        // Keep the recovery list compact and enforce the same bound as the reader.
        let bytes = serde_json::to_vec(journal)?;
        if bytes.len() as u64 > MAX_JOURNAL {
            bail!("installation journal exceeds size limit");
        }
        let mut file = open_new(&temporary, 0o600)?;
        #[cfg(all(test, unix))]
        room_for(&self.journal_path())?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        #[cfg(all(test, unix))]
        let fault = journal_fault(journal);
        #[cfg(all(test, unix))]
        match fault {
            Some(JournalFault::NotSaved) => bail!("fixture could not save the journal"),
            Some(JournalFault::StopBefore) => panic!("fixture stopped before the journal"),
            _ => {}
        }
        fs::rename(&temporary, self.journal_path())?;
        #[cfg(all(test, unix))]
        match fault {
            Some(JournalFault::SyncLost) => bail!("fixture lost the journal folder's sync"),
            Some(JournalFault::StopAfter) => panic!("fixture stopped after the journal"),
            _ => {}
        }
        sync_directory(self.binary.parent().unwrap())
    }

    fn publish_scratch(
        &self,
        id: ReleaseFile,
        directory: &str,
        hash: &str,
        mode: u32,
    ) -> anyhow::Result<()> {
        let partial = self.partial(id, directory);
        if !state_matches(&file_state(&partial)?, Some(hash), Some(mode)) {
            bail!("installation partial file failed verification");
        }
        let finalized = self.scratch(id, directory);
        if fs::symlink_metadata(&finalized).is_ok() {
            bail!("installation scratch destination changed");
        }
        fs::rename(partial, &finalized)?;
        sync_directory(finalized.parent().unwrap())
    }

    fn validate_scratch(&self, journal: &Journal) -> anyhow::Result<()> {
        support::validate_scratch(self, journal)?;
        for parent in self.parents() {
            self.check_parent(&parent, false)?;
            for directory in [STAGE, ROLLBACK] {
                let path = parent.join(directory);
                match fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                    Ok(_) => check_private_directory(&path)?,
                }
                for item in fs::read_dir(&path)? {
                    let item = item?;
                    let finalized = journal
                        .entries
                        .iter()
                        .find(|entry| self.scratch(entry.id, directory) == item.path());
                    if let Some(entry) = finalized {
                        let (hash, mode) = if directory == STAGE {
                            (Some(entry.staged_sha256.as_str()), Some(entry.staged_mode))
                        } else {
                            (entry.original_sha256.as_deref(), entry.original_mode)
                        };
                        if hash.is_none() || !state_matches(&file_state(&item.path())?, hash, mode)
                        {
                            bail!("finalized installation scratch changed; retain journal for recovery");
                        }
                    } else if journal.phase == Phase::Staging
                        && journal
                            .entries
                            .iter()
                            .any(|entry| self.partial(entry.id, directory) == item.path())
                    {
                        let file = open_read(&item.path())?;
                        check_file(&file, &item.path(), false)?;
                    } else {
                        bail!("foreign file in installation scratch; recovery required");
                    }
                }
            }
        }
        Ok(())
    }

    fn cleanup(&self, journal: &Journal) -> anyhow::Result<()> {
        // Validate the whole scratch set before deleting even its first file.
        self.validate_scratch(journal)?;
        self.release_spare();
        support::cleanup(self, journal)?;
        for parent in self.parents() {
            for directory in [STAGE, ROLLBACK] {
                let path = parent.join(directory);
                if !path.exists() {
                    continue;
                }
                for item in fs::read_dir(&path)? {
                    fs::remove_file(item?.path())?;
                    elastos_common::durable_file::step()?;
                }
                fs::remove_dir(&path)?;
                sync_directory(&parent)?;
                elastos_common::durable_file::step()?;
            }
        }
        fs::remove_file(self.journal_path())?;
        elastos_common::durable_file::step()?;
        sync_directory(self.binary.parent().unwrap())
    }

    #[cfg(unix)]
    fn check_disk(&self, allocations: &BTreeMap<ReleaseFile, u64>) -> anyhow::Result<()> {
        let mut volumes = BTreeMap::<u64, (u128, u128, u128)>::new();
        let spares = self.spares();
        let files = allocations
            .iter()
            .map(|(id, bytes)| (&self.destinations[id], *bytes))
            .chain(spares.iter().map(|file| (file, spare::SPARE_BYTES as u64)));
        for (file, bytes) in files {
            let mut parent = file.parent().unwrap();
            while !parent.exists() {
                parent = parent.parent().context("disk parent missing")?;
            }
            let device = fs::metadata(parent)?.dev();
            let (total, available) = disk_space(parent)?;
            let volume = volumes
                .entry(device)
                .or_insert((total, available, 64 * 1024));
            volume.2 += u128::from(bytes);
        }
        for (total, available, needed) in volumes.values() {
            require_update_space(*total, *available, *needed)?;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn check_disk(&self, _allocations: &BTreeMap<ReleaseFile, u64>) -> anyhow::Result<()> {
        Err(unsupported_windows(
            "installation volume identity and capacity",
        ))
    }
}

/// Quote a value as one POSIX shell word, so a printed command pastes as shown.
pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Quote a path so a repair command pastes into a POSIX shell for any path.
pub(crate) fn shell_quote_path(path: &Path) -> String {
    shell_quote(&path.display().to_string())
}

fn check_directory(path: &Path) -> anyhow::Result<()> {
    check_directory_mode(path, 0o022)
}

fn check_installation_root(path: &Path) -> anyhow::Result<()> {
    check_directory_mode(path, 0o002)
}

#[cfg(unix)]
fn check_directory_mode(path: &Path, refused_mode: u32) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        bail!(
            "installation directory is unsafe: {} is not a directory",
            path.display()
        );
    }
    if metadata.uid() != unsafe { libc::geteuid() } {
        // Never advise changing a folder that belongs to the system or another person.
        bail!(
            "installation directory is unsafe: {} is not owned by you. Choose a location you own",
            path.display()
        );
    }
    let quoted = shell_quote_path(path);
    if metadata.mode() & refused_mode != 0 {
        let (description, fix) = if refused_mode == 0o002 {
            ("world-writable", "chmod o-w")
        } else {
            ("group- or world-writable", "chmod go-w")
        };
        bail!(
            "installation directory is unsafe: {} is {description}; fix with: {fix} {quoted}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(windows)]
fn check_directory_mode(_path: &Path, _refused_mode: u32) -> anyhow::Result<()> {
    Err(unsupported_windows(
        "installation directory ownership and permissions",
    ))
}

#[cfg(unix)]
fn check_private_directory(path: &Path) -> anyhow::Result<()> {
    check_directory(path)?;
    if fs::symlink_metadata(path)?.mode() & 0o077 != 0 {
        bail!("installation scratch directory must be owner-only");
    }
    Ok(())
}

#[cfg(windows)]
fn check_private_directory(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_windows(
        "installation private directory custody",
    ))
}

#[cfg(unix)]
fn check_file(file: &File, path: &Path, owner_only: bool) -> anyhow::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
        || metadata.mode() & 0o6000 != 0
    {
        if metadata.nlink() == 0 {
            return Err(UnlinkedInstallationFile(path.to_path_buf()).into());
        }
        bail!("installation file is unsafe: {}", path.display());
    }
    let refused = if owner_only { 0o077 } else { 0o022 };
    if metadata.mode() & refused != 0 {
        let fix = if owner_only {
            "chmod go-rwx"
        } else {
            "chmod go-w"
        };
        bail!(
            "installation file is unsafe: {} is accessible to other users; fix with: {fix} {}",
            path.display(),
            shell_quote_path(path)
        );
    }
    Ok(())
}

#[cfg(windows)]
fn check_file(_file: &File, _path: &Path, _owner_only: bool) -> anyhow::Result<()> {
    Err(unsupported_windows(
        "installation file ownership and permissions",
    ))
}

#[cfg(unix)]
fn open_read(path: &Path) -> anyhow::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    #[cfg(test)]
    if path.file_name().is_some_and(|name| name == JOURNAL) {
        let hook = JOURNAL_OPEN_HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(hook) = hook {
            hook(path, &file);
        }
    }
    check_file(&file, path, false)?;
    Ok(file)
}

#[cfg(windows)]
fn open_read(_path: &Path) -> anyhow::Result<File> {
    Err(unsupported_windows("installation no-follow file reads"))
}

#[cfg(unix)]
fn open_new(path: &Path, mode: u32) -> anyhow::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    Ok(file)
}

#[cfg(windows)]
fn open_new(_path: &Path, _mode: u32) -> anyhow::Result<File> {
    Err(unsupported_windows("installation private file creation"))
}

#[cfg(unix)]
fn create_private_directory(path: &Path) -> anyhow::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

#[cfg(windows)]
fn create_private_directory(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_windows(
        "installation private directory creation",
    ))
}

#[cfg(windows)]
fn unsupported_windows(operation: &'static str) -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!("{operation} is unsupported on Windows"),
    )
    .into()
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    let mut file = open_new(path, mode)?;
    for chunk in bytes.chunks(64 * 1024) {
        let (total, available) = disk_space(path.parent().unwrap())?;
        require_update_space(total, available, chunk.len() as u128)?;
        file.write_all(chunk)?;
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn file_state(path: &Path) -> anyhow::Result<Option<(String, u32, u64)>> {
    let mut file = match open_read(path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let before = file.metadata()?;
    let digest = crate::running_executable::sha256_of_all(&mut file)?;
    let after = file.metadata()?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        bail!("release file changed while reading");
    }
    Ok(Some((digest, before.mode() & 0o777, before.len())))
}

#[cfg(windows)]
fn file_state(_path: &Path) -> anyhow::Result<Option<(String, u32, u64)>> {
    Err(unsupported_windows("installation file identity and mode"))
}

fn state_matches(
    state: &Option<(String, u32, u64)>,
    hash: Option<&str>,
    mode: Option<u32>,
) -> bool {
    match state {
        Some((actual, actual_mode, _)) => {
            Some(actual.as_str()) == hash && Some(*actual_mode) == mode
        }
        None => hash.is_none() && mode.is_none(),
    }
}

fn require_hash(path: &Path, expected: &str) -> anyhow::Result<()> {
    if file_state(path)?.as_ref().map(|state| state.0.as_str()) != Some(expected) {
        bail!(
            "release recovery artifact hash mismatch: {}",
            path.display()
        );
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn validate_restart_plan(plan: &RestartPlan) -> anyhow::Result<()> {
    if plan.request_id.len() != 32
        || !plan.request_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || [
            &plan.controller_sha256,
            &plan.launch_plan_sha256,
            &plan.support_sha256,
            &plan.previous_binary_sha256,
        ]
        .iter()
        .any(|hash| !valid_hash(hash))
        || semver::Version::parse(&plan.previous_version).is_err()
        || semver::Version::parse(&plan.candidate_version).is_err()
    {
        bail!("restart plan is invalid");
    }
    Ok(())
}

fn validate_restart_record(journal: &Journal) -> anyhow::Result<()> {
    let Some(restart) = &journal.restart else {
        return Ok(());
    };
    if !matches!(
        journal.schema.as_str(),
        "elastos.install-transaction/v2" | "elastos.install-transaction/v4"
    ) || journal.transaction_id.len() != 32
        || !journal
            .transaction_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
        || journal.entries.len() != ReleaseFile::ALL.len()
        || journal
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>()
            != ReleaseFile::ALL.into_iter().collect()
        || journal.entries.iter().any(|entry| {
            !valid_hash(&entry.staged_sha256)
                || entry
                    .original_sha256
                    .as_ref()
                    .is_none_or(|hash| !valid_hash(hash))
                || entry
                    .original_mode
                    .is_none_or(|mode| mode & !0o777 != 0 || mode & 0o022 != 0)
                || entry.staged_mode & !0o777 != 0
                || entry.staged_mode & 0o022 != 0
        })
    {
        bail!("restart journal release entries are invalid");
    }
    validate_restart_plan(&restart.plan)?;
    let (claimed, running, outer_valid) = match restart.phase {
        RestartPhase::CandidatePending => (
            false,
            false,
            matches!(
                journal.phase,
                Phase::Prepared | Phase::Committing | Phase::Committed
            ),
        ),
        RestartPhase::CandidateStartClaimed => (true, false, journal.phase == Phase::Committed),
        RestartPhase::CandidateRunning
        | RestartPhase::CandidateUndecided
        | RestartPhase::CandidateReady => (true, true, journal.phase == Phase::Committed),
        RestartPhase::Restoring | RestartPhase::Restored => {
            (false, false, journal.phase == Phase::Recovering)
        }
        RestartPhase::PreviousStartClaimed => (true, false, journal.phase == Phase::Recovering),
        RestartPhase::PreviousRunning | RestartPhase::PreviousReady => {
            (true, true, journal.phase == Phase::Recovering)
        }
    };
    let generation_valid = if claimed {
        restart.generation.len() == 32 && restart.generation.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        restart.generation.is_empty()
    };
    if !outer_valid
        || !generation_valid
        || running != restart.pid.is_some()
        || running != restart.process_start.is_some()
        || restart.pid == Some(0)
        || restart
            .process_start
            .as_ref()
            .is_some_and(|start| start.is_empty() || start.len() > 128)
        || restart
            .boot
            .as_ref()
            .is_some_and(|boot| !claimed || running || boot.is_empty() || boot.len() > 128)
        || journal
            .entries
            .iter()
            .any(|entry| entry.original_sha256.is_none())
        || journal
            .entries
            .iter()
            .find(|entry| entry.id == ReleaseFile::RuntimeBinary)
            .and_then(|entry| entry.original_sha256.as_deref())
            != Some(&restart.plan.previous_binary_sha256)
    {
        bail!("restart journal identity or phase is invalid");
    }
    Ok(())
}

/// A pending transaction admits only its controller's claimed host generation.
/// This read precedes host startup side effects; the controller retains the writer lock.
pub(crate) fn authorize_host_start(data_dir: &Path, binary: &Path) -> anyhow::Result<()> {
    authorize_host_start_with_generation(
        data_dir,
        binary,
        std::env::var("ELASTOS_UPDATE_GENERATION").ok().as_deref(),
        std::process::id(),
    )
}

/// Check the executing image rather than reopening a path named by the process.
pub(crate) fn authorize_running_host_start(data_dir: &Path) -> anyhow::Result<()> {
    claimed_host_start(
        data_dir,
        &std::env::current_exe()?,
        std::env::var("ELASTOS_UPDATE_GENERATION").ok().as_deref(),
        std::process::id(),
        Some(crate::running_executable::RunningExecutable::current),
    )
    .map(drop)
}

pub(crate) fn authorize_host_start_with_generation(
    data_dir: &Path,
    binary: &Path,
    generation: Option<&str>,
    process_id: u32,
) -> anyhow::Result<()> {
    claimed_host_start_with_generation(data_dir, binary, generation, process_id).map(drop)
}

/// As `authorize_host_start_with_generation`; true only when it admitted a
/// controller-claimed update restart (a journal is pending), false with no journal.
pub(crate) fn claimed_host_start_with_generation(
    data_dir: &Path,
    binary: &Path,
    generation: Option<&str>,
    process_id: u32,
) -> anyhow::Result<bool> {
    claimed_host_start(data_dir, binary, generation, process_id, None)
}

type RunningImage = crate::running_executable::RunningExecutable;
type ReadRunningImage = fn() -> anyhow::Result<RunningImage>;

struct HostStartJournal {
    journal: Journal,
    owner: PathBuf,
    image: Option<RunningImage>,
}

/// The catalogue already selected and reread its source. Use its Runtime only
/// when no retained controller owns the installation's recovery fence.
#[cfg(unix)]
pub(crate) fn authorize_catalogue_probe(data_dir: &Path, binary: &Path) -> anyhow::Result<()> {
    let retained = crate::update_controller::installed_host_binary(data_dir)?;
    claim_host_start_journal(
        read_host_start_journal(
            data_dir,
            binary,
            Some(retained.as_deref().unwrap_or(binary)),
            None,
        )?,
        binary,
        std::env::var("ELASTOS_UPDATE_GENERATION").ok().as_deref(),
        std::process::id(),
    )
    .map(drop)
}

fn claimed_host_start(
    data_dir: &Path,
    binary: &Path,
    generation: Option<&str>,
    process_id: u32,
    running_image: Option<ReadRunningImage>,
) -> anyhow::Result<bool> {
    let installed = installed_binary(
        data_dir,
        crate::update_controller::installed_host_binary(data_dir)?,
    )?;
    claim_host_start_journal(
        read_host_start_journal(data_dir, binary, installed.as_deref(), running_image)?,
        binary,
        generation,
        process_id,
    )
}

fn claim_host_start_journal(
    found: Option<HostStartJournal>,
    binary: &Path,
    generation: Option<&str>,
    process_id: u32,
) -> anyhow::Result<bool> {
    let Some(HostStartJournal {
        journal,
        owner,
        image,
    }) = found
    else {
        return Ok(false);
    };
    if journal.restart.is_none() {
        bail!("{}", journal.recovery_sentence());
    }
    let sentence = journal.recovery_sentence();
    let restart = journal.restart.context("restart record missing")?;
    validate_restart_plan(&restart.plan)?;
    let generation = generation.unwrap_or_default();
    if generation.len() != 32
        || generation != restart.generation
        || restart.pid.is_some_and(|pid| pid != process_id)
    {
        bail!("Home start differs from the controller's claimed generation. {sentence}");
    }
    let previous = match restart.phase {
        RestartPhase::CandidateStartClaimed | RestartPhase::CandidateRunning => false,
        RestartPhase::PreviousStartClaimed | RestartPhase::PreviousRunning => true,
        RestartPhase::CandidateUndecided
        | RestartPhase::CandidateReady
        | RestartPhase::PreviousReady => return Err(UpdateEnding.into()),
        _ => bail!("installation is not ready for a claimed Home start"),
    };
    let entry = journal
        .entries
        .iter()
        .find(|entry| entry.id == ReleaseFile::RuntimeBinary)
        .context("restart Runtime entry missing")?;
    let expected = if previous {
        entry.original_sha256.as_deref()
    } else {
        Some(entry.staged_sha256.as_str())
    };
    let expected_mode = if previous {
        entry.original_mode
    } else {
        Some(entry.staged_mode)
    };
    let installed = file_state(&owner)?;
    let installed_matches = state_matches(&installed, expected, expected_mode);
    let running_matches = match image {
        Some(image) => expected == Some(image.sha256.as_str()),
        None => state_matches(
            &if binary == owner {
                installed
            } else {
                file_state(binary)?
            },
            expected,
            if private_host_exec_copy(binary) {
                // VerifiedExecutable gives the held macOS image owner read/exec
                // permission. Its bytes still have to match the claimed release.
                Some(0o500)
            } else {
                expected_mode
            },
        ),
    };
    if !installed_matches || !running_matches {
        bail!("claimed Runtime binary changed before startup");
    }
    if !previous {
        require_linux_for_new_release()?;
    }
    Ok(true)
}

/// Every helper of this release starts under a file rule that Linux 6.2 brought:
/// Landlock version 3, `abi_required` in the Runtime's plan.
const HELPERS_LANDLOCK: libc::c_long = 3;

/// The first start of a new release on a Linux without that rule ends here, before
/// any file moves. The controller then starts the earlier release again, which is
/// never held to this.
fn require_linux_for_new_release() -> anyhow::Result<()> {
    anyhow::ensure!(
        landlock_version() >= HELPERS_LANDLOCK,
        "This version of ElastOS needs Linux 6.2 or newer, with Landlock switched on. The version before it starts again, and no file was moved. Update Linux on this computer, then update ElastOS again."
    );
    Ok(())
}

fn landlock_version() -> libc::c_long {
    #[cfg(test)]
    if let Some(version) = LANDLOCK_FOR_TEST.get() {
        return version;
    }
    #[cfg(target_os = "linux")]
    {
        // landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION) only answers a number.
        unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0usize, 0usize, 1u32) }
    }
    #[cfg(not(target_os = "linux"))]
    {
        HELPERS_LANDLOCK
    }
}

#[cfg(test)]
thread_local! {
    /// The Linux a test plays on this thread.
    pub(crate) static LANDLOCK_FOR_TEST: std::cell::Cell<Option<libc::c_long>> =
        const { std::cell::Cell::new(None) };
}

fn private_host_exec_copy(binary: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::setup::verified_executable::private_exec_dir(binary).is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = binary;
        false
    }
}

pub(crate) fn refuse_pending_home_start(data_dir: &Path, binary: &Path) -> anyhow::Result<()> {
    // Controller preflight already selects its installed binary and can repair a prior receipt.
    if let Some(journal) = read_host_start_journal_at(data_dir, binary)? {
        bail!("{}", journal.recovery_sentence());
    }
    Ok(())
}

/// Whether the updater that started this very process still has its record: it
/// checks the release once more and then removes the saved copies. Any other
/// record, and one that cannot be read, is for the start checks to refuse.
#[cfg(unix)]
pub(crate) fn own_update_is_finishing(data_dir: &Path, binary: &Path) -> bool {
    matches!(
        read_host_start_journal_at(data_dir, binary),
        Ok(Some(Journal { restart: Some(restart), .. })) if restart.pid == Some(std::process::id())
    )
}

/// Before restart planning, only a consumed request distinguishes Home from the CLI.
/// Shipped v2.0.2 hands recovery to the controller only once the restart record
/// exists (CandidatePending onward). Staging and Prepared without that record
/// get automatic handoff only after this release's controller is installed.
/// On v2.0.2, run `elastos update` and then `elastos home --browser` instead.
pub(crate) fn pending_restart_recovery(
    data_dir: &Path,
    binary: &Path,
    has_active_request: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let Some(journal) = read_host_start_journal_at(data_dir, binary)? else {
        return Ok(false);
    };
    // The controller also explains a claim that no command can finish.
    Ok(matches!(
        journal.recovery(journal.restart.is_none() && has_active_request()?),
        Recovery::Home | Recovery::ByHand
    ))
}

fn read_host_start_journal(
    data_dir: &Path,
    binary: &Path,
    installed: Option<&Path>,
    running_image: Option<ReadRunningImage>,
) -> anyhow::Result<Option<HostStartJournal>> {
    // Installation ownership precedes the invoking binary's own recovery fence.
    for journal_binary in installed.into_iter().chain(std::iter::once(binary)) {
        let Some(journal) = read_host_start_journal_at(data_dir, journal_binary)? else {
            continue;
        };
        let owner = installed.unwrap_or(binary);
        let image = running_image.map(|read| read()).transpose()?;
        let held_install_copy = installed == Some(journal_binary)
            && image.as_ref().map_or_else(
                || private_host_exec_copy(binary),
                RunningImage::is_held_copy,
            );
        if !held_install_copy
            && (fs::canonicalize(binary.parent().context("host binary parent missing")?)?
                != fs::canonicalize(owner.parent().context("installed binary parent missing")?)?
                || binary.file_name() != owner.file_name())
        {
            bail!(
                "Home start differs from the installation retained for recovery. {}",
                journal.recovery_sentence()
            );
        }
        return Ok(Some(HostStartJournal {
            journal,
            owner: owner.to_path_buf(),
            image,
        }));
    }
    Ok(None)
}

fn read_host_start_journal_at(data_dir: &Path, binary: &Path) -> anyhow::Result<Option<Journal>> {
    let parent = binary.parent().context("host binary parent missing")?;
    let path = parent.join(JOURNAL);
    let Some(journal) = read_journal_file(&path)? else {
        return Ok(None);
    };
    validate_restart_record(&journal)?;
    if journal.data_dir != fs::canonicalize(data_dir)?
        || journal.binary_basename
            != binary
                .file_name()
                .context("host binary basename missing")?
                .to_string_lossy()
    {
        bail!(concat!(
            "Installation recovery belongs to a different Home. Keep its files and ask for help at ",
            help_address!(),
            "."
        ));
    }
    anyhow::ensure!(
        matches!(
            journal.schema.as_str(),
            "elastos.install-transaction/v1"
                | "elastos.install-transaction/v2"
                | "elastos.install-transaction/v3"
                | "elastos.install-transaction/v4"
        ),
        concat!(
            "Installation recovery format is unknown. Keep its files and ask for help at ",
            help_address!(),
            "."
        )
    );
    Ok(Some(journal))
}

fn sync_directory(path: &Path) -> anyhow::Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn disk_space(path: &Path) -> anyhow::Result<(u128, u128)> {
    let (total, available, _) = disk_space_with_unit(path)?;
    Ok((total, available))
}

/// Total bytes, available bytes and the allocation unit on this volume.
#[cfg(unix)]
pub(crate) fn disk_space_with_unit(path: &Path) -> anyhow::Result<(u128, u128, u128)> {
    #[cfg(test)]
    if let Some((total, available)) = tests::injected_disk_space(path) {
        return Ok((total, available, 4096));
    }
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut status = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let status = unsafe { status.assume_init() };
    let unit = u128::from(status.f_frsize);
    anyhow::ensure!(unit > 0, "filesystem allocation unit is unavailable");
    Ok((
        u128::from(status.f_blocks) * unit,
        u128::from(status.f_bavail) * unit,
        unit,
    ))
}

#[cfg(windows)]
pub(crate) fn disk_space_with_unit(_path: &Path) -> anyhow::Result<(u128, u128, u128)> {
    Err(unsupported_windows("installation volume capacity"))
}

#[cfg(windows)]
fn disk_space(_path: &Path) -> anyhow::Result<(u128, u128)> {
    Err(unsupported_windows("installation volume capacity"))
}

/// Waits between attempts to start a binary that was just written. On Linux a
/// concurrent fork can briefly inherit the closed writer descriptor, so exec
/// reports ETXTBSY until that child execs. Only that error is retried (<2 s).
#[cfg(unix)]
const TEXT_FILE_BUSY_WAITS_MS: [u64; 9] = [20, 40, 80, 160, 200, 200, 200, 200, 200];

#[cfg(unix)]
fn text_file_busy(error: &std::io::Error) -> bool {
    let busy = error.raw_os_error() == Some(libc::ETXTBSY);
    #[cfg(test)]
    if busy {
        TEXT_FILE_BUSY_SEEN.with(|seen| seen.set(seen.get() + 1));
        #[cfg(target_os = "linux")]
        tests::BUSY_WRITER.take();
    }
    busy
}

#[cfg(windows)]
fn text_file_busy(_error: &std::io::Error) -> bool {
    false
}

#[cfg(all(test, unix))]
type JournalOpenHook = Box<dyn FnOnce(&Path, &File)>;

#[cfg(all(test, unix))]
thread_local! {
    // One-shot, thread-local injection at the actual open/fstat boundary.
    pub(crate) static JOURNAL_OPEN_HOOK: std::cell::RefCell<Option<JournalOpenHook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
thread_local! {
    /// ETXTBSY results observed on this thread, so tests prove the retry ran.
    pub(crate) static TEXT_FILE_BUSY_SEEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Which files find no room on the disk.
    static DISK_FULL: std::cell::RefCell<Option<FullFor>> = const { std::cell::RefCell::new(None) };
    /// One-shot faults of the journal: the state it records, how many such
    /// records pass first, and what goes wrong.
    pub(crate) static JOURNAL_FAULTS: std::cell::RefCell<Vec<(&'static str, u32, JournalFault)>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(test, unix))]
type FullFor = Box<dyn Fn(&Path) -> bool>;

/// The disk is full for the files that `full` names, until this is dropped.
#[cfg(all(test, unix))]
pub(crate) struct FullDisk;

#[cfg(all(test, unix))]
impl FullDisk {
    pub(crate) fn when(full: impl Fn(&Path) -> bool + 'static) -> Self {
        DISK_FULL.set(Some(Box::new(full)));
        Self
    }
}

#[cfg(all(test, unix))]
impl Drop for FullDisk {
    fn drop(&mut self) {
        DISK_FULL.set(None);
    }
}

/// Asked where a file is written, so a test decides that the disk is full there.
#[cfg(all(test, unix))]
pub(crate) fn room_for(path: &Path) -> std::io::Result<()> {
    if DISK_FULL.with_borrow(|full| full.as_ref().is_some_and(|full| full(path))) {
        return Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum JournalFault {
    NotSaved,
    SyncLost,
    /// The controller dies.
    StopBefore,
    StopAfter,
}

#[cfg(all(test, unix))]
fn journal_fault(journal: &Journal) -> Option<JournalFault> {
    let state = journal.state();
    JOURNAL_FAULTS.with(|faults| {
        let mut faults = faults.borrow_mut();
        let mut due = None;
        for (index, (at, pass, fault)) in faults.iter_mut().enumerate() {
            if *at == state {
                if *pass == 0 && due.is_none() {
                    due = Some((index, *fault));
                }
                *pass = pass.saturating_sub(1);
            }
        }
        due.map(|(index, fault)| {
            faults.remove(index);
            fault
        })
    })
}

#[cfg(all(test, windows))]
#[test]
fn windows_refuses_installation_writer_before_file_creation() {
    let root = tempfile::tempdir().unwrap();
    let error = InstallationGuard::acquire(root.path()).err().unwrap();
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::Unsupported)
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[cfg(unix)]
/// Blocking form for synchronous callers; see [`TEXT_FILE_BUSY_WAITS_MS`].
pub(crate) fn retry_text_file_busy<T>(
    mut attempt: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    for wait in TEXT_FILE_BUSY_WAITS_MS {
        match attempt() {
            Err(error) if text_file_busy(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(wait))
            }
            result => return result,
        }
    }
    attempt()
}

#[cfg(unix)]
/// Non-blocking form for async callers; see [`TEXT_FILE_BUSY_WAITS_MS`].
pub(crate) async fn retry_text_file_busy_async<T>(
    mut attempt: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    for wait in TEXT_FILE_BUSY_WAITS_MS {
        match attempt() {
            Err(error) if text_file_busy(&error) => {
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await
            }
            result => return result,
        }
    }
    attempt()
}

#[cfg(all(test, unix))]
#[path = "install_transaction/restart_tests.rs"]
mod restart_tests;

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct LowDisk {
        parent: PathBuf,
        allowed_checks: usize,
        available: u128,
        partial: PathBuf,
        observed_prefix: Option<u64>,
    }

    thread_local! {
        static LOW_DISK: std::cell::RefCell<Option<LowDisk>> = const { std::cell::RefCell::new(None) };
    }

    // Each injection belongs to one test thread and is cleared even on panic.
    pub(crate) struct LowDiskGuard;

    impl Drop for LowDiskGuard {
        fn drop(&mut self) {
            LOW_DISK.with(|state| *state.borrow_mut() = None);
        }
    }

    pub(super) fn injected_disk_space(path: &Path) -> Option<(u128, u128)> {
        LOW_DISK.with(|state| {
            let mut state = state.borrow_mut();
            let failure = state.as_mut()?;
            if path != failure.parent {
                return None;
            }
            if failure.allowed_checks > 0 {
                failure.allowed_checks -= 1;
                return None;
            }
            failure.observed_prefix = fs::metadata(&failure.partial).ok().map(|file| file.len());
            Some((1 << 40, failure.available))
        })
    }

    /// Report `available` bytes for exactly `path` until the guard drops.
    pub(crate) fn hold_available_bytes(path: &Path, available: u128) -> LowDiskGuard {
        LOW_DISK.with(|state| {
            *state.borrow_mut() = Some(LowDisk {
                parent: path.to_owned(),
                allowed_checks: 0,
                available,
                partial: path.to_owned(),
                observed_prefix: None,
            });
        });
        LowDiskGuard
    }

    #[test]
    fn browser_script_support_paths_keep_the_release_journal_boundary() {
        validate_support_path(Path::new("scripts/browser-vm-linux-network.py")).unwrap();
        for path in [
            "scripts/../config/owner.json",
            "scripts/.elastos.update-status",
            "/scripts/helper",
            "config/owner.json",
        ] {
            assert!(validate_support_path(Path::new(path)).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    thread_local! {
        /// The writer of [`briefly_busy_binary`], until a start on this thread
        /// has met it.
        pub(super) static BUSY_WRITER: std::cell::Cell<Option<fs::File>> = const { std::cell::Cell::new(None) };
    }

    /// Writes a version script and holds a writable descriptor to it until a
    /// start on this thread was refused for it; Linux refuses exec meanwhile,
    /// like a fork that inherited our writer.
    #[cfg(target_os = "linux")]
    pub(crate) fn briefly_busy_binary(dir: &Path, version: &str) -> PathBuf {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("elastos");
        let mut writer = fs::File::create(&bin).unwrap();
        write!(writer, "#!/bin/sh\necho 'elastos {version}'\n").unwrap();
        writer.sync_all().unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        BUSY_WRITER.set(Some(writer));
        bin
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fresh_binary_start_retries_while_writer_descriptor_is_briefly_open() {
        let dir = tempfile::tempdir().unwrap();
        let bin = briefly_busy_binary(dir.path(), "0.1.0");
        let output =
            retry_text_file_busy(|| std::process::Command::new(&bin).arg("--version").output());
        assert!(
            TEXT_FILE_BUSY_SEEN.get() >= 1,
            "exec must have reported ETXTBSY"
        );
        assert_eq!(output.unwrap().stdout, b"elastos 0.1.0\n");
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_binary_start_fails_immediately_for_other_errors() {
        let dir = tempfile::tempdir().unwrap();
        let tries = std::cell::Cell::new(0);
        let missing = || {
            tries.set(tries.get() + 1);
            std::process::Command::new(dir.path().join("missing")).output()
        };
        // A wait comes only before another try. The async form waits on Tokio
        // time, which stands still here unless somebody waits.
        let started = tokio::time::Instant::now();
        let sync = retry_text_file_busy(missing).unwrap_err();
        assert_eq!(tries.replace(0), 1);
        let async_ = retry_text_file_busy_async(missing).await.unwrap_err();
        assert_eq!(tries.get(), 1);
        assert_eq!(TEXT_FILE_BUSY_SEEN.get(), 0);
        assert_eq!(sync.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(async_.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
    }

    /// Starts a program that the writer under test has just put in place.
    fn started_version(binary: &Path) -> std::process::Output {
        retry_text_file_busy(|| std::process::Command::new(binary).arg("--version").output())
            .unwrap()
    }

    fn previous(id: ReleaseFile) -> Vec<u8> {
        if id == ReleaseFile::RuntimeBinary {
            b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n".to_vec()
        } else if id == ReleaseFile::Sources {
            br#"{"schema":"elastos.trusted-sources/v1","sources":[{"name":"fixture","installed_version":"0.7.0"}]}"#.to_vec()
        } else {
            format!("previous {}", id.name()).into_bytes()
        }
    }

    struct Fixture {
        _root: tempfile::TempDir,
        data: PathBuf,
        binary: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let root_path = fs::canonicalize(root.path()).unwrap();
            let data = root_path.join("data");
            let binary = root_path.join("bin/elastos");
            fs::create_dir(&data).unwrap();
            fs::create_dir(binary.parent().unwrap()).unwrap();
            fs::write(data.join("owner-data"), b"data written by owner").unwrap();
            Self {
                _root: root,
                data,
                binary,
            }
        }

        fn writer(&self) -> InstallTransaction {
            InstallTransaction::acquire(&self.data, &self.binary).unwrap()
        }

        fn old_files(&self, writer: &InstallTransaction, absent_metadata: bool) {
            for id in ReleaseFile::ALL {
                if absent_metadata
                    && matches!(id, ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest)
                {
                    continue;
                }
                let path = &writer.destinations[&id];
                writer.check_parent(path.parent().unwrap(), true).unwrap();
                crate::test_support::write_from_child(
                    path,
                    previous(id),
                    if id == ReleaseFile::RuntimeBinary {
                        0o755
                    } else {
                        0o600
                    },
                );
            }
        }

        fn assert_previous(&self, writer: &InstallTransaction, absent_metadata: bool) {
            for id in ReleaseFile::ALL {
                let path = &writer.destinations[&id];
                if absent_metadata
                    && matches!(id, ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest)
                {
                    assert!(!path.exists());
                } else {
                    assert_eq!(fs::read(path).unwrap(), previous(id));
                }
            }
            let output = started_version(&writer.binary);
            assert!(output.status.success());
            assert_eq!(output.stdout, b"elastos 0.7.0\n");
            assert_eq!(
                fs::read(self.data.join("owner-data")).unwrap(),
                b"data written by owner"
            );
        }

        fn commit_before_cleanup(&self, writer: &InstallTransaction) {
            writer.prepare(&candidate()).unwrap();
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            for entry in &journal.entries {
                fs::rename(
                    writer.scratch(entry.id, STAGE),
                    &writer.destinations[&entry.id],
                )
                .unwrap();
            }
            journal.phase = Phase::Committed;
            writer.write_journal(&journal).unwrap();
        }

        fn snapshot(&self) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
            fn collect(path: &Path, out: &mut BTreeMap<PathBuf, (u32, Option<Vec<u8>>)>) {
                let metadata = fs::symlink_metadata(path).unwrap();
                let bytes = metadata.is_file().then(|| fs::read(path).unwrap());
                out.insert(path.to_path_buf(), (metadata.mode(), bytes));
                if metadata.is_dir() {
                    for entry in fs::read_dir(path).unwrap() {
                        collect(&entry.unwrap().path(), out);
                    }
                }
            }
            let mut snapshot = BTreeMap::new();
            collect(self._root.path(), &mut snapshot);
            snapshot
        }
    }

    fn candidate() -> [(ReleaseFile, &'static [u8]); 5] {
        ReleaseFile::ALL.map(|id| (id, candidate_bytes(id)))
    }

    fn candidate_bytes(id: ReleaseFile) -> &'static [u8] {
        if id == ReleaseFile::Sources {
            br#"{"schema":"elastos.trusted-sources/v1","sources":[{"name":"fixture","installed_version":"0.7.1"}]}"#
        } else {
            b"candidate bytes"
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn claimed_host_start_checks_copy_digest_and_installed_state() {
        fn image(sha256: String, held: bool) -> RunningImage {
            RunningImage {
                sha256,
                #[cfg(target_os = "linux")]
                sealed: held,
                #[cfg(target_os = "macos")]
                private_copy: held,
            }
        }

        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        fixture.commit_before_cleanup(&writer);
        fs::write(
            fixture.data.join("sources.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.trusted-sources/v1",
                "sources": [{"name": "fixture", "install_path": fixture.binary}],
            }))
            .unwrap(),
        )
        .unwrap();
        let mut journal = writer.read_journal().unwrap().unwrap();
        let generation = "1".repeat(32);
        journal.schema = "elastos.install-transaction/v4".into();
        journal.restart = Some(RestartRecord {
            plan: RestartPlan {
                request_id: "0".repeat(32),
                controller_sha256: "0".repeat(64),
                launch_plan_sha256: "0".repeat(64),
                support_sha256: "0".repeat(64),
                support_paths: BTreeSet::new(),
                previous_version: "0.7.0".into(),
                candidate_version: "0.7.1".into(),
                previous_binary_sha256: sha256(&previous(ReleaseFile::RuntimeBinary)),
            },
            phase: RestartPhase::CandidateStartClaimed,
            generation: generation.clone(),
            pid: None,
            process_start: None,
            boot: None,
        });
        writer.write_journal(&journal).unwrap();

        let copy = fixture._root.path().join("runtime-copy");
        let check = |read_image| {
            claimed_host_start(&fixture.data, &copy, Some(&generation), 123, read_image)
        };
        let legacy_error = check(None).unwrap_err();
        assert!(legacy_error
            .to_string()
            .contains("differs from the installation"));
        let matching: ReadRunningImage = || {
            Ok(image(
                sha256(candidate_bytes(ReleaseFile::RuntimeBinary)),
                true,
            ))
        };
        assert!(check(Some(matching)).unwrap());
        let wrong_unsealed: ReadRunningImage = || Ok(image(sha256(b"wrong bytes"), false));
        assert!(check(Some(wrong_unsealed))
            .unwrap_err()
            .to_string()
            .contains("differs from the installation"));
        let wrong_held: ReadRunningImage = || Ok(image(sha256(b"wrong bytes"), true));
        assert!(check(Some(wrong_held))
            .unwrap_err()
            .to_string()
            .contains("changed before startup"));

        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&fixture.binary, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(check(Some(matching))
            .unwrap_err()
            .to_string()
            .contains("changed before startup"));
    }

    #[test]
    fn cli_activation_admits_only_its_migration_before_release_commit() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        let activation = writer.activate_artifacts_for_support().unwrap();

        // Use the actual installed path, unlike a test runner outside this installation.
        let error = authorize_host_start_with_generation(
            writer.data_dir(),
            writer.binary_path(),
            None,
            std::process::id(),
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("interrupted command-line update"));
        assert!(InstallationGuard::acquire(writer.binary.parent().unwrap()).is_err());

        let host =
            crate::host_lock::acquire_principal_root_update_lock(writer.data_dir(), &activation)
                .unwrap();
        assert_eq!(
            crate::host_lock::active_host_process(writer.data_dir())
                .unwrap()
                .unwrap()
                .role,
            "principal-root-upgrade"
        );
        assert!(crate::host_lock::acquire_principal_root_update_lock(
            writer.data_dir(),
            &activation,
        )
        .is_err());
        drop(host);

        let receipt = crate::api::auth_gateway::migrate_configured_principal_roots_for_update(
            writer.data_dir(),
            &writer.data_dir.join("backups/update-migration"),
            &activation,
        )
        .unwrap();
        assert_eq!(receipt.status, "already_ready");
        activation
            .authorize_principal_root_migration(writer.data_dir())
            .unwrap();
        writer
            .commit_checked(|| {
                assert!(activation
                    .authorize_principal_root_migration(writer.data_dir())
                    .is_err());
                Ok(())
            })
            .unwrap();
        assert!(activation
            .authorize_principal_root_migration(writer.data_dir())
            .is_err());
        authorize_host_start_with_generation(
            writer.data_dir(),
            writer.binary_path(),
            None,
            std::process::id(),
        )
        .unwrap();
    }

    #[test]
    fn cli_migration_refuses_changed_or_missing_activation_files_without_writes() {
        for id in ReleaseFile::ALL {
            for directory in [None, Some(STAGE), Some(ROLLBACK)] {
                if directory == Some(STAGE)
                    && matches!(id, ReleaseFile::RuntimeBinary | ReleaseFile::Components)
                {
                    continue;
                }
                for change in ["bytes", "mode", "missing"] {
                    let fixture = Fixture::new();
                    let writer = fixture.writer();
                    fixture.old_files(&writer, false);
                    writer.prepare(&candidate()).unwrap();
                    let activation = writer.activate_artifacts_for_support().unwrap();
                    let path = match directory {
                        Some(directory) => writer.scratch(id, directory),
                        None => writer.destinations[&id].clone(),
                    };
                    match change {
                        "bytes" => fs::write(&path, b"foreign bytes").unwrap(),
                        "mode" => {
                            fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap()
                        }
                        "missing" => fs::remove_file(&path).unwrap(),
                        _ => unreachable!(),
                    }
                    let before = fixture.snapshot();
                    assert!(
                        crate::host_lock::acquire_principal_root_update_lock(
                            writer.data_dir(),
                            &activation,
                        )
                        .is_err(),
                        "{id:?} {directory:?} {change}"
                    );
                    assert_eq!(fixture.snapshot(), before);
                }
            }
        }
    }

    #[test]
    fn cli_migration_refuses_foreign_identity_phase_and_custody_without_writes() {
        for change in [
            "staging",
            "prepared",
            "committed",
            "recovering",
            "schema",
            "transaction",
            "journal-home",
            "binary-name",
            "migration-home",
            "lock",
            "early-source",
            "retained-binary-stage",
            "foreign-scratch",
            "missing-journal",
            "rebound-stage",
            "rebound-prefix",
        ] {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            writer.prepare(&candidate()).unwrap();
            let activation = writer.activate_artifacts_for_support().unwrap();
            let mut journal = writer.read_journal().unwrap().unwrap();
            let mut data_dir = writer.data_dir.clone();
            match change {
                "staging" => journal.phase = Phase::Staging,
                "prepared" => journal.phase = Phase::Prepared,
                "committed" => journal.phase = Phase::Committed,
                "recovering" => journal.phase = Phase::Recovering,
                "schema" => journal.schema = "elastos.install-transaction/v1".into(),
                "transaction" => journal.transaction_id = "f".repeat(32),
                "journal-home" => journal.data_dir = writer.data_dir.join("foreign"),
                "binary-name" => journal.binary_basename = "foreign-runtime".into(),
                "migration-home" => {
                    data_dir = writer.data_dir.join("foreign");
                    fs::create_dir(&data_dir).unwrap();
                }
                "lock" => {
                    let lock = writer.binary.parent().unwrap().join(INSTALL_LOCK);
                    fs::remove_file(&lock).unwrap();
                    write_new(&lock, b"replaced lock", 0o600).unwrap();
                }
                "early-source" => fs::rename(
                    writer.scratch(ReleaseFile::Sources, STAGE),
                    &writer.destinations[&ReleaseFile::Sources],
                )
                .unwrap(),
                "retained-binary-stage" => write_new(
                    &writer.scratch(ReleaseFile::RuntimeBinary, STAGE),
                    b"candidate bytes",
                    0o755,
                )
                .unwrap(),
                "foreign-scratch" => write_new(
                    &writer.binary.parent().unwrap().join(STAGE).join("foreign"),
                    b"owner file",
                    0o600,
                )
                .unwrap(),
                "missing-journal" => fs::remove_file(writer.journal_path()).unwrap(),
                "rebound-stage" | "rebound-prefix" => {
                    let id = if change == "rebound-stage" {
                        ReleaseFile::Sources
                    } else {
                        ReleaseFile::RuntimeBinary
                    };
                    let entry = journal
                        .entries
                        .iter_mut()
                        .find(|entry| entry.id == id)
                        .unwrap();
                    entry.staged_sha256 = sha256(b"foreign admitted bytes");
                    let path = if change == "rebound-stage" {
                        writer.scratch(id, STAGE)
                    } else {
                        writer.destinations[&id].clone()
                    };
                    fs::write(path, b"foreign admitted bytes").unwrap();
                }
                _ => unreachable!(),
            }
            if change != "missing-journal" {
                writer.write_journal(&journal).unwrap();
            }
            let before = fixture.snapshot();
            assert!(
                crate::host_lock::acquire_principal_root_update_lock(&data_dir, &activation)
                    .is_err(),
                "{change}"
            );
            assert_eq!(fixture.snapshot(), before);
        }
    }

    #[test]
    fn installation_guard_and_transaction_share_ownership_until_drop() {
        let fixture = Fixture::new();
        let parent = fixture.binary.parent().unwrap();
        let guard = InstallationGuard::acquire(parent).unwrap();
        assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
        drop(guard);
        let writer = fixture.writer();
        assert!(InstallationGuard::acquire(parent).is_err());
        drop(writer);
        let guard = InstallationGuard::acquire(parent).unwrap();
        let inode = fs::metadata(parent.join(INSTALL_LOCK)).unwrap().ino();
        drop(guard);
        assert_eq!(
            fs::metadata(parent.join(INSTALL_LOCK)).unwrap().ino(),
            inode
        );
        let _writer = fixture.writer();
    }

    #[test]
    fn installation_guard_releases_ownership_with_a_retained_descriptor() {
        use std::os::fd::AsRawFd;

        let fixture = Fixture::new();
        let parent = fs::canonicalize(fixture.binary.parent().unwrap()).unwrap();
        let guard = InstallationGuard::acquire(&parent).unwrap();
        let retained = guard._lock.try_clone().unwrap();
        let inode = retained.metadata().unwrap().ino();
        let flags = unsafe { libc::fcntl(retained.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0);
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
        assert!(InstallationGuard::acquire(&parent).is_err());
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(parent.join(INSTALL_LOCK))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(contender.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            -1,
        );
        assert!(matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
        ));

        drop(guard);
        let next_guard = InstallationGuard::acquire(&parent).unwrap();
        assert_eq!(retained.metadata().unwrap().ino(), inode);
        assert_eq!(
            fs::metadata(parent.join(INSTALL_LOCK)).unwrap().ino(),
            inode
        );
        assert!(InstallationGuard::acquire(&parent).is_err());
        drop(retained);
        assert!(InstallationGuard::acquire(&parent).is_err());
        drop(next_guard);
        let _guard = InstallationGuard::acquire(&parent).unwrap();
    }

    #[test]
    fn installation_guard_uses_resolved_aliases_and_keeps_distinct_parents_independent() {
        let fixture = Fixture::new();
        let parent = fs::canonicalize(fixture.binary.parent().unwrap()).unwrap();
        let alias = fixture._root.path().join("bin-alias");
        symlink(&parent, &alias).unwrap();
        let other = parent.with_file_name("other-bin");
        fs::create_dir(&other).unwrap();
        let resolved = fs::canonicalize(&alias).unwrap();
        assert!(InstallationGuard::acquire(&alias).is_err());
        let guard = InstallationGuard::acquire(&resolved).unwrap();
        assert!(InstallationGuard::acquire(&parent.join(".")).is_err());
        assert!(InstallTransaction::acquire(&fixture.data, &alias.join("elastos")).is_err());
        let _other_guard = InstallationGuard::acquire(&other).unwrap();
        drop(guard);
        let _writer = fixture.writer();
    }

    #[test]
    fn installation_guard_refuses_a_replaced_resolved_parent() {
        fn snapshot(parent: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
            fs::read_dir(parent)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .chain(std::iter::once(parent.to_path_buf()))
                .map(|path| {
                    let metadata = fs::symlink_metadata(&path).unwrap();
                    let bytes = metadata.is_file().then(|| fs::read(&path).unwrap());
                    (path, (metadata.mode(), bytes))
                })
                .collect()
        }

        let fixture = Fixture::new();
        let parent = fs::canonicalize(fixture.binary.parent().unwrap()).unwrap();
        let moved = parent.with_file_name("moved-bin");
        let other = parent.with_file_name("other-bin");
        fs::create_dir(&other).unwrap();
        write_new(&parent.join("elastos"), b"original binary", 0o755).unwrap();
        write_new(&parent.join("owner-data"), b"original owner data", 0o600).unwrap();
        write_new(&other.join("elastos"), b"other binary", 0o750).unwrap();
        write_new(&other.join("owner-data"), b"other owner data", 0o640).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&parent, &moved).unwrap();
        symlink(&other, &parent).unwrap();
        let moved_before = snapshot(&moved);
        let other_before = snapshot(&other);

        assert!(InstallationGuard::acquire(&parent).is_err());

        assert_eq!(snapshot(&moved), moved_before);
        assert_eq!(snapshot(&other), other_before);
        assert!(!moved.join(INSTALL_LOCK).exists());
        assert!(!other.join(INSTALL_LOCK).exists());
    }

    #[test]
    fn installation_guard_requires_its_resolved_parent_for_binary_admission() {
        let fixture = Fixture::new();
        let parent = fs::canonicalize(fixture.binary.parent().unwrap()).unwrap();
        let alias = parent.with_file_name("bin-alias");
        let other = parent.with_file_name("other-bin");
        fs::create_dir(&other).unwrap();
        symlink(&parent, &alias).unwrap();
        let guard = InstallationGuard::acquire(&parent).unwrap();
        guard.require_binary(&parent.join("elastos")).unwrap();
        assert!(guard.require_binary(&alias.join("elastos")).is_err());
        assert!(guard.require_binary(&other.join("elastos")).is_err());
        fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();
        guard.require_binary(&parent.join("elastos")).unwrap();
        assert!(guard.require_binary(&alias.join("elastos")).is_err());

        let moved = parent.with_file_name("moved-bin");
        fs::rename(&parent, &moved).unwrap();
        symlink(&other, &parent).unwrap();
        assert!(guard.require_binary(&parent.join("elastos")).is_err());
        assert!(moved.join(INSTALL_LOCK).is_file());
        assert!(!other.join(INSTALL_LOCK).exists());
    }

    #[test]
    fn transaction_keeps_resolved_binary_parent_after_alias_retarget() {
        let fixture = Fixture::new();
        let parent = fs::canonicalize(fixture.binary.parent().unwrap()).unwrap();
        let alias = fixture._root.path().join("bin-alias");
        let other = parent.with_file_name("other-bin");
        fs::create_dir(&other).unwrap();
        symlink(&parent, &alias).unwrap();
        let writer = InstallTransaction::acquire(&fixture.data, &alias.join("elastos")).unwrap();
        fixture.old_files(&writer, false);
        write_new(&other.join("elastos"), b"other binary", 0o755).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();

        assert_eq!(writer.binary_path(), parent.join("elastos"));
        assert_eq!(
            writer.destinations[&ReleaseFile::RuntimeBinary],
            parent.join("elastos")
        );
        assert_eq!(writer.journal_path(), parent.join(JOURNAL));
        assert_eq!(
            writer.staged_binary(),
            parent.join(STAGE).join("runtime_binary")
        );
        assert!(InstallationGuard::acquire(&parent).is_err());
        let resolved_other = fs::canonicalize(&alias).unwrap();
        let _other_guard = InstallationGuard::acquire(&resolved_other).unwrap();
        writer.prepare(&candidate()).unwrap();
        writer.commit().unwrap();
        assert_eq!(
            fs::read(parent.join("elastos")).unwrap(),
            b"candidate bytes"
        );
        assert_eq!(fs::read(other.join("elastos")).unwrap(), b"other binary");
    }

    #[test]
    fn transaction_checks_binary_before_acquiring_installation_lock() {
        let fixture = Fixture::new();
        let parent = fixture.binary.parent().unwrap();
        assert!(InstallTransaction::acquire(&fixture.data, &parent.join(INSTALL_LOCK)).is_err());
        assert!(!parent.join(INSTALL_LOCK).exists());
        write_new(&fixture.binary, b"unsafe binary", 0o777).unwrap();
        assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
        assert!(!parent.join(INSTALL_LOCK).exists());
        assert_eq!(fs::read(&fixture.binary).unwrap(), b"unsafe binary");
        assert_eq!(fs::metadata(&fixture.binary).unwrap().mode() & 0o777, 0o777);
    }

    #[test]
    fn installation_guard_preserves_journal_scratch_and_release_files() {
        fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Option<Vec<u8>>)> {
            let mut entries = BTreeMap::new();
            for entry in fs::read_dir(root).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap() == INSTALL_LOCK {
                    continue;
                }
                let metadata = fs::symlink_metadata(&path).unwrap();
                let bytes = metadata.is_file().then(|| fs::read(&path).unwrap());
                entries.insert(path.clone(), (metadata.mode(), bytes));
                if metadata.is_dir() {
                    entries.extend(snapshot(&path));
                }
            }
            entries
        }

        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        let parent = fixture.binary.parent().unwrap();
        drop(writer);
        fs::remove_file(parent.join(INSTALL_LOCK)).unwrap();
        let before = snapshot(fixture._root.path());
        let guard = InstallationGuard::acquire(parent).unwrap();
        assert_eq!(snapshot(fixture._root.path()), before);
        let lock = parent.join(INSTALL_LOCK);
        assert!(fs::read(&lock).unwrap().is_empty());
        assert_eq!(fs::metadata(&lock).unwrap().mode() & 0o777, 0o600);
        drop(guard);
        assert_eq!(snapshot(fixture._root.path()), before);
        assert!(lock.exists());
    }

    // A child uses the raw flock interface, independently of InstallationGuard.
    // Only the parent test selects this helper and supplies its isolated inputs.
    #[test]
    #[ignore]
    fn installation_guard_raw_flock_child() {
        use std::os::fd::AsRawFd;

        let parent = std::env::var_os("ELASTOS_INSTALL_LOCK_TEST_PARENT").unwrap();
        let action = std::env::var("ELASTOS_INSTALL_LOCK_TEST_ACTION").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(Path::new(&parent).join(INSTALL_LOCK))
            .unwrap();
        let result = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if action == "busy" {
            assert_eq!(result, -1);
            let error = std::io::Error::last_os_error();
            assert!(
                matches!(error.raw_os_error(), Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN)
            );
            println!("\ninstallation-raw-lock:busy");
        } else {
            assert_eq!(action, "free");
            assert_eq!(result, 0);
            println!("\ninstallation-raw-lock:acquired");
        }
    }

    #[test]
    fn installation_guard_interoperates_with_raw_flock_in_another_process() {
        use std::process::Command;

        let fixture = Fixture::new();
        let parent = fixture.binary.parent().unwrap();
        let test = format!(
            "{}::installation_guard_raw_flock_child",
            module_path!().split_once("::").unwrap().1
        );
        let child_command = |action: &str| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .env_clear()
                .env("ELASTOS_INSTALL_LOCK_TEST_PARENT", parent)
                .env("ELASTOS_INSTALL_LOCK_TEST_ACTION", action)
                .args(["--exact", &test, "--ignored", "--nocapture"]);
            command
        };
        let guard = InstallationGuard::acquire(parent).unwrap();
        let output = child_command("busy").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .any(|line| line == "installation-raw-lock:busy"));
        drop(guard);

        let output = child_command("free").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .any(|line| line == "installation-raw-lock:acquired"));
        let _guard = InstallationGuard::acquire(parent).unwrap();
    }

    /// The reader cannot repair this alone, so the sentence names whom to ask.
    #[test]
    fn an_unreadable_update_record_names_where_to_ask() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(JOURNAL), b"not a journal").unwrap();
        let said = recovery_instruction(&dir.path().join("elastos")).unwrap();
        assert!(said.contains("Keep all recovery files"), "{said}");
        assert!(
            said.ends_with(concat!("ask for help at ", help_address!(), ".")),
            "{said}"
        );
    }

    #[test]
    fn installation_guard_refuses_unsafe_locks_and_preserves_their_state() {
        for mutation in [
            "hardlink",
            "directory",
            "0640",
            "0601",
            "0660",
            "4600",
            "2600",
        ] {
            let fixture = Fixture::new();
            let lock = fixture.binary.parent().unwrap().join(INSTALL_LOCK);
            let protected = fixture.data.join("owner-data");
            match mutation {
                "hardlink" => {
                    fs::set_permissions(&protected, fs::Permissions::from_mode(0o600)).unwrap();
                    fs::hard_link(&protected, &lock).unwrap();
                }
                "directory" => fs::create_dir(&lock).unwrap(),
                mode => {
                    fs::write(&lock, b"preserve lock bytes").unwrap();
                    fs::set_permissions(
                        &lock,
                        fs::Permissions::from_mode(u32::from_str_radix(mode, 8).unwrap()),
                    )
                    .unwrap();
                }
            }
            let before = fs::symlink_metadata(&lock).unwrap();
            assert!(
                InstallationGuard::acquire(fixture.binary.parent().unwrap()).is_err(),
                "{mutation}"
            );
            assert!(
                InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err(),
                "{mutation}"
            );
            let after = fs::symlink_metadata(&lock).unwrap();
            assert_eq!(
                (after.ino(), after.mode(), after.nlink()),
                (before.ino(), before.mode(), before.nlink())
            );
            if after.is_file() {
                assert_eq!(
                    fs::read(&lock).unwrap(),
                    if mutation == "hardlink" {
                        b"data written by owner".as_slice()
                    } else {
                        b"preserve lock bytes".as_slice()
                    }
                );
            }
            assert_eq!(fs::read(protected).unwrap(), b"data written by owner");
        }
    }

    #[test]
    fn installation_guard_refuses_unsafe_missing_and_relative_parents() {
        let fixture = Fixture::new();
        let parent = fixture.binary.parent().unwrap();
        let missing = parent.join("missing");
        assert!(InstallationGuard::acquire(&missing).is_err());
        assert!(!missing.exists());
        assert!(InstallationGuard::acquire(Path::new(".")).is_err());
        let file = fixture.data.join("owner-data");
        assert!(InstallationGuard::acquire(&file).is_err());
        for mode in [0o707, 0o1777] {
            fs::set_permissions(parent, fs::Permissions::from_mode(mode)).unwrap();
            assert!(InstallationGuard::acquire(parent).is_err());
            assert!(!parent.join(INSTALL_LOCK).exists());
            assert_eq!(fs::metadata(parent).unwrap().mode() & 0o1777, mode);
        }
        assert_eq!(fs::read(file).unwrap(), b"data written by owner");
    }

    #[test]
    fn unsafe_directory_refusal_prints_a_working_repair_command() {
        let fixture = Fixture::new();
        let dir = fixture._root.path().join("it's a \"bin\" $dir");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        let error = InstallationGuard::acquire(&dir).err().unwrap().to_string();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o777);
        let command = error.split_once("fix with: ").expect(&error).1;
        let status = std::process::Command::new("sh")
            .args(["-c", command])
            .status()
            .unwrap();
        assert!(status.success(), "{command}");
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o775);
        assert!(InstallationGuard::acquire(&dir).is_ok());
    }

    #[test]
    fn folder_owned_by_someone_else_is_refused_without_change_advice() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let error = check_installation_root(Path::new("/usr/bin"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("is not owned by you. Choose a location you own"),
            "{error}"
        );
        for advice in ["sudo", "chown", "chmod"] {
            assert!(!error.contains(advice), "{error}");
        }
        assert!(InstallationGuard::acquire(Path::new("/usr/bin")).is_err());
    }

    #[test]
    fn transaction_accepts_owned_group_writable_data_and_bin_without_changing_modes() {
        let fixture = Fixture::new();
        let bin = fixture.binary.parent().unwrap();
        fs::set_permissions(&fixture.data, fs::Permissions::from_mode(0o770)).unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o770)).unwrap();
        let writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        writer.commit().unwrap();
        assert_eq!(fs::metadata(&fixture.data).unwrap().mode() & 0o777, 0o770);
        assert_eq!(fs::metadata(bin).unwrap().mode() & 0o777, 0o770);
        assert_eq!(
            fs::read(fixture.data.join("owner-data")).unwrap(),
            b"data written by owner"
        );
        for (id, path) in &writer.destinations {
            assert_eq!(fs::read(path).unwrap(), candidate_bytes(*id));
        }
        assert!(InstallationGuard::acquire(bin).is_err());
        drop(writer);
        assert!(InstallationGuard::acquire(bin).is_ok());
    }

    #[test]
    fn group_writable_roots_keep_descendant_and_private_stage_checks_strict() {
        let fixture = Fixture::new();
        fs::set_permissions(&fixture.data, fs::Permissions::from_mode(0o770)).unwrap();
        fs::set_permissions(
            fixture.binary.parent().unwrap(),
            fs::Permissions::from_mode(0o770),
        )
        .unwrap();
        let writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
        let child = fixture.data.join("nonroot-child");
        fs::create_dir(&child).unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(writer.check_parent(&child, false).is_err());
        assert!(check_private_directory(&child).is_err());
        assert_eq!(fs::metadata(&child).unwrap().mode() & 0o777, 0o770);
        fs::set_permissions(&child, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_directory(&child).is_ok());
        assert!(check_private_directory(&child).is_err());
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(check_private_directory(&child).is_ok());
    }

    #[test]
    fn every_late_file_failure_restores_complete_previous_release() {
        for absent in [false, true] {
            for fault in ReleaseFile::ALL {
                let fixture = Fixture::new();
                let writer = fixture.writer();
                fixture.old_files(&writer, absent);
                writer.prepare(&candidate()).unwrap();
                let error = writer
                    .commit_with(
                        |id| {
                            if id == fault {
                                bail!("injected late write failure");
                            }
                            Ok(())
                        },
                        || Ok(()),
                    )
                    .unwrap_err();
                assert!(format!("{error:#}").contains("previous release restored"));
                fixture.assert_previous(&writer, absent);
                writer.require_empty_scratch().unwrap();
                // The corrected retry uses the real paths and leaves one complete candidate.
                writer.prepare(&candidate()).unwrap();
                writer.commit().unwrap();
                for (id, path) in &writer.destinations {
                    assert_eq!(fs::read(path).unwrap(), candidate_bytes(*id));
                }
            }
        }
    }

    #[test]
    fn next_writer_recovers_each_interrupted_activation_prefix() {
        for count in 0..=ReleaseFile::ALL.len() {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, true);
            writer.prepare(&candidate()).unwrap();
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            for entry in journal.entries.iter().take(count) {
                fs::rename(
                    writer.scratch(entry.id, STAGE),
                    &writer.destinations[&entry.id],
                )
                .unwrap();
                sync_directory(writer.destinations[&entry.id].parent().unwrap()).unwrap();
            }
            drop(writer);
            let resumed = fixture.writer();
            resumed.recover().unwrap();
            fixture.assert_previous(&resumed, true);
            resumed.recover().unwrap();
            resumed.require_empty_scratch().unwrap();
        }
    }

    #[test]
    fn final_verification_failure_restores_release_and_preserves_new_owner_data() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        writer
            .commit_checked(|| {
                fs::write(fixture.data.join("owner-data"), b"new owner data").unwrap();
                bail!("candidate verification failed")
            })
            .unwrap_err();
        for id in ReleaseFile::ALL {
            assert_eq!(fs::read(&writer.destinations[&id]).unwrap(), previous(id));
        }
        assert_eq!(
            fs::read(fixture.data.join("owner-data")).unwrap(),
            b"new owner data"
        );
    }

    #[test]
    fn foreign_changes_and_corrupt_rollback_require_reconciliation() {
        for foreign in [false, true] {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            writer.prepare(&candidate()).unwrap();
            let mut journal = writer.read_journal().unwrap().unwrap();
            journal.phase = Phase::Committing;
            writer.write_journal(&journal).unwrap();
            fs::rename(
                writer.scratch(ReleaseFile::RuntimeBinary, STAGE),
                &writer.binary,
            )
            .unwrap();
            if foreign {
                fs::write(&writer.binary, b"foreign operator change").unwrap();
            } else {
                fs::write(
                    writer.scratch(ReleaseFile::RuntimeBinary, ROLLBACK),
                    b"corrupt rollback",
                )
                .unwrap();
            }
            drop(writer);
            let resumed = fixture.writer();
            assert!(resumed.recover().is_err());
            assert!(resumed.journal_path().exists());
            assert_eq!(
                fs::read(&resumed.binary).unwrap(),
                if foreign {
                    b"foreign operator change".as_slice()
                } else {
                    b"candidate bytes".as_slice()
                }
            );
            assert_eq!(
                fs::read(&resumed.destinations[&ReleaseFile::Components]).unwrap(),
                b"previous components"
            );
        }
    }

    #[test]
    fn lock_symlinks_overlap_and_unsafe_parents_refuse_before_release_writes() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
        drop(writer);
        let lock = fixture.binary.parent().unwrap().join(INSTALL_LOCK);
        fs::remove_file(&lock).unwrap();
        let protected = fixture.data.join("owner-data");
        symlink(&protected, &lock).unwrap();
        assert!(InstallationGuard::acquire(fixture.binary.parent().unwrap()).is_err());
        assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
        assert_eq!(fs::read(&protected).unwrap(), b"data written by owner");
        fs::remove_file(lock).unwrap();
        assert!(
            InstallTransaction::acquire(&fixture.data, &fixture.data.join("components.json"))
                .is_err()
        );
        fs::set_permissions(
            fixture.binary.parent().unwrap(),
            fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
    }

    #[test]
    fn malformed_identity_and_foreign_scratch_are_retained() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.data_dir = fixture.data.join("different-home");
        writer.write_journal(&journal).unwrap();
        assert!(writer.recover().is_err());
        fixture.assert_previous(&writer, false);
        journal.data_dir = writer.data_dir.clone();
        writer.write_journal(&journal).unwrap();
        write_new(
            &writer
                .scratch(ReleaseFile::RuntimeBinary, STAGE)
                .parent()
                .unwrap()
                .join("foreign-file"),
            b"preserve",
            0o600,
        )
        .unwrap();
        assert!(writer.recover().is_err());
        assert!(writer.journal_path().exists());
    }

    #[test]
    fn next_writer_recovers_partial_staging_and_prepared_release() {
        for partial_directory in [None, Some(STAGE), Some(ROLLBACK)] {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            writer.prepare(&candidate()).unwrap();
            if let Some(directory) = partial_directory {
                let mut journal = writer.read_journal().unwrap().unwrap();
                journal.phase = Phase::Staging;
                writer.write_journal(&journal).unwrap();
                let partial = writer.partial(ReleaseFile::RuntimeBinary, directory);
                fs::rename(
                    writer.scratch(ReleaseFile::RuntimeBinary, directory),
                    &partial,
                )
                .unwrap();
                fs::write(&partial, b"interrupted partial bytes").unwrap();
            }
            drop(writer);
            let resumed = fixture.writer();
            resumed.recover().unwrap();
            fixture.assert_previous(&resumed, false);
            resumed.require_empty_scratch().unwrap();
        }
    }

    #[test]
    fn next_writer_finishes_interrupted_committed_cleanup() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        fixture.commit_before_cleanup(&writer);
        fs::remove_file(writer.scratch(ReleaseFile::RuntimeBinary, ROLLBACK)).unwrap();
        fs::remove_dir(
            writer
                .scratch(ReleaseFile::RuntimeBinary, STAGE)
                .parent()
                .unwrap(),
        )
        .unwrap();
        drop(writer);
        let resumed = fixture.writer();
        resumed.recover().unwrap();
        for (id, destination) in &resumed.destinations {
            assert_eq!(fs::read(destination).unwrap(), candidate_bytes(*id));
        }
        resumed.require_empty_scratch().unwrap();
    }

    #[test]
    fn committed_cleanup_preserves_later_owner_bytes_and_modes() {
        assert_committed_cleanup_preserves_owner_edits(ReleaseLayout::Consumed);
    }

    #[test]
    fn legacy_committed_cleanup_preserves_publisher_owner_bytes_and_modes() {
        assert_committed_cleanup_preserves_owner_edits(ReleaseLayout::LegacyPublisher);
    }

    fn assert_committed_cleanup_preserves_owner_edits(layout: ReleaseLayout) {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        fixture.commit_before_cleanup(&writer);
        if layout == ReleaseLayout::LegacyPublisher {
            let mut journal = writer.read_journal().unwrap().unwrap();
            let publisher = publisher_release_head_path(&fixture.data)
                .parent()
                .unwrap()
                .to_path_buf();
            writer
                .check_parent(publisher.parent().unwrap(), true)
                .unwrap();
            fs::rename(
                writer.destinations[&ReleaseFile::ReleaseHead]
                    .parent()
                    .unwrap(),
                publisher,
            )
            .unwrap();
            journal.schema = "elastos.install-transaction/v1".into();
            writer.write_journal(&journal).unwrap();
        }
        drop(writer);
        let writer = fixture.writer();
        assert_eq!(writer.layout, layout);
        let independent_metadata = if layout == ReleaseLayout::Consumed {
            [
                publisher_release_head_path(&fixture.data),
                publisher_release_manifest_path(&fixture.data),
            ]
        } else {
            [
                installation_release_head_path(&fixture.data),
                installation_release_manifest_path(&fixture.data),
            ]
        };
        for path in &independent_metadata {
            writer.check_parent(path.parent().unwrap(), true).unwrap();
            write_new(path, b"independent signed input", 0o600).unwrap();
        }
        fs::remove_file(writer.scratch(ReleaseFile::RuntimeBinary, ROLLBACK)).unwrap();
        let modes: BTreeMap<_, _> = ReleaseFile::ALL
            .map(|id| {
                let mode = match (id, layout) {
                    (ReleaseFile::RuntimeBinary, _) => 0o750,
                    (
                        ReleaseFile::ReleaseHead | ReleaseFile::ReleaseManifest,
                        ReleaseLayout::Consumed,
                    ) => 0o600,
                    _ => 0o640,
                };
                (id, mode)
            })
            .into_iter()
            .collect();
        for id in ReleaseFile::ALL {
            let destination = &writer.destinations[&id];
            fs::write(destination, format!("later owner {}", id.name())).unwrap();
            fs::set_permissions(destination, fs::Permissions::from_mode(modes[&id])).unwrap();
        }
        drop(writer);
        let resumed = fixture.writer();
        resumed.recover().unwrap();
        resumed.require_empty_scratch().unwrap();
        resumed.recover().unwrap();
        for metadata in [
            publisher_release_head_path(&fixture.data),
            installation_release_head_path(&fixture.data),
        ] {
            for directory in [STAGE, ROLLBACK] {
                assert_eq!(
                    fs::symlink_metadata(metadata.parent().unwrap().join(directory))
                        .unwrap_err()
                        .kind(),
                    std::io::ErrorKind::NotFound,
                );
            }
        }
        assert!(!resumed.journal_path().exists());
        for id in ReleaseFile::ALL {
            let destination = &resumed.destinations[&id];
            assert_eq!(
                fs::read(destination).unwrap(),
                format!("later owner {}", id.name()).as_bytes()
            );
            assert_eq!(
                fs::metadata(destination).unwrap().mode() & 0o777,
                modes[&id]
            );
        }
        for path in independent_metadata {
            assert_eq!(fs::read(&path).unwrap(), b"independent signed input");
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o600);
        }
        assert_eq!(
            fs::read(fixture.data.join("owner-data")).unwrap(),
            b"data written by owner"
        );
    }

    #[test]
    fn committed_cleanup_refuses_nonprivate_consumed_metadata_and_preserves_custody() {
        for (id, mode) in [ReleaseFile::ReleaseHead, ReleaseFile::ReleaseManifest]
            .into_iter()
            .flat_map(|id| [0o640, 0o644].into_iter().map(move |mode| (id, mode)))
        {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            fixture.commit_before_cleanup(&writer);
            let destination = &writer.destinations[&id];
            fs::write(destination, b"preserve later owner input").unwrap();
            fs::set_permissions(destination, fs::Permissions::from_mode(mode)).unwrap();
            let paths: Vec<_> = writer
                .destinations
                .values()
                .cloned()
                .chain(ReleaseFile::ALL.map(|id| writer.scratch(id, ROLLBACK)))
                .chain(std::iter::once(writer.journal_path()))
                .collect();
            let before: Vec<_> = paths
                .iter()
                .map(|path| (fs::read(path).unwrap(), fs::metadata(path).unwrap().mode()))
                .collect();
            let error = writer.recover().unwrap_err();
            assert!(error.to_string().contains("owner-only files"));
            drop(writer);
            assert!(InstallTransaction::acquire(&fixture.data, &fixture.binary).is_err());
            for (path, (bytes, mode)) in paths.iter().zip(before) {
                assert_eq!(fs::read(path).unwrap(), bytes);
                assert_eq!(fs::metadata(path).unwrap().mode(), mode);
            }
            assert_eq!(
                fs::read(fixture.data.join("owner-data")).unwrap(),
                b"data written by owner"
            );
        }
    }

    #[test]
    fn group_writable_release_file_names_a_working_fix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("component's list.json");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
        let error = check_file(&File::open(&path).unwrap(), &path, false)
            .unwrap_err()
            .to_string();
        let command = format!("chmod go-w {}", shell_quote_path(&path));
        assert!(error.contains(&format!("fix with: {command}")), "{error}");
        assert!(std::process::Command::new("sh")
            .args(["-c", &command])
            .status()
            .unwrap()
            .success());
        check_file(&File::open(&path).unwrap(), &path, false).unwrap();
    }

    #[test]
    fn committed_cleanup_refuses_unsafe_live_changes_after_lock_acquisition() {
        for (id, mutation) in ReleaseFile::ALL.into_iter().flat_map(|id| {
            ["symlink", "hardlink", "writable", "missing"]
                .into_iter()
                .map(move |mutation| (id, mutation))
        }) {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            fixture.commit_before_cleanup(&writer);
            let destination = &writer.destinations[&id];
            let owner_data = fixture.data.join("owner-data");
            match mutation {
                "symlink" => {
                    fs::remove_file(destination).unwrap();
                    symlink(&owner_data, destination).unwrap();
                }
                "hardlink" => {
                    fs::remove_file(destination).unwrap();
                    fs::hard_link(&owner_data, destination).unwrap();
                }
                "missing" => fs::remove_file(destination).unwrap(),
                _ => fs::set_permissions(destination, fs::Permissions::from_mode(0o666)).unwrap(),
            }
            assert!(writer.recover().is_err(), "{}: {mutation}", id.name());
            assert!(writer.journal_path().exists());
            for id in ReleaseFile::ALL {
                assert!(writer.scratch(id, ROLLBACK).exists());
            }
            assert_eq!(fs::read(owner_data).unwrap(), b"data written by owner");
        }
    }

    #[test]
    fn committed_cleanup_retains_changed_scratch_and_later_owner_data() {
        for mutation in ["corrupt", "foreign"] {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            fixture.commit_before_cleanup(&writer);
            let destination = &writer.destinations[&ReleaseFile::Sources];
            fs::write(destination, b"later owner sources").unwrap();
            let changed_scratch = if mutation == "corrupt" {
                writer.scratch(ReleaseFile::Sources, ROLLBACK)
            } else {
                writer
                    .scratch(ReleaseFile::Sources, ROLLBACK)
                    .with_file_name("foreign")
            };
            fs::write(&changed_scratch, b"preserve changed scratch").unwrap();
            assert!(writer.recover().is_err(), "{mutation}");
            assert!(writer.journal_path().exists());
            for id in ReleaseFile::ALL {
                assert!(writer.scratch(id, ROLLBACK).exists());
            }
            assert_eq!(fs::read(destination).unwrap(), b"later owner sources");
            assert_eq!(
                fs::read(changed_scratch).unwrap(),
                b"preserve changed scratch"
            );
        }
    }

    #[test]
    fn next_writer_resumes_interrupted_recovery_prefix() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        writer.prepare(&candidate()).unwrap();
        let mut journal = writer.read_journal().unwrap().unwrap();
        journal.phase = Phase::Committing;
        writer.write_journal(&journal).unwrap();
        for entry in journal.entries.iter().take(3) {
            fs::rename(
                writer.scratch(entry.id, STAGE),
                &writer.destinations[&entry.id],
            )
            .unwrap();
        }
        journal.phase = Phase::Recovering;
        writer.write_journal(&journal).unwrap();
        fs::rename(
            writer.scratch(ReleaseFile::RuntimeBinary, ROLLBACK),
            &writer.binary,
        )
        .unwrap();
        sync_directory(writer.binary.parent().unwrap()).unwrap();
        drop(writer);
        let resumed = fixture.writer();
        resumed.recover().unwrap();
        fixture.assert_previous(&resumed, false);
        resumed.require_empty_scratch().unwrap();
    }

    #[test]
    fn unchanged_live_originals_do_not_authorize_discarding_foreign_finalized_scratch() {
        for directory in [STAGE, ROLLBACK] {
            let fixture = Fixture::new();
            let writer = fixture.writer();
            fixture.old_files(&writer, false);
            writer.prepare(&candidate()).unwrap();
            let scratch = writer.scratch(ReleaseFile::ReleaseManifest, directory);
            fs::write(&scratch, b"foreign scratch changes").unwrap();
            assert!(writer.recover().is_err());
            fixture.assert_previous(&writer, false);
            assert_eq!(fs::read(&scratch).unwrap(), b"foreign scratch changes");
            assert!(writer
                .scratch(ReleaseFile::RuntimeBinary, ROLLBACK)
                .exists());
            assert!(writer.journal_path().exists());
        }
    }

    #[test]
    fn same_binary_bytes_with_changed_mode_restore_previous_executable() {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        fs::set_permissions(&writer.binary, fs::Permissions::from_mode(0o700)).unwrap();
        let old_binary = previous(ReleaseFile::RuntimeBinary);
        let mut next: [(ReleaseFile, &[u8]); 5] = candidate();
        next[0].1 = &old_binary;
        writer.prepare(&next).unwrap();
        writer
            .commit_with(
                |id| {
                    if id == ReleaseFile::RuntimeBinary {
                        bail!("late failure after mode change");
                    }
                    Ok(())
                },
                || Ok(()),
            )
            .unwrap_err();
        fixture.assert_previous(&writer, false);
        assert_eq!(fs::metadata(&writer.binary).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn low_disk_during_staging_preserves_live_install_and_next_update_completes() {
        assert_low_disk_recovers(None);
    }

    #[test]
    fn low_disk_during_backup_copy_preserves_live_install_and_next_update_completes() {
        assert_low_disk_recovers(Some(ROLLBACK));
    }

    #[test]
    fn low_disk_during_chunk_write_preserves_live_install_and_next_update_completes() {
        assert_low_disk_recovers(Some(STAGE));
    }

    fn assert_low_disk_recovers(directory: Option<&str>) {
        let fixture = Fixture::new();
        let writer = fixture.writer();
        fixture.old_files(&writer, false);
        // Both streams need a second chunk, so refusal follows a real partial write.
        let mut old_binary = previous(ReleaseFile::RuntimeBinary);
        old_binary.push(b'#');
        old_binary.resize(64 * 1024 + 17, b'x');
        fs::write(&writer.binary, &old_binary).unwrap();
        let mut new_binary = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n#".to_vec();
        new_binary.resize(64 * 1024 + 17, b'y');
        let mut next = candidate();
        next[0].1 = &new_binary;
        let needed = if directory.is_some() {
            17
        } else {
            // Aggregate admission includes every staged file, backup and journal
            // allowance, and the room for the way back beside the program and the data.
            64 * 1024
                + 2 * spare::SPARE_BYTES as u128
                + next
                    .iter()
                    .map(|(id, bytes)| {
                        bytes.len() as u128
                            + u128::from(fs::metadata(&writer.destinations[id]).unwrap().len())
                    })
                    .sum::<u128>()
        };
        let parent = directory.map_or_else(
            || writer.binary.parent().unwrap().to_path_buf(),
            |directory| {
                writer
                    .scratch(ReleaseFile::RuntimeBinary, directory)
                    .parent()
                    .unwrap()
                    .to_path_buf()
            },
        );
        let partial = writer.partial(ReleaseFile::RuntimeBinary, directory.unwrap_or(STAGE));
        let before = fixture.snapshot();
        LOW_DISK.with(|state| {
            assert!(state.borrow().is_none());
            *state.borrow_mut() = Some(LowDisk {
                parent,
                allowed_checks: usize::from(directory.is_some()),
                available: u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES) + needed - 1,
                partial,
                observed_prefix: None,
            });
        });
        let injection = LowDiskGuard;
        let error = writer.prepare(&next).unwrap_err();
        assert_eq!(
            error.downcast_ref::<elastos_common::NotEnoughFreeSpace>(),
            Some(&elastos_common::NotEnoughFreeSpace { needed }),
            "{error:#}"
        );
        LOW_DISK.with(|state| {
            assert_eq!(
                state.borrow().as_ref().unwrap().observed_prefix,
                directory.map(|_| 64 * 1024),
            );
        });
        assert_eq!(fixture.snapshot(), before);
        drop((injection, writer));

        // A distinct writer acquires the shared lock and runs the update recovery path.
        let resumed = fixture.writer();
        resumed.recover().unwrap();
        resumed.prepare(&next).unwrap();
        resumed.commit_checked(|| Ok(())).unwrap();
        for (id, bytes) in next {
            assert_eq!(fs::read(&resumed.destinations[&id]).unwrap(), bytes);
        }
        let version = started_version(&fixture.binary);
        assert!(version.status.success());
        assert_eq!(version.stdout, b"elastos 0.7.1\n");
        assert_eq!(
            fs::read(fixture.data.join("owner-data")).unwrap(),
            b"data written by owner"
        );
        assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
        resumed.require_empty_scratch().unwrap();
    }

    #[test]
    fn update_and_installer_writes_keep_the_shared_free_space_reserve() {
        let reserve = u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES);
        let needed = 300 * 1024 * 1024;
        // Exactly needed + reserve is admitted; one byte less is refused.
        assert!(require_update_space(1 << 40, needed + reserve, needed).is_ok());
        let refused = require_update_space(1 << 40, needed + reserve - 1, needed).unwrap_err();
        assert_eq!(
            refused.downcast_ref::<elastos_common::NotEnoughFreeSpace>(),
            Some(&elastos_common::NotEnoughFreeSpace { needed })
        );
        // Volume size alone never refuses; a volume reporting no size admits nothing.
        assert!(require_update_space(1 << 50, needed + reserve, needed).is_ok());
        assert!(require_update_space(0, needed + reserve, needed).is_err());
    }
}
