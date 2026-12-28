//! Signed installed Home controller. The controller survives replacement of Runtime.
//! Its private receipt binds the signed controller and the retained launch settings.

#[cfg(unix)]
pub(crate) mod child;
#[cfg(windows)]
#[path = "update_controller/child_windows.rs"]
pub(crate) mod child;

pub fn watch_parent() -> anyhow::Result<()> {
    child::watch_parent()
}

#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
#[cfg(unix)]
use std::io::Read;
use std::io::Write;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
#[cfg(unix)]
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod beside;
pub(crate) use beside::terminal_writer;
pub use beside::{refuse_beside_system_update, update_can_roll_back};

use crate::host_lock::FileLock;
use crate::install_transaction::{InstallTransaction, RestartPhase, RestartPlan, RestartRecord};
use crate::sources::{load_trusted_sources, TrustedSource};

const DIRECTORY: &str = "update-controller";
const RECEIPT: &str = "receipt.json";
const STATUS: &str = "status.json";
const DOWNLOAD_PROGRESS: &str = "download-progress.json";
const REQUEST: &str = "request.json";
const ACTIVE_REQUEST: &str = "active-request.json";
const REFUSED: &str = "refused-releases.json";
const REFUSED_SCHEMA: &str = "elastos.update-controller.refused-releases/v1";
const MAX_REFUSED: usize = 8;
#[cfg(unix)]
const LEASE_ENV: &str = "ELASTOS_UPDATE_CONTROLLER_LEASE";
const HOST_ENV: &str = "ELASTOS_UPDATE_CONTROLLER_HOST";
#[cfg(unix)]
const FILE_MOVE_LOCK: &str = "localhost-file-move.lock";
const MAX_PRIVATE_JSON: u64 = 256 * 1024;
const UPDATE_CARRIER_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
// All starts need the same slow-device allowance. An observed child exit
// starts rollback immediately, without waiting for the startup deadline.
use crate::runtime_control::RUNTIME_READY_TIMEOUT as READY_TIMEOUT;
// This budget covers the original rollback and every later recovery run.
const PREVIOUS_START_ATTEMPTS: usize = 2;
const RECOVERY_ATTEMPTS: &str = "recovery-attempts.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecoveryAttempts {
    request_id: String,
    count: usize,
}
const RUNTIME_LOG: &str = "runtime.log";
const PREVIOUS_RUNTIME_LOG: &str = "runtime.previous.log";
// Each start appends to runtime.log; past this size the next start moves it aside once.
const MAX_RUNTIME_LOG: u64 = 16 * 1024 * 1024;

// Home reads provider and Browser settings from its installed private config files.
// Persist the paths, desktop session, locale, and Runtime bindings needed to restart this Home.
// Wallet's existing API key binding remains in the same owner-only receipt.
#[cfg(unix)]
const LAUNCH_ENVIRONMENT: &[&str] = &[
    "HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "PATH",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XAUTHORITY",
    "BROWSER",
    "WSL_INTEROP",
    "WSL_DISTRO_NAME",
    "COINGECKO_DEMO_API_KEY",
    "ELASTOS_CAPSULE_BIN_DIR",
    "ELASTOS_IPFS_KUBO_PATH",
    "ELASTOS_IPFS_PROVIDER_BIN",
    "ELASTOS_CARRIER_NETWORK",
    "ELASTOS_CARRIER_MDNS",
    "ELASTOS_RELAY_URL",
    "ELASTOS_RELAY_SPKI_SHA256",
    "ELASTOS_HOME_LOCK_IDLE_SECS",
    "ELASTOS_HOME_LAUNCH_TRUSTED_SIGNER_DID",
    "ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR",
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID",
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_SESSION_ID",
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID",
    "ELASTOS_HOME_CLI_AUTH_CONTEXT_GRANT_ID",
    "ELASTOS_HOME_CLI_GATEWAY_API_URL",
    "ELASTOS_BROWSER_MAX_ACTIVE_SESSIONS",
    "ELASTOS_BROWSER_MAX_SESSIONS_PER_PRINCIPAL",
    "ELASTOS_QUIET_RUNTIME_NOTICES",
];

#[cfg(unix)]
fn allowed_launch_key(key: &std::ffi::OsStr) -> bool {
    LAUNCH_ENVIRONMENT
        .iter()
        .any(|allowed| key == std::ffi::OsStr::new(allowed))
}

fn installed_runtime(install_path: &str, current: std::io::Result<PathBuf>) -> Option<PathBuf> {
    let current = fs::canonicalize(current.ok()?).ok()?;
    let installed = fs::canonicalize(install_path).ok()?;
    (installed == current).then_some(current)
}

fn browser_home_runtime(
    data: &Path,
    source: &TrustedSource,
    opened_by_controller: bool,
) -> Result<Option<PathBuf>> {
    let direct = installed_runtime(&source.install_path, std::env::current_exe());
    if direct.is_some() || !opened_by_controller {
        return Ok(direct);
    }
    // The controller can launch a private copy. The installation still owns
    // the journal and lock. Check the claimed generation and signed bytes.
    let running = crate::running_executable::RunningExecutable::current()?;
    if !running.is_held_copy() {
        return Ok(None);
    }
    let (installed, digest) = crate::binaries::signed_runtime_install(data)?
        .context("Controller Home needs a signed Runtime installation")?;
    anyhow::ensure!(
        installed == fs::canonicalize(&source.install_path)? && running.sha256 == digest,
        "Controller Home does not match the signed Runtime installation"
    );
    Ok(Some(installed))
}

/// Until Home accepts an update it can still return to the older version, which
/// opens only the key files it left. Keys move to their wrapped files after
/// that. The guards keep the next update out while they move, and no key moves
/// from the moment an update is queued until it has ended.
///
/// The question is about the release this data belongs to, never about the file
/// that runs now: a person's Home runs from a private copy of its program.
/// `None` means that no release is installed here. Not being able to tell is a
/// refusal.
#[cfg(unix)]
pub(crate) fn accepted_installation(data: &Path) -> Result<Option<AcceptedInstallation>> {
    let installed = || -> Result<Option<PathBuf>> {
        let retained = installed_writer_binary(data)?;
        let Some(binary) = crate::install_transaction::installed_binary(data, retained)? else {
            return Ok(None);
        };
        // The updater names the program the same way.
        let parent = fs::canonicalize(binary.parent().context("no program folder")?)?;
        let binary = parent.join(binary.file_name().context("no program name")?);
        fs::symlink_metadata(&binary)?;
        Ok(Some(binary))
    };
    match installed() {
        Ok(None) => Ok(None),
        Ok(Some(binary)) => {
            let owner = no_queued_update(data)?;
            Ok(
                accepted_binary(&binary)?.map(|installation| AcceptedInstallation {
                    installation,
                    _owner: owner,
                }),
            )
        }
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "the installed program cannot be found");
            anyhow::bail!(UPDATE_UNCHECKED)
        }
    }
}

/// Held while keys move: nobody replaces the release or approves an update.
#[cfg(unix)]
pub(crate) struct AcceptedInstallation {
    pub(crate) installation: crate::install_transaction::InstallationGuard,
    _owner: Option<FileLock>,
}

/// No key moves while an update is queued or running. An approval that is not
/// queued yet holds nothing back: queueing asks about the updater again.
#[cfg(unix)]
fn no_queued_update(data: &Path) -> Result<Option<FileLock>> {
    let unchecked = |error: anyhow::Error| {
        tracing::warn!(error = %format!("{error:#}"), "the owner's update cannot be checked");
        anyhow::anyhow!(UPDATE_UNCHECKED)
    };
    if !path_present(&data.join(DIRECTORY)).map_err(unchecked)? {
        return Ok(None);
    }
    let (_, owner) = owner_action_guard(data).map_err(|error| {
        if error.is::<UpdateInProgress>() {
            anyhow::anyhow!(UPDATE_UNFINISHED)
        } else {
            unchecked(error)
        }
    })?;
    anyhow::ensure!(
        !has_queued_update(data).map_err(unchecked)?,
        UPDATE_UNFINISHED
    );
    Ok(Some(owner))
}

/// The updater beside Home stays the program that Home was started with. One
/// from before 3.0 knows no wrapped keys, so its update cannot succeed.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct UpdaterFromBefore;

#[cfg(unix)]
impl std::fmt::Display for UpdaterFromBefore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Home has a passphrase now, so its updater needs a fresh start. Stop Home and start it again, then select Update.")
    }
}

#[cfg(unix)]
impl std::error::Error for UpdaterFromBefore {}

/// Refuses to give an update to an updater that cannot open a Home with a
/// passphrase, or that does not say what it is.
#[cfg(unix)]
pub(crate) fn require_updater_for_passphrase(data: &Path) -> Result<()> {
    if !crate::wallet_key_custody::passphrase_set(data) {
        return Ok(());
    }
    let knows = || -> Result<bool> {
        let receipt: Receipt = read_private_json(&data.join(DIRECTORY).join(RECEIPT))?;
        anyhow::ensure!(
            receipt.data_dir == fs::canonicalize(data)?,
            "Controller receipt belongs to another Home"
        );
        validate_retained_receipt(&receipt)?;
        let started_with = semver::Version::parse(&receipt.trusted_source.installed_version)?;
        if started_with.major >= 3 {
            return Ok(true);
        }
        // The very program that Home runs knows what Home knows.
        let source = installed_source(data)?;
        let installed =
            crate::installed_release::read_without_migration(data, &receipt.binary, &source)?;
        Ok(installed.binary_sha256 == receipt.controller_sha256)
    };
    match knows() {
        Ok(true) => Ok(()),
        Ok(false) => Err(UpdaterFromBefore.into()),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Home cannot tell which updater runs");
            Err(UpdaterFromBefore.into())
        }
    }
}

#[cfg(unix)]
fn accepted_binary(binary: &Path) -> Result<Option<crate::install_transaction::InstallationGuard>> {
    use crate::install_transaction::{InstallTransaction, InstallationGuard, WriterUnavailable};
    let parent = binary
        .parent()
        .context("installed Runtime parent missing")?;
    let wait = std::time::Duration::from_secs(1);
    let guard = match InstallationGuard::acquire_within(parent, wait) {
        Ok(guard) => guard,
        Err(error) if error.is::<WriterUnavailable>() => anyhow::bail!(UPDATE_UNFINISHED),
        Err(error) => {
            tracing::warn!(%error, "the installation lock cannot be taken");
            anyhow::bail!(UPDATE_UNCHECKED)
        }
    };
    anyhow::ensure!(
        !InstallTransaction::has_pending_recovery(binary),
        UPDATE_UNFINISHED
    );
    Ok(Some(guard))
}

#[cfg(unix)]
pub(crate) const UPDATE_UNFINISHED: &str =
    "Home is finishing an update. Try again in a few minutes.";

#[cfg(unix)]
pub(crate) const UPDATE_UNCHECKED: &str = "Home cannot check whether an update is running, so it moved no key. The ElastOS program must be in the folder where it was installed, your account must own that folder, and not everybody may write to it. Correct that, then try again.";

// The installer owns this marker. The trusted source and the device key may
// both be missing, so neither can determine whether a root is managed.
#[cfg(unix)]
fn managed_install(data: &Path) -> Result<bool> {
    path_present(&data.join("managed-install")).context(
        "Cannot check the managed installation marker. Check the data directory and retry setup.",
    )
}

#[cfg(unix)]
fn require_legacy_home_launch(data: &Path) -> Result<()> {
    if !managed_install(data)? {
        return Ok(());
    }
    // No version has that service yet, so each refusal also names the way back.
    // The installer made the mark as an empty folder and left setup out.
    let mark = crate::install_transaction::shell_quote_path(&data.join("managed-install"));
    let way_back = format!("To open Home without the system service, run: rmdir {mark} && elastos setup && elastos home --browser");
    let setup = format!("Managed Home needs its trusted source. Ask your administrator to restore it and retry setup. {way_back}");
    let sources = load_trusted_sources(data).context(setup.clone())?;
    sources.default_source().context(setup)?;

    // The managed service client is introduced separately. A legacy controller
    // child flag cannot grant access to a managed root.
    bail!("Managed Home requires the ElastOS system service, which this version does not have. Ask your administrator first if someone else manages this computer. {way_back}");
}

/// Standalone Runtime commands use a separate root and identity.
#[cfg(unix)]
pub fn refuse_standalone_on_managed_install(data: &Path) -> Result<()> {
    anyhow::ensure!(
        !managed_install(data)?,
        "This data directory belongs to managed Home. Use a separate data root for standalone serve or gateway."
    );
    Ok(())
}

/// `elastos home --browser` hands a pending Home restart recovery to the retained
/// update controller, which proves the old generation gone before starting Home.
pub fn resume_restart_recovery() -> Result<()> {
    let data = crate::sources::default_data_dir();
    #[cfg(unix)]
    require_legacy_home_launch(&data)?;
    if std::env::var(HOST_ENV).as_deref() == Ok("1") {
        return Ok(());
    }
    // Recovery reads the program's journal, which can be the old place's.
    #[cfg(unix)]
    leave_old_place(&data)?;
    let Some(source) = load_trusted_sources(&data)?.default_source().cloned() else {
        return Ok(());
    };
    let Some(binary) = installed_runtime(&source.install_path, std::env::current_exe()) else {
        return Ok(());
    };
    let data = fs::canonicalize(data)?;
    let Some(handoff) = restart_recovery_handoff(&data, &binary)? else {
        return Ok(());
    };
    eprintln!("Finishing the interrupted Home restart.");
    Err(exec_controller(
        &handoff.controller,
        &handoff.receipt,
        &handoff.lease,
    ))
}

/// A request that a controller took and did not finish. An unreadable folder
/// counts: only the controller may then say what happened to it.
pub fn has_active_request(data: &Path) -> bool {
    path_present(&data.join(DIRECTORY).join(ACTIVE_REQUEST)).unwrap_or(true)
}

/// What to do once the restored Home used up its starts for this update.
pub(crate) fn previous_start_limit(data: &Path, request_id: &str) -> Option<String> {
    let directory = data.join(DIRECTORY);
    let attempts: RecoveryAttempts = read_private_json(&directory.join(RECOVERY_ATTEMPTS)).ok()?;
    (attempts.request_id == request_id && attempts.count >= PREVIOUS_START_ATTEMPTS)
        .then(|| previous_start_limit_message(&directory))
}

fn previous_start_limit_message(directory: &Path) -> String {
    format!(
        "PreviousStartLimitExceeded: The previous Home did not start after {PREVIOUS_START_ATTEMPTS} attempts. Recovery files are kept. Check {} for the start failure. After you fix the failure, remove only the file at \"{}\". Then run `elastos home --browser`.",
        directory.join(RUNTIME_LOG).display(),
        directory.join(RECOVERY_ATTEMPTS).display()
    )
}

struct RecoveryHandoff {
    controller: PathBuf,
    receipt: PathBuf,
    lease: FileLock,
}

fn restart_recovery_handoff(data: &Path, binary: &Path) -> Result<Option<RecoveryHandoff>> {
    let directory = data.join(DIRECTORY);
    if !crate::install_transaction::pending_restart_recovery(data, binary, || {
        Ok(has_active_request(data))
    })? {
        return Ok(None);
    }
    let kept = concat!(
        "Home restart recovery needs its retained update controller. The recovery files are kept. Ask for help at ",
        help_address!(),
        "."
    );
    check_controller_directory(&directory).context(kept)?;
    let lease = acquire_lease(&directory)?;
    let receipt_path = directory.join(RECEIPT);
    let receipt: Receipt = read_private_json(&receipt_path).context(kept)?;
    validate_retained_receipt(&receipt).context(kept)?;
    anyhow::ensure!(
        receipt.data_dir == data && receipt.binary == binary,
        "{kept}"
    );
    Ok(Some(RecoveryHandoff {
        controller: receipt.controller,
        receipt: receipt_path,
        lease,
    }))
}

/// Exec keeps the terminal's foreground process and the same lease description.
/// Returns only on failure.
#[cfg(unix)]
fn exec_controller(controller: &Path, receipt: &Path, lease: &FileLock) -> anyhow::Error {
    let prepared = (|| -> Result<_> {
        let record: Receipt = read_private_json(receipt)?;
        validate_retained_receipt(&record)?;
        anyhow::ensure!(
            record.controller == controller,
            "Controller path differs from receipt"
        );
        crate::setup::verified_executable::VerifiedExecutable::prepare_with_any_room(
            controller,
            &format!("sha256:{}", record.controller_sha256),
        )
    })();
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return error,
    };
    #[cfg(test)]
    CONTROLLER_EXEC_PREPARED_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    let inherited = unsafe { libc::fcntl(lease.as_raw_fd(), libc::F_DUPFD, 3) };
    if inherited < 0 {
        return std::io::Error::last_os_error().into();
    }
    let mut command = std::process::Command::new(prepared.exec_path());
    command
        .args(["__update-controller", "--receipt"])
        .arg(receipt)
        .env(LEASE_ENV, inherited.to_string());
    if let Err(error) = prepared.attach_std(&mut command, false) {
        unsafe {
            libc::close(inherited);
        }
        return error;
    }
    // Successful exec skips destructors and run() adopts the copy's lock.
    // Failed exec drops prepared and removes its private copy.
    // exec returns only on failure; retry a controller copy that was just written.
    let error = crate::install_transaction::retry_text_file_busy(|| Err::<(), _>(command.exec()))
        .unwrap_err();
    unsafe {
        libc::close(inherited);
    }
    error.into()
}

#[cfg(all(test, unix))]
thread_local! {
    static CONTROLLER_EXEC_PREPARED_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    /// How many of the next statuses find a full disk.
    static FULL_DISK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(windows)]
fn exec_controller(_controller: &Path, _receipt: &Path, _lease: &FileLock) -> anyhow::Error {
    unsupported_windows("update controller descriptor handoff")
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchPlan {
    args: Vec<String>,
    environment: Vec<(String, String)>,
    cwd: String,
}

impl LaunchPlan {
    #[cfg(unix)]
    fn capture(no_open: bool) -> Result<Self> {
        Ok(Self::capture_environment(
            std::env::vars_os(),
            std::env::current_dir()?,
            no_open,
        ))
    }

    #[cfg(windows)]
    fn capture(_no_open: bool) -> Result<Self> {
        Err(unsupported_windows("update controller launch plan capture"))
    }

    #[cfg(unix)]
    fn capture_environment(
        environment: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
        cwd: PathBuf,
        no_open: bool,
    ) -> Self {
        let encode = |value: &std::ffi::OsStr| BASE64.encode(value.as_bytes());
        let mut args = vec![
            encode(std::ffi::OsStr::new("home")),
            encode(std::ffi::OsStr::new("--browser")),
        ];
        if no_open {
            args.push(encode(std::ffi::OsStr::new("--no-open")));
        }
        Self {
            args,
            environment: environment
                .into_iter()
                .filter(|(key, _)| allowed_launch_key(key))
                .map(|(key, value)| (encode(&key), encode(&value)))
                .collect(),
            cwd: encode(cwd.as_os_str()),
        }
    }

    #[cfg(unix)]
    fn command(
        &self,
        binary: &Path,
        generation: &str,
        restart: bool,
    ) -> Result<tokio::process::Command> {
        let decode = |value: &str| -> Result<std::ffi::OsString> {
            Ok(std::ffi::OsString::from_vec(BASE64.decode(value)?))
        };
        let mut command = tokio::process::Command::new(binary);
        command
            .env_clear()
            .current_dir(decode(&self.cwd)?)
            .stdin(Stdio::null());
        let no_open_arg = BASE64.encode(b"--no-open");
        let no_open = self.args.contains(&no_open_arg);
        for arg in &self.args {
            if arg != &no_open_arg {
                command.arg(decode(arg)?);
            }
        }
        for (key, value) in &self.environment {
            let key = decode(key)?;
            if allowed_launch_key(&key) {
                command.env(key, decode(value)?);
            }
        }
        command
            .env(HOST_ENV, "1")
            .env("ELASTOS_UPDATE_GENERATION", generation)
            // Older releases can read the unchanged receipt schema and accept
            // home --browser with this controller-owned marker. The retained
            // controller consumes --no-open before previous-release restoration.
            // Invariant: gateway_entry::report_browser_home_ready is its only
            // production reader, solely to suppress the opener and notices.
            // Quiet initial starts set it too; never use it for restart-only work.
            .env(
                "ELASTOS_UPDATE_RESTART",
                if restart || no_open { "1" } else { "0" },
            );
        Ok(command)
    }

    #[cfg(windows)]
    fn command(
        &self,
        _binary: &Path,
        _generation: &str,
        _restart: bool,
    ) -> Result<tokio::process::Command> {
        Err(unsupported_windows("update controller child launch"))
    }

    fn sha256(&self) -> Result<String> {
        Ok(digest(&serde_json::to_vec(self)?))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: String,
    data_dir: PathBuf,
    binary: PathBuf,
    controller: PathBuf,
    controller_sha256: String,
    signed_controller_release: String,
    trusted_source: TrustedSource,
    launch: LaunchPlan,
    launch_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    pub id: String,
    pub source_name: String,
    /// The signed head's channel the owner approved; the source policy admits it.
    pub channel: String,
    pub publisher_did: String,
    pub current_version: String,
    pub new_version: String,
    pub head_cid: String,
    pub release_cid: String,
}

/// The exact signed release a controller refused; retrying it can never succeed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusedRelease {
    pub head_cid: String,
    pub release_cid: String,
}

impl RefusedRelease {
    fn matches(&self, head_cid: &str, release_cid: &str) -> bool {
        head_cid == self.head_cid || release_cid == self.release_cid
    }
}

/// Kept beside status.json so older controllers never see an unknown status field.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefusedReleases {
    schema: String,
    releases: Vec<RefusedRelease>,
}

fn read_refused_releases(directory: &Path) -> Result<Vec<RefusedRelease>> {
    let path = directory.join(REFUSED);
    if !path_present(&path)? {
        return Ok(Vec::new());
    }
    let file: RefusedReleases = read_private_json(&path)?;
    anyhow::ensure!(
        file.schema == REFUSED_SCHEMA && file.releases.len() <= MAX_REFUSED,
        "Refused release record is invalid."
    );
    Ok(file.releases)
}

fn write_refused_releases(directory: &Path, releases: Vec<RefusedRelease>) -> Result<()> {
    write_private(
        &directory.join(REFUSED),
        &RefusedReleases {
            schema: REFUSED_SCHEMA.into(),
            releases,
        },
    )
}

pub(crate) fn record_refused_release(directory: &Path, request: &UpdateRequest) -> Result<()> {
    let refused = RefusedRelease {
        head_cid: request.head_cid.clone(),
        release_cid: request.release_cid.clone(),
    };
    let mut releases = read_refused_releases(directory)?;
    releases.retain(|release| release != &refused);
    releases.push(refused);
    let excess = releases.len().saturating_sub(MAX_REFUSED);
    releases.drain(..excess);
    write_refused_releases(directory, releases)
}

fn forget_refused_release(directory: &Path, request: &UpdateRequest) -> Result<()> {
    let mut releases = read_refused_releases(directory)?;
    let before = releases.len();
    releases.retain(|release| !release.matches(&request.head_cid, &request.release_cid));
    if releases.len() == before {
        return Ok(());
    }
    write_refused_releases(directory, releases)
}

/// Whether this Home's controller refused the exact release named by either CID.
pub fn release_refused(data_dir: &Path, head_cid: &str, release_cid: &str) -> Result<bool> {
    Ok(read_refused_releases(&data_dir.join(DIRECTORY))?
        .iter()
        .any(|release| release.matches(head_cid, release_cid)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateStatus {
    pub id: Option<String>,
    pub phase: String,
    pub current_version: String,
    pub new_version: Option<String>,
    pub message: String,
    pub controller_pid: u32,
    pub controller_start: String,
    pub host_pid: Option<u32>,
    pub generation: String,
    // status.json keeps the legacy wire shape: retained older controllers and
    // restored older Homes both read it with deny_unknown_fields.
    #[serde(default, skip_serializing)]
    pub completed_bytes: u64,
    #[serde(default, skip_serializing)]
    pub total_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdatePhase {
    Ready,
    Staging,
    Downloading,
    Verifying,
    Restarting,
    Updated,
    Restored,
    Failed,
    RecoveryRequired,
    Idle,
    Unknown,
}

impl UpdatePhase {
    fn from_wire(phase: &str) -> Self {
        match phase {
            "ready" => Self::Ready,
            "staging" => Self::Staging,
            "downloading" => Self::Downloading,
            "verifying" => Self::Verifying,
            "restarting" => Self::Restarting,
            "updated" => Self::Updated,
            "restored" => Self::Restored,
            "failed" => Self::Failed,
            "recovery_required" => Self::RecoveryRequired,
            "idle" => Self::Idle,
            _ => Self::Unknown,
        }
    }

    fn retains_owner_result(self) -> bool {
        matches!(
            self,
            Self::Staging
                | Self::Downloading
                | Self::Verifying
                | Self::Restarting
                | Self::Updated
                | Self::Restored
                | Self::Failed
        )
    }

    fn is_finished_result(self) -> bool {
        matches!(self, Self::Updated | Self::Restored | Self::Failed)
    }

    fn allows_update(self) -> bool {
        self == Self::Ready || self.is_finished_result()
    }

    fn is_before_restart(self) -> bool {
        matches!(self, Self::Staging | Self::Downloading | Self::Verifying)
    }

    fn clears_download_progress(self) -> bool {
        self.is_finished_result() || matches!(self, Self::RecoveryRequired | Self::Idle)
    }
}

impl UpdateStatus {
    fn update_phase(&self) -> UpdatePhase {
        UpdatePhase::from_wire(&self.phase)
    }

    pub(crate) fn allows_update(&self) -> bool {
        self.update_phase().allows_update()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct DownloadProgress {
    id: String,
    controller_start: String,
    completed_bytes: u64,
    total_bytes: Option<u64>,
}

/// Exact counters stay in memory across files. The disk record is advisory and
/// follows the UI's one-second polling interval, including file boundaries.
#[derive(Default)]
struct DownloadMeter {
    progress: Option<DownloadProgress>,
    last_write: Option<std::time::Instant>,
    paused: bool,
}

impl DownloadMeter {
    fn flush(&mut self, path: &Path) {
        if self
            .last_write
            .is_some_and(|last| last.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        if let Some(progress) = &self.progress {
            // A full disk or damaged progress record cannot stop an update.
            let _ = write_advisory_progress(path, progress);
            self.last_write = Some(std::time::Instant::now());
        }
    }
}

/// Transport progress is scoped to one controller fetch. Metadata fetches hold
/// the last payload position; their bytes have no signed size in the plan.
async fn track_update_fetch(
    directory: &Path,
    id: &str,
    meter: &Arc<std::sync::Mutex<DownloadMeter>>,
    future: impl std::future::Future<Output = Result<Vec<u8>>>,
) -> Result<Vec<u8>> {
    let path = directory.join(DOWNLOAD_PROGRESS);
    let base = {
        let state = meter.lock().unwrap_or_else(|error| error.into_inner());
        state
            .progress
            .as_ref()
            .filter(|progress| !state.paused && progress.id == id)
            .map(|progress| progress.completed_bytes)
    };
    let Some(base) = base else {
        return future.await;
    };
    let captured = meter.clone();
    let sink: crate::carrier::ReplyProgress = Arc::new(move |read, _declared| {
        // Carrier reports zero at the reply header. Save the next write slot
        // for body bytes, which can advance the displayed count.
        if read == 0 {
            return;
        }
        let mut state = captured.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(progress) = &mut state.progress {
            let next = base.saturating_add(read);
            let next = progress.total_bytes.map_or(next, |total| next.min(total));
            progress.completed_bytes = progress.completed_bytes.max(next);
        }
        state.flush(&path);
    });
    let result = crate::carrier::with_reply_progress(sink.clone(), future).await;
    if let Ok(bytes) = &result {
        sink(bytes.len() as u64, bytes.len() as u64);
    }
    result
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerActionReceipt {
    schema: String,
    effect_id: String,
    request_sha256: String,
    request: UpdateRequest,
    queued: bool,
}

/// The update that the owner approved last. status.json names an update only by its id and
/// version, and a publisher can sign two releases of one version. None: not known.
pub(crate) fn last_approved_update(data_dir: &Path) -> Option<UpdateRequest> {
    let path = data_dir.join(DIRECTORY).join("owner-action.json");
    let receipt: OwnerActionReceipt = read_private_json(&path).ok()?;
    (receipt.schema == "elastos.home-update-owner/v1").then_some(receipt.request)
}

/// Another owner action holds the lock or has a request queued or running.
#[derive(Debug)]
pub(crate) struct UpdateInProgress;

impl std::fmt::Display for UpdateInProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Another Home update is in progress.")
    }
}

impl std::error::Error for UpdateInProgress {}

/// A later approval replaced this one, and nothing is queued or running.
#[derive(Debug)]
pub(crate) struct ApprovalReplaced;

impl std::fmt::Display for ApprovalReplaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Home approval was replaced by a later one.")
    }
}

impl std::error::Error for ApprovalReplaced {}

fn refuse_other_owner_action(directory: &Path) -> Result<()> {
    if path_present(&directory.join(REQUEST))? || path_present(&directory.join(ACTIVE_REQUEST))? {
        return Err(UpdateInProgress.into());
    }
    Err(ApprovalReplaced.into())
}

#[cfg(unix)]
fn owner_action_guard(data_dir: &Path) -> Result<(PathBuf, FileLock)> {
    let data_dir = fs::canonicalize(data_dir)?;
    let directory = controller_directory(&data_dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("owner-action.lock"))?;
    check_private_file(&lock)?;
    let lock = FileLock::try_exclusive(lock).map_err(|error| {
        let held = error.kind() == std::io::ErrorKind::WouldBlock;
        let error = anyhow::Error::new(error);
        if held {
            error.context(UpdateInProgress)
        } else {
            error.context("Home could not lock the owner action.")
        }
    })?;
    Ok((directory, lock))
}

#[cfg(windows)]
fn owner_action_guard(_data_dir: &Path) -> Result<(PathBuf, FileLock)> {
    Err(unsupported_windows("update owner action lock"))
}

fn check_owner_effect(
    directory: &Path,
    receipt: &OwnerActionReceipt,
    request: &UpdateRequest,
    effect_id: &str,
    request_sha256: &str,
) -> Result<()> {
    if receipt.effect_id != effect_id {
        return refuse_other_owner_action(directory);
    }
    anyhow::ensure!(
        receipt.schema == "elastos.home-update-owner/v1"
            && receipt.request_sha256 == request_sha256
            && receipt.request == *request,
        "Home approval intent changed."
    );
    Ok(())
}

/// Called only after the passkey helper verifies the complete approval binding,
/// and before it writes the consumed marker. Thus both first and later actions
/// retain a recoverable intent through cancellation or a crash before queueing.
pub(crate) fn reserve_owner_update(
    data_dir: &Path,
    request: &UpdateRequest,
    effect_id: &str,
    request_sha256: &str,
    recovered: bool,
) -> Result<()> {
    anyhow::ensure!(
        !effect_id.is_empty()
            && effect_id.len() <= 256
            && !effect_id.chars().any(char::is_control)
            && valid_hash(request_sha256),
        "Invalid Home approval effect."
    );
    let (directory, _lock) = owner_action_guard(data_dir)?;
    let path = directory.join("owner-action.json");
    if path_present(&path)? {
        let previous: OwnerActionReceipt = read_private_json(&path)?;
        anyhow::ensure!(
            previous.schema == "elastos.home-update-owner/v1",
            "Unknown Home approval receipt."
        );
        if previous.effect_id == effect_id {
            return check_owner_effect(&directory, &previous, request, effect_id, request_sha256);
        }
        if recovered
            || path_present(&directory.join(REQUEST))?
            || path_present(&directory.join(ACTIVE_REQUEST))?
        {
            return refuse_other_owner_action(&directory);
        }
    } else {
        anyhow::ensure!(!recovered, "Home approval effect has no recovery receipt.");
    }
    write_private(
        &path,
        &OwnerActionReceipt {
            schema: "elastos.home-update-owner/v1".into(),
            effect_id: effect_id.into(),
            request_sha256: request_sha256.into(),
            request: request.clone(),
            queued: false,
        },
    )
}

pub(crate) fn owner_update_is_queued(
    data_dir: &Path,
    request: &UpdateRequest,
    effect_id: &str,
    request_sha256: &str,
) -> Result<bool> {
    let directory = data_dir.join(DIRECTORY);
    let receipt: OwnerActionReceipt = read_private_json(&directory.join("owner-action.json"))?;
    check_owner_effect(&directory, &receipt, request, effect_id, request_sha256)?;
    if receipt.queued {
        return Ok(true);
    }
    // Queue creation and marking its receipt are separate durable writes. The
    // controller may consume the request between them; preserve that exact effect.
    let mut dispatched = false;
    for name in [REQUEST, ACTIVE_REQUEST] {
        let path = directory.join(name);
        if path_present(&path)? {
            let existing: UpdateRequest = read_private_json(&path)?;
            anyhow::ensure!(existing == *request, UpdateInProgress);
            dispatched = true;
        }
    }
    if dispatched {
        return Ok(true);
    }
    if let Some(status) = status(data_dir)? {
        if status.id.as_deref() == Some(request.id.as_str()) {
            anyhow::ensure!(
                status.new_version.as_deref() == Some(request.new_version.as_str())
                    && (status.current_version == request.current_version
                        || status.current_version == request.new_version)
                    && status.update_phase().retains_owner_result(),
                "Retained update result differs from the approved intent."
            );
            return Ok(true);
        }
    }
    Ok(false)
}

/// Queue only the intent reserved before approval consumption; an exact
/// lost-response retry returns the retained result without writing a second request.
pub(crate) fn queue_owner_update(
    data_dir: &Path,
    request: UpdateRequest,
    effect_id: &str,
    request_sha256: &str,
) -> Result<()> {
    let (directory, _lock) = owner_action_guard(data_dir)?;
    let path = directory.join("owner-action.json");
    let mut receipt: OwnerActionReceipt = read_private_json(&path)?;
    check_owner_effect(&directory, &receipt, &request, effect_id, request_sha256)?;
    if receipt.queued {
        return Ok(());
    }
    // Under this lock no passphrase can be set, so the answer holds.
    #[cfg(unix)]
    require_updater_for_passphrase(data_dir)?;
    queue_update(data_dir, request)?;
    receipt.queued = true;
    write_private(&path, &receipt)
}

struct ControllerBootstrap {
    directory: PathBuf,
    lease: FileLock,
    writer: crate::install_transaction::InstallationGuard,
    signed: Vec<u8>,
    expected: String,
}

fn bootstrap_controller(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    directory: impl FnOnce(&Path) -> Result<PathBuf>,
    lease: impl FnOnce(&Path) -> Result<FileLock>,
    writer: impl FnOnce(&Path) -> Result<crate::install_transaction::InstallationGuard>,
) -> Result<ControllerBootstrap> {
    crate::install_transaction::refuse_pending_home_start(data, binary)?;
    crate::installed_release::read_without_migration(data, binary, source)?;
    let result = (|| {
        let writer = writer(
            binary
                .parent()
                .context("installed Runtime parent missing")?,
        )?;
        let directory = directory(data)?;
        let lease = lease(&directory)?;
        crate::install_transaction::refuse_pending_home_start(data, binary)?;
        let installed = admit_home_inputs(data, binary, source, &writer, &directory)?;
        Ok(ControllerBootstrap {
            directory,
            lease,
            writer,
            signed: installed.release,
            expected: installed.binary_sha256,
        })
    })();
    match result {
        Err(error) if controller_space_error(&error) => {
            crate::install_transaction::refuse_pending_home_start(data, binary)?;
            // Keep existing controller or lease refusals ahead of the space error.
            recheck_first_start_controller_lease(data)?;
            Err(error)
        }
        result => result,
    }
}

// Ordinary Home may reuse its exact signed controller when only metadata migration
// lacks space. Updates still require migration through load_or_migrate.
fn admit_home_inputs(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    writer: &crate::install_transaction::InstallationGuard,
    directory: &Path,
) -> Result<crate::installed_release::InstalledRelease> {
    reuse_home_inputs_after_space_refusal(
        data,
        binary,
        source,
        directory,
        crate::installed_release::load_or_migrate(data, binary, source, writer),
    )
}

fn reuse_home_inputs_after_space_refusal(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    directory: &Path,
    result: Result<crate::installed_release::InstalledRelease>,
) -> Result<crate::installed_release::InstalledRelease> {
    match result {
        Err(error) if controller_space_error(&error) => {
            let installed = crate::installed_release::read_without_migration(data, binary, source)?;
            match prepare_controller(directory, binary, &installed.binary_sha256, |_, _| {
                Err(storage_full_error().into())
            }) {
                Ok(()) => Ok(installed),
                Err(check) if controller_space_error(&check) => Err(error),
                Err(check) => Err(check),
            }
        }
        result => result,
    }
}

fn recheck_first_start_controller_lease(data: &Path) -> Result<()> {
    let directory = data.join(DIRECTORY);
    if !path_present(&directory)? {
        return Ok(());
    }
    check_controller_directory(&directory)?;
    let mut lease = None;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if entry.file_name() != "controller.lock" {
            return Ok(());
        }
        // An empty safe lock carries no receipt authority, but an active lease
        // still owns startup even before its first controller copy.
        lease = Some(acquire_lease(&directory)?);
    }
    drop(lease);
    Ok(())
}

/// When `ELASTOS_HOME_LOW_SPACE_FAULT` names this step, the step returns ENOSPC.
/// Any other value leaves the step on its normal path.
///
/// `cargo test` builds this binary with debug assertions, so the real-binary
/// exit test can inject the fault. A release build does not compile the read.
#[cfg(debug_assertions)]
fn injected_home_low_space_fault(step: &str) -> Result<()> {
    if std::env::var("ELASTOS_HOME_LOW_SPACE_FAULT").as_deref() == Ok(step) {
        Err(storage_full_error().into())
    } else {
        Ok(())
    }
}

/// Release builds have no environment fault injection for this step.
#[cfg(not(debug_assertions))]
fn injected_home_low_space_fault(_step: &str) -> Result<()> {
    Ok(())
}

/// Used by the existing Home browser entry. Source Homes keep their current launcher.
pub async fn enter_browser_home(no_open: bool) -> Result<()> {
    let data = crate::sources::default_data_dir();
    #[cfg(unix)]
    require_legacy_home_launch(&data)?;
    // The update controller already owns restart. This process is still the Home
    // it opened, so it repairs the installed release before admission. An updater
    // from before signed archives leaves the provider folders and omits the
    // archives those providers must match. While that updater's journal remains,
    // repair waits; once the journal is gone the same repair runs in this process.
    let opened_by_controller = std::env::var(HOST_ENV).as_deref() == Ok("1");
    let Some(source) = load_trusted_sources(&data)?.default_source().cloned() else {
        return Ok(());
    };
    let Some(binary) = browser_home_runtime(&data, &source, opened_by_controller)? else {
        return Ok(());
    };
    let data = fs::canonicalize(data)?;
    // The updater that opened this process still holds the journal until this
    // Home is ready. Repair cannot take the installation lock before that, and
    // a support write would fail the updater's restart check. Schedule the
    // repair for after the journal is gone, then return so readiness can happen.
    if crate::install_transaction::InstallTransaction::has_pending_recovery(&binary) {
        if opened_by_controller {
            schedule_signed_archive_repair_after_cutover(
                data.clone(),
                binary.clone(),
                source.clone(),
            );
        }
    } else {
        repair_signed_archives_after_cutover(&data, &binary, &source)
            .await
            .or_else(crate::setup::go_on_without_listed_apps)?;
    }
    if opened_by_controller {
        return Ok(());
    }
    enter_browser_home_controller(
        no_open,
        &data,
        &binary,
        &source,
        || {
            bootstrap_controller(
                &data,
                &binary,
                &source,
                |root| {
                    injected_home_low_space_fault("bootstrap")?;
                    controller_directory(root)
                },
                acquire_lease,
                crate::install_transaction::InstallationGuard::acquire,
            )
        },
        |directory, binary, expected| {
            prepare_controller(directory, binary, expected, |path, needed| {
                injected_home_low_space_fault("prepare")?;
                crate::install_transaction::require_controller_update_space(path, needed)
            })
        },
        |path, receipt| {
            injected_home_low_space_fault("receipt")?;
            write_private(path, receipt)
        },
    )
}

fn enter_browser_home_controller(
    no_open: bool,
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    bootstrap: impl FnOnce() -> Result<ControllerBootstrap>,
    prepare: impl FnOnce(&Path, &Path, &str) -> Result<()>,
    write_receipt: impl FnOnce(&Path, &Receipt) -> Result<()>,
) -> Result<()> {
    let ControllerBootstrap {
        directory,
        lease,
        writer,
        signed,
        expected,
    } = bootstrap().map_err(|error| home_start_error(error, no_open))?;
    let controller = directory.join("runtime");
    prepare(&directory, binary, &expected).map_err(|error| home_start_error(error, no_open))?;
    let launch = LaunchPlan::capture(no_open)?;
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: data.to_path_buf(),
        binary: binary.to_path_buf(),
        controller: controller.clone(),
        controller_sha256: expected,
        signed_controller_release: BASE64.encode(signed),
        trusted_source: source.clone(),
        launch_sha256: launch.sha256()?,
        launch,
    };
    let path = directory.join(RECEIPT);
    write_receipt(&path, &receipt).map_err(|error| home_start_error(error, no_open))?;
    drop(writer);
    Err(exec_controller(&controller, &path, &lease))
}

fn home_start_error(error: anyhow::Error, no_open: bool) -> anyhow::Error {
    if controller_space_error(&error) {
        let command = if no_open {
            "elastos home --browser --no-open"
        } else {
            "elastos home --browser"
        };
        error.context(format!(
            "Home needs more free disk space. Free some disk space and run `{command}` again."
        ))
    } else {
        error
    }
}

/// How often a controller-opened Home looks for the update journal to clear, and
/// the pause before it checks a page again.
pub(crate) const SIGNED_ARCHIVE_REPAIR_POLL: Duration = Duration::from_millis(50);

/// A browser document waits this long for archive repair, then reads once.
#[cfg(unix)]
const BROWSER_ARCHIVE_REPAIR_WAIT: Duration = Duration::from_secs(45);

/// After the journal is gone, the updater may still be dropping its lock.
const SIGNED_ARCHIVE_REPAIR_LOCK_ATTEMPTS: u32 = 200;

const SIGNED_ARCHIVE_REPAIR_STOPPED: &str =
    "signed archive repair stopped waiting for the update journal";

const HOME_ARCHIVE_REPAIR_RESTARTED: &str = "ELASTOS_HOME_ARCHIVE_REPAIR_RESTARTED";

/// The update journal is still present, so archive repair cannot take the lock.
#[derive(Debug)]
struct SignedArchiveJournalPending;

impl std::fmt::Display for SignedArchiveJournalPending {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("signed archive repair waits until the update journal is clear")
    }
}

impl std::error::Error for SignedArchiveJournalPending {}

struct SignedArchiveRepairRestart {
    binary: PathBuf,
    checksum: String,
}

struct CutoverBoot {
    // enter_browser_home resolves the data directory before scheduling repair.
    data: PathBuf,
    /// Runtime whose update journal this boot is waiting on. A simulated boot
    /// leaves this empty and is treated as a repair that is already writing.
    #[cfg(unix)]
    binary: Option<PathBuf>,
    // A reader can still be queued when publication removes the last copy.
    #[cfg(unix)]
    cutover: Arc<tokio::sync::RwLock<()>>,
    native_refused: bool,
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
enum RestartSignal {
    WaitingForGateway,
    Armed,
    Sent,
    Stopping,
}

struct HomeRestart {
    #[cfg(unix)]
    signal: RestartSignal,
    boot: Option<CutoverBoot>,
    restart: Option<SignedArchiveRepairRestart>,
    /// In-process drain request. Repair must not send SIGTERM: the Home
    /// binary treats that signal as an external stop and arms a 15 s kill.
    #[cfg(unix)]
    repair_drain: Option<tokio::sync::watch::Sender<bool>>,
    /// The Home whose update is not over yet, and until when it may plan a
    /// second start. A planned one keeps the update open past that time.
    #[cfg(unix)]
    unsettled: Option<(PathBuf, tokio::time::Instant)>,
    /// The Home whose repair ended too late for a second start.
    #[cfg(unix)]
    repaired_late: Option<PathBuf>,
}

static SIGNED_ARCHIVE_REPAIR_RESTART: std::sync::Mutex<HomeRestart> =
    std::sync::Mutex::new(HomeRestart {
        #[cfg(unix)]
        signal: RestartSignal::WaitingForGateway,
        boot: None,
        restart: None,
        #[cfg(unix)]
        repair_drain: None,
        #[cfg(unix)]
        unsettled: None,
        #[cfg(unix)]
        repaired_late: None,
    });

fn home_restart() -> std::sync::MutexGuard<'static, HomeRestart> {
    SIGNED_ARCHIVE_REPAIR_RESTART
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

// The updater can restore the archive before clearing its journal. The
// provider that failed admission on this boot still needs a fresh registry.
#[cfg(unix)]
pub(crate) fn native_provider_refused_at_boot(data: &Path) {
    // Provider admission uses the configured path, which can include symlinks.
    let Ok(data) = fs::canonicalize(data) else {
        return;
    };
    let mut state = home_restart();
    if state.signal != RestartSignal::WaitingForGateway {
        return;
    }
    if let Some(boot) = state.boot.as_mut().filter(|boot| boot.data == data) {
        boot.native_refused = true;
    }
}

/// True while this Home is still repairing signed capsule archives.
///
/// The published updater freezes folders and omits their archives. Browser
/// admission refuses that tree. Repair writes the signed folders, then the
/// same request can read them. Callers compare the canonical data directory.
#[cfg(unix)]
pub(crate) fn signed_archive_repair_pending(data: &Path) -> bool {
    let Ok(data) = fs::canonicalize(data) else {
        return false;
    };
    home_restart()
        .boot
        .as_ref()
        .is_some_and(|boot| boot.data == data)
}

/// True while this updated Home may still start a second time.
///
/// System reloads its window as soon as it reads the new version. A reload
/// between the two starts finds no Home and leaves a browser error page, where
/// no script can try again. Unlike [`signed_archive_repair_pending`], this
/// stays true after the repair until the process is replaced.
#[cfg(unix)]
pub(crate) fn home_update_unsettled(data: &Path) -> bool {
    let Ok(data) = fs::canonicalize(data) else {
        return false;
    };
    let state = home_restart();
    state.unsettled.as_ref().is_some_and(|(home, until)| {
        *home == data && (state.restart.is_some() || tokio::time::Instant::now() < *until)
    })
}

#[cfg(unix)]
const HOME_REPAIRED_LATE: &str =
    "Home repaired its apps late. Stop Home and start it again to use them.";

/// What System says until this Home is started again after a late repair.
#[cfg(unix)]
pub(crate) fn home_start_needed(data: &Path) -> Option<&'static str> {
    let data = fs::canonicalize(data).ok()?;
    (home_restart().repaired_late.as_ref() == Some(&data)).then_some(HOME_REPAIRED_LATE)
}

/// Only Unix plans a second start.
#[cfg(not(unix))]
pub(crate) fn home_start_needed(_data: &Path) -> Option<&'static str> {
    None
}

/// Preparation, admission and repair share the boot's gate even after the
/// last private archive is published. Other Homes use their own archive gate.
/// Release the state mutex before looking up archives or awaiting the gate.
#[cfg(unix)]
pub(crate) fn signed_archive_cutover_gate(data: &Path) -> Option<Arc<tokio::sync::RwLock<()>>> {
    let gate = home_restart()
        .boot
        .as_ref()
        .filter(|boot| boot.data == data)
        .map(|boot| Arc::clone(&boot.cutover));
    gate.or_else(|| crate::release_closure::RestartArchives::cutover_gate(data))
}

/// An app that admission refuses waits for repair when the journal has cleared
/// and there are no private archives to serve.
///
/// A scheduled repair stores its runtime. While that runtime's journal remains,
/// repair is polling and Home must answer GET /home/. After the journal clears,
/// repair takes the cutover write lock before it rewrites `capsules/`.
/// A request that skips this wait still takes the matching read lock.
#[cfg(unix)]
pub(crate) fn signed_archive_repair_blocks_browser_admission(data: &Path) -> bool {
    let Ok(data) = fs::canonicalize(data) else {
        return false;
    };
    let journal_pending = {
        let state = home_restart();
        let Some(boot) = state.boot.as_ref().filter(|boot| boot.data == data) else {
            return false;
        };
        boot.binary.as_ref().is_some_and(|binary| {
            crate::install_transaction::InstallTransaction::has_pending_recovery(binary)
        })
    };
    if journal_pending {
        return false;
    }
    crate::release_closure::RestartArchives::cutover_gate(&data).is_none()
}

/// Block until archive repair finishes or [`BROWSER_ARCHIVE_REPAIR_WAIT`] ends.
///
/// System's reload is one navigation. Returning "not found" for that navigation
/// leaves the document on screen with its modules refused. Waiting lets the
/// navigation read the repaired release instead.
#[cfg(unix)]
pub(crate) async fn wait_until_signed_archive_repair_settles(data: &Path) {
    let deadline = tokio::time::Instant::now() + BROWSER_ARCHIVE_REPAIR_WAIT;
    while signed_archive_repair_pending(data) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL).await;
    }
}

/// An app page waits for the end of the update that started this Home as long as
/// it waits for archive repair.
#[cfg(unix)]
pub(crate) fn page_wait_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + BROWSER_ARCHIVE_REPAIR_WAIT
}

/// Whether an updater has yet to clear its journal, its last step.
#[cfg(unix)]
pub(crate) fn update_has_not_ended(data: &Path) -> bool {
    let binary = crate::install_transaction::installed_binary(data, None);
    binary
        .ok()
        .flatten()
        .as_deref()
        .is_some_and(InstallTransaction::has_pending_recovery)
}

/// Block until the updater has cleared its journal, its last step, or `deadline`.
#[cfg(unix)]
pub(crate) async fn wait_until_update_ends(data: &Path, deadline: tokio::time::Instant) {
    let binary = crate::install_transaction::installed_binary(data, None);
    let binary = binary.ok().flatten();
    loop {
        tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL).await;
        if tokio::time::Instant::now() >= deadline
            || !binary
                .as_deref()
                .is_some_and(InstallTransaction::has_pending_recovery)
        {
            return;
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) fn begin_signed_archive_repair_for_test(data: &Path) {
    let data = fs::canonicalize(data).expect("test home");
    home_restart().boot = Some(CutoverBoot {
        data,
        binary: None,
        cutover: Arc::default(),
        native_refused: false,
    });
}

/// Set or end the answer of [`home_update_unsettled`] in a test's own process.
#[cfg(all(test, unix))]
pub(crate) fn set_home_update_unsettled_for_test(data: Option<&Path>) {
    let until = tokio::time::Instant::now() + signed_archive_repair_budget();
    home_restart().unsettled = data.map(|data| (fs::canonicalize(data).unwrap(), until));
}

#[cfg(all(test, unix))]
pub(crate) fn set_home_repaired_late_for_test(data: &Path) {
    home_restart().repaired_late = Some(fs::canonicalize(data).unwrap());
}

#[cfg(all(test, unix))]
pub(crate) fn end_signed_archive_repair_for_test(data: &Path) {
    let Ok(data) = fs::canonicalize(data) else {
        return;
    };
    home_restart().boot.take_if(|boot| boot.data == data);
}

#[cfg(unix)]
impl HomeRestart {
    // Ask the gateway to drain once both it and the repaired Home are ready.
    fn signal_if_ready(&mut self) -> Result<()> {
        if self.signal == RestartSignal::Armed && self.restart.is_some() {
            if let Some(drain) = self.repair_drain.as_ref() {
                let _ = drain.send(true);
            }
            self.signal = RestartSignal::Sent;
        }
        Ok(())
    }
}

/// The gateway is waiting for drain. Repair may ask it to stop in process.
#[cfg(unix)]
pub(crate) fn arm_home_restart_signal() -> Result<()> {
    let mut state = home_restart();
    if state.signal == RestartSignal::WaitingForGateway {
        state.signal = RestartSignal::Armed;
    }
    state.signal_if_ready()
}

/// Subscribe before arming so a repair queued during startup is not lost.
#[cfg(unix)]
pub(crate) fn subscribe_home_repair_drain() -> tokio::sync::watch::Receiver<bool> {
    let (tx, rx) = tokio::sync::watch::channel(false);
    home_restart().repair_drain = Some(tx);
    rx
}

/// Repair asked the gateway to drain. The restart plan stays until exec,
/// unless an external stop clears it while the gateway is still draining.
#[cfg(unix)]
pub(crate) fn home_repair_drain_started() {
    let mut state = home_restart();
    if state.signal == RestartSignal::Stopping {
        state.restart = None;
    }
}

/// An OS stop owns Home. Repair must not exec after this drain.
#[cfg(unix)]
pub(crate) fn home_shutdown_started(_signal: tokio::signal::unix::SignalKind) {
    let mut state = home_restart();
    state.signal = RestartSignal::Stopping;
    state.restart = None;
}

/// Home-ready wait plus the post-journal lock attempts. The v2 controller
/// keeps the journal until this Home is ready, so a shorter budget gives up
/// before that clear and leaves the providers unregistered.
fn signed_archive_repair_budget() -> Duration {
    READY_TIMEOUT + SIGNED_ARCHIVE_REPAIR_POLL * SIGNED_ARCHIVE_REPAIR_LOCK_ATTEMPTS
}

/// Repairs signed capsule archives once the update journal is gone.
/// Returns true when an archive changed or a provider missed admission at boot.
///
/// The controller-opened Home calls this after `finish_restart` clears the
/// journal. The gateway cutover calls this same function before a managed
/// Runtime admits native components. Each archive is checked against its
/// signed checksum before it is kept. Nothing unsigned is trusted. Admission
/// refuses a folder that is changed after the repair.
pub(crate) async fn repair_signed_archives_after_cutover(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<bool> {
    if crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
        return Err(SignedArchiveJournalPending.into());
    }
    // Lock order: cutover_gate write, then InstallationGuard inside
    // repair_installed_support. RestartArchives::publish_once uses the same
    // order. Browser admission takes the gate for read. Hold the write guard
    // across the support rewrite so a reader cannot observe a half-written
    // capsules tree. The gate wait lasts until the current holder finishes;
    // the installation lock wait is the flock inside repair_installed_support.
    //
    // Most updates leave nothing to repair, and finding that out reads every
    // installed program. So look before taking the gate: pages open meanwhile.
    // A look that finds a whole installation keeps the installation lock until
    // the gate is taken, so nobody changes in between what it found. After any
    // other look the repair checks all of it again under the gate. The order
    // above cannot block this: an attempt at that lock never waits for it.
    #[cfg(unix)]
    let (_cutover_write, whole) = {
        let canonical = fs::canonicalize(data).unwrap_or_else(|_| data.to_path_buf());
        match signed_archive_cutover_gate(&canonical) {
            Some(gate) => {
                let whole = installed_support_is_whole(data, binary, source).await?;
                (Some(gate.write_owned().await), whole)
            }
            None => (None, None),
        }
    };
    #[cfg(not(unix))]
    let whole = None::<()>;
    let repaired = whole.is_none() && repair_installed_support(data, binary, source).await?;
    let boot = home_restart().boot.take_if(|boot| boot.data == data);
    Ok(repaired || boot.is_some_and(|boot| boot.native_refused))
}

fn schedule_signed_archive_repair_after_cutover(
    data: PathBuf,
    binary: PathBuf,
    source: TrustedSource,
) {
    home_restart().boot = Some(CutoverBoot {
        data: data.clone(),
        #[cfg(unix)]
        binary: Some(binary.clone()),
        #[cfg(unix)]
        cutover: Arc::default(),
        native_refused: false,
    });
    // A second start is planned within the repair's budget or not in this
    // run: a later one would outlast the wait of an open System window.
    let until = tokio::time::Instant::now() + signed_archive_repair_budget();
    #[cfg(unix)]
    {
        home_restart().unsettled = Some((data.clone(), until));
    }
    tokio::spawn(async move {
        let repaired =
            repair_signed_archives_beside_home(data.clone(), binary, source, until).await;
        let mut state = home_restart();
        if let Err(error) = repaired {
            state.boot.take_if(|boot| boot.data == data);
            eprintln!("Home could not repair signed archives after the update: {error:#}");
        }
        // Without a second start, this Home is the updated one.
        #[cfg(unix)]
        if state.restart.is_none() {
            state.unsettled = None;
        }
    });
}

/// Repair reads and hashes every installed program without a pause. On a thread
/// that answers requests, all of Home would stand still meanwhile, so it has a
/// thread of its own. A Home that stops drops this future, and the repair then
/// ends where it waits next: for the updater, a lock, a page or a download.
async fn repair_signed_archives_beside_home(
    data: PathBuf,
    binary: PathBuf,
    source: TrustedSource,
    deadline: tokio::time::Instant,
) -> Result<()> {
    let (_home, home_stopped) = tokio::sync::oneshot::channel::<()>();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = home_stopped => Ok(()),
                repaired = repair_signed_archives_until(&data, &binary, &source, deadline) => {
                    repaired
                }
            }
        })
    })
    .await?
}

async fn repair_signed_archives_until(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    deadline: tokio::time::Instant,
) -> Result<()> {
    let mut lock_attempts = 0u32;
    loop {
        if tokio::time::Instant::now() >= deadline {
            bail!("{SIGNED_ARCHIVE_REPAIR_STOPPED}");
        }
        if crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
            lock_attempts = 0;
            tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL).await;
            continue;
        }
        match repair_signed_archives_after_cutover(data, binary, source).await {
            Ok(false) => return Ok(()),
            Ok(true) => return request_home_restart_after_archive_repair(data, binary, source),
            Err(error) if signed_archive_repair_should_wait(&error) => {
                if !crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
                    lock_attempts = lock_attempts.saturating_add(1);
                    if lock_attempts > SIGNED_ARCHIVE_REPAIR_LOCK_ATTEMPTS {
                        return Err(error);
                    }
                }
                tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL).await;
            }
            // The rest of the repair is done and may need the second start,
            // which also tries again to list the apps.
            #[cfg(unix)]
            Err(error) if error.is::<crate::setup::AppsNotListed>() => {
                request_home_restart_after_archive_repair(data, binary, source)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Typed wait causes only. A lock message, a journal sentence, or any
/// `WouldBlock` elsewhere in the chain is a real failure.
fn signed_archive_repair_should_wait(error: &anyhow::Error) -> bool {
    error.is::<crate::install_transaction::InstallationLockBusy>()
        || error.is::<SignedArchiveJournalPending>()
        || error.is::<crate::installed_release::PendingRecoveryOwner>()
}

fn request_home_restart_after_archive_repair(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<()> {
    if std::env::var(HOME_ARCHIVE_REPAIR_RESTARTED).as_deref() == Ok("1") {
        return Ok(());
    }
    let installed = crate::installed_release::read_without_migration(data, binary, source)?;
    let checksum = format!("sha256:{}", installed.binary_sha256);
    {
        let mut slot = home_restart();
        #[cfg(unix)]
        if matches!(slot.signal, RestartSignal::Stopping | RestartSignal::Sent) {
            return Ok(());
        }
        // System was told that the update is over, so its window may be loading.
        // The apps on disk are whole; the next start of Home admits them.
        #[cfg(unix)]
        if slot
            .unsettled
            .as_ref()
            .is_some_and(|(_, until)| tokio::time::Instant::now() >= *until)
        {
            slot.repaired_late = Some(data.to_path_buf());
            eprintln!("{HOME_REPAIRED_LATE}");
            return Ok(());
        }
        slot.restart = Some(SignedArchiveRepairRestart {
            binary: binary.to_path_buf(),
            checksum,
        });
        #[cfg(unix)]
        slot.signal_if_ready()?;
    }
    Ok(())
}

/// Exec the admitted Home once, in this process, after archive repair.
///
/// Boot already refused the native providers. The next image admits them.
/// The same pid keeps the v2 controller from treating the hop as a stop.
/// Returns only when no restart is pending or exec fails.
pub fn restart_home_after_signed_archive_repair() -> Result<()> {
    let plan = home_restart().restart.take();
    let Some(plan) = plan else {
        return Ok(());
    };
    restart_home_host_after_archive_repair(&plan.binary, &plan.checksum)
}

#[cfg(unix)]
fn restart_home_host_after_archive_repair(binary: &Path, checksum: &str) -> Result<()> {
    // Keep the installed path across exec. A private copy's lock closes on exec.
    let prepared =
        crate::setup::verified_executable::VerifiedExecutable::prepare_in_place(binary, checksum)?;
    let mut command = std::process::Command::new(prepared.exec_path());
    command
        .args(std::env::args_os().skip(1))
        .env(HOME_ARCHIVE_REPAIR_RESTARTED, "1");
    // watch_parent marked the pipe close-on-exec. Pass it to the new image
    // and cover the Linux loader until the new watcher takes ownership.
    elastos_common::process_lifetime::ParentLifetime::configure_inherited(&mut command)?;
    #[cfg(target_os = "linux")]
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    prepared.attach_std(&mut command, false)?;
    let error = command.exec();
    Err(error).context("Home could not restart after signed archive repair")
}

#[cfg(not(unix))]
fn restart_home_host_after_archive_repair(binary: &Path, checksum: &str) -> Result<()> {
    let _ = (binary, checksum);
    Err(unsupported_windows(
        "Home restart after signed archive repair",
    ))
}

/// Debug builds record whether this boot registered object-provider, then
/// return before the listen socket. Release builds omit the probe.
#[cfg(all(debug_assertions, unix))]
pub(crate) async fn cutover_object_probe_handled(
    registry: &elastos_runtime::provider::ProviderRegistry,
) -> Result<bool> {
    let Some(dir) = std::env::var_os("ELASTOS_CUTOVER_OBJECT_PROBE") else {
        return Ok(false);
    };
    let present = registry
        .registration_for_uri("elastos://object/*")
        .await
        .is_some();
    let marker = PathBuf::from(dir).join(if present {
        "object-present"
    } else {
        "object-absent"
    });
    fs::write(&marker, b"1")
        .with_context(|| format!("record object provider probe {}", marker.display()))?;
    if !present {
        anyhow::ensure!(
            std::env::var(HOME_ARCHIVE_REPAIR_RESTARTED).as_deref() != Ok("1"),
            "object-provider was absent after archive repair"
        );
        crate::api::gateway::shutdown_signal()?.await;
    }
    Ok(true)
}

/// An older updater or an interrupted Undo can leave this release's support
/// incomplete. Components are repaired before Home starts; the model catalogue is
/// Local AI's, so Home starts without it when the source is unreachable. The
/// installation writer owns the repair.
async fn repair_installed_support(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<bool> {
    let _writer = crate::install_transaction::InstallationGuard::acquire(
        binary
            .parent()
            .context("installed Runtime parent missing")?,
    )?;
    crate::setup::repair_installed_support(
        data,
        binary,
        source,
        false,
        crate::setup::CatalogueRepair::Optional,
        crate::setup::FirstPartyCarrierContext::Runtime,
    )
    .await
}

/// The installation lock when [`repair_installed_support`] would change nothing.
/// That stays true for as long as the caller keeps the lock.
#[cfg(unix)]
async fn installed_support_is_whole(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<Option<crate::install_transaction::InstallationGuard>> {
    let writer = crate::install_transaction::InstallationGuard::acquire(
        binary
            .parent()
            .context("installed Runtime parent missing")?,
    )?;
    let whole = crate::setup::installed_support_is_whole(data, binary, source).await?;
    Ok(whole.then_some(writer))
}

/// System Update and Undo admit the installed release only after repairing its own
/// support: the catalogue, now required, and any component an older updater or an
/// interrupted Undo left behind. Returns the admitted Runtime digest.
async fn admit_for_update(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    fetch: &crate::update::FetchFn,
) -> Result<String> {
    let writer = crate::install_transaction::InstallationGuard::acquire(
        binary
            .parent()
            .context("installed Runtime parent missing")?,
    )?;
    // A Home that is not ready for the update keeps every file as it is.
    crate::api::auth_gateway::verify_configured_principal_roots_for_update(data)?;
    crate::setup::repair_installed_support(
        data,
        binary,
        source,
        false,
        crate::setup::CatalogueRepair::Required(fetch),
        crate::setup::FirstPartyCarrierContext::Runtime,
    )
    .await
    .or_else(crate::update::allow_pre_records_update)?;
    Ok(crate::installed_release::load_or_migrate(data, binary, source, &writer)?.binary_sha256)
}

pub async fn run(receipt_path: PathBuf) -> Result<()> {
    let _private_exec = crate::host_lock::hold_running_exec_copy()?;
    let receipt: Receipt = read_private_json(&receipt_path)?;
    let directory = controller_directory(&receipt.data_dir)?;
    anyhow::ensure!(
        receipt_path == directory.join(RECEIPT),
        "controller receipt path differs from its data root"
    );
    let _lease = inherited_or_new_lease(&directory)?;
    // The lease excludes every live progress writer. Cleanup is advisory too.
    let _ = remove_stale_download_progress(&directory);
    validate_receipt(&receipt)?;
    let mut controller = Controller {
        receipt,
        directory,
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        #[cfg(all(test, unix))]
        test_readiness: None,
    };
    #[cfg(unix)]
    let mut stop = crate::stop_request::StopSignals::listen()?;
    #[cfg(unix)]
    let result = tokio::select! {
        result = async {
            controller.reconcile_pending().await?;
            controller.complete_reconciliation().await?;
            controller.serve().await
        } => result,
        _ = stop.recv() => Ok(()),
    };
    #[cfg(windows)]
    let result = async {
        controller.reconcile_pending().await?;
        controller.complete_reconciliation().await?;
        controller.serve().await
    }
    .await;
    controller.end(result).await
}

pub fn status(data_dir: &Path) -> Result<Option<UpdateStatus>> {
    let path = data_dir.join(DIRECTORY).join(STATUS);
    if !path_present(&path)? {
        return Ok(None);
    }
    let mut status: UpdateStatus = read_private_json(&path)?;
    if process_start(status.controller_pid).as_deref() != Some(status.controller_start.as_str()) {
        return Ok(None);
    }
    let progress_path = data_dir.join(DIRECTORY).join(DOWNLOAD_PROGRESS);
    if let (true, Ok(progress)) = (
        matches!(status.phase.as_str(), "downloading" | "verifying"),
        read_private_json::<DownloadProgress>(&progress_path),
    ) {
        if status.id.as_deref() == Some(progress.id.as_str())
            && status.controller_start == progress.controller_start
        {
            status.completed_bytes = progress.completed_bytes;
            status.total_bytes = progress.total_bytes;
        }
    }
    Ok(Some(status))
}

/// An approved update is on its way, and this Home stops for it. The Home that
/// the update starts already has the new version.
pub(crate) fn restart_is_coming(data_dir: &Path, running_version: &str) -> bool {
    status(data_dir).ok().flatten().is_some_and(|status| {
        matches!(
            status.phase.as_str(),
            "staging" | "downloading" | "verifying" | "restarting"
        ) && status.new_version.is_some_and(|new| new != running_version)
    })
}

/// What the controller publishes in `phase`, with this process as controller.
#[cfg(all(test, unix))]
pub(crate) fn publish_phase_for_test(data_dir: &Path, phase: &str, new_version: &str) {
    use std::os::unix::fs::PermissionsExt;
    let directory = data_dir.join(DIRECTORY);
    fs::create_dir_all(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let status = UpdateStatus {
        id: Some("b".repeat(32)),
        phase: phase.into(),
        current_version: "0.7.0".into(),
        new_version: Some(new_version.into()),
        message: "fixture".into(),
        controller_pid: std::process::id(),
        controller_start: process_start(std::process::id()).unwrap(),
        host_pid: Some(std::process::id()),
        generation: "a".repeat(32),
        completed_bytes: 0,
        total_bytes: None,
    };
    write_private(&directory.join(STATUS), &status).unwrap();
}

pub(crate) fn has_queued_update(data_dir: &Path) -> Result<bool> {
    let directory = data_dir.join(DIRECTORY);
    Ok(path_present(&directory.join(REQUEST))? || path_present(&directory.join(ACTIVE_REQUEST))?)
}

/// While a queued update waits for a file move.
const QUEUED_LOOK: Duration = Duration::from_millis(100);
/// Home of another version may queue an update without a word.
#[cfg(unix)]
const LOOK_ANYWAY: Duration = Duration::from_secs(5);

/// What the controller of a running Home waits for: that Home ends, or that it
/// says it queued an update. Both come as the signal of a child, which is
/// ignored by a process that does not listen for it.
struct News {
    #[cfg(unix)]
    child: tokio::signal::unix::Signal,
}

impl News {
    fn listen() -> Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            child: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())?,
        })
    }

    #[cfg(unix)]
    async fn next(&mut self) {
        let _ = tokio::time::timeout(LOOK_ANYWAY, self.child.recv()).await;
    }

    #[cfg(windows)]
    async fn next(&mut self) {
        tokio::time::sleep(QUEUED_LOOK).await;
    }

    /// `controller` was read from a status whose process start still matches.
    fn tell(controller: u32) {
        #[cfg(unix)]
        if let Some(pid) = libc::pid_t::try_from(controller)
            .ok()
            .filter(|pid| *pid > 1)
        {
            // SAFETY: a signal to one process, which ignores it or looks once more.
            unsafe { libc::kill(pid, libc::SIGCHLD) };
        }
        #[cfg(windows)]
        let _ = controller;
    }
}

/// The existing owner/passkey action supplies this exact signed release choice.
pub fn queue_update(data_dir: &Path, request: UpdateRequest) -> Result<()> {
    // Only the owner-effect recovery path uses a repeated request identity.
    for name in [REQUEST, ACTIVE_REQUEST] {
        let path = data_dir.join(DIRECTORY).join(name);
        if path_present(&path)? {
            let existing: UpdateRequest = read_private_json(&path)?;
            anyhow::ensure!(
                existing == request,
                "Another update is queued. Wait for it to finish."
            );
            return Ok(());
        }
    }
    let status = status(data_dir)?
        .context("Start Home with the signed installed Runtime before updating.")?;
    if status.id.as_deref() == Some(request.id.as_str()) {
        let owner: OwnerActionReceipt =
            read_private_json(&data_dir.join(DIRECTORY).join("owner-action.json"))?;
        anyhow::ensure!(
            owner.schema == "elastos.home-update-owner/v1"
                && owner.request == request
                && status.update_phase().is_finished_result()
                && status.new_version.as_deref() == Some(request.new_version.as_str())
                && (status.current_version == request.current_version
                    || status.current_version == request.new_version),
            "Update recovery identity changed."
        );
        return Ok(());
    }
    anyhow::ensure!(
        status.allows_update(),
        "A Home update is already in progress."
    );
    anyhow::ensure!(
        request.id.len() == 32 && request.id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid update request identity"
    );
    anyhow::ensure!(
        request.current_version == status.current_version,
        "Installed release changed. Check the update again."
    );
    anyhow::ensure!(
        crate::update::compare_release_versions(&request.current_version, &request.new_version)?
            == std::cmp::Ordering::Greater,
        "update is not newer"
    );
    for cid in [&request.head_cid, &request.release_cid] {
        cid::Cid::try_from(cid.as_str()).context("invalid signed update CID")?;
    }
    let source = installed_source(data_dir)?;
    anyhow::ensure!(
        !path_present(&data_dir.join(DIRECTORY).join(ACTIVE_REQUEST))?
            && !InstallTransaction::has_pending_recovery(Path::new(&source.install_path)),
        "An earlier update requires recovery. {}",
        next_step(Path::new(&source.install_path))
    );
    publish_new_private(&data_dir.join(DIRECTORY).join(REQUEST), &request)
        .context("Another update is queued. Wait for it to finish.")?;
    News::tell(status.controller_pid);
    Ok(())
}

const CUT_REQUEST: &str = "The approved update was not saved completely, so it was not started. Approve it again in System.";

/// The queued request. An older version wrote it in place, so a power cut could
/// leave a part of it, or zeros. Nothing began then: the part goes and Home
/// stays up. It is never taken for a request.
/// A file that is not private is still refused.
fn take_whole_request(path: &Path) -> Result<Option<UpdateRequest>> {
    match read_private_json(path) {
        Ok(request) => Ok(Some(request)),
        Err(error)
            if error
                .downcast_ref::<serde_json::Error>()
                .is_some_and(|error| error.is_eof() || error.is_syntax()) =>
        {
            fs::remove_file(path)?;
            elastos_common::durable_file::sync_parent(path)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// For the installer: a Home that an older version left with a cut request does
/// not start, so it cannot drop that request itself. A running Home keeps it.
pub(crate) fn drop_cut_request(data_dir: &Path) -> Result<()> {
    let path = data_dir.join(DIRECTORY).join(REQUEST);
    if !path_present(&path)? {
        return Ok(());
    }
    let Ok(_stopped) = crate::host_lock::acquire_host_process_lock(data_dir, "update", "offline")
    else {
        return Ok(());
    };
    // Any other problem with the file is the installer's own refusal.
    if matches!(take_whole_request(&path), Ok(None)) {
        eprintln!("{CUT_REQUEST}");
    }
    Ok(())
}

/// How to go on after an update that did not settle. Without a journal only its
/// request is left, and a new start retires that.
fn next_step(binary: &Path) -> String {
    crate::install_transaction::recovery_instruction(binary)
        .unwrap_or_else(|| "Run `elastos home --browser` to recover.".into())
}

fn initial_ready_result(
    request: Option<&UpdateRequest>,
    installed_version: &str,
) -> Result<(&'static str, &'static str)> {
    let Some(request) = request else {
        return Ok(("ready", "Home is ready."));
    };
    if installed_version == request.new_version {
        Ok(("updated", "The update is complete. Home is ready."))
    } else if installed_version == request.current_version {
        Ok((
            "restored",
            "The previous Runtime is ready. Check the update and approve it again.",
        ))
    } else {
        bail!("Recovered Runtime version differs from the approved update.")
    }
}

struct Controller {
    receipt: Receipt,
    directory: PathBuf,
    child: Option<child::OwnedChild>,
    request: Option<UpdateRequest>,
    previous_binary_sha256: String,
    previous_version: String,
    generation: String,
    host_ready: bool,
    carrier: Option<Arc<crate::carrier::CarrierClient>>,
    carrier_close: Option<tokio::task::JoinHandle<Result<()>>>,
    download_meter: Arc<std::sync::Mutex<DownloadMeter>>,
    /// Test-only readiness clock and optional candidate budget. Fixture Homes
    /// report their ephemeral port and request clock steps by generation.
    #[cfg(all(test, unix))]
    test_readiness: Option<tests::ReadinessClock>,
}

/// Endpoint cleanup cannot replace the apply result after it has settled. Keep
/// that result and report an unexpected cleanup fault.
fn settled_apply_result(result: Result<()>, cleanup: Result<()>) -> Result<()> {
    if let Err(error) = cleanup {
        if !error.is::<crate::update::UpdateSourceUnavailable>() {
            tracing::warn!(
                %error,
                "update endpoint cleanup failed after the update result settled"
            );
        }
    }
    result
}

impl Controller {
    fn readiness_now(&self) -> tokio::time::Instant {
        #[cfg(all(test, unix))]
        if let Some(clock) = &self.test_readiness {
            return clock.now();
        }
        tokio::time::Instant::now()
    }

    async fn close_carrier(&mut self) -> Result<()> {
        if self.carrier_close.is_none() {
            if let Some(client) = self.carrier.take() {
                // Keep the same drain task when a signal cancels apply's await.
                self.carrier_close = Some(tokio::spawn(async move {
                    client
                        .close_update_check(UPDATE_CARRIER_CLOSE_TIMEOUT)
                        .await
                }));
            }
        }
        if let Some(task) = self.carrier_close.as_mut() {
            let result = task.await.context("Carrier cleanup task failed");
            self.carrier_close = None;
            result??;
        }
        Ok(())
    }

    fn finish_request(&mut self) -> Result<()> {
        let path = self.directory.join(ACTIVE_REQUEST);
        if path_present(&path)? {
            let active: UpdateRequest = read_private_json(&path)?;
            anyhow::ensure!(
                self.request
                    .as_ref()
                    .is_some_and(|request| request.id == active.id),
                "Consumed update request identity changed."
            );
            fs::remove_file(path)?;
            File::open(&self.directory)?.sync_all()?;
        }
        let attempts = self.directory.join(RECOVERY_ATTEMPTS);
        if path_present(&attempts)? {
            fs::remove_file(attempts)?;
            File::open(&self.directory)?.sync_all()?;
        }
        Ok(())
    }
    async fn complete_reconciliation(&mut self) -> Result<()> {
        if self.child.is_none() {
            self.start_initial().await
        } else {
            self.publish_ready_result()
        }
    }

    fn publish_ready_result(&mut self) -> Result<()> {
        anyhow::ensure!(
            self.child.is_some() && self.host_ready,
            "Recovered Home is not ready."
        );
        let source = installed_source(&self.receipt.data_dir)?;
        let (phase, message) =
            initial_ready_result(self.request.as_ref(), &source.installed_version)?;
        self.previous_version = source.installed_version;
        self.publish(phase, message)
    }

    async fn start_initial(&mut self) -> Result<()> {
        let source = installed_source(&self.receipt.data_dir)?;
        let writer = crate::install_transaction::InstallationGuard::acquire(
            self.receipt
                .binary
                .parent()
                .context("installed Runtime parent missing")?,
        )?;
        let installed = admit_home_inputs(
            &self.receipt.data_dir,
            &self.receipt.binary,
            &source,
            &writer,
            &self.directory,
        )?;
        let expected = installed.binary_sha256;
        drop(writer);
        // Every earlier Home this controller owned has stopped by now.
        beside::refuse_taken_home_port(&self.receipt.data_dir)?;
        let generation = hex::encode(rand::random::<[u8; 16]>());
        println!(
            "Starting Home. This can take up to {} minutes on a slow computer.",
            READY_TIMEOUT.as_secs() / 60
        );
        async {
            self.spawn(
                &generation,
                false,
                false,
                &expected,
                &format!("Home {} start", source.installed_version),
            )?;
            let ready = self.supervise_new_generation_until_ready(
                &generation,
                &source.installed_version,
                &expected,
                READY_TIMEOUT,
                self.readiness_now(),
            );
            note_while_starting(ready, |seconds| {
                println!("Still starting Home ({seconds} s)...")
            })
            .await
        }
        .await
        .map_err(|error| {
            // The person at this terminal cannot see what Home wrote to its log.
            // A Home that was never launched, or still runs, has refused nothing.
            #[cfg(unix)]
            if let Some(refusal) = self
                .child
                .as_ref()
                .and_then(|child| child.observed_exit().ok().flatten())
                .and_then(|_| crate::auth::reads::start_refusal(&self.receipt.data_dir))
            {
                return anyhow::anyhow!(refusal);
            }
            error.context(format!(
                "Home could not start. Check the startup log at {} before starting Home again.",
                self.directory.join(RUNTIME_LOG).display()
            ))
        })?;
        self.publish_ready_result()?;
        println!("Home: http://localhost:{BROWSER_HOME_PORT}/home/");
        println!("Keep this terminal open. Press Ctrl+C to stop Home.");
        Ok(())
    }

    /// Every start appends to one private log under a header, so a failed update
    /// start keeps its evidence through the rollback start that follows it.
    fn spawn(
        &mut self,
        generation: &str,
        restarting: bool,
        in_place: bool,
        expected: &str,
        purpose: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            self.child.is_none(),
            "controller already owns a Home process"
        );
        use crate::setup::verified_executable::VerifiedExecutable;

        let checksum = format!("sha256:{expected}");
        let prepared = if in_place {
            VerifiedExecutable::prepare_in_place(&self.receipt.binary, &checksum)?
        } else {
            VerifiedExecutable::prepare_with_any_room(&self.receipt.binary, &checksum)?
        };
        let log = open_start_log(&self.directory, purpose, generation)?;
        let mut command =
            self.receipt
                .launch
                .command(prepared.exec_path(), generation, restarting)?;
        command.stdout(log.try_clone()?).stderr(log);
        self.child = Some(child::OwnedChild::spawn_checked(&mut command, prepared)?);
        self.generation = generation.into();
        self.host_ready = false;
        Ok(())
    }

    async fn supervise_new_generation_until_ready(
        &mut self,
        generation: &str,
        version: &str,
        binary_sha256: &str,
        budget: Duration,
        spawned: tokio::time::Instant,
    ) -> Result<()> {
        // Each 2 s HTTP request also shares the remaining 120 s from spawn.
        let deadline = spawned + budget;
        let home_sha256 = home_digest(&self.receipt.data_dir)?;
        let child = self.child.as_ref().context("controller host missing")?;
        let pid = child.pid();
        let start = process_start(pid).context("Home exited before readiness")?;
        let client = crate::tls_provider::reqwest_loopback_client_builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        #[cfg(all(test, unix))]
        let real_started = std::time::Instant::now();
        loop {
            #[cfg(all(test, unix))]
            if let Some(clock) = &self.test_readiness {
                clock.poll(&self.receipt.data_dir, generation, real_started);
            }
            if child.observed_exit()?.is_some() {
                bail!("Home exited before it became ready.");
            }
            match process_start(pid) {
                Some(current) if current != start => bail!("Home process generation changed."),
                Some(_) => {}
                // macOS hides an exiting Home's start time before its exit is observable, so
                // check again until the exit shows or the deadline passes.
                None => {
                    if self.readiness_now() >= deadline {
                        bail!(
                            "Home did not become ready within {} seconds.",
                            budget.as_secs()
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            }
            let home_port = BROWSER_HOME_PORT;
            // A fixture Home reports its ephemeral port once it has bound the listener.
            #[cfg(test)]
            let home_port = std::fs::read_to_string(self.receipt.data_dir.join("readiness-port"))
                .ok()
                .and_then(|port| port.trim().parse().ok())
                .unwrap_or(home_port);
            let remaining = deadline.saturating_duration_since(self.readiness_now());
            let proved = tokio::time::timeout(
                remaining,
                prove_ready(
                    &client,
                    &self.receipt.data_dir,
                    home_port,
                    pid,
                    generation,
                    version,
                    binary_sha256,
                    &home_sha256,
                ),
            )
            .await
            .is_ok_and(|proof| proof.is_ok());
            #[cfg(all(test, unix))]
            if let Some(clock) = self.test_readiness.as_ref().filter(|_| proved) {
                clock.proof_ended();
            }
            // The checks after a proof take time too. A Home that is late by
            // then is late, and its rollback copy must not be retired.
            if proved
                && child.observed_exit()?.is_none()
                && process_start(pid).as_deref() == Some(start.as_str())
                && self.readiness_now() < deadline
            {
                self.host_ready = true;
                return Ok(());
            }
            if self.readiness_now() >= deadline {
                bail!(
                    "Home did not become ready within {} seconds.",
                    budget.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn started_home_runs(&self) -> Result<()> {
        let child = self.child.as_ref().context("Home host missing")?;
        anyhow::ensure!(
            child.observed_exit()?.is_none(),
            "Home ended before it was recorded as ready."
        );
        Ok(())
    }

    async fn stop_child(&mut self) -> Result<()> {
        // Stopping retires readiness even when later custody cleanup must be retried.
        self.host_ready = false;
        let owner_result = self
            .child
            .as_ref()
            .map(|child| {
                crate::runtime_control::gateway_children::Owner::read_for_generation(
                    &self.receipt.data_dir,
                    child.pid(),
                    &self.generation,
                )
            })
            .transpose();
        if let Some(child) = self.child.as_mut() {
            child.stop().await?;
        }
        let owner = owner_result?.flatten();
        crate::runtime_control::gateway_children::shutdown(owner).await?;
        crate::runtime_control::gateway_children::refuse_unreconciled_groups(
            &self.receipt.data_dir,
        )?;
        anyhow::ensure!(
            crate::host_lock::active_host_process(&self.receipt.data_dir)?.is_none(),
            "A Runtime still owns Home; retain recovery files."
        );
        self.child = None;
        self.generation.clear();
        Ok(())
    }

    fn publish(&self, phase: &str, message: &str) -> Result<()> {
        {
            let mut meter = self
                .download_meter
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            meter.paused = phase != "downloading";
            if phase == "verifying" {
                // Publish the exact final count before leaving the download phase,
                // even when its last bytes arrived inside the coalescing interval.
                meter.last_write = None;
                meter.flush(&self.directory.join(DOWNLOAD_PROGRESS));
            }
        }
        let source = installed_source(&self.receipt.data_dir)?;
        #[cfg(all(test, unix))]
        if let Some(left) = FULL_DISK.get().checked_sub(1) {
            FULL_DISK.set(left);
            return Err(storage_full_error().into());
        }
        write_private(
            &self.directory.join(STATUS),
            &UpdateStatus {
                id: self.request.as_ref().map(|request| request.id.clone()),
                phase: phase.into(),
                current_version: source.installed_version,
                new_version: self
                    .request
                    .as_ref()
                    .map(|request| request.new_version.clone()),
                message: message.into(),
                controller_pid: std::process::id(),
                controller_start: process_start(std::process::id())
                    .context("controller identity unavailable")?,
                host_pid: self.child.as_ref().map(|child| child.pid()),
                generation: self.generation.clone(),
                completed_bytes: 0,
                total_bytes: None,
            },
        )?;
        // Readers see the terminal phase before its advisory progress is removed.
        if UpdatePhase::from_wire(phase).clears_download_progress() {
            *self
                .download_meter
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = DownloadMeter::default();
            let _ = fs::remove_file(self.directory.join(DOWNLOAD_PROGRESS));
        }
        Ok(())
    }

    fn home_runs(&self) -> bool {
        let exit = self.child.as_ref().map(|child| child.observed_exit());
        self.host_ready && matches!(exit, Some(Ok(None)))
    }

    fn publish_apply_result(&self, result: &Result<()>) -> Result<()> {
        if let Err(error) = result {
            // The page shows a plain sentence. The reason goes to Home's log, which
            // stays when the terminal window is closed.
            let reason = format!("The update did not finish: {error:#}");
            let log = open_private_log(&self.directory.join(RUNTIME_LOG));
            if let Err(error) = log.and_then(|mut log| Ok(writeln!(log, "{reason}")?)) {
                eprintln!("Home's log could not be written: {error:#}");
            }
            eprintln!("{reason}");
        }
        self.save_apply_result(result)
    }

    fn save_apply_result(&self, result: &Result<()>) -> Result<()> {
        if result.is_ok() {
            if let Some(request) = self.request.as_ref() {
                forget_refused_release(&self.directory, request)?;
            }
            self.publish("updated", "Home is up to date.")
        } else if self.host_ready
            && !InstallTransaction::has_pending_recovery(&self.receipt.binary)
            && status(&self.receipt.data_dir)?
                .is_some_and(|status| status.update_phase().is_before_restart())
        {
            let failure = classify_apply_failure(result.as_ref().unwrap_err());
            if failure == ApplyFailure::Refused {
                if let Some(request) = self.request.as_ref() {
                    record_refused_release(&self.directory, request)?;
                }
            }
            self.publish("failed", failure.message())
        } else if self.host_ready && !InstallTransaction::has_pending_recovery(&self.receipt.binary)
        {
            self.publish("restored", "The updated Home could not start. Your previous release is ready. Check the update again.")
        } else {
            let next = next_step(&self.receipt.binary);
            self.publish("failed", &format!("Home could not restart. {next}"))
        }
    }

    async fn serve(&mut self) -> Result<()> {
        // Registered before the first look, so nothing that ends or is queued
        // after that look is missed.
        let mut news = News::listen()?;
        loop {
            if self
                .child
                .as_ref()
                .context("Home host missing")?
                .observed_exit()?
                .is_some()
            {
                bail!("Home stopped. Start Home again.");
            }
            if !self.process_request().await? {
                return Ok(());
            }
            // A request that has to wait for a file move is looked at again soon.
            if path_present(&self.directory.join(REQUEST))? {
                tokio::time::sleep(QUEUED_LOOK).await;
            } else {
                news.next().await;
            }
        }
    }

    /// Process one queued request; false ends the controller's serving loop.
    async fn process_request(&mut self) -> Result<bool> {
        let path = self.directory.join(REQUEST);
        if path_present(&path)? {
            let request: UpdateRequest = read_private_json(&path)?;
            anyhow::ensure!(
                !path_present(&self.directory.join(ACTIVE_REQUEST))?,
                "An earlier update requires recovery. {}",
                next_step(&self.receipt.binary)
            );
            // The walk holds this lock across a file replace and the marker write.
            let Some(move_guard) = try_claim_file_move(&self.receipt.data_dir)? else {
                return Ok(true);
            };
            fs::rename(&path, self.directory.join(ACTIVE_REQUEST))?;
            File::open(&self.directory)?.sync_all()?;
            drop(move_guard);
            self.request = Some(request);
            let result = match self.publish("staging", "Checking the signed update.") {
                Ok(()) => self.apply().await,
                refused => refused,
            };
            return self.settle_apply(result).await;
        }
        Ok(true)
    }

    /// The controller's last act. Home is gone then and no page can say how to go
    /// on, so the terminal that ran Home says it, also after a clean Ctrl+C.
    async fn end(&mut self, result: Result<()>) -> Result<()> {
        let closed = self.close_carrier().await;
        let stopped = self.stop_child().await;
        let binary = &self.receipt.binary;
        let ended = result.and(closed).and(stopped);
        // A terminal update replaces the program, and that ends this Home. While
        // its window still holds the installation lock, it is not interrupted.
        let sentence = crate::install_transaction::recovery_instruction(binary).map(|sentence| {
            if crate::install_transaction::another_writer_works(binary) {
                "An update is being installed in another window. Wait for it to end, then run `elastos home --browser`.".into()
            } else {
                sentence
            }
        });
        match (ended, sentence) {
            (Err(error), Some(sentence)) if !format!("{error:#}").contains(&sentence) => {
                Err(error.context(sentence))
            }
            (Ok(()), Some(sentence)) => {
                eprintln!("{sentence}");
                Ok(())
            }
            (ended, _) => ended,
        }
    }

    /// What follows one update attempt; false ends the controller's serving loop.
    /// A refusal that settled keeps Home and this controller alive. While a
    /// recovery is pending, also when only the last clean-up of a good Home
    /// failed, the next start finishes it. That start needs this controller's
    /// lease, so stop Home and end first, and only then tell the owner to run it.
    async fn settle_apply(&mut self, result: Result<()>) -> Result<bool> {
        // Home can have ended by itself while the update was prepared.
        let exit = self.child.as_ref().map(|child| child.observed_exit());
        if matches!(exit, Some(Ok(Some(_)))) {
            self.host_ready = false;
        }
        let stopped = if InstallTransaction::has_pending_recovery(&self.receipt.binary) {
            self.stop_child().await
        } else {
            Ok(())
        };
        let mut published = self.publish_apply_result(&result);
        // Home itself goes on with a full disk. Its page gets the result as soon
        // as there is room for it.
        while published.as_ref().is_err_and(controller_space_error) && self.home_runs() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            published = self.save_apply_result(&result);
        }
        published?;
        stopped?;
        if !self.host_ready {
            return result.map(|()| false);
        }
        self.finish_request()?;
        Ok(true)
    }

    async fn apply(&mut self) -> Result<()> {
        let request = self
            .request
            .as_ref()
            .context("update request missing")?
            .clone();
        let source = installed_source(&self.receipt.data_dir)?;
        anyhow::ensure!(
            owner_choice_matches_source(&request, &source),
            "Update choice changed. Check the update again."
        );
        let client = Arc::new(
            crate::carrier::CarrierClient::connect_trusted_source(&source, 15)
                .await
                .context(crate::update::UpdateSourceUnavailable)?,
        );
        self.carrier = Some(client.clone());
        let fetch_client = client.clone();
        let choice = request.clone();
        let trusted = source.clone();
        let progress_directory = self.directory.clone();
        let progress_meter = self.download_meter.clone();
        let fetch: crate::update::FetchFn = Box::new(move |cid| {
            let client = fetch_client.clone();
            let choice = choice.clone();
            let trusted = trusted.clone();
            let directory = progress_directory.clone();
            let meter = progress_meter.clone();
            Box::pin(async move {
                let bytes = track_update_fetch(&directory, &choice.id, &meter, async {
                    if let Some(path) = cid.strip_prefix("release-path:") {
                        client.fetch_file(path).await
                    } else {
                        client.fetch_content(&cid, None).await
                    }
                    .context(crate::update::UpdateSourceUnavailable)
                })
                .await?;
                if cid == choice.head_cid {
                    // Bytes that differ from the chosen CID may be transport damage: retryable.
                    crate::update::mismatched(crate::update::verify_release_metadata_cid(
                        &cid, &bytes,
                    ))?;
                    crate::update::refused(verify_update_choice(&bytes, &choice, &trusted))?;
                }
                Ok(bytes)
            })
        });
        let result = async {
            self.previous_binary_sha256 = admit_for_update(
                &self.receipt.data_dir,
                &self.receipt.binary,
                &source,
                &fetch,
            )
            .await?;
            self.previous_version = source.installed_version.clone();
            let data_dir = self.receipt.data_dir.clone();
            crate::update::run_restarting_update(&data_dir, &fetch, request.head_cid, self).await
        }
        .await;
        let closed = self.close_carrier().await;
        // A refusal before activation still needs exactly the unchanged Home.
        if self.child.is_none() && !InstallTransaction::has_pending_recovery(&self.receipt.binary) {
            self.start_initial().await?;
        }
        settled_apply_result(result, closed)
    }

    async fn reconcile_pending(&mut self) -> Result<()> {
        // Before Home starts, so no approval meets a cut request.
        let queued = self.directory.join(REQUEST);
        if path_present(&queued)? && take_whole_request(&queued)?.is_none() {
            eprintln!("{CUT_REQUEST}");
        }
        if path_present(&self.directory.join(ACTIVE_REQUEST))? {
            self.request = Some(read_private_json(&self.directory.join(ACTIVE_REQUEST))?);
        }
        if !InstallTransaction::has_pending_recovery(&self.receipt.binary) {
            // A consumed request is never replayed, including a pre-activation crash.
            self.finish_request()?;
            // A command in a terminal can have installed another version since then.
            let installed = installed_source(&self.receipt.data_dir)?.installed_version;
            self.request
                .take_if(|request| initial_ready_result(Some(request), &installed).is_err());
            return Ok(());
        }
        let transaction =
            InstallTransaction::acquire(&self.receipt.data_dir, &self.receipt.binary)?;
        anyhow::ensure!(
            self.request.is_some(),
            "Pending update has no consumed request; preserve its recovery owner."
        );
        // Before activation no new host has a start claim. Unchanged CLI files
        // recover in their journal namespace under both locks, then retire the request.
        let Some(record) = transaction.restart_record_if_any()? else {
            let offline = transaction.recovery_lock()?;
            anyhow::ensure!(
                transaction.recover_before_restart()?,
                "Pre-restart recovery state changed."
            );
            self.finish_request()?;
            drop(offline);
            return Ok(());
        };
        anyhow::ensure!(
            record.plan.controller_sha256 == self.receipt.controller_sha256
                && record.plan.launch_plan_sha256 == self.receipt.launch_sha256
                && self
                    .request
                    .as_ref()
                    .is_some_and(|request| request.id == record.plan.request_id),
            "Pending recovery belongs to a different controller."
        );
        // A claim without a process receipt may still have a running child.
        if record.start_may_run_unrecorded() {
            bail!("Home start was claimed without a process receipt. Recovery files are kept.");
        }
        // The pipe closes on controller death. A new owner proves exact generation absence.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while crate::host_lock::active_host_process(&self.receipt.data_dir)?.is_some() {
            if tokio::time::Instant::now() >= deadline {
                bail!("Previous Home generation is still active. Retain recovery files.");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let (Some(pid), Some(start)) = (record.pid, record.process_start.as_deref()) {
            while !child::generation_gone(pid, start)? {
                anyhow::ensure!(
                    tokio::time::Instant::now() < deadline,
                    "Previous Home group is still active or changed. Retain recovery files."
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let owner = crate::runtime_control::gateway_children::Owner::read_for_generation(
                &self.receipt.data_dir,
                pid,
                &record.generation,
            )?;
            crate::runtime_control::gateway_children::shutdown(owner).await?;
        }
        crate::runtime_control::gateway_children::refuse_unreconciled_groups(
            &self.receipt.data_dir,
        )?;
        if matches!(
            record.phase,
            RestartPhase::CandidateReady | RestartPhase::PreviousReady
        ) {
            transaction.repair_restart_support(record.phase == RestartPhase::PreviousReady)?;
            crate::update::verify_restart_support(&transaction)?;
            transaction.finish_restart()?;
            self.finish_request()?;
            return Ok(());
        }
        let offline = transaction.recovery_lock()?;
        if matches!(
            record.phase,
            RestartPhase::PreviousStartClaimed | RestartPhase::PreviousRunning
        ) {
            // The failed previous generation is gone (proved above); the restored
            // release is started again.
            transaction.repair_restart_support(true)?;
            transaction.retire_previous_start()?;
            crate::update::verify_restart_support(&transaction)?;
        } else {
            transaction.auto_rollback_failed_generation()?;
        }
        drop(offline);
        self.start_restored_previous(&transaction).await?;
        transaction.finish_restart()?;
        self.finish_request()?;
        Ok(())
    }

    fn previous_start_count(&self, request_id: &str) -> Result<usize> {
        let path = self.directory.join(RECOVERY_ATTEMPTS);
        if !path_present(&path)? {
            return Ok(0);
        }
        let attempts: RecoveryAttempts = read_private_json(&path)?;
        Ok(if attempts.request_id == request_id {
            attempts.count
        } else {
            0
        })
    }

    fn reserve_previous_start(&self, request_id: &str) -> Result<()> {
        let count = self.previous_start_count(request_id)?;
        anyhow::ensure!(
            count < PREVIOUS_START_ATTEMPTS,
            "{}",
            previous_start_limit_message(&self.directory)
        );
        // Persist before spawn so an interrupted controller still spends its
        // attempt. Older releases only read the install journal.
        let saved = write_private(
            &self.directory.join(RECOVERY_ATTEMPTS),
            &RecoveryAttempts {
                request_id: request_id.to_owned(),
                count: count + 1,
            },
        );
        match saved {
            // A start that is not counted is not repeated here either.
            Err(error) if controller_space_error(&error) => Ok(()),
            saved => saved,
        }
    }

    /// Each retry follows a stop that proved the failed generation gone.
    /// The failed new release is never started again.
    async fn start_restored_previous(&mut self, transaction: &InstallTransaction) -> Result<()> {
        let request_id = transaction.restart_record()?.plan.request_id;
        loop {
            let count = self.previous_start_count(&request_id)?;
            anyhow::ensure!(
                count < PREVIOUS_START_ATTEMPTS,
                "{}",
                previous_start_limit_message(&self.directory)
            );
            let record = transaction.claim_start(true)?;
            let Err(error) = crate::update::start_and_record(self, transaction, record).await
            else {
                return Ok(());
            };
            self.stop_child().await?;
            transaction.withdraw_ready()?;
            crate::update::retire_stopped_previous_start(transaction)?;
            let updated = self.previous_start_count(&request_id)?;
            if updated == count {
                return Err(error);
            }
            if updated >= PREVIOUS_START_ATTEMPTS {
                return Err(error.context(previous_start_limit_message(&self.directory)));
            }
            eprintln!("The previous Home did not start ({error:#}). Trying again.");
        }
    }
}

/// The first start can take most of [`READY_TIMEOUT`] on a slow device (a
/// Jetson is ready after 49-79 s), so the terminal hears from it on this interval.
const START_NOTE_INTERVAL: Duration = Duration::from_secs(20);

/// Runs `start`, calling `note` with the seconds waited every [`START_NOTE_INTERVAL`].
async fn note_while_starting<T>(
    start: impl std::future::Future<Output = T>,
    mut note: impl FnMut(u64),
) -> T {
    let started = tokio::time::Instant::now();
    let mut notes = tokio::time::interval_at(started + START_NOTE_INTERVAL, START_NOTE_INTERVAL);
    tokio::pin!(start);
    loop {
        tokio::select! {
            result = &mut start => return result,
            _ = notes.tick() => note(started.elapsed().as_secs()),
        }
    }
}

impl crate::update::RestartOwner for Controller {
    fn download_plan(&self, completed: u64, total: Option<u64>) -> Result<()> {
        let Some(request) = &self.request else {
            return Ok(());
        };
        let mut meter = self
            .download_meter
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        meter.progress = Some(DownloadProgress {
            id: request.id.clone(),
            controller_start: process_start(std::process::id())
                .context("controller identity unavailable")?,
            completed_bytes: completed,
            total_bytes: total,
        });
        meter.flush(&self.directory.join(DOWNLOAD_PROGRESS));
        Ok(())
    }

    fn progress(&self, phase: &str, message: &str) -> Result<()> {
        self.publish(phase, message)
    }

    fn started_home_runs(&self) -> Result<()> {
        Controller::started_home_runs(self)
    }

    fn plan(
        &self,
        support_sha256: String,
        previous_version: &str,
        candidate_version: &str,
    ) -> Result<RestartPlan> {
        let request = self.request.as_ref().context("update request missing")?;
        anyhow::ensure!(
            previous_version == self.previous_version && candidate_version == request.new_version,
            "Signed update differs from the approved versions."
        );
        Ok(RestartPlan {
            request_id: request.id.clone(),
            controller_sha256: self.receipt.controller_sha256.clone(),
            launch_plan_sha256: self.receipt.launch_sha256.clone(),
            support_sha256,
            support_paths: Default::default(),
            previous_version: previous_version.into(),
            candidate_version: candidate_version.into(),
            previous_binary_sha256: self.previous_binary_sha256.clone(),
        })
    }

    fn start<'a>(
        &'a mut self,
        transaction: &'a InstallTransaction,
        record: RestartRecord,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let previous = record.phase == RestartPhase::PreviousStartClaimed;
            anyhow::ensure!(
                previous || record.phase == RestartPhase::CandidateStartClaimed,
                "Home start has no durable claim"
            );
            let source = installed_source(&self.receipt.data_dir)?;
            let version = if previous {
                &record.plan.previous_version
            } else {
                &record.plan.candidate_version
            };
            anyhow::ensure!(
                &source.installed_version == version,
                "Installed version differs from the start claim"
            );
            let expected =
                crate::installed_release::read_for_transaction(transaction, &source)?.binary_sha256;
            if previous {
                anyhow::ensure!(
                    expected == record.plan.previous_binary_sha256,
                    "Previous Runtime differs from verified rollback"
                );
            }
            if previous {
                beside::refuse_taken_home_port(&self.receipt.data_dir)?;
                self.reserve_previous_start(&record.plan.request_id)?;
            }
            self.spawn(
                &record.generation,
                true,
                previous,
                &expected,
                &format!(
                    "Home {version} {} start",
                    if previous { "rollback" } else { "update" }
                ),
            )?;
            let pid = self.child.as_ref().unwrap().pid();
            let spawned = self.readiness_now();
            transaction.record_started(
                &record.generation,
                pid,
                process_start(pid).context("Home exited during start")?,
            )?;
            let budget = READY_TIMEOUT;
            #[cfg(all(test, unix))]
            let budget = self
                .test_readiness
                .as_ref()
                .and_then(|clock| clock.candidate_budget)
                .filter(|_| !previous)
                .unwrap_or(budget);
            self.supervise_new_generation_until_ready(
                &record.generation,
                version,
                &expected,
                budget,
                spawned,
            )
            .await?;
            Ok(())
        })
    }

    fn stop<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(self.stop_child())
    }
}

/// The owner's choice still names this Home's source, signer and version, and
/// the source's channel policy admits the offered channel.
pub(crate) fn owner_choice_matches_source(request: &UpdateRequest, source: &TrustedSource) -> bool {
    request.source_name == source.name
        && crate::update::verify_source_channel(source, &request.channel).is_ok()
        && source.publisher_dids.first() == Some(&request.publisher_did)
        && request.current_version == source.installed_version
}

pub(crate) fn verify_update_choice(
    bytes: &[u8],
    choice: &UpdateRequest,
    source: &TrustedSource,
) -> Result<()> {
    let (head, signer) = crate::crypto::verify_release_envelope_against_dids(
        bytes,
        "elastos.release.head.v1",
        &source.publisher_dids,
    )?;
    anyhow::ensure!(
        signer == choice.publisher_did
            && head["payload"]["latest_release_cid"].as_str() == Some(choice.release_cid.as_str())
            && head["payload"]["version"].as_str() == Some(choice.new_version.as_str())
            && head["payload"]["channel"].as_str() == Some(choice.channel.as_str()),
        "Signed release differs from the owner update choice."
    );
    crate::update::verify_source_channel(source, &choice.channel)
}

fn path_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn installed_source(data_dir: &Path) -> Result<TrustedSource> {
    load_trusted_sources(data_dir)?
        .default_source()
        .cloned()
        .context("Installed trusted source is unavailable.")
}

#[cfg(all(test, unix))]
fn admit_installed_release(signed: &[u8], source: &TrustedSource, binary: &Path) -> Result<String> {
    let expected = admit_release_digest(signed, source)?;
    anyhow::ensure!(
        crate::runtime_control::sha256_file(binary)? == expected,
        "Installed Runtime differs from its signed release."
    );
    Ok(expected)
}

fn admit_release_digest(signed: &[u8], source: &TrustedSource) -> Result<String> {
    let (release, _) = crate::crypto::verify_release_envelope_against_dids(
        signed,
        "elastos.release.v1",
        &source.publisher_dids,
    )?;
    let payload = &release["payload"];
    anyhow::ensure!(
        payload["schema"] == "elastos.release/v1"
            && payload["version"].as_str() == Some(source.installed_version.as_str()),
        "Installed signed release version is incompatible."
    );
    crate::update::verify_installed_channel(source, payload["channel"].as_str().unwrap_or(""))?;
    let expected = payload["platforms"][crate::update::detect_release_platform()]["binary"]
        ["sha256"]
        .as_str()
        .filter(|hash| valid_hash(hash))
        .context("Signed controller Runtime checksum missing")?
        .to_owned();
    Ok(expected)
}

fn validate_receipt(receipt: &Receipt) -> Result<()> {
    validate_retained_receipt(receipt)?;
    anyhow::ensure!(
        crate::running_executable::RunningExecutable::current()?.sha256
            == receipt.controller_sha256,
        "Controller process differs from its signed receipt."
    );
    Ok(())
}

fn validate_retained_receipt(receipt: &Receipt) -> Result<()> {
    validate_retained_receipt_record(receipt)?;
    anyhow::ensure!(
        controller_file_digest(&receipt.controller)?.as_deref()
            == Some(receipt.controller_sha256.as_str()),
        "Controller binary differs from its signed receipt."
    );
    Ok(())
}

fn validate_retained_receipt_record(receipt: &Receipt) -> Result<()> {
    anyhow::ensure!(
        receipt.schema == "elastos.update-controller/v1"
            && receipt.data_dir.is_absolute()
            && receipt.binary.is_absolute()
            && receipt.controller == receipt.data_dir.join(DIRECTORY).join("runtime")
            && receipt.launch.sha256()? == receipt.launch_sha256,
        "Installed controller receipt is incompatible."
    );
    let signed = BASE64.decode(&receipt.signed_controller_release)?;
    let digest = admit_release_digest(&signed, &receipt.trusted_source)?;
    anyhow::ensure!(
        digest == receipt.controller_sha256,
        "Controller binary differs from its signed receipt."
    );
    Ok(())
}

#[cfg(unix)]
fn open_controller_file(path: &Path) -> Result<Option<File>> {
    if !path_present(path)? {
        return Ok(None);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.nlink() == 1
            && metadata.mode() & 0o7777 == 0o700,
        "Retained controller file is unsafe."
    );
    Ok(Some(file))
}

/// For the check at each app launch: an unchanged controller, over 100 MB, is
/// not read again.
#[cfg(unix)]
fn controller_launch_digest(path: &Path) -> Result<Option<String>> {
    open_controller_file(path)?
        .map(|mut file| Ok(crate::program_digest::launch_digest(&mut file)?.0))
        .transpose()
}

#[cfg(windows)]
fn controller_launch_digest(path: &Path) -> Result<Option<String>> {
    controller_file_digest(path)
}

#[cfg(unix)]
fn controller_file_digest(path: &Path) -> Result<Option<String>> {
    let Some(mut file) = open_controller_file(path)? else {
        return Ok(None);
    };
    Ok(Some(crate::running_executable::sha256_of_all(&mut file)?))
}

#[cfg(windows)]
fn controller_file_digest(_path: &Path) -> Result<Option<String>> {
    Err(unsupported_windows(
        "retained update controller file custody",
    ))
}

pub(crate) const REFUSED_MESSAGE: &str = "This update was refused because the publisher's signed release is not valid for this Home. Your current version is unchanged.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ApplyFailure {
    SourceUnavailable,
    NotEnoughSpace,
    /// A command in a terminal has the installation.
    AnotherWriter,
    DownloadMismatch,
    Refused,
    /// The updater's own plain words, with the install command to run once.
    InstallerRequired(String),
    Unknown,
}

impl ApplyFailure {
    fn message(&self) -> &str {
        match self {
            Self::SourceUnavailable => "Home could not reach the update source. Your current version is unchanged. Check that the computer that runs Home is online, then select Update again.",
            Self::NotEnoughSpace => "There is not enough free disk space for this update. Your current version is unchanged. Free some space and select Update again.",
            Self::AnotherWriter => "Another window is changing this installation. Your current version is unchanged. Let it finish, then select Update again.",
            Self::DownloadMismatch => "The downloaded update did not match what the publisher signed. Your current version is unchanged. Select Update again.",
            Self::Refused => REFUSED_MESSAGE,
            Self::InstallerRequired(message) => message,
            Self::Unknown => "The update could not be completed. Your current version is unchanged. Select Update again.",
        }
    }
}

/// Only typed evidence classifies a failure; anything else stays retryable.
fn classify_apply_failure(error: &anyhow::Error) -> ApplyFailure {
    if error.is::<crate::update::UpdateSourceUnavailable>() {
        ApplyFailure::SourceUnavailable
    } else if controller_space_error(error) {
        ApplyFailure::NotEnoughSpace
    } else if error.is::<crate::install_transaction::InstallationLockBusy>() {
        ApplyFailure::AnotherWriter
    } else if error
        .chain()
        .any(|cause| cause.is::<crate::update::DownloadMismatch>())
    {
        ApplyFailure::DownloadMismatch
    } else if let Some(installer) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::update::InstallerRequired>())
    {
        ApplyFailure::InstallerRequired(installer.to_string())
    } else if error
        .chain()
        .any(|cause| cause.is::<crate::update::ReleaseRefused>())
    {
        ApplyFailure::Refused
    } else {
        ApplyFailure::Unknown
    }
}

pub(crate) fn controller_space_error(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<elastos_common::NotEnoughFreeSpace>()
        .is_some()
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(storage_full)
}

#[cfg(unix)]
fn storage_full(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::ENOSPC)
}

#[cfg(windows)]
fn storage_full(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::StorageFull
}

#[cfg(unix)]
fn storage_full_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::ENOSPC)
}

#[cfg(windows)]
fn storage_full_error() -> std::io::Error {
    std::io::Error::from(std::io::ErrorKind::StorageFull)
}

// Caller holds the controller lease and installation lock through receipt publication.
fn prepare_controller(
    directory: &Path,
    binary: &Path,
    expected: &str,
    require_space: impl FnOnce(&Path, u64) -> Result<()>,
) -> Result<()> {
    crate::install_transaction::refuse_pending_home_start(directory.parent().unwrap(), binary)?;
    let controller = directory.join("runtime");
    controller_file_digest(&controller.with_extension("partial"))?;
    let existing = controller_file_digest(&controller)?;
    let path = directory.join(RECEIPT);
    if path_present(&path)? {
        let receipt: Receipt = read_private_json(&path)?;
        validate_retained_receipt_record(&receipt)?;
        anyhow::ensure!(
            receipt.data_dir == directory.parent().unwrap()
                && receipt.binary == binary
                && existing
                    .as_deref()
                    .is_some_and(|hash| hash == receipt.controller_sha256 || hash == expected),
            "Retained controller identity changed. Preserve its files for repair."
        );
    } else if let Some(hash) = existing.as_deref() {
        anyhow::ensure!(
            hash == expected,
            "Existing controller has no signed receipt. Preserve it for repair."
        );
    }
    if existing.as_deref() == Some(expected) {
        // Also repairs a crash after current signed bytes replaced an older receipt's bytes.
        return Ok(());
    }
    require_space(directory, fs::metadata(binary)?.len() + MAX_PRIVATE_JSON)?;
    copy_controller(binary, &controller, expected)?;
    Ok(())
}

/// Held while pass two replaces localhost files. `None` means that pass holds it.
pub struct FileMoveGuard {
    #[cfg(unix)]
    _lock: FileLock,
}

/// Takes the lock pass two holds. `Ok(None)` means pass two holds it now.
pub fn try_claim_file_move(data_dir: &Path) -> Result<Option<FileMoveGuard>> {
    #[cfg(unix)]
    {
        claim_file_move_unix(data_dir)
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        Ok(Some(FileMoveGuard {}))
    }
}

/// An update prepare refuses with this sentence while pass two holds the file-move claim.
pub const UPDATE_DURING_LOCALHOST_FILE_MOVE: &str = "Local app files are moving to the new key. Run this update again when that move finishes; this installation was not changed.";

/// Takes the claim pass two holds. A busy claim refuses so this prepare does not overlap a file replace.
pub fn claim_file_move_for_update(data_dir: &Path) -> Result<FileMoveGuard> {
    match try_claim_file_move(data_dir)? {
        Some(guard) => Ok(guard),
        None => bail!("{UPDATE_DURING_LOCALHOST_FILE_MOVE}"),
    }
}

#[cfg(unix)]
fn claim_file_move_unix(data_dir: &Path) -> Result<Option<FileMoveGuard>> {
    let data_dir = fs::canonicalize(data_dir)?;
    let identity = data_dir.join("identity");
    match fs::symlink_metadata(&identity) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Ok(_) => anyhow::bail!("identity is not a directory"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(&identity)?;
        }
        Err(err) => return Err(err.into()),
    }
    let path = identity.join(FILE_MOVE_LOCK);
    if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        anyhow::bail!("localhost file-move lock is a link");
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = file.metadata()?;
    if !(meta.is_file() && meta.nlink() == 1) {
        anyhow::bail!("localhost file-move lock is linked from another path");
    }
    match FileLock::try_exclusive(file) {
        Ok(lock) => Ok(Some(FileMoveGuard { _lock: lock })),
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn rollback_binary(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(receipt) = read_private_json::<Receipt>(&data_dir.join(DIRECTORY).join(RECEIPT)) {
        if fs::canonicalize(data_dir).is_ok_and(|dir| dir == receipt.data_dir) {
            return Some(receipt.binary);
        }
    }
    crate::install_transaction::installed_binary(data_dir, None)
        .ok()
        .flatten()
}

/// A Home that was copied here brings the receipt of the controller that ran it
/// in its old place. Setup and every start would stop at it. The next start
/// writes this Home's own. Call it with the host lock and no pending recovery.
/// The records of the old place's app processes go too: a stop refuses them, and
/// an update would end at it.
/// The receipt goes last, so a run that was cut is finished by the next one.
#[cfg(unix)]
pub(crate) fn drop_receipt_from_elsewhere(data_dir: &Path, binary: &Path) -> Result<()> {
    crate::runtime_control::gateway_children::drop_records_from_elsewhere(data_dir)?;
    let directory = data_dir.join(DIRECTORY);
    if !path_present(&directory.join(RECEIPT))? {
        return Ok(());
    }
    check_controller_directory(&directory)?;
    let receipt: Receipt = read_private_json(&directory.join(RECEIPT))?;
    let program = fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    if receipt.data_dir == fs::canonicalize(data_dir)? && receipt.binary == program {
        return Ok(());
    }
    let _lease = acquire_lease(&directory)?;
    for name in ["runtime", RECEIPT] {
        match fs::remove_file(directory.join(name)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => File::open(&directory)?.sync_all()?,
        }
    }
    Ok(())
}

/// The start of a Home that was copied or moved here sets the receipt of its old
/// place aside as the installer does: never while an update is open, or while a
/// Home or its controller runs from this folder. It only reads the old place's name.
#[cfg(unix)]
pub(crate) fn leave_old_place(data_dir: &Path) -> Result<()> {
    let directory = data_dir.join(DIRECTORY);
    if !path_present(&directory.join(RECEIPT))? {
        return Ok(());
    }
    check_controller_directory(&directory)?;
    let receipt: Receipt = read_private_json(&directory.join(RECEIPT))?;
    if receipt.data_dir == fs::canonicalize(data_dir)? {
        return Ok(());
    }
    let Some(source) = crate::setup::installed_release_source(data_dir)? else {
        return Ok(());
    };
    let binary = crate::binaries::installed_program(&source)?;
    anyhow::ensure!(
        !has_queued_update(data_dir)? && !InstallTransaction::has_pending_recovery(&binary),
        "An update is still open from {}, where this Home was before. If you moved its folder, put it back there. Start Home there until the update is finished, then bring the folder here again. Nothing was changed.",
        receipt.data_dir.display()
    );
    let _offline = crate::host_lock::acquire_host_process_lock(data_dir, "update", "offline")?;
    drop_receipt_from_elsewhere(data_dir, &binary)
}

/// The retained receipt locates the writer lock even during an interrupted sources rename.
pub(crate) fn installed_writer_binary(data_dir: &Path) -> Result<Option<PathBuf>> {
    let path = data_dir.join(DIRECTORY).join(RECEIPT);
    if !path_present(&path)? {
        return Ok(None);
    }
    let receipt: Receipt = read_private_json(&path)?;
    anyhow::ensure!(
        receipt.data_dir == fs::canonicalize(data_dir)?,
        "Controller writer receipt belongs to another data root."
    );
    validate_retained_receipt(&receipt)?;
    Ok(Some(receipt.binary))
}

/// Controllers through 2.0.2 freeze capsules without their archives. A controller
/// can own several updates in one session, so use its signed receipt for the version.
///
/// After cutover the receipt can already name the new release (for example 3.0.0)
/// while those archives are still missing. Browser admission still needs the
/// anonymous restart copies until deferred repair writes them; otherwise System
/// reloads into a refused `/apps/system` document and never reconnects.
///
/// This gate is Unix-wide (`cfg(unix)`): it decides whether to prepare restart
/// archives before deferred repair. It is not a Linux-only restart cause; the
/// post-repair self-exec path stays in `restart_home_host_after_archive_repair`.
#[cfg(unix)]
pub(crate) fn needs_restart_archives(data: &Path) -> Result<bool> {
    let path = data.join(DIRECTORY).join(RECEIPT);
    if !path_present(&path)? {
        return Ok(false);
    }
    let receipt: Receipt = read_private_json(&path)?;
    if !InstallTransaction::has_pending_recovery(&receipt.binary) {
        return Ok(false);
    }
    anyhow::ensure!(
        receipt.data_dir == fs::canonicalize(data)?,
        "Controller receipt belongs to another Home"
    );
    validate_retained_receipt(&receipt)?;
    let freezes_without_archives =
        semver::Version::parse(&receipt.trusted_source.installed_version).is_ok_and(|version| {
            version
                .cmp_precedence(&semver::Version::new(2, 0, 2))
                .is_le()
        });
    if freezes_without_archives {
        return Ok(true);
    }
    cutover_misses_a_signed_capsule_archive(data)
}

/// True when an installed capsule folder still has no signed archive file.
/// RestartArchives::prepare fetches anonymous copies for those rows.
///
/// Homes with no capsule folders (fixtures, incomplete installs) return false
/// without reading launch pins: that read needs the controller's claimed
/// generation, and skipping RestartArchives here stays fail-closed for start.
#[cfg(unix)]
fn cutover_misses_a_signed_capsule_archive(data: &Path) -> Result<bool> {
    let Ok(entries) = fs::read_dir(data.join("capsules")) else {
        return Ok(false);
    };
    let mut installed = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !entry.path().join("capsule.json").is_file() {
            continue;
        }
        installed.push(name);
    }
    if installed.is_empty() {
        return Ok(false);
    }
    let Some(pins) = crate::setup::installed_launch_release_pins(data)? else {
        return Ok(false);
    };
    for name in installed {
        let Ok(row) = pins.resolve(&name, false) else {
            continue;
        };
        let path = crate::release_closure::archive_path(data, &row)?;
        if !path.is_file() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Host preflight keeps the prior receipt's installation while a signed controller repair is pending.
/// Controller execution and ordinary writers retain their full receipt admission gates.
pub(crate) fn installed_host_binary(data_dir: &Path) -> Result<Option<PathBuf>> {
    let path = data_dir.join(DIRECTORY).join(RECEIPT);
    if !path_present(&path)? {
        return Ok(None);
    }
    check_controller_directory(path.parent().context("controller receipt parent missing")?)?;
    let receipt: Receipt = read_private_json(&path)?;
    anyhow::ensure!(
        receipt.data_dir == fs::canonicalize(data_dir)?,
        "Controller host receipt belongs to another data root."
    );
    validate_retained_receipt_record(&receipt)?;
    anyhow::ensure!(
        Path::new(&receipt.trusted_source.install_path).is_absolute()
            && fs::canonicalize(&receipt.trusted_source.install_path)? == receipt.binary,
        "Controller host receipt belongs to another installed binary."
    );
    let existing = controller_launch_digest(&receipt.controller)?
        .context("Retained controller binary is missing. Preserve its files for repair.")?;
    if existing != receipt.controller_sha256 {
        let sources = load_trusted_sources(data_dir)?;
        let source = sources
            .default_source()
            .context("Installed trusted source missing")?;
        let installed =
            crate::installed_release::read_without_migration(data_dir, &receipt.binary, source)?;
        anyhow::ensure!(
            existing == installed.binary_sha256,
            "Controller binary differs from its signed receipt and current installed release."
        );
    }
    Ok(Some(receipt.binary))
}

// A separate, replaceable receipt keeps legacy status readers compatible.
pub(crate) fn record_automatic_rollback(data: &Path, record: &RestartRecord) -> Result<()> {
    write_private(
        &controller_directory(data)?.join("last-rollback.json"),
        &serde_json::json!({
            "event": "update.rollback.automatic",
            "request_id": record.plan.request_id,
            "generation": record.generation,
            "from": record.plan.candidate_version,
            "to": record.plan.previous_version,
        }),
    )
}

#[cfg(unix)]
fn controller_directory(data_dir: &Path) -> Result<PathBuf> {
    anyhow::ensure!(
        data_dir.is_absolute() && fs::canonicalize(data_dir)? == data_dir,
        "controller data root must be resolved"
    );
    let path = data_dir.join(DIRECTORY);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            File::open(data_dir)?.sync_all()?;
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    check_controller_directory(&path)?;
    Ok(path)
}

#[cfg(windows)]
fn controller_directory(_data_dir: &Path) -> Result<PathBuf> {
    Err(unsupported_windows("update controller directory custody"))
}

#[cfg(unix)]
fn check_controller_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o7777 == 0o700,
        "controller directory must be an owner-only real directory"
    );
    Ok(())
}

#[cfg(windows)]
fn check_controller_directory(_path: &Path) -> Result<()> {
    Err(unsupported_windows("update controller directory ownership"))
}

#[cfg(unix)]
fn acquire_lease(directory: &Path) -> Result<FileLock> {
    let path = directory.join("controller.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    check_private_file(&file)?;
    anyhow::ensure!(
        file.metadata()?.len() == 0,
        "controller lease file must be empty"
    );
    FileLock::try_exclusive(file).with_context(|| home_already_opened(directory))
}

/// The lease is taken: this Home was opened before. Once it is ready it names its
/// address, and the process that wrote the address holds the host lock. A Home
/// that was cut off leaves an address too, but no lock.
#[cfg(unix)]
fn home_already_opened(directory: &Path) -> String {
    let address = directory.parent().and_then(|data| {
        let path = crate::runtime_control::gateway_runtime_coord_path(data);
        let coords: crate::runtime_control::RuntimeCoords = read_private_json(&path).ok()?;
        let holder = crate::host_lock::active_host_process(data).ok()??;
        (holder.pid == coords.pid && !coords.home_url.is_empty()).then_some(coords.home_url)
    });
    match address {
        Some(url) => format!("Home already runs. Open {url} in your browser."),
        None => "Home is starting or updating in another window. Keep that window open.".into(),
    }
}

#[cfg(windows)]
fn acquire_lease(_directory: &Path) -> Result<FileLock> {
    Err(unsupported_windows("update controller lease"))
}

/// The lease that the program before this one left open, until it is adopted.
#[cfg(unix)]
static INHERITED_LEASE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Takes the lease out of the environment, so no program that Home starts gets
/// to see it. `main` calls this before the first thread: later another thread
/// could read the environment in the same moment.
#[cfg(unix)]
pub fn take_inherited_lease() {
    if let Ok(value) = std::env::var(LEASE_ENV) {
        std::env::remove_var(LEASE_ENV);
        *INHERITED_LEASE
            .lock()
            .unwrap_or_else(|held| held.into_inner()) = Some(value);
    }
}

#[cfg(unix)]
fn inherited_or_new_lease(directory: &Path) -> Result<FileLock> {
    let inherited = INHERITED_LEASE
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .take();
    match inherited {
        Some(value) => adopt_lease(directory, &value),
        None => acquire_lease(directory),
    }
}

#[cfg(unix)]
fn adopt_lease(directory: &Path, value: &str) -> Result<FileLock> {
    let fd: i32 = value.parse()?;
    anyhow::ensure!(
        fd >= 3 && unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0,
        "controller lease descriptor is unavailable"
    );
    // SAFETY: the descriptor is open. It is this process's own only once it
    // proves to be the lease; until then nothing here closes it.
    let file = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    check_private_file(&file)?;
    let expected = fs::symlink_metadata(directory.join("controller.lock"))?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.dev() == expected.dev() && metadata.ino() == expected.ino(),
        "controller lease identity changed"
    );
    anyhow::ensure!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
        "protect controller lease descriptor"
    );
    FileLock::try_exclusive(std::mem::ManuallyDrop::into_inner(file))
        .context("controller lease is busy")
}

#[cfg(windows)]
fn inherited_or_new_lease(_directory: &Path) -> Result<FileLock> {
    Err(unsupported_windows("update controller inherited lease"))
}

#[cfg(unix)]
fn copy_controller(binary: &Path, controller: &Path, expected: &str) -> Result<()> {
    let temporary = controller.with_extension("partial");
    if fs::symlink_metadata(&temporary).is_ok() {
        let scratch = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        let metadata = scratch.metadata()?;
        anyhow::ensure!(
            metadata.is_file()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.nlink() == 1
                && metadata.mode() & 0o7777 == 0o700,
            "Controller copy scratch is unsafe; retain it for repair."
        );
        fs::remove_file(&temporary)?;
        File::open(controller.parent().unwrap())?.sync_all()?;
    }
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(binary)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)?;
    let result = (|| {
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            crate::install_transaction::require_controller_update_space(
                controller.parent().unwrap(),
                count as u64,
            )?;
            output.write_all(&buffer[..count])?;
        }
        output.sync_all()?;
        anyhow::ensure!(
            crate::runtime_control::sha256_file(&temporary)? == expected,
            "Controller copy differs from the signed Runtime."
        );
        if fs::symlink_metadata(controller).is_ok() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(controller)?;
            let metadata = file.metadata()?;
            anyhow::ensure!(
                metadata.is_file()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.nlink() == 1
                    && metadata.mode() & 0o7777 == 0o700,
                "Existing controller is unsafe"
            );
        }
        fs::rename(&temporary, controller)?;
        File::open(controller.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn copy_controller(_binary: &Path, _controller: &Path, _expected: &str) -> Result<()> {
    Err(unsupported_windows("retained update controller copy"))
}

#[cfg(unix)]
fn check_private_file(file: &File) -> Result<()> {
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.nlink() == 1
            && metadata.mode() & 0o7777 == 0o600,
        "private controller file is unsafe"
    );
    Ok(())
}

/// Files that Home always writes for its owner alone.
#[cfg(unix)]
const OWNER_ONLY_FILES: [&str; 6] = [
    "update-controller/receipt.json",
    "update-controller/controller.lock",
    "identity/device.key",
    "ElastOS/System/Auth/auth-state.json",
    "ElastOS/System/Auth/recovery-archive.key",
    "ElastOS/System/Auth/recovery-archive.key.enc",
];

/// Folders of programs, as docs/INSTALL.md lists them. Their files stay
/// executable.
#[cfg(unix)]
const PROGRAMS: [&str; 8] = [
    "bin/*",
    "capsules/*",
    "tools/*",
    "libexec/*",
    "scripts/*",
    "browser-vm/*",
    "protected-content/media-provider/tools/*",
    "update-controller/runtime",
];

/// A USB stick or a shared drive may keep no file rights. A Home that was copied
/// to one and back does not start, because its private files must be the owner's
/// alone. When that is so for all of them, this says it with the command that
/// sets the rights. The start stays refused.
#[cfg(unix)]
pub fn explain_lost_rights(data_dir: &Path, error: anyhow::Error) -> anyhow::Error {
    match lost_rights(data_dir) {
        Some(what_to_do) => error.context(what_to_do),
        None => error,
    }
}

#[cfg(not(unix))]
pub fn explain_lost_rights(_data_dir: &Path, error: anyhow::Error) -> anyhow::Error {
    error
}

#[cfg(unix)]
fn lost_rights(data_dir: &Path) -> Option<String> {
    let mut lost = 0;
    for name in OWNER_ONLY_FILES {
        let file = match fs::symlink_metadata(data_dir.join(name)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            file => file.ok()?,
        };
        let owned = file.is_file() && file.uid() == unsafe { libc::geteuid() } && file.nlink() == 1;
        if !owned || file.mode() & 0o7777 == 0o600 {
            return None;
        }
        lost += 1;
    }
    let folder = data_dir.to_str().filter(|_| lost > 0)?;
    let quoted = folder.replace('\'', "'\\''");
    let programs = PROGRAMS.map(|name| format!("! -path './{name}'")).join(" ");
    Some(format!(
        "The files in {folder} have lost their access rights. A USB stick or a shared drive may not keep them. If you copied this folder there and back, set them again with this command, then start Home:\ncd '{quoted}' && chmod -R go-rwx . && find . -type f {programs} -exec chmod 600 {{}} +\n"
    ))
}

#[cfg(unix)]
fn read_regular_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "controller input is unsafe or too large"
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= limit,
        "controller input grew beyond its limit"
    );
    Ok(bytes)
}

#[cfg(windows)]
fn read_regular_bounded(_path: &Path, _limit: u64) -> Result<Vec<u8>> {
    Err(unsupported_windows("update controller bounded file reads"))
}

#[cfg(unix)]
fn read_private_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check_private_file(&file)?;
    anyhow::ensure!(
        file.metadata()?.len() <= MAX_PRIVATE_JSON,
        "private controller record is too large"
    );
    let mut bytes = Vec::new();
    file.take(MAX_PRIVATE_JSON + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PRIVATE_JSON,
        "private controller record grew beyond its limit"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(windows)]
fn read_private_json<T: serde::de::DeserializeOwned>(_path: &Path) -> Result<T> {
    Err(unsupported_windows(
        "update controller private record reads",
    ))
}

#[cfg(unix)]
fn write_new_private(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PRIVATE_JSON,
        "private controller record is too large"
    );
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Whole or not there, also after a power cut: every start of Home reads it.
/// One that is there already stays.
#[cfg(unix)]
fn publish_new_private(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_PRIVATE_JSON,
        "private controller record is too large"
    );
    Ok(elastos_common::durable_file::create_new(path, &bytes)?)
}

#[cfg(windows)]
fn publish_new_private(_path: &Path, _value: &impl Serialize) -> Result<()> {
    Err(unsupported_windows(
        "update controller private record creation",
    ))
}

#[cfg(unix)]
fn remove_stale_download_progress(directory: &Path) -> Result<()> {
    check_controller_directory(directory)?;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(random) = name
            .to_str()
            .and_then(|name| name.strip_prefix("download-progress."))
            .and_then(|name| name.strip_suffix(".tmp"))
        else {
            continue;
        };
        if random.len() != 32 || !random.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let path = entry.path();
        let before = fs::symlink_metadata(&path)?;
        if !before.is_file() || before.file_type().is_symlink() {
            continue;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        if check_private_file(&file).is_err() {
            continue;
        }
        let opened = file.metadata()?;
        let current = fs::symlink_metadata(&path)?;
        if before.dev() == opened.dev()
            && before.ino() == opened.ino()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn remove_stale_download_progress(_directory: &Path) -> Result<()> {
    Err(unsupported_windows(
        "update controller download progress cleanup",
    ))
}

#[cfg(unix)]
fn write_advisory_progress(path: &Path, progress: &DownloadProgress) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", hex::encode(rand::random::<[u8; 16]>())));
    let result = (|| {
        let bytes = serde_json::to_vec(progress)?;
        anyhow::ensure!(
            bytes.len() as u64 <= MAX_PRIVATE_JSON,
            "progress record is too large"
        );
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn write_advisory_progress(_path: &Path, _progress: &DownloadProgress) -> Result<()> {
    Err(unsupported_windows("update controller download progress"))
}

#[cfg(unix)]
fn write_private(path: &Path, value: &impl Serialize) -> Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        check_private_file(&file)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", hex::encode(rand::random::<[u8; 16]>())));
    let result = (|| {
        #[cfg(test)]
        crate::install_transaction::room_for(path)?;
        write_new_private(&temporary, &serde_json::to_vec(value)?, 0o600)?;
        fs::rename(&temporary, path)?;
        File::open(path.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(windows)]
fn write_private(_path: &Path, _value: &impl Serialize) -> Result<()> {
    Err(unsupported_windows(
        "update controller private record publication",
    ))
}

#[cfg(unix)]
fn open_private_log(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    check_private_file(&file)?;
    Ok(file)
}

#[cfg(windows)]
fn open_private_log(_path: &Path) -> Result<File> {
    Err(unsupported_windows("update controller private log"))
}

#[cfg(not(unix))]
fn unsupported_windows(operation: &'static str) -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!("{operation} is unsupported on Windows"),
    )
    .into()
}

/// Opens runtime.log for one Home start and writes that start's header. A log past
/// MAX_RUNTIME_LOG moves to runtime.previous.log first, replacing the older one.
fn open_start_log(directory: &Path, purpose: &str, generation: &str) -> Result<File> {
    let path = directory.join(RUNTIME_LOG);
    let mut file = open_private_log(&path)?;
    if file.metadata()?.len() > MAX_RUNTIME_LOG {
        fs::rename(&path, directory.join(PREVIOUS_RUNTIME_LOG))?;
        file = open_private_log(&path)?;
    }
    let unix_time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let header = writeln!(
        file,
        "\n=== {purpose}; generation {generation}; unix time {unix_time} ==="
    );
    #[cfg(all(test, unix))]
    let header = crate::install_transaction::room_for(&path).and(header);
    match header {
        // Home starts with a full disk too. Its log goes on when there is room.
        Err(error) if !storage_full(&error) => Err(error.into()),
        _ => Ok(file),
    }
}

fn process_start(pid: u32) -> Option<String> {
    child::process_start(pid)
}

fn home_digest(data_dir: &Path) -> Result<String> {
    let path = crate::api::browser_capsules::installed_home_document(data_dir)
        .context("Installed Home document is unavailable")?;
    Ok(digest(&read_regular_bounded(&path, 2 * 1024 * 1024)?))
}

/// The explicit operator route uses the same fresh installed Home proof as
/// Home start. Legacy manual backup paths need their original hash-bound plan.
pub async fn finalize_principal_root_backups(
    data_dir: &Path,
    binary: &Path,
    legacy: Option<(&Path, &Path)>,
) -> Result<usize> {
    finalize_principal_root_migrations_after_ready(data_dir, binary, legacy, None).await
}

const START_CLEANUP_ATTEMPTS: usize = 10;

/// Every Home gateway runs this beside its server, whichever process started
/// it. Release recovery keeps its rollback, so cleanup waits for it to settle
/// and then proves this exact Home generation ready before removing payload.
pub(crate) async fn finalize_principal_root_backups_after_start(data_dir: PathBuf) {
    let mut failures = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match finalize_after_start_attempt(&data_dir).await {
            Ok(Some(removed)) => {
                if removed > 0 {
                    tracing::debug!(removed, "Verified migration backup payload removed.");
                }
                return;
            }
            Ok(None) => {}
            Err(error) => {
                failures += 1;
                if failures == START_CLEANUP_ATTEMPTS {
                    tracing::warn!(error = %error,
                        "Migration backup retained. Its owner must reconcile cleanup before claiming it complete.");
                    return;
                }
            }
        }
    }
}

/// `None` means this Home has not published its coordinates yet, or a release
/// transaction still owns the rollback.
async fn finalize_after_start_attempt(data_dir: &Path) -> Result<Option<usize>> {
    let data_dir = &fs::canonicalize(data_dir)?;
    if !crate::auth::principal_root_migration_cleanup_pending(data_dir).unwrap_or(true) {
        return Ok(Some(0));
    }
    let binary =
        crate::install_transaction::installed_binary(data_dir, installed_writer_binary(data_dir)?)?
            .context("Migration backup cleanup needs an installed Runtime release.")?;
    let binary = fs::canonicalize(
        binary
            .parent()
            .context("installed Runtime parent is missing")?,
    )?
    .join(
        binary
            .file_name()
            .context("installed Runtime name is missing")?,
    );
    if InstallTransaction::has_pending_recovery(&binary) {
        return Ok(None);
    }
    let Some(coords) = read_private_json::<crate::runtime_control::RuntimeCoords>(
        &crate::runtime_control::gateway_runtime_coord_path(data_dir),
    )
    .ok()
    .filter(|coords| coords.pid == std::process::id()) else {
        return Ok(None);
    };
    finalize_principal_root_migrations_after_ready(
        data_dir,
        &binary,
        None,
        Some((Some(coords.pid), &coords.generation)),
    )
    .await
    .map(Some)
}

async fn finalize_principal_root_migrations_after_ready(
    data_dir: &Path,
    binary: &Path,
    legacy: Option<(&Path, &Path)>,
    expected: Option<(Option<u32>, &str)>,
) -> Result<usize> {
    anyhow::ensure!(
        data_dir.is_absolute() && binary.is_absolute(),
        "Migration cleanup data and installed Runtime paths must be absolute."
    );
    if let Some((plan, backup)) = legacy {
        anyhow::ensure!(
            plan.is_absolute() && backup.is_absolute(),
            "Legacy migration plan and backup paths must be absolute."
        );
    }
    let writer = crate::install_transaction::InstallationGuard::acquire(
        binary
            .parent()
            .context("installed Runtime parent is missing")?,
    )?;
    anyhow::ensure!(
        !InstallTransaction::has_pending_recovery(binary),
        "Retain migration backups until release recovery and Home acceptance finish."
    );
    let source = installed_source(data_dir)?;
    let installed = crate::installed_release::read_without_migration(data_dir, binary, &source)?;
    let coords: crate::runtime_control::RuntimeCoords = read_private_json(
        &crate::runtime_control::gateway_runtime_coord_path(data_dir),
    )?;
    if let Some((pid, generation)) = expected {
        anyhow::ensure!(
            pid == Some(coords.pid) && generation == coords.generation,
            "Migration cleanup belongs to a different Home generation."
        );
    }
    let start = process_start(coords.pid).context("accepted Home has exited")?;
    let port = url::Url::parse(&coords.home_url)?
        .port()
        .context("accepted Home listener port is missing")?;
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    prove_ready(
        &client,
        data_dir,
        port,
        coords.pid,
        &coords.generation,
        &source.installed_version,
        &installed.binary_sha256,
        &home_digest(data_dir)?,
    )
    .await?;
    anyhow::ensure!(
        process_start(coords.pid).as_deref() == Some(start.as_str()),
        "Home process changed during migration cleanup acceptance."
    );
    if let Some((plan, backup)) = legacy {
        crate::auth::reconcile_legacy_principal_root_migration(
            data_dir, plan, backup, binary, &writer,
        )?;
    }
    crate::api::auth_gateway::finalize_configured_principal_root_migrations_with_writer(
        data_dir, binary, &writer,
    )
}

async fn response_bytes(response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    anyhow::ensure!(
        response.status().is_success(),
        "Home readiness request refused"
    );
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            bytes.len().saturating_add(chunk.len()) <= limit,
            "Home readiness response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// The browser Home always listens here; `home --browser` binds this port.
pub const BROWSER_HOME_PORT: u16 = 8090;

/// Home binds `localhost`, which names both loopback addresses. A program holding
/// either one would take Home's browser traffic or leave Home half-bound, so Home
/// refuses to start. A Runtime that still owns this Home's data is left to the host
/// lock, which names it; one that was started for a terminal is named here.
pub fn refuse_browser_home_port_in_use(data_dir: &Path, port: u16) -> Result<()> {
    check_browser_home_port(data_dir, port, std::io::stderr())
}

fn check_browser_home_port(data_dir: &Path, port: u16, output: impl Write) -> Result<()> {
    if let Some(holder) = crate::host_lock::active_host_process(data_dir)? {
        return match crate::runtime_control::held_for_a_terminal(data_dir, &holder) {
            Some(what_helps) => Err(anyhow::anyhow!(what_helps)),
            None => Ok(()),
        };
    }
    let in_use = [
        std::net::IpAddr::from(std::net::Ipv4Addr::LOCALHOST),
        std::net::IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
    ]
    .into_iter()
    .any(|ip| {
        use crate::api::gateway::{port_retry_wait, PORT_TRIES};
        // Same address reuse as Home's own bind, so a closed earlier Home never counts.
        // Another start may hold the port for the moment of this same check.
        (1..=PORT_TRIES).all(|asked| {
            let busy = matches!(
                std::net::TcpListener::bind((ip, port)),
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
            );
            if busy && asked < PORT_TRIES {
                std::thread::sleep(port_retry_wait());
            }
            busy
        })
    });
    if in_use {
        let error = port_in_use_error(port);
        browser_home_port_hint(&error, output);
        return Err(error.into());
    }
    Ok(())
}

// Keep the shared AddrInUse text intact for the supervisor and HTTP clients.
// Only the browser command needs to explain which launcher accepts --addr.
pub(crate) fn browser_home_port_hint(error: &std::io::Error, mut output: impl Write) {
    if error.kind() == std::io::ErrorKind::AddrInUse {
        let _ = writeln!(output, "elastos home --browser uses port {BROWSER_HOME_PORT}. For another address, use elastos gateway --addr localhost:8091.");
    }
}

pub(crate) fn port_in_use_error(port: u16) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::AddrInUse,
        format!("Port {port} is in use, perhaps by another Home on this computer. Stop that one, or start this one with another address."),
    )
}

fn approved_home_url(value: &str, port: u16) -> Result<url::Url> {
    anyhow::ensure!(
        ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .any(|host| value == format!("http://{host}:{port}/home/")),
        "Home listener has not reported an approved readiness URL"
    );
    Ok(url::Url::parse(value)?)
}

#[allow(clippy::too_many_arguments)]
async fn prove_ready(
    client: &reqwest::Client,
    data_dir: &Path,
    home_port: u16,
    pid: u32,
    generation: &str,
    version: &str,
    binary_sha256: &str,
    home_sha256: &str,
) -> Result<()> {
    let coords: crate::runtime_control::RuntimeCoords = read_private_json(
        &crate::runtime_control::gateway_runtime_coord_path(data_dir),
    )?;
    anyhow::ensure!(
        coords.pid == pid
            && coords.is_gateway_runtime()
            && coords.generation == generation
            && coords.binary_sha256 == binary_sha256
            && !coords.attach_secret.is_empty(),
        "Home readiness coordinates differ from the claimed host"
    );
    let metadata: serde_json::Value = serde_json::from_slice(&read_regular_bounded(
        &data_dir.join("host-process.lock"),
        4096,
    )?)?;
    // Local and public Home gateways hold the host lock under their own roles.
    anyhow::ensure!(
        metadata["pid"].as_u64() == Some(u64::from(pid))
            && metadata["generation"].as_str() == Some(generation)
            && matches!(
                metadata["role"].as_str(),
                Some("gateway" | "gateway-public")
            ),
        "Home host lock differs from the claimed generation"
    );
    let home_url = approved_home_url(&coords.home_url, home_port)?;
    let base = crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let health: serde_json::Value = serde_json::from_slice(
        &response_bytes(client.get(base.join("/api/health")?).send().await?, 4096).await?,
    )?;
    anyhow::ensure!(
        health["version"].as_str() == Some(version),
        "Home health version differs from the signed release"
    );
    let attached: serde_json::Value = serde_json::from_slice(
        &response_bytes(
            client
                .post(base.join("/api/auth/attach")?)
                .json(&serde_json::json!({"secret":coords.attach_secret,"scope":"client"}))
                .send()
                .await?,
            16 * 1024,
        )
        .await?,
    )?;
    anyhow::ensure!(
        attached["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "Home control identity refused the private attach secret"
    );
    let served = response_bytes(client.get(home_url).send().await?, 2 * 1024 * 1024).await?;
    anyhow::ensure!(
        digest(&served) == home_sha256,
        "Served Home differs from the installed capsule"
    );
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(all(test, windows))]
#[test]
fn windows_refuses_controller_before_creating_state() {
    let temp = tempfile::tempdir().unwrap();
    let error = controller_directory(temp.path()).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::Unsupported)
    );
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[cfg(test)]
#[test]
fn release_hook_does_not_read_the_low_space_fault_env() {
    let source = include_str!("update_controller.rs");
    let production = source
        .split("#[cfg(test)]\npub(crate) mod tests;")
        .next()
        .expect("production source");
    let name = "ELASTOS_HOME_LOW_SPACE_FAULT";
    let debug_at = production
        .find("#[cfg(debug_assertions)]\nfn injected_home_low_space_fault")
        .expect("debug fault hook");
    let release_at = production
        .find("#[cfg(not(debug_assertions))]\nfn injected_home_low_space_fault")
        .expect("release fault hook");
    assert!(debug_at < release_at);
    let debug_fn = &production[debug_at..release_at];
    assert_eq!(debug_fn.matches(name).count(), 1);
    assert_eq!(
        debug_fn.matches("std::env::var").count(),
        1,
        "debug hook must read the fault variable once"
    );
    let release = &production[release_at..];
    let release_end = release.find("\n}\n").expect("release fault hook end");
    let release_fn = &release[..release_end];
    assert!(
        !release_fn.contains(name),
        "release hook names the fault variable"
    );
    assert!(
        !release_fn.contains("env::"),
        "release hook reads the environment"
    );
    assert!(
        !release[release_end..].contains(name),
        "fault variable appears after the release hook"
    );
    let read = format!("std::env::var(\"{name}\")");
    assert_eq!(production.matches(read.as_str()).count(), 1);
}

#[cfg(test)]
#[test]
fn browser_archive_repair_wait_is_unix_only() {
    let source = include_str!("update_controller.rs");
    let production = source
        .split("#[cfg(test)]\npub(crate) mod tests;")
        .next()
        .expect("production source");
    assert!(
        production.contains("#[cfg(unix)]\nconst BROWSER_ARCHIVE_REPAIR_WAIT"),
        "Unix browser admission is the only caller of the repair wait"
    );
}

#[cfg(test)]
#[test]
fn cutover_boot_binary_is_unix_only() {
    let source = include_str!("update_controller.rs");
    let production = source
        .split("#[cfg(test)]\npub(crate) mod tests;")
        .next()
        .expect("production source");
    assert!(
        production.contains("    #[cfg(unix)]\n    binary: Option<PathBuf>,"),
        "CutoverBoot.binary is read only on Unix"
    );
    assert!(
        production.contains("        #[cfg(unix)]\n        binary: Some(binary.clone()),"),
        "scheduled repair stores the runtime only on Unix"
    );
}

#[cfg(test)]
#[test]
fn restart_home_host_after_archive_repair_covers_non_unix() {
    let source = include_str!("update_controller.rs");
    let production = source
        .split("#[cfg(test)]\npub(crate) mod tests;")
        .next()
        .expect("production source");
    assert!(
        production.contains(
            "#[cfg(not(unix))]\nfn restart_home_host_after_archive_repair(binary: &Path, checksum: &str)"
        ),
        "Home restart after archive repair needs a non-Unix refusal"
    );
}
