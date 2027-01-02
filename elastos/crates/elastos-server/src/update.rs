//! Update logic: signed release fetch over Carrier, platform detection, cache management, and the main update flow.
//!
//! CLI and operator entry points share signed head discovery and admission.

use anyhow::Context as _;
use std::cmp::Ordering;
use std::future::Future;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::pin::Pin;

#[cfg(unix)]
#[cfg(test)]
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
};

use crate::crypto::{verify_release_envelope, verify_release_envelope_against_dids};
use crate::install_transaction::{InstallTransaction, ReleaseFile, RestartPhase};
use crate::install_transaction::{RestartPlan, RestartRecord};
use crate::sources::{
    default_data_dir, default_install_path, load_trusted_sources, normalize_gateways, TrustedSource,
};

/// Each probe starts a fresh file, even when another copy of its bytes ran before.
pub(crate) const INSTALLED_BINARY_VERSION_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(60);
#[cfg(test)]
const TEST_INSTALLED_BINARY_VERSION_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(30);
#[cfg(test)]
tokio::task_local! {
    static TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE: std::time::Duration;
}

#[cfg(unix)]
fn installed_binary_version_timeout() -> std::time::Duration {
    #[cfg(test)]
    {
        TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE
            .try_with(|timeout| *timeout)
            .unwrap_or(TEST_INSTALLED_BINARY_VERSION_TIMEOUT)
    }
    #[cfg(not(test))]
    {
        INSTALLED_BINARY_VERSION_TIMEOUT
    }
}

/// Async callback for fetching a CID or `release-path:<path>` from the trusted source.
pub type FetchFn = Box<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<u8>>> + Send>> + Send + Sync,
>;

/// Builds a large future on the heap from inside this small frame. An unoptimized
/// build otherwise reserves room for every awaited future in its caller's poll
/// frame, and the nested update chain then nears a 2 MiB thread stack.
#[inline(never)]
pub(crate) fn on_heap<F: Future>(build: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(build())
}

/// Async callback for attempting P2P release discovery.
/// `run_update*` allows it `DISCOVERY_DEADLINE` in total, connection setup included;
/// past that, the source counts as not answering. Discovery errors remain terminal.
pub type TryP2pFn = Box<
    dyn Fn(
            TrustedSource,
            String,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Option<DiscoveredHead>>> + Send>>
        + Send
        + Sync,
>;

/// Verified discovery bytes, with a head CID only when the publisher supplied one.
#[derive(Clone, Debug)]
pub struct DiscoveredHead {
    pub head_cid: Option<String>,
    pub bytes: Vec<u8>,
}

pub async fn discover_carrier_release_head(
    client: &crate::carrier::CarrierClient,
    source: &TrustedSource,
) -> anyhow::Result<DiscoveredHead> {
    let announcement = client
        .release_head()
        .await
        .context(UpdateSourceUnavailable)?
        .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_returned_no_release_head")))?;
    resolve_discovered_head(&announcement, source, |cid| async move {
        match cid {
            Some(cid) => client
                .fetch_content(&cid, None)
                .await
                .context(UpdateSourceUnavailable),
            None => client
                .fetch_file("release-head.json")
                .await
                .context(UpdateSourceUnavailable),
        }
    })
    .await
}

/// Total time for Carrier release discovery, connection setup and retry included.
pub const DISCOVERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(45);
/// Time one discovery attempt gets before the single retry.
pub const DISCOVERY_ATTEMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Run one discovery attempt and, when the source gave no answer, one more.
///
/// No answer means the first attempt timed out after `DISCOVERY_ATTEMPT_TIMEOUT`,
/// returned nothing, or failed with `UpdateSourceUnavailable`. Every other error,
/// such as an unauthenticated or inconsistent head, is returned at once. `attempt`
/// must dial a new Carrier connection on each call, so the retry never reuses the
/// connection that just failed. The caller bounds the total time.
pub async fn discover_with_one_retry<F, Fut>(
    mut attempt: F,
) -> anyhow::Result<Option<DiscoveredHead>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<Option<DiscoveredHead>>>,
{
    match tokio::time::timeout(DISCOVERY_ATTEMPT_TIMEOUT, attempt()).await {
        Ok(Ok(Some(head))) => return Ok(Some(head)),
        Ok(Err(error)) if !error.is::<UpdateSourceUnavailable>() => return Err(error),
        Ok(Ok(None)) | Ok(Err(_)) | Err(_) => {}
    }
    tell!("cli.no_answer_yet_trying_again");
    attempt().await
}

async fn resolve_discovered_head<F, Fut>(
    announcement: &serde_json::Value,
    source: &TrustedSource,
    fetch: F,
) -> anyhow::Result<DiscoveredHead>
where
    F: FnOnce(Option<String>) -> Fut,
    Fut: Future<Output = anyhow::Result<Vec<u8>>>,
{
    let field = |name: &str| -> anyhow::Result<Option<&str>> {
        match announcement.get(name) {
            None => Ok(None),
            Some(serde_json::Value::String(value)) => {
                Ok((!value.is_empty()).then_some(value.as_str()))
            }
            Some(_) => anyhow::bail!(say!("cli.invalid_release_announcement_name"), name = name),
        }
    };
    let head_cid = field("head_cid")?;
    let release_cid = field("release_cid")?;
    // Older publishers put the release CID in head_cid. Missing receipt fields
    // also require the signed filename discovery path; explicit CIDs bypass it.
    let distinct_head = head_cid.is_some() && release_cid.is_some() && head_cid != release_cid;
    let bytes = fetch(if distinct_head {
        head_cid.map(str::to_owned)
    } else {
        None
    })
    .await?;
    let publisher = source
        .publisher_dids
        .first()
        .ok_or_else(|| anyhow::anyhow!(say!("cli.trusted_source_has_no_publisher_key")))?;
    let head = verify_release_envelope(&bytes, "elastos.release.head.v1", publisher)
        .map_err(new_publisher_key_hint)?;
    anyhow::ensure!(
        head["payload"]["schema"] == "elastos.release.head/v1",
        say!("cli.unsupported_release_head_schema")
    );
    verify_source_channel(source, head["payload"]["channel"].as_str().unwrap_or(""))?;
    let signed_release = head["payload"]["latest_release_cid"]
        .as_str()
        .filter(|cid| !cid.is_empty())
        .ok_or_else(|| anyhow::anyhow!(say!("cli.release_head_has_no_latest_release_cid")))?;
    if let Some(release) = release_cid {
        anyhow::ensure!(
            release == signed_release,
            say!("cli.release_announcement_differs_from_signed_head")
        );
    }
    let head_cid = match head_cid {
        Some(cid) if !distinct_head && cid == signed_release => None,
        Some(cid) => {
            verify_release_metadata_cid(cid, &bytes)?;
            Some(cid.to_owned())
        }
        None => None,
    };
    Ok(DiscoveredHead { head_cid, bytes })
}

#[derive(Debug)]
pub struct InvalidInstalledVersion;

impl std::fmt::Display for InvalidInstalledVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("cli.installed_release_version_is_invalid_run"))
    }
}
impl std::error::Error for InvalidInstalledVersion {}

pub fn installed_release_version(installed: &str) -> anyhow::Result<Option<semver::Version>> {
    if installed.is_empty() {
        return Ok(None);
    }
    semver::Version::parse(installed)
        .map(Some)
        .map_err(|_| InvalidInstalledVersion.into())
}

/// An empty installed version is the legacy first-install state. Every
/// nonempty version must have exact SemVer syntax before it is compared.
pub fn compare_release_versions(installed: &str, offered: &str) -> anyhow::Result<Ordering> {
    let offered = semver::Version::parse(offered).map_err(|err| {
        anyhow::anyhow!(
            say!("cli.invalid_signed_release_version_offered_err"),
            offered = offered,
            err = err
        )
    })?;
    let Some(installed) = installed_release_version(installed)? else {
        return Ok(Ordering::Greater);
    };
    Ok(offered.cmp_precedence(&installed))
}

/// A canary subscription also follows the same publisher's stable releases, so
/// canary Homes reach each final release; every other subscription is exact.
pub fn verify_source_channel(source: &TrustedSource, signed_channel: &str) -> anyhow::Result<()> {
    let subscribed = if source.channel.trim().is_empty() {
        "stable"
    } else {
        source.channel.trim()
    };
    anyhow::ensure!(
        subscribed == signed_channel || (subscribed == "canary" && signed_channel == "stable"),
        say!("cli.signed_release_channel_signed_channel_differs_2"),
        signed_channel = signed_channel,
        name = source.name,
        subscribed = subscribed,
        quoted_name = crate::install_transaction::shell_quote(&source.name),
        quoted_channel = crate::install_transaction::shell_quote(signed_channel)
    );
    Ok(())
}

/// Installed files keep their signed channel when the subscription changes.
/// Callers separately verify their exact version, head CID and publisher pins.
/// The retired board channel remains valid for its already installed release.
pub fn verify_installed_channel(
    source: &TrustedSource,
    signed_channel: &str,
) -> anyhow::Result<()> {
    elastos_runtime::provider::release_admission::verify_installed_channel(
        &source.channel,
        signed_channel,
    )
}

/// install.sh is the explicit way off a non-public channel such as the retired
/// `jetson-test`, so such a Home may install a stable or canary release. Stable
/// and canary Homes keep the update rule: the installer never moves stable to canary.
fn verify_installer_channel(current: &TrustedSource, signed_channel: &str) -> anyhow::Result<()> {
    const PUBLIC_CHANNELS: [&str; 2] = ["stable", "canary"];
    let subscribed = current.channel.trim();
    if !subscribed.is_empty()
        && !PUBLIC_CHANNELS.contains(&subscribed)
        && PUBLIC_CHANNELS.contains(&signed_channel)
    {
        return Ok(());
    }
    verify_source_channel(current, signed_channel)
}

/// Check metadata fetched by CID against the returned bytes. Published release
/// envelopes fit in one IPFS block; Kubo may encode that block as raw or as a
/// UnixFS File in dag-pb (including the CIDv0 form used by older publishers).
pub fn verify_release_metadata_cid(cid_text: &str, bytes: &[u8]) -> anyhow::Result<()> {
    elastos_namespace::verify_single_block_cid(cid_text, bytes).map_err(anyhow::Error::msg)
}

pub fn format_bytes(bytes: usize) -> String {
    let mut scale = 1_u128;
    let mut unit = 0;
    let units = ["B", "KB", "MB", "GB", "TB"];
    while unit < units.len() - 1
        && (if unit == 0 {
            bytes as u128 >= scale * 1000
        } else {
            (bytes as u128 * 10 + scale / 2) / scale >= 10_000
        })
    {
        scale *= 1000;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if unit == 3 {
        let hundredths = (bytes as u128 * 100 + scale / 2) / scale;
        format!("{}.{:02} GB", hundredths / 100, hundredths % 100)
    } else {
        let tenths = (bytes as u128 * 10 + scale / 2) / scale;
        format!("{}.{} {}", tenths / 10, tenths % 10, units[unit])
    }
}

/// Detect the current platform for release binary selection.
pub fn detect_release_platform() -> &'static str {
    release_platform_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn release_platform_for(os: &str, arch: &str) -> &'static str {
    match (os, arch) {
        ("linux", "x86_64") => "x86_64-linux",
        ("linux", "aarch64") => "aarch64-linux",
        ("macos", "x86_64") => "x86_64-darwin",
        ("macos", "aarch64") => "aarch64-darwin",
        _ => "unknown",
    }
}

// An explicit downgrade preserves a native-only provider paired with a separate,
// unplanned local capsule. Release-owned capsule metadata never protects a
// dropped binary from the removal scheduled by the support plan.
fn filter_rollback_removals(
    data_dir: &Path,
    old_components: &[u8],
    planned: &std::collections::BTreeSet<PathBuf>,
    paths: &mut Vec<(PathBuf, PathBuf)>,
) -> anyhow::Result<()> {
    let old: crate::setup::ComponentsManifest = serde_json::from_slice(old_components)?;
    paths.retain(|(path, staged)| {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return true;
        };
        let folder = Path::new("capsules").join(name);
        !staged.as_os_str().is_empty()
            || path.parent() != Some(Path::new("bin"))
            || old
                .external
                .get(name)
                .is_none_or(|c| c.capsule_metadata.is_some())
            || planned.contains(&folder)
            || !data_dir.join(folder).join("capsule.json").is_file()
    });
    Ok(())
}

pub fn changed_capsule_names(
    old_components: Option<&[u8]>,
    new_components: &[u8],
) -> anyhow::Result<Vec<String>> {
    let new_manifest: crate::setup::ComponentsManifest = serde_json::from_slice(new_components)?;
    let Some(old_bytes) = old_components else {
        return Ok(Vec::new());
    };
    let old_manifest: crate::setup::ComponentsManifest = serde_json::from_slice(old_bytes)?;

    let mut changed = Vec::new();
    for (name, new_entry) in &new_manifest.capsules {
        match old_manifest.capsules.get(name) {
            Some(old_entry) if old_entry.cid == new_entry.cid => {}
            _ => changed.push(name.clone()),
        }
    }
    for name in old_manifest.capsules.keys() {
        if !new_manifest.capsules.contains_key(name) {
            changed.push(name.clone());
        }
    }
    changed.sort();
    changed.dedup();
    Ok(changed)
}

mod candidate;
pub(crate) use candidate::VersionCheckTimeout;
#[cfg(unix)]
use candidate::{came_to_an_end, DoesNotRunHere};
#[cfg(unix)]
pub(crate) use candidate::{is_tried_now, CANDIDATE_CHECK};
use candidate::{update_program_starts, verify_candidate_before_migration};

#[cfg(unix)]
async fn verify_installed_binary_version(
    bin_path: &Path,
    checksum: &str,
    expected_version: &str,
    timeout: std::time::Duration,
) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    use tokio::io::AsyncReadExt;

    let prepared = crate::setup::verified_executable::VerifiedExecutable::prepare_for_probe(
        bin_path, checksum,
    )?;
    // A candidate answers one question with no Home folder and no connection.
    let plan = elastos_runtime::provider::FencePlan::helper(None, Default::default())
        .map_err(anyhow::Error::msg)?;
    // Without a box the program was not tried, so this says nothing about it.
    let confined = prepared.confined_command(plan);
    let confined = confined
        .with_context(|| format!("failed to run installed binary {}", bin_path.display()))?;
    let mut command = tokio::process::Command::from(confined);
    command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command.as_std_mut().process_group(0);
    #[cfg(test)]
    if candidate::TEST_START.try_with(|_| ()).is_ok() {
        command.stdin(std::process::Stdio::piped());
    }
    let mut child = crate::install_transaction::retry_text_file_busy_async(|| command.spawn())
        .await
        .map_err(|error| {
            // The file is there and held, so what is missing is what loads it.
            let not_loaded = error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ENOEXEC);
            let told = anyhow::anyhow!(
                "failed to run installed binary {}: {error}",
                bin_path.display()
            );
            match not_loaded {
                true => DoesNotRunHere(told).into(),
                false => told,
            }
        })?;
    let pid = child.id().expect("spawned version probe has a PID");
    #[cfg(test)]
    if let Some(input) = child.stdin.take() {
        candidate::TEST_START.with(|tx| tx.take().unwrap().send((pid, input)).unwrap());
    }
    let mut stdout = child.stdout.take().unwrap().take(4097);
    let mut stderr = child.stderr.take().unwrap().take(4097);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = tokio::time::timeout(timeout, async {
        // Keep the leader unreaped until pipe admission has finished. Its PID
        // then anchors the owned process group throughout any timeout cleanup.
        tokio::try_join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err))?;
        if out.len() > 4096 || err.len() > 4096 {
            return Err(std::io::Error::other(
                "installed binary version check exceeded its output limit",
            ));
        }
        child.wait().await
    })
    .await;
    let status = match result {
        Ok(Ok(status)) => status,
        failure => {
            // The probe owns this process group, including children that retain its pipes.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            match failure {
                Err(_) => return Err(VersionCheckTimeout(timeout).into()),
                Ok(Err(error)) => return Err(error.into()),
                _ => unreachable!(),
            }
        }
    };
    anyhow::ensure!(
        came_to_an_end(status),
        "installed binary version check was ended from outside"
    );
    verify_installed_binary_version_output(bin_path, expected_version, status.success(), &out, &err)
        .map_err(|error| DoesNotRunHere(error).into())
}

#[cfg(windows)]
async fn verify_installed_binary_version(
    _bin_path: &Path,
    _expected_version: &str,
) -> anyhow::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "update executable process tree custody is unsupported on Windows",
    )
    .into())
}

#[cfg(unix)]
fn verify_installed_binary_version_output(
    bin_path: &Path,
    expected_version: &str,
    success: bool,
    stdout: &[u8],
    stderr: &[u8],
) -> anyhow::Result<()> {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let combined = format!("{}{}", stdout, stderr).trim().to_string();

    if !success {
        anyhow::bail!(
            say!("cli.installed_binary_version_check_failed_at_bin"),
            bin_path = bin_path.display(),
            combined = if combined.is_empty() {
                "<no output>"
            } else {
                &combined
            }
        );
    }

    if stdout.trim() != format!("elastos {expected_version}") || !stderr.is_empty() {
        anyhow::bail!(
            say!("cli.installed_binary_version_mismatch_at_bin_path"),
            bin_path = bin_path.display(),
            expected_version = expected_version,
            combined = if combined.is_empty() {
                "<no output>"
            } else {
                &combined
            }
        );
    }

    Ok(())
}

fn source_binary(data_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let sources = load_trusted_sources(data_dir)?;
    Ok(sources.default_source().map(|source| {
        if source.install_path.is_empty() {
            default_install_path()
        } else {
            PathBuf::from(&source.install_path)
        }
    }))
}

/// The programs beside which an update of this Home is open: what a failure
/// names and what the next `elastos update` finishes. This command works where
/// the trusted source points. The controller's receipt can name another place,
/// and is all there is while the sources are replaced.
fn pending_binaries(data_dir: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let retained = crate::update_controller::installed_writer_binary(data_dir);
    [source_binary(data_dir), retained]
        .into_iter()
        .filter_map(|found| found.ok().flatten())
        .filter(|binary| crate::install_transaction::has_own_pending_recovery(data_dir, binary))
}

/// Restore an interrupted offline installation before opening release transport.
/// Check-only callers retain their read-only behavior by omitting this hook.
pub fn recover_pending_installation(data_dir: &Path) -> anyhow::Result<()> {
    for binary in pending_binaries(data_dir) {
        let transaction = InstallTransaction::acquire(data_dir, &binary)?;
        let _offline = transaction.recovery_lock()?;
        transaction
            .recover()
            .map_err(|error| crate::install_transaction::explain_recovery(&binary, error))?;
    }
    Ok(())
}

/// A new publisher key is trusted only through an explicit install.sh run.
fn new_publisher_key_hint(error: anyhow::Error) -> anyhow::Error {
    if error.to_string().starts_with("Signer key mismatch") {
        anyhow::anyhow!(
            say!("cli.error_this_release_is_signed_by_a_new"),
            error = error
        )
    } else {
        error
    }
}

/// Holds the file-move claim while the journal is written. A busy claim refuses
/// before any release file is staged.
fn prepare_release(
    transaction: &InstallTransaction,
    files: &[(ReleaseFile, &[u8])],
) -> anyhow::Result<()> {
    let _file_move = crate::update_controller::claim_file_move_for_update(transaction.data_dir())?;
    transaction.prepare(files)
}

/// install.sh hands its verified candidate to the shared installation writer.
/// `check` restores an interrupted install and admits the release before the
/// installer stops this Home. The installer leaves components.json to setup.
pub fn install_release(
    data_dir: &Path,
    binary: &Path,
    candidate: [&Path; 4],
    check: bool,
) -> anyhow::Result<()> {
    let [executable, sources, head, release] = candidate.map(std::fs::read);
    let (executable, sources, head, release) = (executable?, sources?, head?, release?);
    let config: crate::sources::TrustedSourcesConfig = serde_json::from_slice(&sources)?;
    let source = config
        .default_source()
        .context("installer trusted source is missing")?;
    crate::installed_release::admit_candidate(binary, source, &executable, &head, &release)?;
    // A refused path must not gain an installation lock, so compare before taking it.
    if let Some(current) = installed_source(data_dir) {
        ensure_recorded_install_path(&current, binary)?;
    }
    let mut transaction = InstallTransaction::acquire(data_dir, binary)?;
    crate::update_controller::drop_cut_request(transaction.data_dir())?;
    if transaction.restart_record_if_any()?.is_some()
        || crate::update_controller::has_queued_update(transaction.data_dir())?
    {
        anyhow::bail!(say!("cli.a_home_update_is_still_in_progress_open_home"));
    }
    if InstallTransaction::has_pending_recovery(transaction.binary_path()) {
        // Restore an interrupted install or update before this release is admitted.
        let offline = crate::host_lock::acquire_host_process_lock(
            transaction.data_dir(),
            "update",
            "offline",
        )?;
        transaction.recover()?;
        drop((offline, transaction));
        // Recovery keeps its journal's layout; the next writer selects the current one.
        transaction = InstallTransaction::acquire(data_dir, binary)?;
    }
    if let Some(current) = installed_source(transaction.data_dir()) {
        ensure_recorded_install_path(&current, transaction.binary_path())?;
        anyhow::ensure!(
            compare_release_versions(&current.installed_version, &source.installed_version)?
                != Ordering::Less,
            say!("cli.release_installed_version_is_older_than_the"),
            installed_version = source.installed_version,
            installed_version_2 = current.installed_version
        );
        verify_installer_channel(&current, &source.channel)?;
    } else {
        // Without a release record an existing Runtime could be newer than this one.
        anyhow::ensure!(
            std::fs::symlink_metadata(transaction.binary_path()).is_err(),
            say!("cli.binary_is_installed_but_this_homes_release"),
            binary = binary.display()
        );
    }
    #[cfg(unix)]
    crate::api::auth_gateway::verify_roots_can_be_protected(transaction.data_dir())
        .context("this installation was not changed")?;
    if check {
        return Ok(());
    }
    let _offline =
        crate::host_lock::acquire_host_process_lock(transaction.data_dir(), "update", "offline")?;
    #[cfg(unix)]
    crate::update_controller::drop_receipt_from_elsewhere(
        transaction.data_dir(),
        transaction.binary_path(),
    )?;
    prepare_release(
        &transaction,
        &[
            (ReleaseFile::RuntimeBinary, executable.as_slice()),
            (ReleaseFile::Sources, sources.as_slice()),
            (ReleaseFile::ReleaseHead, head.as_slice()),
            (ReleaseFile::ReleaseManifest, release.as_slice()),
        ],
    )?;
    transaction.commit_checked(|| Ok(()))
}

fn installed_source(data_dir: &Path) -> Option<crate::sources::TrustedSource> {
    load_trusted_sources(data_dir)
        .ok()
        .and_then(|config| config.default_source().cloned())
        .filter(|current| !current.installed_version.is_empty())
}

fn ensure_recorded_install_path(
    current: &crate::sources::TrustedSource,
    binary: &Path,
) -> anyhow::Result<()> {
    let installed = Path::new(&current.install_path);
    let requested = binary
        .parent()
        .and_then(|parent| std::fs::canonicalize(parent).ok())
        .zip(binary.file_name())
        .map(|(parent, name)| parent.join(name));
    if let (Some(Ok(parent)), Some(name), Some(requested)) = (
        installed.parent().map(std::fs::canonicalize),
        installed.file_name(),
        requested,
    ) {
        anyhow::ensure!(
            parent.join(name) == requested || owned_by_another_account(&parent),
            say!("cli.this_homes_runtime_is_installed_at_installed"),
            installed = installed.display(),
            parent = parent.display()
        );
    }
    Ok(())
}

/// A Home that was copied from another account still names that account's
/// program. This account cannot install there, and has its own place.
#[cfg(unix)]
fn owned_by_another_account(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: geteuid has no preconditions.
    let own = unsafe { libc::geteuid() };
    std::fs::metadata(folder).is_ok_and(|folder| folder.uid() != own)
}

#[cfg(not(unix))]
fn owned_by_another_account(_folder: &Path) -> bool {
    false
}

/// Main update flow. Discovers the latest release, verifies signatures, and installs.
#[allow(clippy::too_many_arguments)]
pub async fn run_update(
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    run_update_for_data_dir(
        &data_dir,
        fetch_fn,
        try_p2p_fn,
        check_only,
        head_cid_override,
        version,
        auto_confirm,
        force,
        false,
    )
    .await
}

/// Main update flow using an explicit runtime data dir.
#[allow(clippy::too_many_arguments)]
pub async fn run_update_for_data_dir(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
    repair_invalid_version: bool,
) -> anyhow::Result<()> {
    run_update_for_data_dir_in_context(
        data_dir,
        fetch_fn,
        try_p2p_fn,
        check_only,
        head_cid_override,
        version,
        auto_confirm,
        force,
        repair_invalid_version,
        crate::setup::FirstPartyCarrierContext::Setup,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_update_for_data_dir_in_context(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
    repair_invalid_version: bool,
    carrier_context: crate::setup::FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    run_update_for_data_dir_with_mode(
        data_dir,
        fetch_fn,
        try_p2p_fn,
        check_only,
        head_cid_override,
        version,
        auto_confirm,
        force,
        repair_invalid_version,
        carrier_context,
        ApplyMode::Normal,
    )
    .await
}

/// Internal foundation for a Home restart owner that has stopped Runtime.
/// This uses the normal signed discovery and admission flow, then stages an
/// offline transaction with unchanged support assets. The caller owns restart
/// and installed Home acceptance.
#[allow(clippy::too_many_arguments)]
pub async fn run_frozen_update_for_data_dir(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
) -> anyhow::Result<()> {
    run_update_for_data_dir_with_mode(
        data_dir,
        fetch_fn,
        try_p2p_fn,
        check_only,
        head_cid_override,
        version,
        auto_confirm,
        force,
        false,
        crate::setup::FirstPartyCarrierContext::Setup,
        ApplyMode::FrozenOffline,
    )
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApplyMode {
    Normal,
    FrozenOffline,
}

#[derive(Debug)]
pub struct UpdateSourceUnavailable;
impl std::fmt::Display for UpdateSourceUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the release source did not answer")
    }
}
impl std::error::Error for UpdateSourceUnavailable {}

/// Wraps a release-check error with a typed marker while keeping its text and chain.
macro_rules! release_check_marker {
    ($(#[$meta:meta])* $name:ident, $helper:ident) => {
        $(#[$meta])*
        #[derive(Debug)]
        pub(crate) struct $name(anyhow::Error);
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                if f.alternate() {
                    write!(f, "{:#}", self.0)
                } else {
                    write!(f, "{}", self.0)
                }
            }
        }
        impl std::error::Error for $name {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                self.0.chain().nth(1)
            }
        }
        pub(crate) fn $helper<T>(result: anyhow::Result<T>) -> anyhow::Result<T> {
            result.map_err(|error| $name(error).into())
        }
    };
}

release_check_marker!(
    /// The publisher's signed statement refuses this release (signature or signer,
    /// channel, binding, version order, admission). Retrying it can never succeed.
    ReleaseRefused,
    refused
);
release_check_marker!(
    /// Fetched bytes differ from what the publisher signed. Transport corruption can
    /// cause this, so a retry may succeed.
    DownloadMismatch,
    mismatched
);
release_check_marker!(
    /// A signed, verified release this updater cannot apply: a newer components
    /// format or kind. The publisher's install command applies it once; retrying
    /// here never succeeds.
    InstallerRequired,
    installer_marked
);

/// The command that installs the publisher's current release over this Home:
/// install.sh under the publisher gateway this Home was installed from. The URL
/// is built with URL operations (no query, fragment or credentials) and passed
/// to the shell as one single-quoted word, whatever the gateway text holds.
pub(crate) fn install_command(source: &TrustedSource) -> Option<String> {
    source.gateways.iter().find_map(|gateway| {
        let mut url = url::Url::parse(gateway.trim()).ok()?;
        if url.scheme() != "https" || url.host_str().is_none() {
            return None;
        }
        url.set_query(None);
        url.set_fragment(None);
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push("install.sh");
        Some(format!(
            "curl -fsSL '{}' | bash",
            url.as_str().replace('\'', r"'\''")
        ))
    })
}

/// Says plainly that `version` needs the install command once, and prints it.
pub(crate) fn installer_required<T>(
    source: &TrustedSource,
    version: &str,
    result: anyhow::Result<T>,
) -> anyhow::Result<T> {
    let command = install_command(source)
        .map(|command| {
            format!(
                say!("cli.run_this_once_command"),
                command = format!("{command}{}", source.install_place())
            )
        })
        .unwrap_or_else(|| say!("cli.run_the_publishers_install_command_install_sh").into());
    installer_marked(result.map_err(|error| {
        error.context(format!(
            say!("cli.elastos_version_needs_the_install_command"),
            version = version,
            command = command
        ))
    }))
}

pub(crate) const DOWNLOAD_MESSAGE: &str = say!("cli.downloading_the_update_home_restarts_when_the");

pub(crate) trait RestartOwner: Send {
    fn progress(&self, phase: &str, message: &str) -> anyhow::Result<()>;
    fn checking_version(&self) -> anyhow::Result<()> {
        self.progress("verifying", say!("cli.version_check_in_progress"))
    }
    /// The signed payload count and its fixed total, when known.
    fn download_plan(&self, completed: u64, total: Option<u64>) -> anyhow::Result<()>;

    fn plan(
        &self,
        support_sha256: String,
        previous_version: &str,
        candidate_version: &str,
    ) -> anyhow::Result<RestartPlan>;
    fn start<'a>(
        &'a mut self,
        transaction: &'a InstallTransaction,
        record: RestartRecord,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>>;
    fn stop<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>>;
    /// An error when the Home that `start` proved ready has ended since.
    fn started_home_runs(&self) -> anyhow::Result<()>;
}

pub(crate) async fn run_restarting_update(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    head_cid: String,
    owner: &mut dyn RestartOwner,
) -> anyhow::Result<()> {
    run_update_with_restart(
        data_dir,
        fetch_fn,
        None,
        false,
        Some(head_cid),
        env!("ELASTOS_VERSION"),
        true,
        false,
        false,
        crate::setup::FirstPartyCarrierContext::Setup,
        ApplyMode::FrozenOffline,
        Some(owner),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_update_for_data_dir_with_mode(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
    repair_invalid_version: bool,
    carrier_context: crate::setup::FirstPartyCarrierContext,
    apply_mode: ApplyMode,
) -> anyhow::Result<()> {
    on_heap(|| {
        run_update_with_restart(
            data_dir,
            fetch_fn,
            try_p2p_fn,
            check_only,
            head_cid_override,
            version,
            auto_confirm,
            force,
            repair_invalid_version,
            carrier_context,
            apply_mode,
            None,
        )
    })
    .await
    .map_err(|error| match pending_binaries(data_dir).next() {
        // A refused release changed nothing, and its own words are the answer.
        Some(binary) if !error.is::<ReleaseRefused>() => {
            crate::install_transaction::explain_recovery(&binary, error)
        }
        _ => error,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_update_with_restart(
    data_dir: &Path,
    fetch_fn: &FetchFn,
    try_p2p_fn: Option<&TryP2pFn>,
    check_only: bool,
    head_cid_override: Option<String>,
    version: &str,
    auto_confirm: bool,
    force: bool,
    repair_invalid_version: bool,
    carrier_context: crate::setup::FirstPartyCarrierContext,
    apply_mode: ApplyMode,
    restart_owner: Option<&mut dyn RestartOwner>,
) -> anyhow::Result<()> {
    let explicit_rollback = force && head_cid_override.is_some();
    if !check_only && restart_owner.is_none() {
        crate::update_controller::refuse_beside_system_update(data_dir)?;
    }
    if !check_only && !explicit_rollback {
        recover_pending_installation(data_dir)?;
    }
    let sources = load_trusted_sources(data_dir)?;
    let source = sources
        .default_source()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!(say!("cli.no_trusted_source_configured_run_elastos")))?;
    let primary_publisher = source.publisher_dids.first().cloned().ok_or_else(|| {
        anyhow::anyhow!(
            say!("cli.trusted_source_name_has_no_publisher_did"),
            name = source.name
        )
    })?;

    let current_version = source.installed_version.clone();
    if !repair_invalid_version {
        installed_release_version(&current_version)?;
    }

    tell!("cli.elastos_update_v_version", version = version);
    let installed_display = if current_version.is_empty() {
        "unknown"
    } else {
        &current_version
    };
    tell!(
        "cli.installed_release_installed_display",
        installed_display = installed_display
    );
    if !current_version.is_empty() && current_version != version {
        tell!(
            "cli.running_binary_version_differs_from_installed",
            version = version
        );
    }
    println!();

    // 2. Resolve release head
    let mut resolved_head_cid: Option<String> = None;
    let mut discovered_head_bytes: Option<Vec<u8>> = None;
    let discovery_method = if let Some(ref cid) = head_cid_override {
        resolved_head_cid = Some(cid.clone());
        if force {
            tell!("cli.rollback_to_head_cid_cid", cid = cid);
            "rollback (--rollback-to)"
        } else {
            tell!("cli.using_provided_head_cid_cid", cid = cid);
            "manual (--head-cid)"
        }
    } else {
        // Discover the signed head over Carrier.
        let mut resolved: Option<&str> = None;
        if let Some(p2p_fn) = try_p2p_fn {
            tell!("cli.checking_for_updates");
            if !source.connect_ticket.is_empty() {
                tell!("cli.bootstrap_direct_publisher_ticket_configured");
            }
            resolved = match tokio::time::timeout(
                DISCOVERY_DEADLINE,
                p2p_fn(source.clone(), primary_publisher.clone()),
            )
            .await
            {
                Ok(Ok(Some(head))) => {
                    resolved_head_cid = head.head_cid;
                    discovered_head_bytes = Some(head.bytes);
                    Some("release source")
                }
                Ok(Err(error)) if !error.is::<UpdateSourceUnavailable>() => return Err(error),
                Ok(Ok(None)) | Ok(Err(_)) | Err(_) => None,
            };
        }

        // Covers both an unreachable source and one that did not answer in time.
        resolved.ok_or_else(|| {
            anyhow::anyhow!(say!("cli.could_not_discover_updates_the_release_source"))
        })?
    };

    // 3. Fetch or reuse release-head.json
    let head_bytes = if let Some(bytes) = discovered_head_bytes {
        bytes
    } else {
        let head_cid = resolved_head_cid
            .clone()
            .ok_or_else(|| anyhow::anyhow!(say!("cli.no_release_head_cid_resolved")))?;
        tell!(
            "cli.fetching_release_head_head_cid",
            head_cid = &head_cid[..12.min(head_cid.len())]
        );
        fetch_fn(head_cid).await?
    };
    if let Some(cid) = resolved_head_cid.as_deref() {
        mismatched(verify_release_metadata_cid(cid, &head_bytes))?;
    }

    // 4. Verify signature
    let head = refused(
        verify_release_envelope(&head_bytes, "elastos.release.head.v1", &primary_publisher)
            .map_err(new_publisher_key_hint),
    )?;

    let head_version = head["payload"]["version"].as_str().unwrap_or("unknown");
    refused(verify_source_channel(
        &source,
        head["payload"]["channel"].as_str().unwrap_or(""),
    ))?;
    let release_cid = head["payload"]["latest_release_cid"].as_str().unwrap_or("");
    let release_object_cid = optional_release_object_cid(&head)?;

    on_heap(|| {
        run_upgrade_with_restart(
            fetch_fn,
            &head,
            &head_bytes,
            resolved_head_cid.as_deref(),
            head_version,
            release_cid,
            release_object_cid,
            &current_version,
            &source,
            data_dir,
            check_only,
            auto_confirm,
            force,
            repair_invalid_version,
            explicit_rollback,
            discovery_method,
            carrier_context,
            apply_mode,
            restart_owner,
        )
    })
    .await
}

/// Bind a verified release envelope to the exact bytes chosen by its signed head.
/// This digest is additional envelope evidence; the CID remains content identity.
pub(crate) fn verify_release_binding(
    head: &serde_json::Value,
    release_bytes: &[u8],
    release: &serde_json::Value,
) -> anyhow::Result<()> {
    elastos_runtime::provider::release_admission::verify_release_binding(
        head,
        release_bytes,
        release,
    )
}

/// Fetches the release-pinned Community network by its pinned CID with the
/// other release downloads. A Home that keeps its own collaboration state
/// fetches nothing.
async fn fetch_release_network_for_update(
    data_dir: &Path,
    manifest: &crate::setup::ComponentsManifest,
    fetch_fn: &FetchFn,
) -> anyhow::Result<Option<Vec<u8>>> {
    crate::collaboration_release_network::fetch_release_network(
        data_dir,
        manifest.collaboration_network.as_ref(),
        |pin| fetch_fn(pin.head_cid.clone()),
    )
    .await
}

/// Plain next step after a terminal update or rollback: Home is stopped and
/// this exact command starts it from the installed binary.
fn home_stopped_line(bin_path: &Path) -> String {
    let binary = bin_path.display().to_string();
    let binary = if binary.contains(char::is_whitespace) || binary.contains('\'') {
        format!("'{}'", binary.replace('\'', r"'\''"))
    } else {
        binary
    };
    format!(
        say!("cli.home_is_stopped_start_it_with_binary_home"),
        binary = binary
    )
}

/// The CLI update and Home's System update join the release-pinned network.
/// The offline hop without a restart owner admits only an unchanged pin.
fn joins_release_network(apply_mode: ApplyMode, has_restart_owner: bool) -> bool {
    apply_mode == ApplyMode::Normal || has_restart_owner
}

/// Joins or advances the release-pinned Community network from bytes fetched
/// before Home stopped or the binary changed.
fn join_release_network(
    data_dir: &Path,
    manifest: &crate::setup::ComponentsManifest,
    fetched: Option<&[u8]>,
) -> anyhow::Result<crate::collaboration_release_network::ReleaseNetworkOutcome> {
    let outcome = crate::collaboration_release_network::install_fetched_release_network(
        data_dir,
        manifest.collaboration_network.as_ref(),
        fetched,
    )?;
    tracing::debug!(?outcome, "release collaboration network applied");
    Ok(outcome)
}

/// The stored head CID after discovery. None clears the old one.
fn stored_head_cid(resolved_head_cid: Option<&str>) -> String {
    resolved_head_cid.map(str::to_string).unwrap_or_default()
}

/// Execute upgrade from a verified release head.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
async fn run_upgrade_from_head(
    fetch_fn: &FetchFn,
    head: &serde_json::Value,
    head_bytes: &[u8],
    resolved_head_cid: Option<&str>,
    version: &str,
    release_cid: &str,
    release_object_cid: Option<&str>,
    current_version: &str,
    source: &TrustedSource,
    data_dir: &std::path::Path,
    check_only: bool,
    auto_confirm: bool,
    force: bool,
    discovery_method: &str,
    carrier_context: crate::setup::FirstPartyCarrierContext,
    apply_mode: ApplyMode,
) -> anyhow::Result<()> {
    run_upgrade_with_restart(
        fetch_fn,
        head,
        head_bytes,
        resolved_head_cid,
        version,
        release_cid,
        release_object_cid,
        current_version,
        source,
        data_dir,
        check_only,
        auto_confirm,
        force,
        false,
        force && resolved_head_cid.is_some(),
        discovery_method,
        carrier_context,
        apply_mode,
        None,
    )
    .await
}

/// Fetch and admit Runtime bytes before component payloads are requested.
async fn fetch_verified_update_binary(
    fetch_fn: &FetchFn,
    binary_info: &serde_json::Value,
    release_platform: &str,
    restart_owner: Option<&mut dyn RestartOwner>,
) -> anyhow::Result<Vec<u8>> {
    let binary_cid = binary_info["cid"]
        .as_str()
        .context(say!("cli.binary_cid_missing"))?;
    let binary_sha256 = binary_info["sha256"]
        .as_str()
        .context(say!("cli.binary_sha_256_missing"))?;
    let binary_size = binary_info["size"].as_u64();
    tell!(
        "cli.downloading_elastos_for_release_platform",
        release_platform = release_platform,
        format_bytes = binary_size
            .map(|n| format!(" ({})", format_bytes(n as usize)))
            .unwrap_or_default()
    );
    if let Some(owner) = restart_owner.as_ref() {
        owner.progress("downloading", DOWNLOAD_MESSAGE)?;
    }
    let binary_data = fetch_fn(binary_cid.to_string()).await?;
    if let Some(owner) = restart_owner.as_ref() {
        owner.checking_version()?;
    }
    tell!(
        "cli.downloaded_binary_data",
        binary_data = format_bytes(binary_data.len())
    );

    // Verify SHA-256
    {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(&binary_data);
        let actual = hex::encode(hash);
        if actual != binary_sha256 {
            return mismatched(Err(anyhow::anyhow!(
                say!("cli.binary_sha_256_mismatch_expected_binary"),
                binary_sha256 = binary_sha256,
                actual = actual
            )));
        }
    }
    tell!("cli.binary_verified_sha_256");

    mismatched(crate::installed_release::admit_descriptor(
        binary_info,
        binary_sha256,
        binary_data.len() as u64,
    ))?;
    Ok(binary_data)
}

/// The signed bytes one update downloads, when the release states them all.
fn download_total(
    program: &serde_json::Value,
    components: Option<u64>,
    support: Option<u64>,
) -> Option<u64> {
    program["size"]
        .as_u64()?
        .checked_add(components?)?
        .checked_add(support?)
}

#[allow(clippy::too_many_arguments)]
async fn run_upgrade_with_restart(
    fetch_fn: &FetchFn,
    head: &serde_json::Value,
    head_bytes: &[u8],
    resolved_head_cid: Option<&str>,
    version: &str,
    release_cid: &str,
    release_object_cid: Option<&str>,
    current_version: &str,
    source: &TrustedSource,
    data_dir: &Path,
    check_only: bool,
    auto_confirm: bool,
    force: bool,
    repair_invalid_version: bool,
    explicit_rollback: bool,
    discovery_method: &str,
    carrier_context: crate::setup::FirstPartyCarrierContext,
    apply_mode: ApplyMode,
    mut restart_owner: Option<&mut dyn RestartOwner>,
) -> anyhow::Result<()> {
    // Admit the exact signed publication before check-only/version success or artifacts.
    if release_cid.is_empty() {
        return refused(Err(anyhow::anyhow!(say!(
            "cli.release_head_has_no_latest_release_cid"
        ))));
    }
    tell!(
        "cli.fetching_release_release_cid",
        release_cid = &release_cid[..12.min(release_cid.len())]
    );
    let release_bytes = fetch_fn(release_cid.to_string()).await?;
    mismatched(verify_release_metadata_cid(release_cid, &release_bytes))?;

    // Verify the chosen envelope, then its binding to the already verified head.
    let (release, signer_did) = refused(
        verify_release_envelope_against_dids(
            &release_bytes,
            "elastos.release.v1",
            &source.publisher_dids,
        )
        .map_err(new_publisher_key_hint),
    )?;
    refused(verify_release_binding(head, &release_bytes, &release))?;
    refused(verify_source_channel(
        source,
        head["payload"]["channel"].as_str().unwrap_or(""),
    ))?;
    tell!("cli.release_signer_signer_did", signer_did = signer_did);

    // 5. Compare versions
    println!();
    tell!("cli.latest_available_version", version = version);
    let shown = if current_version.is_empty() {
        told!("cli.unknown")
    } else {
        current_version
    };
    tell!(
        "cli.installed_release_current_version",
        current_version = shown
    );

    let repair_version =
        repair_invalid_version && installed_release_version(current_version).is_err();
    let installed_version = if repair_version {
        let binary = if source.install_path.is_empty() {
            default_install_path()
        } else {
            PathBuf::from(&source.install_path)
        }
        .canonicalize()?;
        let installed = crate::installed_release::read_without_migration_for_update(
            data_dir, &binary, source, true,
        )?;
        let installed_head: serde_json::Value = serde_json::from_slice(&installed.head)?;
        installed_head["payload"]["version"]
            .as_str()
            .context(say!("cli.installed_signed_version_missing"))?
            .to_owned()
    } else {
        current_version.to_owned()
    };
    let version_order = compare_release_versions(&installed_version, version)?;
    if version_order == Ordering::Less && !force {
        return refused(Err(anyhow::anyhow!(
            say!("cli.signed_release_version_is_older_than"),
            version = version,
            installed_version = installed_version
        )));
    }
    // Refuse before check-only success or any artifact download. Keep the
    // malformed-v1 refusal for explicit Undo, but never use v1 for admission.
    refused((|| {
        let payload = &release["payload"];
        let records =
            crate::capsule_record::CapsuleRecords::from_release(payload, &source.publisher_dids);
        if explicit_rollback
            && !repair_invalid_version
            && version_order == Ordering::Less
            && restart_owner.is_none()
            && records
                .as_ref()
                .is_err_and(|error| error.is::<crate::capsule_record::UpdateRequired>())
        {
            crate::capsule_record::validate_rollback_archive_records(
                payload,
                &source.publisher_dids,
            )?;
        }
        // Every release with signed app records can open keys the owner protected
        // with a Home passphrase. An older one would make new keys and lose access.
        if explicit_rollback
            && version_order == Ordering::Less
            && records
                .as_ref()
                .is_err_and(|error| error.is::<crate::capsule_record::UpdateRequired>())
        {
            #[cfg(unix)]
            let protected = crate::wallet_key_custody::passphrase_set(data_dir);
            #[cfg(not(unix))]
            let protected = false;
            let reason = if protected {
                say!("cli.that_version_cannot_open_keys_protected_by_a")
            } else {
                say!("cli.that_version_has_no_signed_app_records_so")
            };
            anyhow::bail!(
                say!("cli.this_home_cannot_go_back_from_installed"),
                installed_version = installed_version,
                version = version,
                reason = reason,
                updaterequired = crate::capsule_record::UpdateRequired
            );
        }
        records
    })())?;
    if version_order == Ordering::Equal && !force && !repair_version {
        if !check_only && apply_mode == ApplyMode::Normal {
            on_heap(|| repair_current_release(data_dir, source, fetch_fn, carrier_context)).await?;
        }
        println!();
        tell!("cli.installed_release_is_up_to_date");
        return Ok(());
    }

    // Show update plan
    let is_rollback = force && version_order != Ordering::Greater;
    println!();
    if is_rollback {
        tell!("cli.rollback_plan");
    } else {
        tell!("cli.update_plan");
    }
    println!(
        "    {} → {}{}",
        shown,
        version,
        if is_rollback {
            told!("cli.rollback")
        } else {
            ""
        }
    );
    tell!("cli.source_name_2", name = source.name);
    tell!(
        "cli.channel_channel_9",
        channel = if source.channel.is_empty() {
            told!("cli.stable")
        } else {
            &source.channel
        }
    );
    tell!(
        "cli.discovery_discovery_method",
        discovery_method = discovery_method
    );
    if let Some(cid) = resolved_head_cid {
        tell!("cli.head_cid", cid = &cid[..12.min(cid.len())]);
    }
    tell!(
        "cli.release_release_cid_2",
        release_cid = &release_cid[..12.min(release_cid.len())]
    );
    if let Some(cid) = release_object_cid {
        tell!("cli.release_object_cid_2", cid = &cid[..12.min(cid.len())]);
    }

    if check_only {
        println!();
        let selection = match resolved_head_cid {
            Some(cid) if explicit_rollback => {
                format!(" --rollback-to {}", cid::Cid::try_from(cid)?)
            }
            _ => String::new(),
        };
        tell!("cli.run_elastos_update_to_install", selection = selection);
        return Ok(());
    }

    // Confirmation prompt (unless --yes or piped stdin)
    if !auto_confirm && std::io::stdin().is_terminal() {
        eprint!("{}", said!("cli.proceed_y_n"));
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            tell!("cli.update_cancelled");
            return Ok(());
        }
    }

    println!();
    tell!(
        "cli.installing_current_version_version",
        current_version = current_version,
        version = version
    );

    // 8. Download binary for current platform
    let release_platform = detect_release_platform();
    let component_platform = crate::setup::detect_platform();
    let platform = &release["payload"]["platforms"][release_platform];
    for program in crate::release_program::descriptors(platform) {
        program["cid"].as_str().ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.no_binary_cid_for_platform_release_platform"),
                release_platform = release_platform
            )
        })?;
        program["sha256"].as_str().ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.no_binary_sha_256_for_platform_release"),
                release_platform = release_platform
            )
        })?;
    }
    let installed_program = if source.install_path.is_empty() {
        default_install_path()
    } else {
        PathBuf::from(&source.install_path)
    };
    // The program an update installs is the kind that is installed now.
    let mut program = crate::release_program::for_update(platform, &installed_program);

    // Terminal verifies the Runtime before fetching component metadata.
    let terminal_binary = if restart_owner.is_none() {
        let bytes = fetch_verified_update_binary(fetch_fn, program, release_platform, None).await?;
        if update_program_starts(platform, program, &installed_program, &bytes, version).await? {
            Some(bytes)
        } else {
            program = &platform["binary"];
            Some(fetch_verified_update_binary(fetch_fn, program, release_platform, None).await?)
        }
    } else {
        None
    };

    // 9. Download components.json
    let comp_info = &platform["components"];
    let comp_cid = comp_info["cid"].as_str().ok_or_else(|| {
        anyhow::anyhow!(
            say!("cli.no_components_cid_for_platform_release"),
            release_platform = release_platform
        )
    })?;
    let comp_sha256 = comp_info["sha256"].as_str().ok_or_else(|| {
        anyhow::anyhow!(
            say!("cli.no_components_sha_256_for_platform_release"),
            release_platform = release_platform
        )
    })?;
    let comp_size = comp_info["size"].as_u64();

    tell!(
        "cli.restart_owner_the_update_file_list_format",
        restart_owner = if restart_owner.is_some() {
            "Reading"
        } else {
            "Downloading"
        },
        format_bytes = comp_size
            .map(|n| format!(" ({})", format_bytes(n as usize)))
            .unwrap_or_default()
    );
    if let Some(owner) = restart_owner.as_ref() {
        owner.progress(
            "downloading",
            say!("cli.checking_the_update_home_restarts_when_the"),
        )?;
    }
    let comp_data = fetch_fn(comp_cid.to_string()).await?;
    if let Some(owner) = restart_owner.as_ref() {
        owner.progress(
            "verifying",
            say!("cli.checking_the_update_home_restarts_when_the"),
        )?;
    }
    tell!(
        "cli.downloaded_components_json_comp_data",
        comp_data = format_bytes(comp_data.len())
    );

    {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(&comp_data);
        let actual = hex::encode(hash);
        if actual != comp_sha256 {
            return mismatched(Err(anyhow::anyhow!(
                say!("cli.components_sha_256_mismatch_expected_comp"),
                comp_sha256 = comp_sha256,
                actual = actual
            )));
        }
    }
    tell!("cli.components_verified_sha_256");
    mismatched(crate::installed_release::admit_descriptor(
        comp_info,
        comp_sha256,
        comp_data.len() as u64,
    ))?;
    // These bytes already match the signed digest, so a refusal here is the publisher's.
    let value: serde_json::Value = refused((|| {
        anyhow::ensure!(
            comp_data.len() <= 4 * 1024 * 1024,
            say!("cli.installed_components_exceed_their_byte_bound")
        );
        Ok(serde_json::from_slice(&comp_data)?)
    })())?;
    // Only an object naming a newer components schema is a newer release format;
    // anything else that is not this Runtime's schema is the publisher's refusal.
    let schema = value
        .as_object()
        .and_then(|object| object.get("schema"))
        .and_then(serde_json::Value::as_str);
    let newer_schema = schema
        .and_then(|schema| schema.strip_prefix("elastos.components/v"))
        .filter(|number| !number.starts_with('0') && number.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|number| number.parse::<u64>().ok())
        .is_some_and(|number| number > 1);
    if newer_schema {
        return installer_required(
            source,
            version,
            Err(anyhow::anyhow!(
                "release components use schema {}",
                schema.unwrap_or_default()
            )),
        );
    }
    refused((|| {
        anyhow::ensure!(
            schema == Some("elastos.components/v1"),
            "release components schema is not elastos.components/v1"
        );
        Ok(())
    })())?;
    // Every understood check runs on the known components first; a newer kind
    // left over is a newer release's, which only the install command applies.
    let (manifest, unknown) = refused((|| {
        let manifest: crate::setup::ComponentsManifest = serde_json::from_value(value)?;
        let unknown = crate::setup::admit_release_components(&manifest, &component_platform)?;
        Ok((manifest, unknown))
    })())?;
    // Every row of the next release, replaced or kept, has exactly its record.
    // This is an understood check too, so its refusal wins over the installer.
    let (_, next_admission) = refused(crate::capsule_record::admit_release(
        &release_bytes,
        &source.publisher_dids,
        &comp_data,
        release_platform,
    ))?;
    installer_required(
        source,
        version,
        if unknown.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "release components of a kind this Runtime does not know: {}",
                unknown.join(", ")
            ))
        },
    )?;

    // An explicit rollback can recover an earlier transaction only after
    // the target passes admission. Recovery still takes the offline host lock.
    if explicit_rollback {
        recover_pending_installation(data_dir)?;
    }

    let mut next_admission = Some(next_admission);
    let (support_plan, support_size) = if let Some(owner) = restart_owner.as_ref() {
        let bin_path = if source.install_path.is_empty() {
            default_install_path()
        } else {
            PathBuf::from(&source.install_path)
        };
        // The controller refuses requests while recovery is pending, so this
        // read-only support plan can precede the installation writer lock.
        let bin_path = std::fs::canonicalize(&bin_path)?;
        let previous = crate::installed_release::read_without_migration_for_update(
            data_dir,
            &bin_path,
            source,
            repair_version,
        )?;
        let records = crate::capsule_record::UpdateRecords::new(
            &previous.release,
            next_admission
                .take()
                .context(say!("cli.home_could_not_prepare_the_update_update"))?,
            &source.publisher_dids,
        );
        let old_components = std::fs::read(data_dir.join("components.json"))?;
        let plan = crate::setup::plan_update_support_stage(
            data_dir,
            &old_components,
            &comp_data,
            &component_platform,
            &records,
        )?;
        let support_size = plan.download_size();
        owner.download_plan(
            comp_data.len() as u64,
            download_total(program, comp_size, support_size),
        )?;
        (Some((old_components, records, plan)), support_size)
    } else {
        (None, None)
    };

    let binary_data = match terminal_binary {
        Some(binary) => binary,
        None => {
            let bytes = fetch_verified_update_binary(
                fetch_fn,
                program,
                release_platform,
                restart_owner
                    .as_mut()
                    .map(|owner| &mut **owner as &mut dyn RestartOwner),
            )
            .await?;
            if update_program_starts(platform, program, &installed_program, &bytes, version).await?
            {
                bytes
            } else {
                program = &platform["binary"];
                if let Some(owner) = restart_owner.as_ref() {
                    owner.download_plan(
                        comp_data.len() as u64,
                        download_total(program, comp_size, support_size),
                    )?;
                }
                fetch_verified_update_binary(
                    fetch_fn,
                    program,
                    release_platform,
                    restart_owner
                        .as_mut()
                        .map(|owner| &mut **owner as &mut dyn RestartOwner),
                )
                .await?
            }
        }
    };

    // Metadata has no signed size. Hold the payload count while checking it;
    // the controller pauses transport counting during verification.
    if let Some(owner) = restart_owner.as_ref() {
        owner.progress(
            "verifying",
            say!("cli.checking_the_update_home_restarts_when_the"),
        )?;
    }

    // 9b. Fetch and verify the release-pinned Community network while Home
    // still runs and before the binary changes.
    let joins_network = joins_release_network(apply_mode, restart_owner.is_some());
    let release_network = if joins_network {
        fetch_release_network_for_update(data_dir, &manifest, fetch_fn).await?
    } else {
        None
    };
    if release_network.is_some() {
        tell!("cli.community_verified_pinned_cid");
    }

    if apply_mode == ApplyMode::Normal {
        // 10. Atomic replace binary
        let bin_path = if source.install_path.is_empty() {
            default_install_path()
        } else {
            PathBuf::from(&source.install_path)
        };
        let transaction = crate::update_controller::terminal_writer(data_dir, &bin_path)?;
        transaction.recover()?;
        anyhow::ensure!(
            transaction.uses_consumed_layout(),
            say!("cli.legacy_recovery_finished_run_the_update_again")
        );
        // Before the repair, which already replaces files of the installed release.
        #[cfg(unix)]
        crate::api::auth_gateway::verify_locked_home_ready(transaction.data_dir())?;
        on_heap(|| {
            crate::setup::repair_installed_support(
                transaction.data_dir(),
                transaction.binary_path(),
                source,
                repair_version,
                crate::setup::CatalogueRepair::Required(fetch_fn),
                carrier_context,
            )
        })
        .await
        .or_else(allow_pre_records_update)?;
        let previous = crate::installed_release::read_without_migration_for_update(
            transaction.data_dir(),
            transaction.binary_path(),
            source,
            repair_version,
        )?;
        let data_dir = transaction.data_dir();
        let bin_path = transaction.binary_path().to_path_buf();
        let old_components = std::fs::read(data_dir.join("components.json"))?;
        let records = crate::capsule_record::UpdateRecords::new(
            &previous.release,
            next_admission
                .take()
                .context(say!("cli.home_could_not_prepare_the_update_update"))?,
            &source.publisher_dids,
        );
        let mut changed = changed_capsule_names(Some(&old_components), &comp_data)?;
        let (stage, mut paths) = on_heap(|| async {
            crate::setup::stage_update_support(
                data_dir,
                &old_components,
                &comp_data,
                &component_platform,
                &records,
                fetch_fn,
                &mut (),
            )
            .await
        })
        .await?;
        let planned: std::collections::BTreeSet<_> = paths.iter().map(|(p, _)| p.clone()).collect();
        if explicit_rollback {
            filter_rollback_removals(data_dir, &old_components, &planned, &mut paths)?;
        }
        let cache = data_dir.join("capsules");
        changed
            .retain(|n| cache.join(n).is_dir() && planned.contains(&Path::new("capsules").join(n)));
        // Prepare all five original backups before the first live artifact changes.
        let mut sources = load_trusted_sources(data_dir)?;
        if let Some(stored_source) = sources.source_named_mut(Some(&source.name)) {
            stored_source.gateways = normalize_gateways(&source.gateways);
            stored_source.installed_version = version.to_string();
            stored_source.install_path = bin_path.display().to_string();
            stored_source.head_cid = stored_head_cid(resolved_head_cid);
        } else {
            let mut updated_source = source.clone();
            updated_source.gateways = normalize_gateways(&source.gateways);
            updated_source.installed_version = version.to_string();
            updated_source.install_path = bin_path.display().to_string();
            updated_source.head_cid = stored_head_cid(resolved_head_cid);
            sources.upsert_source(updated_source);
        }
        let source_bytes = serde_json::to_vec_pretty(&sources)?;
        let files = [
            (ReleaseFile::RuntimeBinary, binary_data.as_slice()),
            (ReleaseFile::Components, comp_data.as_slice()),
            (ReleaseFile::Sources, source_bytes.as_slice()),
            (ReleaseFile::ReleaseHead, head_bytes),
            (ReleaseFile::ReleaseManifest, release_bytes.as_slice()),
        ];
        #[cfg(unix)]
        crate::api::auth_gateway::verify_locked_home_ready(data_dir)?;
        transaction.preflight_prepare(&files, &previous.head, &previous.release)?;
        on_heap(|| verify_candidate_before_migration(&transaction, &binary_data, version)).await?;
        crate::installed_release::load_or_migrate_for_update(
            data_dir,
            &bin_path,
            source,
            transaction.writer_guard(),
            repair_version,
        )?;
        prepare_release(&transaction, &files)?;
        if !paths.is_empty() {
            if let Err(error) = transaction.prepare_release_support(&paths, Some(&records.next)) {
                transaction.abort()?;
                return Err(error);
            }
        }
        drop(stage);
        let activation = transaction.activate_artifacts_for_support()?;
        tell!(
            "cli.installed_binary_bin_path",
            bin_path = bin_path.display()
        );
        tell!("cli.installed_binary_verified_version");
        tell!(
            "cli.installed_components_data_dir",
            data_dir = data_dir.join("components.json").display()
        );
        let support_result: anyhow::Result<()> = async {
            // The replaced binary makes an existing host exit through its installed
            // binary supersession watch. Do not migrate protected objects until that
            // host has released the Runtime identity and all object owners are offline.
            wait_for_runtime_host_release(data_dir).await?;
            let principal_root_backup = data_dir.join("backups").join(format!(
                "principal-root-upgrade-{}-{}",
                crate::auth::now_ts(),
                std::process::id()
            ));
            let principal_root_receipt =
                crate::api::auth_gateway::migrate_configured_principal_roots_for_update(
                    data_dir,
                    &principal_root_backup,
                    &activation,
                )?;
            tell!(
                "cli.principal_root_readiness_status_object_count",
                status = principal_root_receipt.status,
                object_count = principal_root_receipt.object_count
            );

            // 13. Join or advance the release-pinned Community network last, so
            // an earlier refusal leaves the Home's network unchanged.
            let outcome = join_release_network(data_dir, &manifest, release_network.as_deref())?;
            if let Some(line) = outcome.summary_line() {
                println!("  {line}");
            }

            Ok(())
        }
        .await;
        if let Err(error) = support_result {
            return match transaction.recover() {
                Ok(()) => Err(error.context("update refused; original release files restored")),
                Err(recovery) => {
                    Err(error.context(format!("release recovery required: {recovery:#}")))
                }
            };
        }
        transaction.commit_checked(|| Ok(()))?;
        if changed.is_empty() {
            tell!("cli.capsule_cache_unchanged");
        }
        let (kept, gone): (Vec<_>, _) = changed.into_iter().partition(|n| cache.join(n).is_dir());
        for (action, names) in [("Updated", kept), ("Removed", gone)] {
            let count = names.len();
            if count > 0 {
                tell!(
                    "cli.action_count_cached_capsule_s_names",
                    action = action,
                    count = count,
                    names = names.join(", ")
                );
            }
        }

        println!();
        tell!(
            "cli.elastos_version_installed_successfully",
            version = version
        );
        // A terminal update replaces the binary under any running host, which
        // then exits; nothing restarts Home from here.
        println!("  {}", crate::words::again(home_stopped_line(&bin_path)));
        println!();

        return Ok(());
    }

    // The restart owner stages support while Home runs. Standalone frozen updates
    // retain their offline fence and unchanged-support contract.
    let bin_path = if source.install_path.is_empty() {
        default_install_path()
    } else {
        PathBuf::from(&source.install_path)
    };
    let transaction = InstallTransaction::acquire(data_dir, &bin_path)?;
    let mut offline = if restart_owner.is_none() {
        Some(
            crate::host_lock::acquire_host_process_lock(
                transaction.data_dir(),
                "update",
                "offline",
            )
            .context("offline update requires the restart owner to stop Runtime first")?,
        )
    } else {
        None
    };
    transaction.recover()?;
    anyhow::ensure!(
        transaction.uses_consumed_layout(),
        say!("cli.legacy_recovery_finished_run_the_update_again")
    );
    // Before the repair, which already replaces files of the installed release.
    let notices = crate::api::auth_gateway::verify_configured_principal_roots_for_update(
        transaction.data_dir(),
    )?;
    for line in crate::api::auth_gateway::principal_root_notice_lines(&notices) {
        println!("  {line}");
    }
    on_heap(|| {
        crate::setup::repair_installed_support(
            transaction.data_dir(),
            transaction.binary_path(),
            source,
            repair_version,
            crate::setup::CatalogueRepair::Required(fetch_fn),
            carrier_context,
        )
    })
    .await
    .or_else(allow_pre_records_update)?;
    let previous = crate::installed_release::read_without_migration_for_update(
        transaction.data_dir(),
        transaction.binary_path(),
        source,
        repair_version,
    )?;
    let data_dir = transaction.data_dir();
    let old_components = std::fs::read(data_dir.join("components.json"))?;
    let staged_support = if let Some(owner) = restart_owner.as_mut() {
        owner.download_plan(
            (comp_data.len() as u64).saturating_add(binary_data.len() as u64),
            download_total(program, comp_size, support_size),
        )?;
        owner.progress("downloading", DOWNLOAD_MESSAGE)?;
        let (planned_components, records, support_plan) =
            support_plan.context(say!("cli.home_could_not_prepare_the_update_because_its"))?;
        // The plan was read before the installation writer lock, and repair has
        // run since. Stage it only if the support it read is still what is installed.
        let current_plan = crate::setup::plan_update_support_stage(
            data_dir,
            &old_components,
            &comp_data,
            &component_platform,
            &records,
        )?;
        anyhow::ensure!(
            planned_components == old_components && current_plan.same_work(&support_plan),
            say!("cli.homes_installed_support_changed_while_the")
        );
        Some((
            on_heap(|| {
                crate::setup::stage_planned_update_support(
                    data_dir,
                    support_plan,
                    &component_platform,
                    &records,
                    fetch_fn,
                    *owner,
                )
            })
            .await?,
            records.next,
        ))
    } else {
        None
    };
    #[cfg(unix)]
    if explicit_rollback && restart_owner.is_none() {
        let records = crate::capsule_record::UpdateRecords::new(
            &previous.release,
            next_admission.context("rollback admission is missing")?,
            &source.publisher_dids,
        );
        crate::setup::verify_rollback_support(
            data_dir,
            &old_components,
            &manifest,
            &component_platform,
            &records,
            carrier_context,
        )
        .await?;
    }
    if restart_owner.is_none() {
        frozen_support_snapshot(
            data_dir,
            &old_components,
            &comp_data,
            &component_platform,
            &transaction.excluded_paths(),
        )?;
    }
    let bin_path = transaction.binary_path();

    let mut sources = load_trusted_sources(data_dir)?;
    let installed_source = sources
        .source_named(Some(&source.name))
        .ok_or_else(|| anyhow::anyhow!(say!("cli.update_source_changed_while_preparing_the")))?;
    if serde_json::to_value(installed_source)? != serde_json::to_value(source)? {
        anyhow::bail!(say!("cli.update_source_changed_while_preparing_the"));
    }
    let stored_source = sources.source_named_mut(Some(&source.name)).unwrap();
    stored_source.gateways = normalize_gateways(&source.gateways);
    stored_source.installed_version = version.to_string();
    stored_source.install_path = bin_path.display().to_string();
    stored_source.head_cid = stored_head_cid(resolved_head_cid);
    let source_bytes = serde_json::to_vec_pretty(&sources)?;
    let files = [
        (ReleaseFile::RuntimeBinary, binary_data.as_slice()),
        (ReleaseFile::Components, comp_data.as_slice()),
        (ReleaseFile::Sources, source_bytes.as_slice()),
        (ReleaseFile::ReleaseHead, head_bytes),
        (ReleaseFile::ReleaseManifest, release_bytes.as_slice()),
    ];
    transaction.preflight_prepare(&files, &previous.head, &previous.release)?;
    if let Some(owner) = restart_owner.as_ref() {
        owner.checking_version()?;
    }
    on_heap(|| verify_candidate_before_migration(&transaction, &binary_data, version)).await?;
    crate::installed_release::load_or_migrate_for_update(
        data_dir,
        bin_path,
        source,
        transaction.writer_guard(),
        repair_version,
    )?;
    prepare_release(&transaction, &files)?;
    if let Some(((_, paths), admission)) = &staged_support {
        if let Err(error) = transaction.prepare_release_support(paths, Some(admission)) {
            transaction.abort()?;
            return Err(error);
        }
    }
    let prepared = (|| {
        let support = support_snapshot(
            data_dir,
            &old_components,
            &comp_data,
            &component_platform,
            &transaction.excluded_paths(),
        )?;
        let restart_plan = restart_owner
            .as_ref()
            .map(|owner| owner.plan(support.clone(), current_version, version))
            .transpose()?;
        if let Some(mut plan) = restart_plan {
            plan.support_paths = support_paths(&old_components, &comp_data, &component_platform)?;
            transaction.prepare_restart(plan)?;
        }
        Ok::<_, anyhow::Error>(support)
    })();
    let support = match prepared {
        Ok(support) => support,
        Err(error) => {
            transaction.abort()?;
            return Err(error);
        }
    };
    // All downloads, executable checks and rollback preparation finish while the
    // current Home owns its host lock. The offline fence starts at activation.
    if let Some(owner) = restart_owner.as_mut() {
        if let Err(error) = owner.progress(
            "restarting",
            say!("cli.installing_the_update_and_restarting_home"),
        ) {
            transaction.abort_pre_activation_restart()?;
            return Err(error);
        }
        let stopped = owner.stop().await.and_then(|()| {
            crate::host_lock::acquire_host_process_lock(data_dir, "update", "offline")
        });
        match stopped {
            Ok(lock) => offline = Some(lock),
            // No file of the installed release has changed, so nothing is left to
            // recover: that release starts again.
            Err(error) => {
                transaction.abort_pre_activation_restart()?;
                return Err(error);
            }
        }
    }
    let activation = transaction
        .commit_checked(|| {
            if support_snapshot(
                data_dir,
                &old_components,
                &comp_data,
                &component_platform,
                &transaction.excluded_paths(),
            )? != support
            {
                anyhow::bail!("installed support changed during activation");
            }
            Ok(())
        })
        .and_then(|()| {
            // Join after activation while the offline fence holds. A release that
            // is rolled back later keeps the joined network, as the CLI update
            // does: Runtime never drops an accepted network.
            if joins_network {
                join_release_network(data_dir, &manifest, release_network.as_deref()).map(|_| ())
            } else {
                Ok(())
            }
        });
    if let Some(owner) = restart_owner.as_mut() {
        drop(offline);
        // Until the new release is recorded as good, any failure goes back to the
        // previous one, also when its start cannot be recorded.
        let candidate = match activation.and_then(|()| transaction.claim_start(false)) {
            Ok(record) => start_and_record(&mut **owner, &transaction, record).await,
            Err(error) => Err(error),
        };
        if let Err(error) = candidate {
            owner
                .stop()
                .await
                .context(say!("cli.candidate_cleanup_failed_retain_rollback"))?;
            let offline = transaction.recovery_lock()?;
            transaction.withdraw_ready()?;
            transaction.auto_rollback_failed_generation()?;
            drop(offline);
            let previous = transaction.claim_start(true)?;
            if let Err(previous_error) =
                start_and_record(&mut **owner, &transaction, previous).await
            {
                owner
                    .stop()
                    .await
                    .context(say!("cli.previous_home_cleanup_failed_retain_recovery"))?;
                transaction.withdraw_ready()?;
                // No later owner can prove a claim without a process receipt gone.
                if transaction.restart_record()?.phase == RestartPhase::PreviousStartClaimed {
                    retire_stopped_previous_start(&transaction)?;
                }
                return Err(
                    previous_error.context(say!("cli.previous_home_did_not_become_ready_retain"))
                );
            }
            transaction.finish_restart()?;
            return Err(
                error.context("previous release restored and Home restarted; user data preserved")
            );
        }
        transaction.finish_restart()?;
        return Ok(());
    }
    activation?;

    println!();
    tell!(
        "cli.runtime_version_files_are_installed_start",
        version = version
    );
    println!();

    Ok(())
}

/// A pre-records Home has no support that repair may admit. The updater
/// admits and stages the next release instead; launch keeps the refusal. An app
/// that could not be listed does not keep the next release out either.
pub(crate) fn allow_pre_records_update(error: anyhow::Error) -> anyhow::Result<bool> {
    if error.is::<crate::capsule_record::UpdateRequired>() {
        Ok(false)
    } else {
        crate::setup::go_on_without_listed_apps(error)
    }
}

/// `elastos update` completes the installed release even when it is the newest.
async fn repair_current_release(
    data_dir: &Path,
    source: &TrustedSource,
    fetch_fn: &FetchFn,
    carrier_context: crate::setup::FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    // Only an installed signed release has support to complete.
    if source.install_path.is_empty() {
        return Ok(());
    }
    let transaction =
        crate::update_controller::terminal_writer(data_dir, Path::new(&source.install_path))?;
    transaction.recover()?;
    #[cfg(unix)]
    crate::api::auth_gateway::verify_locked_home_ready(transaction.data_dir())?;
    crate::setup::repair_installed_support(
        transaction.data_dir(),
        transaction.binary_path(),
        source,
        false,
        crate::setup::CatalogueRepair::Required(fetch_fn),
        carrier_context,
    )
    .await
    .map(|_| ())
}

/// A ready host is accepted only while the frozen support still matches its durable plan.
pub(crate) fn verify_restart_support(transaction: &InstallTransaction) -> anyhow::Result<()> {
    let record = transaction.restart_record()?;
    let previous = matches!(
        record.phase,
        RestartPhase::Restored
            | RestartPhase::PreviousStartClaimed
            | RestartPhase::PreviousRunning
            | RestartPhase::PreviousReady
    );
    transaction.verify_support(previous)?;
    if support_paths_snapshot(
        transaction.data_dir(),
        &record.plan.support_paths,
        &transaction.excluded_paths(),
    )? != record.plan.support_sha256
    {
        anyhow::bail!(say!("cli.installed_support_changed_retain_recovery"));
    }
    Ok(())
}

/// Start a Home and record it as good: one attempt, for the new release and for
/// the previous one. After any error the caller stops that Home; it never keeps
/// one whose record failed.
pub(crate) async fn start_and_record(
    owner: &mut dyn RestartOwner,
    transaction: &InstallTransaction,
    record: RestartRecord,
) -> anyhow::Result<()> {
    owner.start(transaction, record).await?;
    finish_ready_restart(transaction, || owner.started_home_runs())
}

/// Record a Home that proved itself ready as good, in two steps on disk. A start
/// that finds the first, "undecided", goes back to the previous release. With it
/// saved and read back, the Home must still run: that is the decision. Only then
/// is it recorded as ready, and only after that may the rollback copy go. A Home
/// that ends while that second record is saved is taken back too.
///
/// The restored previous release needs no such step: there is nothing older to
/// go back to.
pub(crate) fn finish_ready_restart(
    transaction: &InstallTransaction,
    still_runs: impl Fn() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    verify_restart_support(transaction)?;
    let started = transaction.restart_record()?;
    let pid = started.pid.context("ready host identity is missing")?;
    let saved = |phases: &[RestartPhase]| {
        let recorded = transaction.restart_record()?;
        anyhow::ensure!(
            phases.contains(&recorded.phase)
                && recorded.generation == started.generation
                && recorded.pid == started.pid
                && recorded.process_start == started.process_start,
            say!("cli.the_record_of_the_ready_home_differs_from_the")
        );
        Ok(())
    };
    let decided = (|| {
        if started.phase == RestartPhase::CandidateRunning {
            transaction.record_undecided(&started.generation, pid)?;
            saved(&[RestartPhase::CandidateUndecided])?;
        }
        still_runs()?;
        transaction.record_ready(&started.generation, pid)?;
        saved(&[RestartPhase::CandidateReady, RestartPhase::PreviousReady])?;
        still_runs()
    })();
    if decided.is_err() {
        // The caller tries again once the Home is stopped.
        if let Err(error) = transaction.withdraw_ready() {
            tell_error!(
                "cli.home_could_not_correct_its_update_record",
                error = format_args!("{:#}", error)
            );
        }
    }
    decided
}

/// The owner stopped its failed previous Home, which proves that generation gone,
/// so the restored release may be claimed and started again.
pub(crate) fn retire_stopped_previous_start(
    transaction: &InstallTransaction,
) -> anyhow::Result<()> {
    let offline = transaction.recovery_lock()?;
    transaction.retire_previous_start()?;
    verify_restart_support(transaction)?;
    drop(offline);
    Ok(())
}

async fn wait_for_runtime_host_release(data_dir: &Path) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if crate::host_lock::active_host_process(data_dir)?.is_none() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "the active Runtime did not stop for principal-root upgrade; installation is not ready"
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[path = "update/support_snapshot.rs"]
mod support_tree;
#[cfg(all(test, unix))]
use support_tree::fingerprint_support_tree;
pub(crate) use support_tree::{frozen_support_snapshot, support_paths_snapshot};
use support_tree::{support_paths, support_snapshot};

fn optional_release_object_cid(head: &serde_json::Value) -> anyhow::Result<Option<&str>> {
    let Some(cid) = head["payload"]["release_object_cid"].as_str() else {
        return Ok(None);
    };
    if cid.trim().is_empty() {
        return Ok(None);
    }
    cid::Cid::try_from(cid).map_err(|err| {
        anyhow::anyhow!(
            say!("cli.release_head_has_invalid_release_object_cid"),
            cid = cid,
            err = err
        )
    })?;
    Ok(Some(cid))
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::save_trusted_sources;

    #[test]
    fn decimal_file_sizes_match_capsule_boundaries() {
        for (bytes, expected) in [
            (999, "999 B"),
            (1000, "1.0 KB"),
            (1050, "1.1 KB"),
            (999900, "999.9 KB"),
            (999949, "999.9 KB"),
            (999950, "1.0 MB"),
            (999999, "1.0 MB"),
            (1000000, "1.0 MB"),
            (1000000000, "1.00 GB"),
            (999950000, "1.00 GB"),
            (1234567890, "1.23 GB"),
            (1000000000000, "1.0 TB"),
        ] {
            assert_eq!(format_bytes(bytes), expected);
        }
    }

    #[test]
    fn home_stopped_line_names_the_installed_binary() {
        assert_eq!(
            home_stopped_line(Path::new("/home/a/.local/bin/elastos")),
            "Home is stopped. Start it with: /home/a/.local/bin/elastos home --browser"
        );
        assert_eq!(
            home_stopped_line(Path::new("/Users/a b/bin/elastos")),
            "Home is stopped. Start it with: '/Users/a b/bin/elastos' home --browser"
        );
    }

    fn raw_cid(bytes: &[u8]) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap();
        cid::Cid::new_v1(0x55, hash).to_string()
    }

    #[test]
    fn release_metadata_cid_checks_raw_and_legacy_kubo_unixfs_bytes() {
        let bytes = b"{\"payload\":{\"version\":\"0.7.1-rc.2\"}}\n";
        let raw = "bafkreieynbxlorpjjxg22vh5sic4plqiwg3dfcul4edj74xlfi2uv37v2q";
        let legacy = "QmZFMnZjkiTqy9VY5FDdKudvpsKtKxifk1poBrV7k4sqp8";
        assert_eq!(raw_cid(bytes), raw);
        verify_release_metadata_cid(raw, bytes).unwrap();
        verify_release_metadata_cid(legacy, bytes).unwrap();
        assert!(verify_release_metadata_cid(raw, b"wrong bytes").is_err());
        assert!(verify_release_metadata_cid(legacy, b"wrong bytes").is_err());
        assert!(verify_release_metadata_cid("release-a", bytes).is_err());
    }

    #[test]
    fn support_fingerprint_frames_file_content_and_exact_transaction_exclusions() {
        use sha2::Digest;
        use std::os::unix::fs::MetadataExt;
        let fixture = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(fixture.path()).unwrap();
        let tree = root.join("libexec");
        std::fs::create_dir(&tree).unwrap();
        let a = tree.join("a");
        let b = tree.join("b");
        std::fs::write(&a, b"old a").unwrap();
        std::fs::write(&b, b"old b").unwrap();
        let excluded = std::collections::BTreeSet::new();
        let mut before = sha2::Sha256::new();
        fingerprint_support_tree(&tree, &excluded, &mut before).unwrap();
        // This exact payload hid b's removal in the former unframed digest stream.
        let mut forged = b"old a".to_vec();
        forged.extend_from_slice(b.as_os_str().as_encoded_bytes());
        forged.extend_from_slice(&std::fs::metadata(&b).unwrap().mode().to_le_bytes());
        forged.extend_from_slice(b"fileold b");
        std::fs::write(&a, forged).unwrap();
        std::fs::remove_file(&b).unwrap();
        let mut after = sha2::Sha256::new();
        fingerprint_support_tree(&tree, &excluded, &mut after).unwrap();
        assert_ne!(before.finalize(), after.finalize());

        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let transaction = InstallTransaction::acquire(&root, &bin.join("elastos")).unwrap();
        let nested_lock = tree.join(".elastos.install.lock");
        std::fs::write(&nested_lock, b"nested support").unwrap();
        let mut before = sha2::Sha256::new();
        fingerprint_support_tree(&tree, &transaction.excluded_paths(), &mut before).unwrap();
        std::fs::write(&nested_lock, b"changed nested support").unwrap();
        let mut after = sha2::Sha256::new();
        fingerprint_support_tree(&tree, &transaction.excluded_paths(), &mut after).unwrap();
        assert_ne!(before.finalize(), after.finalize());
    }

    /// An update places one app folder, and stops after it noted the folder and
    /// before it was done. The next start finds the support as it was frozen,
    /// so the update can finish. A changed app beside it is still seen.
    #[test]
    fn a_stop_after_the_install_records_leaves_the_frozen_support_as_it_was() {
        let fixture = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(fixture.path()).unwrap();
        let binary = data.join("bin/elastos");
        let app = |dir: &Path, name: &str, version: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let manifest = serde_json::json!({
                "schema": "elastos.capsule/v1", "name": name, "version": version,
                "role": "app", "type": "data", "entrypoint": "index.html",
            });
            std::fs::write(dir.join("capsule.json"), manifest.to_string()).unwrap();
            std::fs::write(dir.join("index.html"), version).unwrap();
        };
        std::fs::create_dir(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"old binary").unwrap();
        app(&data.join("capsules/probe"), "probe", "1.0.0");
        app(&data.join("capsules/other"), "other", "1.0.0");
        let components = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}";
        std::fs::write(data.join("components.json"), components).unwrap();
        let stage = tempfile::tempdir().unwrap();
        let next = std::fs::canonicalize(stage.path()).unwrap().join("probe");
        app(&next, "probe", "2.0.0");

        let transaction = InstallTransaction::acquire(&data, &binary).unwrap();
        transaction
            .prepare(&[
                (ReleaseFile::RuntimeBinary, b"candidate binary"),
                (ReleaseFile::Components, components),
                (ReleaseFile::Sources, b"{}"),
                (ReleaseFile::ReleaseHead, b"{}"),
                (ReleaseFile::ReleaseManifest, b"{}"),
            ])
            .unwrap();
        transaction
            .prepare_release_support(&[("capsules/probe".into(), next)], None)
            .unwrap();
        let platform = crate::setup::detect_platform();
        let frozen = |transaction: &InstallTransaction| {
            let excluded = transaction.excluded_paths();
            frozen_support_snapshot(&data, components, components, &platform, &excluded).unwrap()
        };
        let before = frozen(&transaction);
        transaction.activate_artifacts_for_support().unwrap();
        let journal = std::fs::read(data.join("bin/.elastos.update-journal.json")).unwrap();
        let journal: serde_json::Value = serde_json::from_slice(&journal).unwrap();
        let id = journal["transaction_id"].as_str().unwrap();
        let obstacle = data.join(format!(".elastos.update-support.{id}"));
        std::fs::create_dir(&obstacle).unwrap();
        let stopped = transaction.commit().unwrap_err().to_string();
        assert!(stopped.contains("cleanup path occupied"), "{stopped}");
        assert!(data.join("capsules/install-cids.json").exists());
        assert_eq!(frozen(&transaction), before);
        std::fs::write(data.join("capsules/other/index.html"), "changed").unwrap();
        assert_ne!(frozen(&transaction), before);
        std::fs::remove_dir(&obstacle).unwrap();
    }

    #[test]
    fn real_staging_preserves_support_fingerprint_with_binary_inside_data_bin() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(fixture.path()).unwrap();
        let binary = data.join("bin/elastos");
        std::fs::create_dir(binary.parent().unwrap()).unwrap();
        let old_binary = b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n";
        std::fs::write(&binary, old_binary).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(data.join("bin/support"), b"frozen installed support").unwrap();
        let components = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}";
        std::fs::write(data.join("components.json"), components).unwrap();
        let transaction = InstallTransaction::acquire(&data, &binary).unwrap();
        let before = frozen_support_snapshot(
            &data,
            components,
            components,
            &crate::setup::detect_platform(),
            &transaction.excluded_paths(),
        )
        .unwrap();
        transaction
            .prepare(&[
                (ReleaseFile::RuntimeBinary, b"candidate binary"),
                (ReleaseFile::Components, components),
                (ReleaseFile::Sources, b"{}"),
                (ReleaseFile::ReleaseHead, b"{}"),
                (ReleaseFile::ReleaseManifest, b"{}"),
            ])
            .unwrap();
        let staged = frozen_support_snapshot(
            &data,
            components,
            components,
            &crate::setup::detect_platform(),
            &transaction.excluded_paths(),
        )
        .unwrap();
        assert_eq!(before, staged);
        transaction.abort().unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), old_binary);
        assert_eq!(
            std::fs::read(data.join("bin/support")).unwrap(),
            b"frozen installed support"
        );
    }

    #[test]
    fn support_paths_excludes_browser_vm_image_and_matches_plan_update_support() {
        let fixture = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(fixture.path()).unwrap();
        let platform = crate::setup::detect_platform();
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::create_dir_all(data.join("browser-vm/image-set")).unwrap();
        std::fs::write(data.join("bin/helper"), b"helper-v1").unwrap();
        std::fs::write(
            data.join("browser-vm/image-set/rootfs.ext4"),
            b"vm-image-v1",
        )
        .unwrap();

        let make_manifest = |with_new_image: bool| {
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1",
                "external": {
                    "browser-vm-image": {
                        "install_path": "browser-vm/image-set",
                        "platforms": {
                            &platform: { "install_path": "browser-vm/image-set" }
                        }
                    },
                    "helper": {
                        "install_path": if with_new_image { "bin/helper" } else { "bin/helper-old" },
                        "platforms": {}
                    }
                },
                "profiles": {},
                "capsules": {}
            }))
            .unwrap()
        };
        let old_manifest = make_manifest(false);
        let new_manifest = make_manifest(true);
        std::fs::write(data.join("bin/helper-old"), b"helper-old-v1").unwrap();

        assert!(crate::setup::excluded_from_update("browser-vm-image"));
        assert!(!crate::setup::excluded_from_update("helper"));

        let paths = support_paths(&old_manifest, &new_manifest, &platform).unwrap();
        assert!(
            !paths.contains(&PathBuf::from("browser-vm/image-set")),
            "browser-vm/image-set must be excluded from support_paths: {paths:?}"
        );
        assert!(paths.contains(&PathBuf::from("bin/helper")));
        assert!(paths.contains(&PathBuf::from("bin/helper-old")));
        assert!(paths.contains(&PathBuf::from("bin")));

        // Verify exclusion also holds when browser-vm-image appears in only old or only new manifest.
        let no_image_manifest = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.components/v1",
            "external": {
                "helper": { "install_path": "bin/helper", "platforms": {} }
            },
            "profiles": {},
            "capsules": {}
        }))
        .unwrap();
        assert!(!support_paths(&old_manifest, &no_image_manifest, &platform)
            .unwrap()
            .contains(&PathBuf::from("browser-vm/image-set")));
        assert!(!support_paths(&no_image_manifest, &new_manifest, &platform)
            .unwrap()
            .contains(&PathBuf::from("browser-vm/image-set")));

        let excluded = std::collections::BTreeSet::new();
        let before =
            support_snapshot(&data, &old_manifest, &new_manifest, &platform, &excluded).unwrap();

        // Concurrent browser-vm image prep or mutation must not change the update support snapshot.
        std::fs::write(
            data.join("browser-vm/image-set/rootfs.ext4"),
            b"vm-image-mutated",
        )
        .unwrap();
        std::fs::write(data.join("browser-vm/image-set/vmlinux"), b"kernel-mutated").unwrap();
        let after_image_edit =
            support_snapshot(&data, &old_manifest, &new_manifest, &platform, &excluded).unwrap();
        assert_eq!(before, after_image_edit);

        // Mutating an ordinary support component still invalidates the snapshot.
        std::fs::write(data.join("bin/helper"), b"helper-v2").unwrap();
        let after_helper_edit =
            support_snapshot(&data, &old_manifest, &new_manifest, &platform, &excluded).unwrap();
        assert_ne!(before, after_helper_edit);
    }

    #[test]
    fn release_versions_use_exact_semver_precedence() {
        assert_eq!(
            compare_release_versions("0.7.1-rc.1", "0.7.1-rc.10").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_release_versions("0.7.1-rc.10", "0.7.1-rc.1").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_release_versions("0.7.1+build.1", "0.7.1+build.2").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_release_versions("", "0.7.1-rc.1").unwrap(),
            Ordering::Greater
        );
        // The 0.8 train is renamed 2.0.0: each step of the jump is an update.
        for (installed, offered) in [
            ("0.8.0-alpha.26", "2.0.0-rc.1"),
            ("2.0.0-rc.1", "2.0.0-rc.2"),
            ("2.0.0-rc.2", "2.0.0"),
            ("0.7.1", "2.0.0"),
            ("2.0.0", "2.0.1-rc.1"),
            ("2.0.1-rc.1", "2.0.1-rc.2"),
            ("2.0.1-rc.2", "2.0.1"),
            ("2.0.1", "2.0.2-rc.1"),
            ("2.0.2-rc.1", "2.0.2-rc.2"),
            ("2.0.2-rc.2", "2.0.2"),
            ("2.0.2-rc.1", "2.0.2-rc.3"),
            ("2.0.2-rc.2", "2.0.2-rc.3"),
            ("2.0.2-rc.3", "2.0.2"),
            ("2.0.2-rc.3", "2.0.2-rc.4"),
            ("2.0.2-rc.1", "2.0.2-rc.4"),
            ("2.0.2-rc.4", "2.0.2"),
            ("2.0.2", "2.1.0-rc.1"),
            ("2.0.2", "2.1.0"),
            ("2.1.0-rc.1", "2.1.0-rc.2"),
            ("2.1.0-rc.2", "2.1.0"),
        ] {
            assert_eq!(
                compare_release_versions(installed, offered).unwrap(),
                Ordering::Greater
            );
            assert_eq!(
                compare_release_versions(offered, installed).unwrap(),
                Ordering::Less
            );
        }
        for invalid in ["0.7", "0.7.01", "0.7.1-", "0.7.1-rc_1", "unknown"] {
            assert!(compare_release_versions("0.7.0", invalid).is_err());
            assert!(compare_release_versions(invalid, "0.7.1").is_err());
        }
    }

    #[test]
    fn source_subscription_accepts_its_channel_and_canary_also_accepts_stable() {
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": ["did:key:fixture"], "channel": "canary"
        }))
        .unwrap();
        verify_source_channel(&source, "canary").unwrap();
        verify_source_channel(&source, "stable").unwrap();
        assert!(verify_source_channel(&source, "jetson-test").is_err());

        let legacy: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "legacy", "publisher_dids": ["did:key:fixture"]
        }))
        .unwrap();
        verify_source_channel(&legacy, "stable").unwrap();
        assert!(verify_source_channel(&legacy, "canary").is_err());

        let jetson: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "jetson", "publisher_dids": ["did:key:fixture"], "channel": "jetson-test"
        }))
        .unwrap();
        verify_source_channel(&jetson, "jetson-test").unwrap();
        assert!(verify_source_channel(&jetson, "stable").is_err());
    }

    #[test]
    fn installed_channels_follow_pins_while_offers_follow_subscription() {
        for subscription in ["stable", "canary", "jetson-test"] {
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name":"fixture", "publisher_dids":["did:key:fixture"], "channel":subscription
            }))
            .unwrap();
            for installed_channel in ["stable", "canary", "jetson-test"] {
                verify_installed_channel(&source, installed_channel).unwrap();
                assert_eq!(
                    verify_source_channel(&source, installed_channel).is_ok(),
                    subscription == installed_channel
                        || (subscription == "canary" && installed_channel == "stable")
                );
            }
            assert!(verify_installed_channel(&source, "").is_err());
            assert!(verify_installed_channel(&source, "unknown").is_err());
        }
    }

    #[test]
    fn channel_hint_command_keeps_each_name_one_shell_word() {
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "team releases", "publisher_dids": ["did:key:fixture"], "channel": "stable"
        }))
        .unwrap();
        let error = verify_source_channel(&source, "team's canary")
            .unwrap_err()
            .to_string();
        let command = error
            .split_once("run: ")
            .and_then(|(_, rest)| rest.strip_suffix(", then try again."))
            .unwrap_or_else(|| panic!("{error}"));
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("elastos() {{ printf '%s\\n' \"$@\"; }}\n{command}"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "source\nswitch-channel\n--name\nteam releases\nteam's canary\n"
        );
    }

    #[test]
    fn release_platform_matches_publisher_keys_for_each_host() {
        // CPU architecture alone must not select a Linux executable on macOS.
        // These are release keys; components use setup's separate platform names.
        for (os, arch, expected) in [
            ("linux", "x86_64", "x86_64-linux"),
            ("linux", "aarch64", "aarch64-linux"),
            ("macos", "x86_64", "x86_64-darwin"),
            ("macos", "aarch64", "aarch64-darwin"),
            ("windows", "aarch64", "unknown"),
            ("linux", "riscv64", "unknown"),
        ] {
            assert_eq!(release_platform_for(os, arch), expected);
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(detect_release_platform(), "aarch64-darwin");
    }

    fn binding_envelope(mut payload: serde_json::Value, domain: &str) -> Vec<u8> {
        // A test release is a records release. Callers that already list records
        // keep them; a release with no capsule rows carries an empty list.
        if domain == "elastos.release.v1" && payload.get("capsule_records").is_none() {
            payload["capsule_records"] = serde_json::json!([]);
            payload["capsule_records_v2"] = serde_json::json!([]);
        }
        signed_envelope(7, payload, domain)
    }

    fn signed_envelope(seed: u8, payload: serde_json::Value, domain: &str) -> Vec<u8> {
        // Disposable deterministic identity; never a live publisher key.
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload": payload, "signature": signature, "signer_did": signer_did
        }))
        .unwrap()
    }

    fn binding_head(release: &[u8]) -> serde_json::Value {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(release);
        let multihash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap();
        serde_json::json!({
            "schema": "elastos.release.head/v1", "version": "0.7.1", "channel": "stable",
            "latest_release_cid": cid::Cid::new_v1(0x55, multihash).to_string(),
            "release_sha256": hex::encode(digest)
        })
    }

    fn discovery_fixture() -> (TrustedSource, Vec<u8>, Vec<u8>) {
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let source = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": [did], "channel": "stable",
            "installed_version": "0.7.0"
        }))
        .unwrap();
        let release = binding_envelope(
            serde_json::json!({
                "schema":"elastos.release/v1", "version":"0.7.1", "channel":"stable",
                "capsule_records": [], "capsule_records_v2": []
            }),
            "elastos.release.v1",
        );
        let head = binding_envelope(binding_head(&release), "elastos.release.head.v1");
        (source, head, release)
    }

    #[tokio::test]
    async fn discovery_handles_old_new_and_missing_cid_announcements() {
        let (source, head, release) = discovery_fixture();
        let head_cid = raw_cid(&head);
        let release_cid = raw_cid(&release);
        for (announcement, fetch_cid, resolved_cid) in [
            (
                serde_json::json!({"head_cid":head_cid,"release_cid":release_cid}),
                Some(head_cid.clone()),
                Some(head_cid.clone()),
            ),
            // Actual older publisher shape with a completed publish receipt.
            (
                serde_json::json!({"head_cid":release_cid,"release_cid":release_cid}),
                None,
                None,
            ),
            // Older publisher without its publish receipt.
            (
                serde_json::json!({"head_cid":release_cid,"release_cid":""}),
                None,
                None,
            ),
            (
                serde_json::json!({"head_cid":"","release_cid":""}),
                None,
                None,
            ),
            (serde_json::json!({}), None, None),
            (serde_json::json!({"release_cid":release_cid}), None, None),
            (
                serde_json::json!({"head_cid":head_cid}),
                None,
                Some(head_cid.clone()),
            ),
        ] {
            let result = resolve_discovered_head(&announcement, &source, |cid| {
                assert_eq!(cid, fetch_cid, "{announcement}");
                std::future::ready(Ok(head.clone()))
            })
            .await
            .unwrap();
            assert_eq!(result.head_cid, resolved_cid, "{announcement}");
            assert_eq!(result.bytes, head);
        }
    }

    #[tokio::test]
    async fn discovery_refuses_inconsistent_or_unauthenticated_heads() {
        let (source, head, release) = discovery_fixture();
        let release_cid = raw_cid(&release);
        let head_cid = raw_cid(&head);
        let modern = serde_json::json!({"head_cid":head_cid,"release_cid":release_cid});
        let legacy = serde_json::json!({"head_cid":release_cid,"release_cid":release_cid});
        for (announcement, bytes) in [
            (modern.clone(), release.clone()), // Valid release signature is the wrong domain.
            (legacy.clone(), release.clone()),
            (modern.clone(), b"malformed head".to_vec()),
            (
                serde_json::json!({"head_cid":head_cid,"release_cid":"wrong-release"}),
                head.clone(),
            ),
            (
                serde_json::json!({"head_cid":"wrong-cid","release_cid":release_cid}),
                head.clone(),
            ),
            (serde_json::json!({"head_cid":null}), head.clone()),
        ] {
            assert!(
                resolve_discovered_head(&announcement, &source, |_| {
                    std::future::ready(Ok(bytes))
                })
                .await
                .is_err(),
                "{announcement}"
            );
        }
        // An exact modern head fetch failure stays a failure; no filename retry.
        assert!(resolve_discovered_head(&modern, &source, |cid| {
            assert_eq!(cid, Some(head_cid));
            std::future::ready(Err(anyhow::anyhow!("fixture fetch failure")))
        })
        .await
        .is_err());
        for changed_source in [
            TrustedSource {
                channel: "jetson-test".into(),
                ..source.clone()
            },
            TrustedSource {
                publisher_dids: vec!["did:key:other".into()],
                ..source.clone()
            },
        ] {
            assert!(resolve_discovered_head(&legacy, &changed_source, |_| {
                std::future::ready(Ok(head.clone()))
            })
            .await
            .is_err());
        }
    }

    #[tokio::test]
    async fn legacy_discovery_keeps_version_admission_and_exact_explicit_cids() {
        let (source, head, release) = discovery_fixture();
        let release_cid = raw_cid(&release);
        let announcement = serde_json::json!({"head_cid":release_cid,"release_cid":release_cid});
        let discovered = resolve_discovered_head(&announcement, &source, |_| {
            std::future::ready(Ok(head.clone()))
        })
        .await
        .unwrap();
        let discovery: TryP2pFn =
            Box::new(move |_, _| Box::pin(std::future::ready(Ok(Some(discovered.clone())))));
        for installed in ["0.7.0", "0.7.2"] {
            let data = tempfile::tempdir().unwrap();
            let mut sources = crate::sources::TrustedSourcesConfig::empty();
            sources.upsert_source(TrustedSource {
                installed_version: installed.into(),
                ..source.clone()
            });
            save_trusted_sources(data.path(), &sources).unwrap();
            let bytes = release.clone();
            let expected = release_cid.clone();
            let fetch: FetchFn = Box::new(move |cid| {
                assert_eq!(cid, expected);
                Box::pin(std::future::ready(Ok(bytes.clone())))
            });
            let result = run_update_for_data_dir(
                data.path(),
                &fetch,
                Some(&discovery),
                true,
                None,
                installed,
                true,
                false,
                false,
            )
            .await;
            if installed == "0.7.0" {
                result.unwrap();
            } else {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("older than installed"));
            }
            // An explicit release CID is not reinterpreted as legacy discovery.
            let err = run_update_for_data_dir(
                data.path(),
                &fetch,
                Some(&discovery),
                true,
                Some(release_cid.clone()),
                installed,
                true,
                false,
                false,
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.to_string(),
                "Signed envelope signature verification failed"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discovery_without_a_head_cid_clears_the_stored_one() {
        use sha2::Digest;

        let empty =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        for frozen in [false, true] {
            let (_fixture, data, binary, mut source) = default_apply_fixture(empty);
            let installed_head = std::fs::read(installation_release_head_path(&data)).unwrap();
            source.head_cid = raw_cid(&installed_head);
            let mut sources = load_trusted_sources(&data).unwrap();
            sources.upsert_source(source.clone());
            save_trusted_sources(&data, &sources).unwrap();

            let binary_cid = raw_cid(executable);
            let components_cid = raw_cid(empty);
            let release = binding_envelope(
                crate::capsule_record::with_record_fields(
                    serde_json::json!({
                        "schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable",
                        "platforms": {(detect_release_platform()): {
                            "binary": {
                                "cid": binary_cid,
                                "sha256": hex::encode(sha2::Sha256::digest(executable)),
                                "size": executable.len()
                            },
                            "components": {
                                "cid": components_cid,
                                "sha256": hex::encode(sha2::Sha256::digest(empty)),
                                "size": empty.len()
                            }
                        }}
                    }),
                    crate::capsule_record::records_matching_components(
                        empty,
                        &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                    ),
                ),
                "elastos.release.v1",
            );
            let release_cid = raw_cid(&release);
            let mut head = binding_head(&release);
            head["version"] = serde_json::json!("0.7.1");
            let head_bytes = binding_envelope(head, "elastos.release.head.v1");
            let announcement =
                serde_json::json!({"head_cid": release_cid, "release_cid": release_cid});
            let discovered = resolve_discovered_head(&announcement, &source, |_| {
                std::future::ready(Ok(head_bytes.clone()))
            })
            .await
            .unwrap();
            assert_eq!(discovered.head_cid, None);
            let discovery: TryP2pFn =
                Box::new(move |_, _| Box::pin(std::future::ready(Ok(Some(discovered.clone())))));
            let artifacts = std::collections::HashMap::from([
                (raw_cid(&head_bytes), head_bytes),
                (release_cid, release),
                (binary_cid, executable.to_vec()),
                (components_cid, empty.to_vec()),
            ]);
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = artifacts
                    .get(&cid)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("source unavailable for {cid}"));
                Box::pin(async move { bytes })
            });
            if frozen {
                run_frozen_update_for_data_dir(
                    &data,
                    &fetch,
                    Some(&discovery),
                    false,
                    None,
                    "0.7.0",
                    true,
                    false,
                )
                .await
                .unwrap();
            } else {
                run_update_for_data_dir(
                    &data,
                    &fetch,
                    Some(&discovery),
                    false,
                    None,
                    "0.7.0",
                    true,
                    false,
                    false,
                )
                .await
                .unwrap();
            }
            let stored = load_trusted_sources(&data).unwrap();
            assert_eq!(
                stored.source_named(Some("fixture")).unwrap().head_cid,
                "",
                "filename discovery that returns no head CID clears the stored one"
            );
            admit_installed(&data, &binary);
        }
    }

    #[tokio::test]
    async fn discovery_verification_error_stops_update() {
        let (source, head, release) = discovery_fixture();
        let announcement = serde_json::json!({
            "head_cid": raw_cid(&head), "release_cid": raw_cid(&release)
        });
        let data = tempfile::tempdir().unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        save_trusted_sources(data.path(), &sources).unwrap();
        let discovery: TryP2pFn = Box::new(move |source, _| {
            let announcement = announcement.clone();
            let bytes = release.clone();
            Box::pin(async move {
                resolve_discovered_head(&announcement, &source, |_| std::future::ready(Ok(bytes)))
                    .await
                    .map(Some)
            })
        });
        let fetch: FetchFn = Box::new(|_| panic!("invalid discovery must stop content fetching"));
        let err = run_update_for_data_dir(
            data.path(),
            &fetch,
            Some(&discovery),
            true,
            None,
            "0.7.0",
            true,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Signed envelope signature verification failed"
        );
    }

    /// A discovery whose attempt `n` (from 0) ends as `outcome(n)`; `None` never answers.
    fn scripted_discovery(
        outcome: impl Fn(usize) -> Option<anyhow::Result<Option<DiscoveredHead>>>
            + Send
            + Sync
            + 'static,
    ) -> (TryP2pFn, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = attempts.clone();
        let outcome = std::sync::Arc::new(outcome);
        let discovery: TryP2pFn = Box::new(move |_, _| {
            let (counter, outcome) = (counter.clone(), outcome.clone());
            Box::pin(async move {
                discover_with_one_retry(|| {
                    let result = outcome(counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
                    async move {
                        match result {
                            Some(result) => result,
                            None => std::future::pending().await,
                        }
                    }
                })
                .await
            })
        });
        (discovery, attempts)
    }

    async fn check_with(discovery: &TryP2pFn) -> anyhow::Result<()> {
        let (source, _, release) = discovery_fixture();
        let data = tempfile::tempdir().unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source);
        save_trusted_sources(data.path(), &sources).unwrap();
        let fetch: FetchFn = Box::new(move |_| Box::pin(std::future::ready(Ok(release.clone()))));
        run_update_for_data_dir(
            data.path(),
            &fetch,
            Some(discovery),
            true,
            None,
            "0.7.0",
            true,
            false,
            false,
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn discovery_without_an_answer_retries_once_with_a_new_attempt() {
        let (_, head, _) = discovery_fixture();
        let answer = DiscoveredHead {
            head_cid: None,
            bytes: head,
        };
        // A silent first attempt, or one whose connection closed, recovers on the next.
        for first_closes in [false, true] {
            let answer = answer.clone();
            let (discovery, attempts) = scripted_discovery(move |attempt| match attempt {
                0 if first_closes => Some(Err(
                    anyhow::Error::new(UpdateSourceUnavailable).context("connection closed")
                )),
                0 => None,
                _ => Some(Ok(Some(answer.clone()))),
            });
            let started = tokio::time::Instant::now();
            check_with(&discovery).await.unwrap();
            assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
            let waited = if first_closes {
                std::time::Duration::ZERO
            } else {
                DISCOVERY_ATTEMPT_TIMEOUT
            };
            assert_waited(started, waited);
        }
    }

    /// Paused tokio time lands timers on whole milliseconds.
    fn assert_waited(started: tokio::time::Instant, expected: std::time::Duration) {
        let elapsed = started.elapsed();
        assert!(
            elapsed >= expected && elapsed < expected + std::time::Duration::from_millis(5),
            "waited {elapsed:?}, expected {expected:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn discovery_without_two_answers_fails_within_one_deadline() {
        let (discovery, attempts) = scripted_discovery(|_| None);
        let started = tokio::time::Instant::now();
        let error = check_with(&discovery).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Could not discover updates: the release source did not answer. Check that this computer is online (ElastOS needs outgoing UDP to port 4433), then try again."
        );
        assert_waited(started, DISCOVERY_DEADLINE);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_drops_both_asks_did_not_answer() {
        let (discovery, attempts) = scripted_discovery(|_| {
            let dropped = anyhow::anyhow!("closed by peer").context(UpdateSourceUnavailable);
            Some(Err(dropped))
        });
        let error = check_with(&discovery).await.unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "Could not discover updates: the release source did not answer. Check that this computer is online (ElastOS needs outgoing UDP to port 4433), then try again."
        );
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn discovery_refusal_is_not_retried() {
        let (discovery, attempts) = scripted_discovery(|_| {
            Some(Err(anyhow::anyhow!(
                "Signed envelope signature verification failed"
            )))
        });
        let started = tokio::time::Instant::now();
        let error = check_with(&discovery).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Signed envelope signature verification failed"
        );
        assert_waited(started, std::time::Duration::ZERO);
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn explicit_older_head_cid_selects_its_bytes_and_rejects_other_content() {
        use std::sync::{Arc, Mutex};

        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let data = tempfile::tempdir().unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(
            serde_json::from_value(serde_json::json!({
                "name": "fixture", "publisher_dids": [did], "channel": "stable",
                "installed_version": "0.6.0"
            }))
            .unwrap(),
        );
        save_trusted_sources(data.path(), &sources).unwrap();

        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable"
            }),
            "elastos.release.v1",
        );
        let release_cid = raw_cid(&release);
        let mut head_payload = binding_head(&release);
        head_payload["version"] = serde_json::json!("0.7.0");
        let old_head = binding_envelope(head_payload, "elastos.release.head.v1");
        let old_head_cid = raw_cid(&old_head);
        let mut newer_payload = binding_head(&release);
        newer_payload["version"] = serde_json::json!("0.7.1");
        let newer_head = binding_envelope(newer_payload, "elastos.release.head.v1");

        let requests = Arc::new(Mutex::new(Vec::new()));
        let requested = requests.clone();
        let expected_head = old_head_cid.clone();
        let expected_release = release_cid.clone();
        let old_bytes = old_head.clone();
        let release_bytes = release.clone();
        let fetch: FetchFn = Box::new(move |cid| {
            requested.lock().unwrap().push(cid.clone());
            let bytes = if cid == expected_head {
                old_bytes.clone()
            } else if cid == expected_release {
                release_bytes.clone()
            } else {
                panic!("unexpected CID {cid}")
            };
            Box::pin(async move { Ok(bytes) })
        });
        run_update_for_data_dir(
            data.path(),
            &fetch,
            None,
            true,
            Some(old_head_cid.clone()),
            "0.6.0",
            true,
            false,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            vec![old_head_cid.clone(), release_cid]
        );

        let wrong_bytes: FetchFn = Box::new(move |_| {
            let bytes = newer_head.clone();
            Box::pin(async move { Ok(bytes) })
        });
        let err = run_update_for_data_dir(
            data.path(),
            &wrong_bytes,
            None,
            true,
            Some(old_head_cid),
            "0.6.0",
            true,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("do not match requested CID"));
    }

    #[tokio::test]
    async fn signed_head_on_other_channel_stops_before_release_fetch() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let data = tempfile::tempdir().unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(
            serde_json::from_value(serde_json::json!({
                "name": "fixture", "publisher_dids": [did], "channel": "stable",
                "installed_version": "0.7.0"
            }))
            .unwrap(),
        );
        save_trusted_sources(data.path(), &sources).unwrap();
        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.1", "channel": "canary"
            }),
            "elastos.release.v1",
        );
        let mut payload = binding_head(&release);
        payload["channel"] = serde_json::json!("canary");
        let head = binding_envelope(payload, "elastos.release.head.v1");
        let head_cid = raw_cid(&head);
        let requested_head_cid = head_cid.clone();
        let fetch: FetchFn = Box::new(move |cid| {
            assert_eq!(cid, requested_head_cid);
            let bytes = head.clone();
            Box::pin(async move { Ok(bytes) })
        });
        let err = run_update_for_data_dir(
            data.path(),
            &fetch,
            None,
            true,
            Some(head_cid),
            "0.7.0",
            true,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("differs from trusted source"));
    }

    #[tokio::test]
    async fn canary_home_accepts_a_newer_stable_head_only_when_its_signer_signed_it() {
        let (stable, head, release) = discovery_fixture();
        let check = |source: TrustedSource, head: Vec<u8>, release: Vec<u8>| {
            let announcement =
                serde_json::json!({"head_cid": raw_cid(&head), "release_cid": raw_cid(&release)});
            async move {
                let data = tempfile::tempdir().unwrap();
                let mut sources = crate::sources::TrustedSourcesConfig::empty();
                sources.upsert_source(source.clone());
                save_trusted_sources(data.path(), &sources).unwrap();
                let discovery: TryP2pFn = Box::new(move |source, _| {
                    let announcement = announcement.clone();
                    let head = head.clone();
                    Box::pin(async move {
                        resolve_discovered_head(&announcement, &source, |_| {
                            std::future::ready(Ok(head))
                        })
                        .await
                        .map(Some)
                    })
                });
                let fetch: FetchFn = Box::new(move |_| {
                    let bytes = release.clone();
                    Box::pin(async move { Ok(bytes) })
                });
                run_update_for_data_dir(
                    data.path(),
                    &fetch,
                    Some(&discovery),
                    true,
                    None,
                    &source.installed_version,
                    true,
                    false,
                    false,
                )
                .await
            }
        };
        let canary = TrustedSource {
            channel: "canary".into(),
            ..stable.clone()
        };
        check(canary.clone(), head.clone(), release.clone())
            .await
            .unwrap();
        let newer = TrustedSource {
            installed_version: "0.7.2".into(),
            ..canary.clone()
        };
        let error = check(newer, head.clone(), release.clone())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("older than installed"),
            "{error:#}"
        );
        // An unsigned stable head and one signed by another key are refused
        // although the canary subscription accepts the stable channel.
        let mut unsigned: serde_json::Value = serde_json::from_slice(&head).unwrap();
        unsigned.as_object_mut().unwrap().remove("signature");
        let unsigned = serde_json::to_vec(&unsigned).unwrap();
        let other_key = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
        let sign_other = |payload: &serde_json::Value, domain: &str| {
            let (signature, signer_did) = crate::crypto::domain_separated_sign(
                &other_key,
                domain,
                &serde_json::to_vec(payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload, "signature": signature, "signer_did": signer_did
            }))
            .unwrap()
        };
        let release_payload: serde_json::Value = serde_json::from_slice(&release).unwrap();
        let other_release = sign_other(&release_payload["payload"], "elastos.release.v1");
        let other_head = sign_other(&binding_head(&other_release), "elastos.release.head.v1");
        // Another key's signature under the trusted signer's DID.
        let mut forged: serde_json::Value = serde_json::from_slice(&other_head).unwrap();
        forged["signer_did"] =
            serde_json::from_slice::<serde_json::Value>(&head).unwrap()["signer_did"].clone();
        let forged = serde_json::to_vec(&forged).unwrap();
        for (case, head, release, expected) in [
            (
                "unsigned",
                unsigned,
                release.clone(),
                "Missing signature in envelope",
            ),
            (
                "wrong signer",
                other_head,
                other_release.clone(),
                "Signer key mismatch",
            ),
            (
                "forged",
                forged,
                other_release,
                "Signed envelope signature verification failed",
            ),
        ] {
            let error = check(canary.clone(), head, release).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{case}: {error:#}");
        }
    }

    fn cutover_fixture() -> (tempfile::TempDir, PathBuf, TrustedSource) {
        let (fixture, data, binary, mut source) = default_apply_fixture(EMPTY_COMPONENTS);
        source.installed_version = "3.0.0".into();
        std::fs::write(&binary, b"#!/bin/sh\nprintf 'elastos 3.0.0\\n'\n").unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source.clone());
        save_trusted_sources(&data, &sources).unwrap();
        publish_installed_fixture(&data, &binary, &source, EMPTY_COMPONENTS);
        (fixture, data, source)
    }

    fn unsigned_envelopes(signed: &[u8]) -> Vec<(Vec<u8>, &'static str)> {
        use serde_json::{json, Value};
        let envelope: Value = serde_json::from_slice(signed).unwrap();
        let payload = &envelope["payload"];
        let signer = &envelope["signer_did"];
        [
            (json!({"payload":payload}), "Missing signer_did in envelope"),
            (
                json!({"payload":payload,"signer_did":signer}),
                "Missing signature in envelope",
            ),
            (
                json!({"payload":payload,"signer_did":signer,"signature":""}),
                "Invalid Ed25519 signature",
            ),
            (payload.clone(), "Missing signer_did in envelope"),
            (
                json!({"payload":payload,"signer_did":signer,"signature":"00".repeat(64)}),
                "Signed envelope signature verification failed",
            ),
        ]
        .into_iter()
        .map(|(value, reason)| (serde_json::to_vec(&value).unwrap(), reason))
        .collect()
    }

    fn old_rollback_head() -> (Vec<u8>, String) {
        let release = binding_envelope(
            serde_json::json!({
                "schema":"elastos.release/v1", "version":"2.0.2", "channel":"stable"
            }),
            "elastos.release.v1",
        );
        let mut payload = binding_head(&release);
        payload["version"] = serde_json::json!("2.0.2");
        (
            binding_envelope(payload, "elastos.release.head.v1"),
            raw_cid(&release),
        )
    }

    #[tokio::test]
    async fn unsigned_rollback_heads_fail_explicit_selection() {
        let (fixture, data, _) = cutover_fixture();
        let before = installer::files(fixture.path(), false);
        for (head, reason) in unsigned_envelopes(&old_rollback_head().0) {
            let head_cid = raw_cid(&head);
            let fetch: FetchFn = Box::new(move |cid| {
                assert_eq!(cid, raw_cid(&head), "only the head may be fetched");
                let bytes = head.clone();
                Box::pin(async move { Ok(bytes) })
            });
            let err = run_update_for_data_dir(
                &data,
                &fetch,
                None,
                false,
                Some(head_cid),
                "3.0.0",
                true,
                true,
                false,
            )
            .await
            .unwrap_err();
            assert!(err.to_string().starts_with(reason), "{err:#}");
            assert_eq!(installer::files(fixture.path(), false), before);
        }
    }

    #[tokio::test]
    async fn unsigned_rollback_heads_fail_carrier_discovery() {
        use tokio::io::AsyncBufReadExt;
        let (fixture, _, source) = cutover_fixture();
        let before = installer::files(fixture.path(), false);
        let (signed, release_cid) = old_rollback_head();
        let heads = unsigned_envelopes(&signed);
        let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&server).await;
        let serve = async {
            let conn = server.accept().await.unwrap().await.unwrap();
            for (head, _) in &heads {
                for op in ["release_head", "content_fetch"] {
                    let (mut send, recv) = conn.accept_bi().await.unwrap();
                    let mut line = String::new();
                    tokio::io::BufReader::new(recv)
                        .read_line(&mut line)
                        .await
                        .unwrap();
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(request["op"], op);
                    if op == "release_head" {
                        let reply = serde_json::json!({"ok":true,"release":{
                            "head_cid":raw_cid(head),"release_cid":release_cid}});
                        send.write_all(format!("{reply}\n").as_bytes())
                            .await
                            .unwrap();
                    } else {
                        assert_eq!(request["cid"], raw_cid(head));
                        send.write_all(&(head.len() as u64).to_be_bytes())
                            .await
                            .unwrap();
                        send.write_all(head).await.unwrap();
                    }
                    send.finish().unwrap();
                }
            }
            conn.closed().await;
        };
        let check = async {
            let client = crate::carrier::CarrierClient::connect_endpoint_addr(address, 15)
                .await
                .unwrap();
            for (_, reason) in &heads {
                let err = discover_carrier_release_head(&client, &source)
                    .await
                    .unwrap_err();
                assert!(err.to_string().starts_with(reason), "{err:#}");
                assert_eq!(installer::files(fixture.path(), false), before);
            }
            client.close().await;
        };
        tokio::join!(serve, check);
        server.close().await;
    }

    #[tokio::test]
    async fn unsigned_rollback_release_stops_before_artifacts_even_with_a_signed_head() {
        let (fixture, data, source) = cutover_fixture();
        let before = installer::files(fixture.path(), false);
        let old = published_release_with_version(b"older runtime", EMPTY_COMPONENTS, None, "2.0.2");
        let signed: serde_json::Value =
            serde_json::from_slice(&old.content[&old.head_cid]).unwrap();
        let cid = signed["payload"]["latest_release_cid"].as_str().unwrap();
        for (release, reason) in unsigned_envelopes(&old.content[cid]) {
            let mut payload = binding_head(&release);
            payload["version"] = serde_json::json!("2.0.2");
            let bytes = binding_envelope(payload, "elastos.release.head.v1");
            let head = verify_release_envelope(
                &bytes,
                "elastos.release.head.v1",
                &source.publisher_dids[0],
            )
            .unwrap();
            let cid = raw_cid(&release);
            let fetch: FetchFn = Box::new(move |requested| {
                assert_eq!(
                    requested,
                    raw_cid(&release),
                    "only the release may be fetched"
                );
                let bytes = release.clone();
                Box::pin(async move { Ok(bytes) })
            });
            let err = run_upgrade_from_head(
                &fetch,
                &head,
                &bytes,
                Some(&raw_cid(&bytes)),
                "2.0.2",
                &cid,
                None,
                "3.0.0",
                &source,
                &data,
                false,
                true,
                true,
                "rollback (--rollback-to)",
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::Normal,
            )
            .await
            .unwrap_err();
            assert!(err.to_string().starts_with(reason), "{err:#}");
            assert_eq!(installer::files(fixture.path(), false), before);
        }
    }

    #[tokio::test]
    async fn older_signed_release_needs_explicit_rollback() {
        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.1-rc.1", "channel": "stable"
            }),
            "elastos.release.v1",
        );
        let mut head_payload = binding_head(&release);
        head_payload["version"] = serde_json::json!("0.7.1-rc.1");
        let head_bytes = binding_envelope(head_payload, "elastos.release.head.v1");
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let head = verify_release_envelope(&head_bytes, "elastos.release.head.v1", &did).unwrap();
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": [did], "channel": "stable"
        }))
        .unwrap();
        let release_cid = raw_cid(&release);
        let fetch: FetchFn = Box::new(move |_| {
            let bytes = release.clone();
            Box::pin(async move { Ok(bytes) })
        });
        let data = tempfile::tempdir().unwrap();
        let result = run_upgrade_from_head(
            &fetch,
            &head,
            &head_bytes,
            None,
            "0.7.1-rc.1",
            &release_cid,
            None,
            "0.7.1-rc.10",
            &source,
            data.path(),
            true,
            true,
            false,
            "fixture",
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("older than installed"));
        run_upgrade_from_head(
            &fetch,
            &head,
            &head_bytes,
            None,
            "0.7.1-rc.1",
            &release_cid,
            None,
            "0.7.1-rc.10",
            &source,
            data.path(),
            true,
            true,
            true,
            "fixture",
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn canary_home_still_refuses_a_stable_release_without_its_platform() {
        let other = if detect_release_platform() == "x86_64-linux" {
            "aarch64-linux"
        } else {
            "x86_64-linux"
        };
        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable",
                "platforms": {(other): {
                    "binary": {"cid": "binary-a", "sha256": "a".repeat(64)},
                    "components": {"cid": "components-a", "sha256": "b".repeat(64)}
                }}
            }),
            "elastos.release.v1",
        );
        let head_bytes = binding_envelope(binding_head(&release), "elastos.release.head.v1");
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let head = verify_release_envelope(&head_bytes, "elastos.release.head.v1", &did).unwrap();
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": [did], "channel": "canary"
        }))
        .unwrap();
        let release_cid = raw_cid(&release);
        let fetch: FetchFn = Box::new(move |_| {
            let bytes = release.clone();
            Box::pin(async move { Ok(bytes) })
        });
        let data = tempfile::tempdir().unwrap();
        let err = run_upgrade_from_head(
            &fetch,
            &head,
            &head_bytes,
            None,
            "0.7.1",
            &release_cid,
            None,
            "0.7.0",
            &source,
            data.path(),
            false,
            true,
            false,
            "fixture",
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("No binary CID for platform"),
            "{err:#}"
        );
        assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn wrong_signed_artifact_content_stops_before_install() {
        use sha2::Digest as _;
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#
                .to_vec();
        let components_cid = raw_cid(&components);
        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable",
                "platforms": {(detect_release_platform()): {
                    "binary": {"cid": "binary-a", "sha256": "a".repeat(64)},
                    "components": {"cid": components_cid, "sha256": hex::encode(sha2::Sha256::digest(&components)), "size": components.len()}
                }}
            }),
            "elastos.release.v1",
        );
        let head_bytes = binding_envelope(binding_head(&release), "elastos.release.head.v1");
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let head = verify_release_envelope(&head_bytes, "elastos.release.head.v1", &did).unwrap();
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": [did], "channel": "stable"
        }))
        .unwrap();
        let release_cid = raw_cid(&release);
        let requested_release_cid = release_cid.clone();
        let fetch: FetchFn = Box::new(move |cid| {
            let bytes = if cid == requested_release_cid {
                release.clone()
            } else if cid == components_cid {
                components.clone()
            } else if cid == "binary-a" {
                b"wrong binary".to_vec()
            } else {
                panic!("unexpected CID {cid}")
            };
            Box::pin(async move { Ok(bytes) })
        });
        let data = tempfile::tempdir().unwrap();
        let err = run_upgrade_from_head(
            &fetch,
            &head,
            &head_bytes,
            None,
            "0.7.1",
            &release_cid,
            None,
            "0.7.0",
            &source,
            data.path(),
            false,
            true,
            false,
            "fixture",
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("Binary SHA-256 mismatch"));
        assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[test]
    fn test_release_binding_requires_digest_and_consistent_metadata() {
        let payload = serde_json::json!({"schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable"});
        let release = binding_envelope(payload.clone(), "elastos.release.v1");
        let envelope: serde_json::Value = serde_json::from_slice(&release).unwrap();
        let head = serde_json::json!({"payload": binding_head(&release)});
        verify_release_binding(&head, &release, &envelope).unwrap();
        for invalid in [
            serde_json::Value::Null,
            serde_json::json!(7),
            serde_json::json!(""),
            serde_json::json!("a".repeat(63)),
            serde_json::json!("G".repeat(64)),
            serde_json::json!("A".repeat(64)),
            serde_json::json!("0".repeat(64)),
        ] {
            let mut changed = head.clone();
            changed["payload"]["release_sha256"] = invalid;
            assert!(verify_release_binding(&changed, &release, &envelope).is_err());
        }
        for field in ["schema", "version", "channel"] {
            for invalid in [
                serde_json::Value::Null,
                serde_json::json!(7),
                serde_json::json!(""),
                serde_json::json!("other"),
            ] {
                let mut changed = payload.clone();
                changed[field] = invalid;
                let bytes = binding_envelope(changed, "elastos.release.v1");
                let envelope = serde_json::from_slice(&bytes).unwrap();
                // Rebind these bytes so the schema/identity check, not the
                // digest mismatch, is responsible for rejection.
                let head = serde_json::json!({"payload": binding_head(&bytes)});
                assert!(verify_release_binding(&head, &bytes, &envelope).is_err());
            }
        }
    }

    #[tokio::test]
    async fn test_release_binding_precedes_artifacts_check_and_same_version() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let payload = serde_json::json!({
            "schema": "elastos.release/v1", "version": "0.7.1", "channel": "stable",
            "platforms": {(detect_release_platform()): {
                "binary": {"cid": "binary-a", "sha256": "a".repeat(64)},
                "components": {"cid": "components", "sha256": "b".repeat(64)}
            }}
        });
        let release = binding_envelope(payload.clone(), "elastos.release.v1");
        let head = binding_head(&release);
        let release_cid = head["latest_release_cid"].as_str().unwrap().to_string();
        let mut different_payload = payload;
        different_payload["platforms"][detect_release_platform()]["binary"]["cid"] =
            serde_json::json!("binary-b");
        let different = binding_envelope(different_payload, "elastos.release.v1");
        let mut whitespace = release.clone();
        whitespace.push(b' ');
        let mut byte_change = release.clone();
        let index = byte_change.iter().position(|byte| *byte == b'7').unwrap();
        byte_change[index] = b'8';
        let mut missing = head.clone();
        missing.as_object_mut().unwrap().remove("release_sha256");
        let mut invalid = head.clone();
        invalid["release_sha256"] = serde_json::json!("invalid");
        let mut schema = head.clone();
        schema["schema"] = serde_json::json!("other");
        let cases = [
            ("matching", head.clone(), release.clone(), true),
            ("different signed release", head.clone(), different, false),
            ("whitespace", head.clone(), whitespace, false),
            ("one byte", head.clone(), byte_change, false),
            ("missing digest", missing, release.clone(), false),
            ("invalid digest", invalid, release.clone(), false),
            ("invalid head schema", schema, release.clone(), false),
        ];
        for (name, payload, release_bytes, matching) in &cases {
            for mode in ["install", "check", "same-version"] {
                let head_bytes = binding_envelope(payload.clone(), "elastos.release.head.v1");
                let did = crate::crypto::encode_signing_key_did(
                    &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                );
                let verified_head =
                    verify_release_envelope(&head_bytes, "elastos.release.head.v1", &did).unwrap();
                let source: TrustedSource = serde_json::from_value(serde_json::json!({
                    "name": "test", "publisher_dids": [did], "channel": "stable"
                }))
                .unwrap();
                let artifact_requests = Arc::new(AtomicUsize::new(0));
                let cid_requests = Arc::new(AtomicUsize::new(0));
                let counter = artifact_requests.clone();
                let metadata_counter = cid_requests.clone();
                let bytes = release_bytes.clone();
                let requested_release_cid = release_cid.clone();
                let fetch: FetchFn = Box::new(move |cid| {
                    let counter = counter.clone();
                    let metadata_counter = metadata_counter.clone();
                    let bytes = bytes.clone();
                    let requested_release_cid = requested_release_cid.clone();
                    Box::pin(async move {
                        if cid == requested_release_cid {
                            metadata_counter.fetch_add(1, Ordering::SeqCst);
                            return Ok(bytes);
                        }
                        counter.fetch_add(1, Ordering::SeqCst);
                        anyhow::bail!("artifact-request-blocked")
                    })
                });
                let data = tempfile::tempdir().unwrap();
                let result = run_upgrade_from_head(
                    &fetch,
                    &verified_head,
                    &head_bytes,
                    None,
                    "0.7.1",
                    &release_cid,
                    None,
                    if mode == "same-version" {
                        "0.7.1"
                    } else {
                        "0.7.0"
                    },
                    &source,
                    data.path(),
                    mode == "check",
                    true,
                    false,
                    "test",
                    crate::setup::FirstPartyCarrierContext::Setup,
                    ApplyMode::Normal,
                )
                .await;
                assert_eq!(cid_requests.load(Ordering::SeqCst), 1);
                let expects_artifact = *matching && mode == "install";
                assert_eq!(
                    artifact_requests.load(Ordering::SeqCst),
                    usize::from(expects_artifact),
                    "{name}/{mode}"
                );
                if expects_artifact {
                    assert!(result
                        .unwrap_err()
                        .to_string()
                        .contains("artifact-request-blocked"));
                } else {
                    assert_eq!(result.is_ok(), *matching, "{name}/{mode}: {result:?}");
                }
                assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn test_optional_release_object_cid_validates_when_present() {
        let head = serde_json::json!({
            "payload": {
                "release_object_cid": "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG"
            }
        });
        assert_eq!(
            optional_release_object_cid(&head).unwrap(),
            Some("QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG")
        );

        let invalid = serde_json::json!({
            "payload": {
                "release_object_cid": "not-a-cid"
            }
        });
        assert!(optional_release_object_cid(&invalid).is_err());
    }

    #[test]
    fn test_changed_capsule_names_only_returns_changed_entries() {
        let old = serde_json::json!({
            "external": {},
            "profiles": {},
            "capsules": {
                "chat": { "cid": "cid-chat-1", "sha256": "a", "size": 1, "platforms": ["x86_64-linux"] },
                "did-provider": { "cid": "cid-did-1", "sha256": "b", "size": 1, "platforms": ["x86_64-linux"] }
            }
        });
        let new = serde_json::json!({
            "external": {},
            "profiles": {},
            "capsules": {
                "chat": { "cid": "cid-chat-2", "sha256": "c", "size": 1, "platforms": ["x86_64-linux"] },
                "did-provider": { "cid": "cid-did-1", "sha256": "b", "size": 1, "platforms": ["x86_64-linux"] },
                "chain-provider": { "cid": "cid-chain-1", "sha256": "d", "size": 1, "platforms": ["x86_64-linux"] }
            }
        });
        let old_bytes = serde_json::to_vec(&old).unwrap();
        let new_bytes = serde_json::to_vec(&new).unwrap();
        let changed = changed_capsule_names(Some(old_bytes.as_slice()), &new_bytes).unwrap();
        assert_eq!(
            changed,
            vec!["chain-provider".to_string(), "chat".to_string()]
        );
    }

    /// Both the change report and the staging plan refuse the name before
    /// any cached capsule or folder outside the cache changes.
    #[test]
    fn a_capsule_key_that_is_not_one_path_part_is_never_evicted() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        for folder in ["x", "data/capsules/a/b", "data/capsules/kept"] {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
            std::fs::write(temp.path().join(folder).join("file"), folder).unwrap();
        }
        let release = |capsules: serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.components/v1", "external": {}, "profiles": {}, "capsules": capsules
            }))
            .unwrap()
        };
        let entry = serde_json::json!({"cid": "cid-1", "sha256": "a", "size": 1});
        let old = release(serde_json::json!({"kept": entry}));
        for key in ["../../x", "a/b"] {
            let new = release(serde_json::json!({"kept": entry, key: entry}));
            let reason = format!("release name {key:?} is refused");
            let error = changed_capsule_names(Some(&old), &new).unwrap_err();
            assert!(error.to_string().contains(&reason), "{error:#}");
            #[cfg(unix)]
            {
                let refused = crate::setup::plan_update_support_stage(
                    &data,
                    &old,
                    &new,
                    &crate::setup::detect_platform(),
                    &crate::capsule_record::UpdateRecords::default(),
                )
                .err()
                .unwrap();
                assert!(refused.to_string().contains(&reason), "{refused:#}");
            }
            for folder in ["x", "data/capsules/a/b", "data/capsules/kept"] {
                let file = temp.path().join(folder).join("file");
                assert_eq!(std::fs::read_to_string(file).ok().as_deref(), Some(folder));
            }
        }
    }

    #[cfg(unix)]
    async fn apply_signed_executable_fixture(
        data_dir: &Path,
        source: &TrustedSource,
        executable: &[u8],
        components: &[u8],
    ) -> anyhow::Result<()> {
        apply_signed_fixture_with_mode(
            data_dir,
            source,
            executable,
            components,
            ApplyMode::FrozenOffline,
        )
        .await
    }

    #[cfg(unix)]
    async fn apply_signed_fixture_with_mode(
        data_dir: &Path,
        _source: &TrustedSource,
        executable: &[u8],
        components: &[u8],
        mode: ApplyMode,
    ) -> anyhow::Result<()> {
        apply_signed_fixture_with_force(data_dir, _source, executable, components, mode, false)
            .await
    }

    #[cfg(unix)]
    async fn apply_signed_fixture_with_force(
        data_dir: &Path,
        _source: &TrustedSource,
        executable: &[u8],
        components: &[u8],
        mode: ApplyMode,
        force: bool,
    ) -> anyhow::Result<()> {
        apply_signed_fixture_with_version(
            data_dir, executable, components, mode, "0.7.1", force, false,
        )
        .await
    }

    #[cfg(unix)]
    async fn apply_signed_fixture_with_version(
        data_dir: &Path,
        executable: &[u8],
        components: &[u8],
        mode: ApplyMode,
        version: &str,
        repair_invalid_version: bool,
        rollback: bool,
    ) -> anyhow::Result<()> {
        apply_signed_fixture_serving(
            data_dir,
            executable,
            components,
            mode,
            version,
            repair_invalid_version,
            rollback,
            Vec::new(),
            Default::default(),
        )
        .await
    }

    /// `support` adds CID-named bytes the source holds; other CIDs are unavailable.
    #[cfg(unix)]
    #[allow(clippy::too_many_arguments)]
    async fn apply_signed_fixture_serving(
        data_dir: &Path,
        executable: &[u8],
        components: &[u8],
        mode: ApplyMode,
        version: &str,
        repair_invalid_version: bool,
        rollback: bool,
        support: Vec<(String, Vec<u8>)>,
        fetches: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> anyhow::Result<()> {
        use sha2::Digest;

        let binary_cid = raw_cid(executable);
        let components_cid = raw_cid(components);
        let release = binding_envelope(
            crate::capsule_record::with_record_fields(
                serde_json::json!({
                    "schema": "elastos.release/v1", "version": version, "channel": "stable",
                    "platforms": {(detect_release_platform()): {
                        "binary": {
                            "cid": binary_cid, "sha256": hex::encode(sha2::Sha256::digest(executable)),
                            "size": executable.len()
                        },
                        "components": {
                            "cid": components_cid, "sha256": hex::encode(sha2::Sha256::digest(components)),
                            "size": components.len()
                        }
                    }}
                }),
                crate::capsule_record::records_matching_components(
                    components,
                    &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                ),
            ),
            "elastos.release.v1",
        );
        let release_cid = raw_cid(&release);
        let mut head = binding_head(&release);
        head["version"] = serde_json::json!(version);
        let head_bytes = binding_envelope(head, "elastos.release.head.v1");
        let head_cid = raw_cid(&head_bytes);
        let mut artifacts = std::collections::HashMap::from([
            (head_cid.clone(), head_bytes),
            (release_cid.clone(), release),
            (binary_cid, executable.to_vec()),
            (components_cid, components.to_vec()),
        ]);
        let _ = crate::setup::release_closure_tests::transport::FILES
            .try_with(|files| artifacts.extend(files.clone()));
        artifacts.extend(support);
        let fetch: FetchFn = Box::new(move |cid| {
            fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let bytes = artifacts
                .get(&cid)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("source unavailable for {cid}"));
            Box::pin(async move { bytes })
        });
        run_update_for_data_dir_with_mode(
            data_dir,
            &fetch,
            None,
            false,
            Some(head_cid),
            "0.6.0",
            true,
            rollback,
            repair_invalid_version,
            crate::setup::FirstPartyCarrierContext::Setup,
            mode,
        )
        .await
    }

    #[cfg(unix)]
    fn publish_installed_fixture(
        data: &Path,
        binary: &Path,
        source: &TrustedSource,
        components: &[u8],
    ) {
        let platform = signed_platform(&std::fs::read(binary).unwrap(), None, components);
        publish_installed_platform(data, source, components, platform);
    }

    /// A platform's signed descriptors; `glibc` is the second Linux program.
    #[cfg(unix)]
    fn signed_platform(
        binary: &[u8],
        glibc: Option<&[u8]>,
        components: &[u8],
    ) -> serde_json::Value {
        use sha2::Digest;
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid":raw_cid(bytes), "sha256":hex::encode(sha2::Sha256::digest(bytes)), "size":bytes.len()
            })
        };
        let mut platform = serde_json::json!({
            "binary":descriptor(binary), "components":descriptor(components)
        });
        if let Some(glibc) = glibc {
            platform["glibc"] =
                serde_json::json!({"min_version": "2.35", "binary": descriptor(glibc)});
        }
        platform
    }

    #[cfg(unix)]
    fn publish_installed_platform(
        data: &Path,
        source: &TrustedSource,
        components: &[u8],
        platform: serde_json::Value,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let release = binding_envelope(
            crate::capsule_record::with_record_fields(
                serde_json::json!({
                    "schema":"elastos.release/v1", "version":source.installed_version, "channel":source.channel,
                    "platforms":{(detect_release_platform()):platform}
                }),
                crate::capsule_record::records_matching_components(
                    components,
                    &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                ),
            ),
            "elastos.release.v1",
        );
        let mut head = binding_head(&release);
        head["version"] = serde_json::json!(source.installed_version);
        head["channel"] = serde_json::json!(source.channel);
        let head = binding_envelope(head, "elastos.release.head.v1");
        let directory = data.join("installation");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (path, bytes) in [
            (installation_release_head_path(data), head),
            (installation_release_manifest_path(data), release),
        ] {
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[cfg(unix)]
    fn default_apply_fixture(
        components: &[u8],
    ) -> (tempfile::TempDir, PathBuf, PathBuf, TrustedSource) {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let data = fixture.path().join("data");
        let binary = fixture.path().join("bin/elastos");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(data.join("components.json"), components).unwrap();
        std::fs::write(data.join("owner-data"), b"owner data").unwrap();
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name": "fixture", "publisher_dids": [did], "channel": "stable",
            "installed_version": "0.7.0", "install_path": binary
        }))
        .unwrap();
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source.clone());
        save_trusted_sources(&data, &sources).unwrap();
        publish_installed_fixture(&data, &binary, &source, components);
        (fixture, data, binary, source)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tampered_binary_precedes_other_downloads_on_terminal_and_system_paths() {
        use sha2::Digest;

        struct Owner;
        impl RestartOwner for Owner {
            fn started_home_runs(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
                Ok(())
            }
            fn download_plan(&self, _: u64, _: Option<u64>) -> anyhow::Result<()> {
                Ok(())
            }
            fn plan(&self, _: String, _: &str, _: &str) -> anyhow::Result<RestartPlan> {
                panic!("a refused binary cannot plan a restart")
            }
            fn start<'a>(
                &'a mut self,
                _: &'a InstallTransaction,
                _: RestartRecord,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                panic!("a refused binary cannot start Home")
            }
            fn stop<'a>(
                &'a mut self,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
                panic!("a refused binary cannot stop Home")
            }
        }

        let previous_components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let payload = b"component archive";
        let payload_cid = raw_cid(payload);
        let payload_sha = hex::encode(sha2::Sha256::digest(payload));
        let components = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"home":{"components":["fixture"]}},
            "external":{"fixture":{"install_path":"tools/fixture","platforms":{"*":{
                "release_path":"fixture.tar.gz", "cid":payload_cid,
                "checksum":format!("sha256:{payload_sha}"), "size":payload.len()
            }}}}
        }))
        .unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid": raw_cid(bytes), "sha256": hex::encode(sha2::Sha256::digest(bytes)), "size": bytes.len()
            })
        };
        let release = binding_envelope(
            crate::capsule_record::with_record_fields(
                serde_json::json!({
                    "schema":"elastos.release/v1", "version":"0.7.1", "channel":"stable",

                    "platforms":{(detect_release_platform()):{
                        "binary":descriptor(executable), "components":descriptor(&components)
                    }}
                }),
                crate::capsule_record::records_matching_components(&components, &key),
            ),
            "elastos.release.v1",
        );
        let release_cid = raw_cid(&release);
        let binary_cid = raw_cid(executable);
        let components_cid = raw_cid(&components);
        let mut head = binding_head(&release);
        head["version"] = serde_json::json!("0.7.1");
        let head_bytes = binding_envelope(head, "elastos.release.head.v1");
        let head: serde_json::Value = serde_json::from_slice(&head_bytes).unwrap();
        for system in [false, true] {
            let (_fixture, data, binary, source) = default_apply_fixture(previous_components);
            let before = std::fs::read(&binary).unwrap();
            let fetched = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let calls = fetched.clone();
            let artifacts = std::collections::HashMap::from([
                (release_cid.clone(), release.clone()),
                (components_cid.clone(), components.to_vec()),
                (binary_cid.clone(), b"tampered runtime".to_vec()),
                (payload_cid.clone(), payload.to_vec()),
            ]);
            let fetch: FetchFn = Box::new(move |cid| {
                calls.lock().unwrap().push(cid.clone());
                let bytes = artifacts
                    .get(&cid)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("unexpected payload fetch: {cid}"));
                Box::pin(async move { bytes })
            });
            let mut owner = Owner;
            let error = run_upgrade_with_restart(
                &fetch,
                &head,
                &head_bytes,
                None,
                "0.7.1",
                &release_cid,
                None,
                "0.7.0",
                &source,
                &data,
                false,
                true,
                false,
                false,
                false,
                "fixture",
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::FrozenOffline,
                if system { Some(&mut owner) } else { None },
            )
            .await
            .unwrap_err();
            assert!(
                format!("{error:#}").contains("Binary SHA-256 mismatch"),
                "{error:#}"
            );
            let expected = if system {
                vec![
                    release_cid.clone(),
                    components_cid.clone(),
                    binary_cid.clone(),
                ]
            } else {
                vec![release_cid.clone(), binary_cid.clone()]
            };
            assert_eq!(
                *fetched.lock().unwrap(),
                expected,
                "system={system}: only signed planning metadata may precede binary verification"
            );
            assert_eq!(std::fs::read(&binary).unwrap(), before);
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[cfg(unix)]
    fn signed_catalogue(published_at: u64) -> (String, serde_json::Value, Vec<u8>) {
        let mut payload = crate::api::capsule_inventory::tests::model_catalog_fixture();
        payload["published_at"] = serde_json::json!(published_at);
        let (trust, bytes) = crate::api::capsule_inventory::tests::sign_model_catalog(&payload);
        (
            trust.head_cid.clone(),
            serde_json::to_value(trust).unwrap(),
            bytes,
        )
    }

    #[cfg(unix)]
    fn components_pinning(trust: Option<&serde_json::Value>) -> Vec<u8> {
        let mut value = serde_json::json!({
            "schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}
        });
        if let Some(trust) = trust {
            value["model_catalog"] = trust.clone();
        }
        serde_json::to_vec(&value).unwrap()
    }

    #[cfg(unix)]
    fn admit_installed(data: &Path, binary: &Path) {
        let installed = load_trusted_sources(data)
            .unwrap()
            .default_source()
            .unwrap()
            .clone();
        crate::installed_release::read_without_migration(
            data,
            &binary.canonicalize().unwrap(),
            &installed,
        )
        .unwrap();
    }

    #[cfg(unix)]
    fn update_capsule_archive(name: &str, payload: &[u8], requires: serde_json::Value) -> Vec<u8> {
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.capsule/v1", "name":name, "version":"0.1.0",
            "role":"content", "type":"data", "entrypoint":"payload.bin",
            "projections":["content"], "requires":requires
        }))
        .unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("pkg/capsule.json", manifest.as_slice()),
            ("pkg/payload.bin", payload),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[cfg(unix)]
    fn update_capsule_component(name: &str, bytes: &[u8]) -> serde_json::Value {
        use sha2::Digest as _;
        let path = format!("capsules/{name}");
        serde_json::json!({
            "type":"data", "install_path":path, "platforms":{(crate::setup::detect_platform()):{
                "release_path":format!("{name}.tar.gz"), "install_path":path,
                "extract_path":"pkg", "cid":raw_cid(bytes), "size":bytes.len(),
                "checksum":format!("sha256:{}",hex::encode(sha2::Sha256::digest(bytes))),
                "bundle_cid":crate::setup::release_closure_tests::recorded_member_cid(name, bytes)
            }}
        })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_undo_restores_admitted_archive_while_its_journal_is_pending() {
        // The signed record names this archive's folder after the receipts
        // setup writes. Carrier transport is replaced; the transaction,
        // archive and closure checks all run through the normal update path.
        let dep = update_capsule_archive("dep", b"signed dependency", serde_json::json!([]));
        let platform = crate::setup::detect_platform();
        let original = update_capsule_component("dep", &dep);
        let dep_bundle = original["platforms"][&platform]["bundle_cid"]
            .as_str()
            .unwrap();
        let old = update_capsule_archive(
            "system",
            b"previous release support",
            serde_json::json!([
                {"name":"dep", "kind":"capsule", "cid":dep_bundle}
            ]),
        );
        let system = update_capsule_component("system", &old);
        let components = |dependency: &serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.components/v1",
                "external":{"system":system, "dep":dependency},
                "capsules":{}, "profiles":{"home":{"components":["system", "dep"]}}
            }))
            .unwrap()
        };
        let previous_components = components(&original);
        let other_dep = update_capsule_archive("dep", b"changed dependency", serde_json::json!([]));
        // Check the root pin against a new record, then the changed folder
        // against a record that still agrees with the root pin.
        let mut other = update_capsule_component("dep", &other_dep);
        let other_bundle = other["platforms"][&platform]["bundle_cid"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(dep_bundle, other_bundle);
        let changed_components = components(&other);
        other["platforms"][&platform]["bundle_cid"] = serde_json::json!(dep_bundle);
        let stale_components = components(&other);
        let (fixture, data, binary, _) = default_apply_fixture(&previous_components);
        let previous_binary = std::fs::read(&binary).unwrap();
        std::fs::write(data.join("owner-data"), b"keep owner data").unwrap();
        let dep_cid = raw_cid(&dep);
        let served = std::collections::HashMap::from([
            (raw_cid(&old), old),
            (dep_cid.clone(), dep),
            (raw_cid(&other_dep), other_dep),
        ]);
        let mut changed = served.clone();
        let changed_dep = changed.get_mut(&dep_cid).unwrap();
        changed_dep[0] ^= 1;
        crate::setup::release_closure_tests::transport::FILES
            .scope(served, async {
                apply_signed_fixture_serving(
                    &data,
                    NEXT_EXECUTABLE,
                    EMPTY_COMPONENTS,
                    ApplyMode::Normal,
                    "0.7.1",
                    false,
                    false,
                    Vec::new(),
                    Default::default(),
                )
                .await
                .unwrap();
                assert_eq!(std::fs::read(&binary).unwrap(), NEXT_EXECUTABLE);
                assert_eq!(
                    std::fs::read(data.join("components.json")).unwrap(),
                    EMPTY_COMPONENTS
                );
                let before = installer::files(fixture.path(), false);
                let dep_payload = data.join("capsules/dep/payload.bin");
                let before_dep = std::fs::read(&dep_payload).ok();
                let error = crate::setup::release_closure_tests::transport::FILES
                    .scope(
                        changed,
                        apply_signed_fixture_with_version(
                            &data,
                            &previous_binary,
                            &previous_components,
                            ApplyMode::Normal,
                            "0.7.0",
                            false,
                            true,
                        ),
                    )
                    .await
                    .expect_err("rollback admitted a changed dependency archive");
                let text = format!("{error:#}");
                assert!(
                    text.contains("dep") && text.to_ascii_lowercase().contains("checksum"),
                    "{text}"
                );
                assert!(!text.contains("original release files restored"), "{text}");
                assert_eq!(installer::files(fixture.path(), false), before);
                assert_eq!(std::fs::read(&dep_payload).ok(), before_dep);

                let error = apply_signed_fixture_with_version(
                    &data,
                    &previous_binary,
                    &changed_components,
                    ApplyMode::Normal,
                    "0.7.0",
                    false,
                    true,
                )
                .await
                .expect_err("rollback accepted a dependency that changed the root's CID");
                let text = format!("{error:#}");
                assert!(
                    text.contains("bundle_requirement_mismatch") && text.contains("dep:"),
                    "{text}"
                );
                assert!(
                    text.contains(dep_bundle) && text.contains(&other_bundle),
                    "{text}"
                );
                assert!(!text.contains("original release files restored"), "{text}");
                assert_eq!(installer::files(fixture.path(), false), before);

                let error = apply_signed_fixture_with_version(
                    &data,
                    &previous_binary,
                    &stale_components,
                    ApplyMode::Normal,
                    "0.7.0",
                    false,
                    true,
                )
                .await
                .expect_err("rollback accepted a folder that differs from its signed CID");
                let text = format!("{error:#}");
                assert!(
                    text.contains("bundle_cid_mismatch") && text.contains("dep"),
                    "{text}"
                );
                assert!(!text.contains("original release files restored"), "{text}");
                assert_eq!(installer::files(fixture.path(), false), before);

                // The explicit rollback flag follows `update --rollback-to`.
                apply_signed_fixture_serving(
                    &data,
                    &previous_binary,
                    &previous_components,
                    ApplyMode::Normal,
                    "0.7.0",
                    false,
                    true,
                    Vec::new(),
                    Default::default(),
                )
                .await
                .unwrap();
            })
            .await;
        assert_eq!(std::fs::read(&binary).unwrap(), previous_binary);
        assert_eq!(
            std::fs::read(data.join("components.json")).unwrap(),
            previous_components
        );
        assert_eq!(
            std::fs::read(data.join("capsules/system/payload.bin")).unwrap(),
            b"previous release support"
        );
        assert_eq!(
            std::fs::read(data.join("owner-data")).unwrap(),
            b"keep owner data"
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
        assert_eq!(
            std::fs::read(data.join("capsules/dep/payload.bin")).unwrap(),
            b"signed dependency"
        );
        admit_installed(&data, &binary);
        crate::setup::verify_installed_launch_closure(&data, "system")
            .await
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signed_new_to_next_and_back_admits_the_restored_capsule() {
        let (new_version, next_version) = ("0.7.1", "0.7.2");
        let new_archive = update_capsule_archive("system", b"new support", serde_json::json!([]));
        let next_archive = update_capsule_archive("system", b"next support", serde_json::json!([]));
        let components = |archive: &[u8]| {
            serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.components/v1",
                "external":{"system":update_capsule_component("system", archive)},
                "capsules":{}, "profiles":{"home":{"components":["system"]}}
            }))
            .unwrap()
        };
        let new_components = components(&new_archive);
        let next_components = components(&next_archive);
        let new_binary = NEXT_EXECUTABLE;
        let next_binary = b"#!/bin/sh\nprintf 'elastos 0.7.2\n'\n";
        let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
        let served = std::collections::HashMap::from([
            (raw_cid(&new_archive), new_archive),
            (raw_cid(&next_archive), next_archive),
        ]);
        crate::setup::release_closure_tests::transport::FILES
            .scope(served, async {
                for (executable, components, version, rollback, payload) in [
                    (
                        new_binary,
                        &new_components,
                        new_version,
                        false,
                        b"new support".as_slice(),
                    ),
                    (
                        next_binary.as_slice(),
                        &next_components,
                        next_version,
                        false,
                        b"next support".as_slice(),
                    ),
                    (
                        new_binary,
                        &new_components,
                        new_version,
                        true,
                        b"new support".as_slice(),
                    ),
                ] {
                    apply_signed_fixture_with_version(
                        &data,
                        executable,
                        components,
                        ApplyMode::Normal,
                        version,
                        false,
                        rollback,
                    )
                    .await
                    .unwrap();
                    assert_eq!(std::fs::read(&binary).unwrap(), executable);
                    assert_eq!(
                        std::fs::read(data.join("capsules/system/payload.bin")).unwrap(),
                        payload
                    );
                    // The launch check resolves the installed signed row and calls admit_capsule.
                    crate::setup::verify_installed_launch_closure(&data, "system")
                        .await
                        .unwrap();
                }
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_update_installs_the_target_catalogue_and_undo_restores_the_previous_one() {
        let (a_cid, a_trust, a) = signed_catalogue(1);
        let (b_cid, b_trust, b) = signed_catalogue(2);
        let pinned_a = components_pinning(Some(&a_trust));
        let (_fixture, data, binary, _source) = default_apply_fixture(&pinned_a);
        let catalogue = data.join("model-catalog.json");
        std::fs::write(&catalogue, &a).unwrap();

        // The next release pins a new catalogue.
        apply_signed_fixture_serving(
            &data,
            b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n",
            &components_pinning(Some(&b_trust)),
            ApplyMode::Normal,
            "0.7.1",
            false,
            false,
            vec![(b_cid, b.clone())],
            Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&catalogue).unwrap(), b);
        admit_installed(&data, &binary);

        // Undo across the pin change.
        apply_signed_fixture_serving(
            &data,
            b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n",
            &pinned_a,
            ApplyMode::Normal,
            "0.6.9",
            false,
            true,
            vec![(a_cid, a.clone())],
            Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&catalogue).unwrap(), a);
        admit_installed(&data, &binary);

        // Undo to a release without a pin leaves no catalogue behind.
        apply_signed_fixture_serving(
            &data,
            b"#!/bin/sh\nprintf 'elastos 0.6.8\\n'\n",
            &components_pinning(None),
            ApplyMode::Normal,
            "0.6.8",
            false,
            true,
            Vec::new(),
            Default::default(),
        )
        .await
        .unwrap();
        assert!(!catalogue.exists());
        admit_installed(&data, &binary);
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_restores_a_missing_pinned_catalogue_and_offline_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let (cid, trust, bytes) = signed_catalogue(1);
        let components = components_pinning(Some(&trust));
        // An older updater installed this release without its pinned catalogue.
        let (_fixture, data, binary, _source) = default_apply_fixture(&components);
        let catalogue = data.join("model-catalog.json");
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let previous = std::fs::read(&binary).unwrap();

        let error = apply_signed_fixture_serving(
            &data,
            executable,
            &components,
            ApplyMode::Normal,
            "0.7.1",
            false,
            false,
            Vec::new(),
            Default::default(),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("Check that this computer is online, then try again"),
            "{error:#}"
        );
        assert!(!catalogue.exists());
        assert_eq!(std::fs::read(&binary).unwrap(), previous);
        assert!(!InstallTransaction::has_pending_recovery(&binary));

        apply_signed_fixture_serving(
            &data,
            executable,
            &components,
            ApplyMode::Normal,
            "0.7.1",
            false,
            false,
            vec![(cid, bytes.clone())],
            Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&catalogue).unwrap(), bytes);
        assert_eq!(
            std::fs::metadata(&catalogue).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read(&binary).unwrap(), executable);
        admit_installed(&data, &binary);
    }

    /// What an older updater, an interrupted Undo or a replacement cut short can
    /// leave: no catalogue, another release's provider, a required bundle missing
    /// beside its unfinished scratch copy, and no Home document to infer a Home from.
    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_update_repairs_the_installed_release_on_same_version_and_newer() {
        use sha2::Digest;
        let sha = |bytes: &[u8]| format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)));
        let provider = b"this release provider".to_vec();
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(14);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(
                &mut header,
                "fixture-bundle/runner",
                b"bundle runner\n".as_slice(),
            )
            .unwrap();
        let bundle = archive.into_inner().unwrap().finish().unwrap();
        let (catalogue_cid, trust, catalogue) = signed_catalogue(1);
        let components = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{}, "model_catalog":trust,
            "profiles":{"home":{"components":["fixture-provider","fixture-bundle"]}},
            "external":{
                "fixture-provider":{"install_path":"bin/fixture-provider","platforms":{"*":{
                    "release_path":"fixture-provider","cid":raw_cid(&provider),
                    "checksum":sha(&provider),"size":provider.len()}}},
                "fixture-bundle":{"install_path":"tools/fixture-bundle","platforms":{"*":{
                    "release_path":"fixture-bundle.tar.gz","cid":raw_cid(&bundle),
                    "checksum":sha(&bundle),"size":bundle.len(),"extract_path":"fixture-bundle"}}}
            }
        }))
        .unwrap();
        for version in ["0.7.0", "0.7.1"] {
            let (_fixture, data, binary, source) = default_apply_fixture(&components);
            std::fs::create_dir_all(data.join("bin")).unwrap();
            std::fs::write(
                data.join("bin/fixture-provider"),
                b"previous release provider",
            )
            .unwrap();
            // Trees an earlier process's interrupted replacements left behind.
            let leftovers = [
                data.join("tools/.fixture-bundle.elastos-replace"),
                data.join("bin/.fixture-provider.elastos-replace"),
            ];
            for leftover in &leftovers {
                std::fs::create_dir_all(leftover.join("partial")).unwrap();
            }
            let (_source, server, serving) = crate::setup::tests::carrier_cid_source(
                &data,
                &source,
                std::collections::HashMap::from([
                    (raw_cid(&provider), provider.clone()),
                    (raw_cid(&bundle), bundle.clone()),
                ]),
            )
            .await;
            let catalog = (catalogue_cid.clone(), catalogue.clone());
            apply_signed_fixture_serving(
                &data,
                format!("#!/bin/sh\nprintf 'elastos {version}\\n'\n").as_bytes(),
                &components,
                ApplyMode::Normal,
                version,
                false,
                false,
                vec![catalog, (raw_cid(&bundle), bundle.clone())],
                Default::default(),
            )
            .await
            .unwrap();
            server.close().await;
            serving.await.unwrap();
            assert_eq!(
                std::fs::read(data.join("bin/fixture-provider")).unwrap(),
                provider,
                "{version}"
            );
            let runner = data.join("tools/fixture-bundle/runner");
            if version == "0.7.0" {
                // Same-version repair keeps this non-Home install's profile.
                assert!(!runner.exists());
            } else {
                assert_eq!(
                    std::fs::read(runner).unwrap(),
                    b"bundle runner\n",
                    "{version}"
                );
            }
            assert_eq!(
                std::fs::read(data.join("model-catalog.json")).unwrap(),
                catalogue,
                "{version}"
            );
            for leftover in &leftovers {
                assert!(!leftover.exists(), "{version}: {}", leftover.display());
            }
            admit_installed(&data, &binary);
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn component_admission_refuses_before_replacing_owner_files() {
        let empty =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        for info in [
            serde_json::json!({"cid":raw_cid(b"support")}),
            serde_json::json!({"strategy":"source-build"}),
            serde_json::json!({"strategy":"local-copy"}),
            serde_json::json!({"checksum":"sha256:bad"}),
        ] {
            for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
                let (_fixture, data, binary, source) = default_apply_fixture(empty);
                let before_binary = std::fs::read(&binary).unwrap();
                let before_sources = std::fs::read(data.join("sources.json")).unwrap();
                // Optional support still needs manifest admission, even when staging skips it.
                let components = serde_json::to_vec(&serde_json::json!({
                    "schema":"elastos.components/v1", "profiles":{}, "capsules":{},
                    "external":{"optional":{"platforms":{"*":info}}}
                }))
                .unwrap();
                let error = apply_signed_fixture_with_mode(
                    &data,
                    &source,
                    b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n",
                    &components,
                    mode,
                )
                .await
                .unwrap_err();
                let message = format!("{error:#}");
                assert!(
                    message.contains("checksum")
                        || message.contains("strategy")
                        || message.contains("release_path is required"),
                    "{message}"
                );
                assert_eq!(std::fs::read(&binary).unwrap(), before_binary);
                assert_eq!(
                    std::fs::read(data.join("sources.json")).unwrap(),
                    before_sources
                );
                assert_eq!(std::fs::read(data.join("components.json")).unwrap(), empty);
                assert!(!InstallTransaction::has_pending_recovery(&binary));
            }
        }
    }

    /// A signed release this updater cannot apply, a newer components format or a
    /// component kind it does not know, needs the install command; tampered bytes,
    /// another signer, another platform, an older release and a known component
    /// whose capsule record is missing or differs keep their refusals, even beside
    /// an unknown kind. None of them changes an owner file.
    #[cfg(unix)]
    #[tokio::test]
    async fn release_this_updater_cannot_apply_needs_the_installer_and_changes_nothing() {
        use sha2::Digest;
        let empty =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let newer_kind = serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"home":{"components":["future"]}},
            "external":{"future":{"install_path":"tools/future","platforms":{"*":{
                "strategy":"future-kind","cid":raw_cid(b"future")}}}}
        });
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n".to_vec();
        for case in [
            "newer kind",
            "newer format",
            "malformed known format",
            "null components",
            "array components",
            "schemaless components",
            "unrelated schema",
            "newer kind beside a refused known component",
            "tampered",
            "other signer",
            "other platform",
            "older",
            "newer kind beside a known component without its record",
            "newer kind beside a known component with another record",
        ] {
            for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
                let (_fixture, data, binary, source) = default_apply_fixture(empty);
                let mut sources = load_trusted_sources(&data).unwrap();
                let mut gateway = source.clone();
                gateway.gateways = vec!["https://publisher.example/".into()];
                sources.upsert_source(gateway);
                save_trusted_sources(&data, &sources).unwrap();
                let paths = [
                    binary.clone(),
                    data.join("components.json"),
                    data.join("sources.json"),
                ];
                let before: Vec<_> = paths
                    .iter()
                    .map(|path| std::fs::read(path).unwrap())
                    .collect();
                let mut value = newer_kind.clone();
                if case == "newer format" {
                    value["schema"] = serde_json::json!("elastos.components/v2");
                    value["external"] = serde_json::json!({});
                }
                if case == "malformed known format" {
                    value["external"] = serde_json::Value::Null;
                }
                if case == "newer kind beside a refused known component" {
                    value["external"]["known"] = serde_json::json!({"install_path":"bin/known",
                        "platforms":{"*":{"release_path":"known","cid":raw_cid(b"known")}}});
                }
                // A known component every other check admits; only its record differs.
                let records = if case.starts_with("newer kind beside a known component") {
                    value["external"]["known"] = serde_json::json!({"install_path":"tools/known",
                        "platforms":{"*":{"release_path":"known.tar.gz","cid":raw_cid(b"known"),
                            "checksum":format!("sha256:{}", hex::encode(sha2::Sha256::digest(b"known"))),
                            "size":5}}});
                    let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
                    let did = crate::crypto::encode_signing_key_did(&key);
                    let record = crate::capsule_record::signed_record_v2(
                        &key,
                        serde_json::json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu", "name":"known",
                            "platform":"*", "capsule_version":null,
                            "sha256":hex::encode(sha2::Sha256::digest(b"other")), "size":5,
                            "cid":raw_cid(b"known"), "release_path":"known.tar.gz", "signer_did":did}),
                    );
                    Some(crate::capsule_record::record_release_fields(
                        &key,
                        if case.ends_with("without its record") {
                            vec![]
                        } else {
                            vec![record]
                        },
                    ))
                } else {
                    None
                };
                match case {
                    "null components" => value = serde_json::Value::Null,
                    "array components" => value = serde_json::json!([]),
                    "schemaless components" => {
                        value = serde_json::json!({"external":null,"profiles":{}})
                    }
                    "unrelated schema" => {
                        value["schema"] = serde_json::json!("elastos.components/v01")
                    }
                    _ => {}
                }
                let components = serde_json::to_vec(&value).unwrap();
                let version = if case == "older" { "0.5.0" } else { "0.7.1" };
                let platform = if case == "other platform" {
                    "riscv64-linux"
                } else {
                    detect_release_platform()
                };
                let descriptor = |bytes: &[u8]| {
                    serde_json::json!({"cid":raw_cid(bytes),
                        "sha256":hex::encode(sha2::Sha256::digest(bytes)), "size":bytes.len()})
                };
                let mut payload = serde_json::json!({
                    "schema":"elastos.release/v1", "version":version, "channel":"stable",
                    "platforms":{(platform):{"binary":descriptor(&executable),
                        "components":descriptor(&components)}}
                });
                let record_fields = records.unwrap_or_else(|| {
                    crate::capsule_record::records_matching_components(
                        &components,
                        &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                    )
                });
                payload
                    .as_object_mut()
                    .unwrap()
                    .extend(record_fields.as_object().unwrap().clone());
                let release = binding_envelope(payload, "elastos.release.v1");
                let mut head = binding_head(&release);
                head["version"] = serde_json::json!(version);
                let head = signed_envelope(
                    if case == "other signer" { 8 } else { 7 },
                    head,
                    "elastos.release.head.v1",
                );
                let head_cid = raw_cid(&head);
                let served = if case == "tampered" {
                    empty.to_vec()
                } else {
                    components.clone()
                };
                let artifacts = std::collections::HashMap::from([
                    (head_cid.clone(), head),
                    (raw_cid(&release), release),
                    (raw_cid(&executable), executable.clone()),
                    (raw_cid(&components), served),
                ]);
                let fetch: FetchFn = Box::new(move |cid| {
                    let bytes = artifacts
                        .get(&cid)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("source unavailable for {cid}"));
                    Box::pin(async move { bytes })
                });
                let error = run_update_for_data_dir_with_mode(
                    &data,
                    &fetch,
                    None,
                    false,
                    Some(head_cid),
                    "0.6.0",
                    true,
                    false,
                    false,
                    crate::setup::FirstPartyCarrierContext::Setup,
                    mode,
                )
                .await
                .unwrap_err();
                let message = format!("{error:#}");
                let is = |marker: fn(&(dyn std::error::Error + 'static)) -> bool| {
                    error.chain().any(marker)
                };
                match case {
                    "newer kind" | "newer format" => {
                        assert!(is(|cause| cause.is::<InstallerRequired>()), "{message}");
                        assert_eq!(
                            error.to_string(),
                            format!("ElastOS 0.7.1 needs the install command once; this Home cannot apply it itself. Your current version is unchanged. Run this once: curl -fsSL 'https://publisher.example/install.sh' | bash -s -- --install-dir '{}'", binary.parent().unwrap().display())
                        );
                        assert!(!message.contains("not valid"), "{message}");
                    }
                    "tampered" => assert!(is(|cause| cause.is::<DownloadMismatch>()), "{message}"),
                    "other signer"
                    | "older"
                    | "malformed known format"
                    | "null components"
                    | "array components"
                    | "schemaless components"
                    | "unrelated schema"
                    | "newer kind beside a refused known component"
                    | "newer kind beside a known component without its record"
                    | "newer kind beside a known component with another record" => {
                        assert!(is(|cause| cause.is::<ReleaseRefused>()), "{message}");
                        assert!(!is(|cause| cause.is::<InstallerRequired>()), "{message}");
                    }
                    _ => assert!(message.contains("No binary CID for platform"), "{message}"),
                }
                if case.starts_with("newer kind beside a known component") {
                    assert!(message.contains("capsule record for known"), "{message}");
                }
                let after: Vec<_> = paths
                    .iter()
                    .map(|path| std::fs::read(path).unwrap())
                    .collect();
                assert_eq!(after, before, "{case}");
                assert!(!data.join("tools/future").exists(), "{case}");
                assert!(!InstallTransaction::has_pending_recovery(&binary), "{case}");
            }
        }
    }

    #[test]
    fn installer_required_prints_the_publisher_install_command() {
        let source = |gateways: serde_json::Value| -> TrustedSource {
            serde_json::from_value(serde_json::json!({
                "name":"fixture", "publisher_dids":["did:key:fixture"], "gateways":gateways
            }))
            .unwrap()
        };
        for (gateways, command) in [
            (
                serde_json::json!(["https://elastos.elacitylabs.com/"]),
                "Run this once: curl -fsSL 'https://elastos.elacitylabs.com/install.sh' | bash",
            ),
            (
                serde_json::json!([
                    "not a url",
                    "http://plain.example",
                    "https://publisher.example"
                ]),
                "Run this once: curl -fsSL 'https://publisher.example/install.sh' | bash",
            ),
            (
                serde_json::json!([]),
                "Run the publisher's install command (install.sh) once.",
            ),
        ] {
            let error = installer_required::<()>(
                &source(gateways),
                "0.9.0",
                Err(anyhow::anyhow!("release components use schema v2")),
            )
            .unwrap_err();
            assert!(error.is::<InstallerRequired>());
            assert_eq!(
                error.to_string(),
                format!("ElastOS 0.9.0 needs the install command once; this Home cannot apply it itself. Your current version is unchanged. {command}")
            );
            assert!(format!("{error:#}").ends_with("release components use schema v2"));
        }
    }

    /// The installer refuses a Home in a place of its own unless the command names it.
    #[test]
    fn the_install_command_names_the_place_of_a_home_that_has_its_own() {
        for (path, place) in [
            (String::new(), String::new()),
            (default_install_path().display().to_string(), String::new()),
            (
                "/srv/my tools/it's; $(id)/elastos".into(),
                r" -s -- --install-dir '/srv/my tools/it'\''s; $(id)'".into(),
            ),
        ] {
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name":"fixture", "publisher_dids":["did:key:fixture"],
                "gateways":["https://publisher.example"], "install_path":path
            }))
            .unwrap();
            let command =
                format!("curl -fsSL 'https://publisher.example/install.sh' | bash{place}");
            let error = installer_required::<()>(&source, "0.9.0", Err(anyhow::anyhow!("newer")));
            let told = error.unwrap_err().to_string();
            assert!(
                told.ends_with(&format!("Run this once: {command}")),
                "{told}"
            );
            let told = source.no_server_to_ask().unwrap();
            assert!(told.ends_with(&format!("runs Home: {command}")), "{told}");
        }
        // The shell's own parse gives the installer that place as one word.
        let source: TrustedSource = serde_json::from_value(serde_json::json!({
            "name":"fixture", "install_path":"/srv/my tools/it's; $(id)/elastos"
        }))
        .unwrap();
        let place = source.install_place();
        let words = place.strip_prefix(" -s -- ").unwrap();
        let parsed = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("printf '%s\n' {words}"))
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(parsed.stdout).unwrap(),
            "--install-dir\n/srv/my tools/it's; $(id)\n"
        );
    }

    /// Whatever text a gateway holds, the shell receives the install URL as one
    /// word and runs nothing from it; query, fragment and credentials are dropped.
    #[test]
    fn install_command_passes_the_gateway_url_as_one_shell_word() {
        for (gateway, url) in [
            (
                "https://publisher.example/base/?ref=$(id)&x=1#frag",
                "https://publisher.example/base/install.sh",
            ),
            (
                "https://user:secret@publisher.example/$(id);touch x&y|z`w`",
                "https://publisher.example/$(id);touch%20x&y|z%60w%60/install.sh",
            ),
            (
                "https://publisher.example/a'b;$(id)",
                "https://publisher.example/a'b;$(id)/install.sh",
            ),
        ] {
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name":"fixture", "publisher_dids":["did:key:fixture"], "gateways":[gateway]
            }))
            .unwrap();
            let command = install_command(&source).unwrap();
            let word = command
                .strip_prefix("curl -fsSL ")
                .and_then(|rest| rest.strip_suffix(" | bash"))
                .unwrap();
            // The shell's own parse of the printed word is exactly the URL.
            let parsed = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf '%s\\n' {word}"))
                .output()
                .unwrap();
            assert!(parsed.status.success(), "{command}");
            assert_eq!(
                String::from_utf8(parsed.stdout).unwrap(),
                format!("{url}\n"),
                "{command}"
            );
            assert!(
                !command.contains("secret") && !command.contains("ref="),
                "{command}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_installed_version_requires_force_and_repairs_signed_installation() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
            let (_fixture, data, binary, mut source) = default_apply_fixture(components);
            source.installed_version = "broken".into();
            let mut sources = load_trusted_sources(&data).unwrap();
            sources.upsert_source(source.clone());
            save_trusted_sources(&data, &sources).unwrap();
            let before_binary = std::fs::read(&binary).unwrap();
            let before_sources = std::fs::read(data.join("sources.json")).unwrap();
            let error = apply_signed_fixture_with_force(
                &data, &source, executable, components, mode, false,
            )
            .await
            .unwrap_err();
            assert!(error.is::<InvalidInstalledVersion>());
            assert!(error.to_string().contains("elastos update --force"));
            assert_eq!(std::fs::read(&binary).unwrap(), before_binary);
            assert_eq!(
                std::fs::read(data.join("sources.json")).unwrap(),
                before_sources
            );
            // Force still verifies the candidate before changing the installed record.
            assert!(apply_signed_fixture_with_force(
                &data,
                &source,
                b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n",
                components,
                mode,
                true
            )
            .await
            .is_err());
            assert_eq!(std::fs::read(&binary).unwrap(), before_binary);
            assert_eq!(
                std::fs::read(data.join("sources.json")).unwrap(),
                before_sources
            );
            apply_signed_fixture_with_force(&data, &source, executable, components, mode, true)
                .await
                .unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), executable);
            let installed = load_trusted_sources(&data)
                .unwrap()
                .default_source()
                .unwrap()
                .clone();
            assert_eq!(installed.installed_version, "0.7.1");
            crate::installed_release::read_without_migration(
                &data,
                &binary.canonicalize().unwrap(),
                &installed,
            )
            .unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn force_keeps_signed_installed_version_as_downgrade_floor() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
            for invalid in [false, true] {
                for version in ["0.6.9", "0.7.0", "0.7.1"] {
                    let (_fixture, data, binary, mut source) = default_apply_fixture(components);
                    if invalid {
                        source.installed_version = "broken".into();
                        let mut sources = load_trusted_sources(&data).unwrap();
                        sources.upsert_source(source);
                        save_trusted_sources(&data, &sources).unwrap();
                    }
                    let before_binary = std::fs::read(&binary).unwrap();
                    let before_sources = std::fs::read(data.join("sources.json")).unwrap();
                    let before_head = std::fs::read(installation_release_head_path(&data)).unwrap();
                    let executable =
                        format!("#!/bin/sh\nprintf 'elastos {version}\\n'\n# candidate\n");
                    let result = apply_signed_fixture_with_version(
                        &data,
                        executable.as_bytes(),
                        components,
                        mode,
                        version,
                        true,
                        false,
                    )
                    .await;
                    if version == "0.6.9" {
                        let error = result.expect_err("force admitted a signed downgrade");
                        assert!(
                            error
                                .to_string()
                                .contains("older than installed release 0.7.0"),
                            "{error:#}"
                        );
                    } else {
                        result.unwrap();
                    }
                    if version == "0.6.9" || (version == "0.7.0" && !invalid) {
                        assert_eq!(std::fs::read(&binary).unwrap(), before_binary);
                        assert_eq!(
                            std::fs::read(data.join("sources.json")).unwrap(),
                            before_sources
                        );
                        assert_eq!(
                            std::fs::read(installation_release_head_path(&data)).unwrap(),
                            before_head
                        );
                    } else {
                        assert_eq!(std::fs::read(&binary).unwrap(), executable.as_bytes());
                        let installed = load_trusted_sources(&data)
                            .unwrap()
                            .default_source()
                            .unwrap()
                            .clone();
                        assert_eq!(installed.installed_version, version);
                        crate::installed_release::read_without_migration(
                            &data,
                            &binary.canonicalize().unwrap(),
                            &installed,
                        )
                        .unwrap();
                    }
                    assert!(!InstallTransaction::has_pending_recovery(&binary));
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rollback_preview_keeps_the_selected_head() {
        const PREVIEW: &str = "ELASTOS_TEST_ROLLBACK_PREVIEW";
        let (_fixture, data, binary, _) = home_with_program(false);
        let older = program_saying("0.6.9", "selected");
        let mut source = TwoPrograms::new("0.6.9", &older, None);
        let newer = TwoPrograms::new("0.7.1", &program_saying("0.7.1", "latest"), None);
        source.files.extend(newer.files);
        let (discover, attempts) = scripted_discovery(move |_| {
            Some(Ok(Some(DiscoveredHead {
                head_cid: Some(newer.head_cid.clone()),
                bytes: newer.head.clone(),
            })))
        });
        let check = std::env::var_os(PREVIEW).is_some();
        let selected = if check {
            source.head_cid.clone()
        } else {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update::tests::rollback_preview_keeps_the_selected_head",
                    "--nocapture",
                ])
                .env(PREVIEW, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            let command = text
                .split('`')
                .find(|s| s.starts_with("elastos update"))
                .unwrap();
            let head = command
                .strip_prefix("elastos update --rollback-to ")
                .unwrap();
            assert_eq!(head, source.head_cid);
            head.to_owned()
        };
        run_update_for_data_dir(
            &data,
            &source.fetch(),
            Some(&discover),
            check,
            Some(selected),
            "0.7.0",
            true,
            true,
            false,
        )
        .await
        .unwrap();
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 0);
        if !check {
            assert_eq!(std::fs::read(binary).unwrap(), older);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_rollback_installs_older_signed_release() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let executable = b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n";
        for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
            let (_fixture, data, binary, _source) = default_apply_fixture(components);
            apply_signed_fixture_with_version(
                &data, executable, components, mode, "0.6.9", false, true,
            )
            .await
            .unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), executable);
            let installed = load_trusted_sources(&data)
                .unwrap()
                .default_source()
                .unwrap()
                .clone();
            assert_eq!(installed.installed_version, "0.6.9");
            crate::installed_release::read_without_migration(
                &data,
                &binary.canonicalize().unwrap(),
                &installed,
            )
            .unwrap();
        }
    }

    #[cfg(unix)]
    const NO_COMPONENTS: &[u8] =
        br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;

    /// A Home of 0.7.0 that runs the static program or the one for the
    /// system's C library. Its release has both.
    #[cfg(unix)]
    fn home_with_program(glibc: bool) -> (tempfile::TempDir, PathBuf, PathBuf, TrustedSource) {
        let (fixture, data, binary, source) = default_apply_fixture(NO_COMPONENTS);
        let own = std::fs::read(&binary).unwrap();
        let system = crate::release_program::tests::dynamic_program(&["libc.so.6"]);
        if glibc {
            std::fs::write(&binary, &system).unwrap();
        }
        let platform = signed_platform(&own, Some(&system), NO_COMPONENTS);
        publish_installed_platform(&data, &source, NO_COMPONENTS, platform);
        admit_installed(&data, &binary);
        (fixture, data, binary, source)
    }

    #[cfg(unix)]
    struct TwoPrograms {
        head_cid: String,
        release_cid: String,
        head: Vec<u8>,
        files: std::collections::HashMap<String, Vec<u8>>,
        fetched: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(unix)]
    impl TwoPrograms {
        fn new(version: &str, binary: &[u8], glibc: Option<&[u8]>) -> Self {
            let release = binding_envelope(
                serde_json::json!({
                    "schema":"elastos.release/v1", "version":version, "channel":"stable",
                    "platforms":{(detect_release_platform()):
                        signed_platform(binary, glibc, NO_COMPONENTS)}
                }),
                "elastos.release.v1",
            );
            let mut head = binding_head(&release);
            head["version"] = serde_json::json!(version);
            let head = binding_envelope(head, "elastos.release.head.v1");
            let mut files = std::collections::HashMap::new();
            for bytes in [&head[..], &release, binary, NO_COMPONENTS]
                .into_iter()
                .chain(glibc)
            {
                files.insert(raw_cid(bytes), bytes.to_vec());
            }
            Self {
                head_cid: raw_cid(&head),
                release_cid: raw_cid(&release),
                head,
                files,
                fetched: Default::default(),
            }
        }

        fn fetch(&self) -> FetchFn {
            let (files, fetched) = (self.files.clone(), self.fetched.clone());
            Box::new(move |cid| {
                fetched.lock().unwrap().push(cid.clone());
                let bytes = files
                    .get(&cid)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("source unavailable for {cid}"));
                Box::pin(async move { bytes })
            })
        }

        /// Which of the two programs an update asked for, in order.
        fn programs(&self, binary: &[u8], glibc: &[u8]) -> Vec<&'static str> {
            let (binary, glibc) = (raw_cid(binary), raw_cid(glibc));
            let fetched = self.fetched.lock().unwrap();
            let name = |cid: &String| match cid {
                cid if *cid == binary => Some("static"),
                cid if *cid == glibc => Some("glibc"),
                _ => None,
            };
            fetched.iter().filter_map(name).collect()
        }
    }

    #[cfg(unix)]
    fn program_saying(version: &str, mark: &str) -> Vec<u8> {
        format!("#!/bin/sh\n# {mark}\nprintf 'elastos {version}\\n'\n").into_bytes()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_and_undo_keep_the_kind_of_program_and_fall_back_to_the_static_one() {
        const TOO_OLD: &[u8] =
            b"#!/bin/sh\necho 'libc.so.6: version `GLIBC_2.35 not found' >&2\nexit 1\n";
        for (case, runs_glibc, version, glibc, asked, kept) in [
            (
                "the other program is never taken unasked",
                false,
                "0.7.1",
                "good",
                &["static"][..],
                "static",
            ),
            (
                "the installed kind stays",
                true,
                "0.7.1",
                "good",
                &["glibc"],
                "glibc",
            ),
            (
                "this computer is too old for it",
                true,
                "0.7.1",
                "too old",
                &["glibc", "static"],
                "static",
            ),
            (
                "it is not the version it should be",
                true,
                "0.7.1",
                "other version",
                &["glibc", "static"],
                "static",
            ),
            (
                "the release has only the static one",
                true,
                "0.7.1",
                "none",
                &["static"],
                "static",
            ),
            (
                "undo to a release with both",
                true,
                "0.6.9",
                "good",
                &["glibc"],
                "glibc",
            ),
            (
                "undo to a release from before",
                true,
                "0.6.9",
                "none",
                &["static"],
                "static",
            ),
        ] {
            for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
                let (_fixture, data, binary, _source) = home_with_program(runs_glibc);
                let own = program_saying(version, "static");
                let system = match glibc {
                    "too old" => TOO_OLD.to_vec(),
                    "other version" => program_saying("0.5.0", "glibc"),
                    _ => program_saying(version, "glibc"),
                };
                let release =
                    TwoPrograms::new(version, &own, (glibc != "none").then_some(&system[..]));
                run_update_for_data_dir_with_mode(
                    &data,
                    &release.fetch(),
                    None,
                    false,
                    Some(release.head_cid.clone()),
                    "0.7.0",
                    true,
                    version == "0.6.9",
                    false,
                    crate::setup::FirstPartyCarrierContext::Setup,
                    mode,
                )
                .await
                .unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert_eq!(release.programs(&own, &system), asked, "{case}");
                let expected = if kept == "glibc" { system } else { own };
                assert_eq!(std::fs::read(&binary).unwrap(), expected, "{case}");
                admit_installed(&data, &binary);
                assert!(!InstallTransaction::has_pending_recovery(&binary), "{case}");
            }
        }
    }

    /// The program for this system's C library gives no answer in time, or gets no
    /// box to answer in. That says nothing about it, so the Home does not change to
    /// the other kind for good.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_that_cannot_try_the_program_keeps_the_kind_that_is_installed() {
        no_try_changes_nothing("#!/bin/sh\nsleep 30\n", "timed out").await;
        no_try_changes_nothing("#!/no-box/sh\n", "confinement cannot be applied").await;
    }

    #[cfg(unix)]
    async fn no_try_changes_nothing(program: &str, why: &str) {
        let (_fixture, data, binary, _source) = home_with_program(true);
        let before = std::fs::read(&binary).unwrap();
        let own = program_saying("0.7.1", "static");
        let system = format!("{program}printf 'elastos 0.7.1\\n'\n").into_bytes();
        let release = TwoPrograms::new("0.7.1", &own, Some(&system));
        let fetch = release.fetch();
        let update = run_update_for_data_dir_with_mode(
            &data,
            &fetch,
            None,
            false,
            Some(release.head_cid.clone()),
            "0.7.0",
            true,
            false,
            false,
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        );
        let soon = std::time::Duration::from_secs(1);
        let update = TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE.scope(soon, update);
        let error = format!("{:#}", update.await.unwrap_err());
        assert!(error.contains(why), "{error}");
        assert!(error.contains("Nothing was changed"), "{error}");
        assert_eq!(release.programs(&own, &system), ["glibc"]);
        assert_eq!(std::fs::read(&binary).unwrap(), before);
        admit_installed(&data, &binary);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_changed_second_program_is_refused_and_not_replaced_by_the_other() {
        let (_fixture, data, binary, _source) = home_with_program(true);
        let before = std::fs::read(&binary).unwrap();
        let own = program_saying("0.7.1", "static");
        let system = program_saying("0.7.1", "glibc");
        let mut release = TwoPrograms::new("0.7.1", &own, Some(&system));
        release
            .files
            .insert(raw_cid(&system), program_saying("0.7.1", "changed"));
        let error = run_update_for_data_dir_with_mode(
            &data,
            &release.fetch(),
            None,
            false,
            Some(release.head_cid.clone()),
            "0.7.0",
            true,
            false,
            false,
            crate::setup::FirstPartyCarrierContext::Setup,
            ApplyMode::Normal,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("Binary SHA-256 mismatch"),
            "{error:#}"
        );
        assert_eq!(release.programs(&own, &system), ["glibc"]);
        assert_eq!(std::fs::read(&binary).unwrap(), before);
        admit_installed(&data, &binary);
    }

    #[derive(Default)]
    struct SystemProgress {
        plans: std::sync::Mutex<Vec<(u64, Option<u64>)>>,
        status: std::sync::Mutex<(String, String)>,
    }

    impl RestartOwner for &SystemProgress {
        fn started_home_runs(&self) -> anyhow::Result<()> {
            Ok(())
        }
        fn progress(&self, phase: &str, message: &str) -> anyhow::Result<()> {
            *self.status.lock().unwrap() = (phase.to_owned(), message.to_owned());
            Ok(())
        }
        fn download_plan(&self, completed: u64, total: Option<u64>) -> anyhow::Result<()> {
            self.plans.lock().unwrap().push((completed, total));
            Ok(())
        }
        fn plan(&self, _: String, _: &str, _: &str) -> anyhow::Result<RestartPlan> {
            anyhow::bail!("prepared")
        }
        fn start<'a>(
            &'a mut self,
            _: &'a InstallTransaction,
            _: RestartRecord,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
            panic!("nothing starts before its plan")
        }
        fn stop<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
            panic!("Home keeps running before its plan")
        }
    }

    #[tokio::test(start_paused = true)]
    async fn system_reports_verifying_before_migration() {
        waiting_for_version(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn system_reports_verifying_and_preserves_the_glibc_timeout() {
        waiting_for_version(true).await;
    }

    async fn waiting_for_version(glibc: bool) {
        let (_fixture, data, binary, _) = home_with_program(glibc);
        let before = std::fs::read(&binary).unwrap();
        let own = b"#!/bin/sh\nread -r start\n";
        let system = b"#!/bin/sh\n# glibc\nread -r start\n";
        let release = TwoPrograms::new("0.7.1", own, Some(system));
        let fetch = release.fetch();
        let progress = SystemProgress::default();
        let mut owner = &progress;
        let update = run_restarting_update(&data, &fetch, release.head_cid.clone(), &mut owner);
        let update = TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE
            .scope(INSTALLED_BINARY_VERSION_TIMEOUT, update);
        // The glibc probe runs after download. The static probe waits until preflight.
        let (tx, started) = tokio::sync::oneshot::channel();
        let update = candidate::TEST_START.scope(Some(tx).into(), update);
        tokio::pin!(update);
        let (_, input) = tokio::select! {
            result = &mut update => panic!("update ended before probe: {result:?}"),
            ready = started => ready.unwrap(),
        };
        let (phase, message) = progress.status.lock().unwrap().clone();
        tokio::time::advance(INSTALLED_BINARY_VERSION_TIMEOUT).await;
        let error = update.await.unwrap_err();
        drop(input);
        assert_eq!(phase, "verifying");
        assert_eq!(message, say!("cli.version_check_in_progress"));
        assert!(error.is::<VersionCheckTimeout>(), "{error:#}");
        assert_eq!(error.to_string(), say!("cli.version_check_timed_out"));
        assert_eq!(
            release.programs(own, system),
            [if glibc { "glibc" } else { "static" }]
        );
        assert_eq!(std::fs::read(&binary).unwrap(), before);
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    /// An update from System states the bytes it will load, also when it has
    /// to load the second of two programs.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_update_from_system_counts_the_program_it_loads() {
        let own = program_saying("0.7.1", "static");
        let good = program_saying("0.7.1", "glibc");
        let old = b"#!/bin/sh\nexit 1\n".to_vec();
        for (system, asked) in [(good, &["glibc"][..]), (old, &["glibc", "static"])] {
            let (_fixture, data, binary, source) = home_with_program(true);
            let before = std::fs::read(&binary).unwrap();
            let release = TwoPrograms::new("0.7.1", &own, Some(&system));
            let progress = SystemProgress::default();
            let mut owner = &progress;
            let error = run_upgrade_with_restart(
                &release.fetch(),
                &serde_json::from_slice(&release.head).unwrap(),
                &release.head,
                None,
                "0.7.1",
                &release.release_cid,
                None,
                "0.7.0",
                &source,
                &data,
                false,
                true,
                false,
                false,
                false,
                "fixture",
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::FrozenOffline,
                Some(&mut owner),
            )
            .await
            .unwrap_err();
            assert!(format!("{error:#}").contains("prepared"), "{error:#}");
            assert_eq!(release.programs(&own, &system), asked);
            let list = NO_COMPONENTS.len() as u64;
            let mut expected = vec![(list, Some(list + system.len() as u64))];
            if asked.len() == 2 {
                expected.push((list, Some(list + own.len() as u64)));
            }
            let (_, total) = expected[expected.len() - 1];
            expected.push((total.unwrap(), total));
            assert_eq!(*progress.plans.lock().unwrap(), expected);
            assert_eq!(std::fs::read(&binary).unwrap(), before);
            admit_installed(&data, &binary);
        }
    }

    /// The installer hands over either program of the release it verified.
    #[cfg(unix)]
    #[test]
    fn the_installer_changes_the_program_of_the_same_release_and_back() {
        let (fixture, data, binary, _source) = home_with_program(false);
        let own = std::fs::read(&binary).unwrap();
        let system = crate::release_program::tests::dynamic_program(&["libc.so.6"]);
        let copy = |from: PathBuf, name: &str| {
            let to = fixture.path().join(name);
            std::fs::copy(from, &to).unwrap();
            to
        };
        let sources = copy(data.join("sources.json"), "sources.json");
        let head = copy(installation_release_head_path(&data), "head.json");
        let release = copy(installation_release_manifest_path(&data), "release.json");
        let candidate = fixture.path().join("candidate");
        let binary = binary.canonicalize().unwrap();
        let mut config = load_trusted_sources(&data).unwrap();
        config.sources[0].install_path = binary.display().to_string();
        std::fs::write(&sources, serde_json::to_vec(&config).unwrap()).unwrap();
        for bytes in [&system, &own, &system] {
            std::fs::write(&candidate, bytes).unwrap();
            for check in [true, false] {
                let files = [&candidate, &sources, &head, &release].map(PathBuf::as_path);
                install_release(&data, &binary, files, check).unwrap();
            }
            assert_eq!(std::fs::read(&binary).unwrap(), **bytes);
            admit_installed(&data, &binary);
        }
        std::fs::write(&candidate, b"another program").unwrap();
        let files = [&candidate, &sources, &head, &release].map(PathBuf::as_path);
        install_release(&data, &binary, files, false).unwrap_err();
        assert_eq!(std::fs::read(&binary).unwrap(), system);
    }

    #[cfg(unix)]
    fn pre_v2_fixture(components: &[u8], records: Option<serde_json::Value>) -> PublishedRelease {
        use sha2::Digest as _;
        let executable = b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n";
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid":raw_cid(bytes), "sha256":hex::encode(sha2::Sha256::digest(bytes)), "size":bytes.len()
            })
        };
        let mut payload = crate::capsule_record::with_record_fields(
            serde_json::json!({
                "schema":"elastos.release/v1", "version":"0.6.9", "channel":"stable",
                "platforms":{(detect_release_platform()):{
                    "binary":descriptor(executable), "components":descriptor(components)
                }}
            }),
            crate::capsule_record::records_matching_components(
                components,
                &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
            ),
        );
        let mut publication = PublishedRelease {
            _input: tempfile::tempdir().unwrap(),
            head_cid: String::new(),
            content: std::collections::HashMap::from([
                (raw_cid(executable), executable.to_vec()),
                (raw_cid(components), components.to_vec()),
            ]),
        };
        payload
            .as_object_mut()
            .unwrap()
            .remove("capsule_records_v2");
        if let Some(records) = records {
            payload["capsule_records"] = records;
        }
        let release = signed_envelope(7, payload, "elastos.release.v1");
        let mut head = binding_head(&release);
        head["version"] = serde_json::json!("0.6.9");
        let head = binding_envelope(head, "elastos.release.head.v1");
        publication.head_cid = raw_cid(&head);
        publication.content.insert(raw_cid(&release), release);
        publication
            .content
            .insert(publication.head_cid.clone(), head);
        publication
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn undo_preserves_named_release_refusals() {
        for (case, expected) in [
            ("wrong-signer-head", "Signer key mismatch"),
            ("wrong-signer-release", "Signer key mismatch"),
            ("tampered-binary", "Binary SHA-256 mismatch"),
            ("wrong-platform", "No binary CID for platform"),
            ("wrong-version", "Installed binary version mismatch"),
        ] {
            let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
            let before = release_files(&data, &binary);
            let mut publication = pre_v2_fixture(EMPTY_COMPONENTS, None);
            let head: serde_json::Value =
                serde_json::from_slice(&publication.content[&publication.head_cid]).unwrap();
            let release: serde_json::Value = serde_json::from_slice(
                &publication.content[head["payload"]["latest_release_cid"].as_str().unwrap()],
            )
            .unwrap();
            let mut payload = release["payload"].clone();
            if case.starts_with("wrong-signer") {
                payload.as_object_mut().unwrap().remove("capsule_records");
            } else {
                // These gates follow record admission. Use a v2 target to
                // exercise them independently of the pre-v2 refusal.
                payload["capsule_records"] = serde_json::json!([]);
                payload["capsule_records_v2"] = serde_json::json!([]);
            }
            match case {
                "wrong-platform" => payload["platforms"] = serde_json::json!({}),
                "wrong-version" => payload["version"] = serde_json::json!("0.6.8"),
                "tampered-binary" => {
                    let cid = payload["platforms"][detect_release_platform()]["binary"]["cid"]
                        .as_str()
                        .unwrap();
                    publication.content.get_mut(cid).unwrap().push(b'\n');
                }
                _ => {}
            }
            let version = payload["version"].clone();
            let release = signed_envelope(
                if case == "wrong-signer-release" { 9 } else { 7 },
                payload,
                "elastos.release.v1",
            );
            let mut head = binding_head(&release);
            head["version"] = version;
            let head = signed_envelope(
                if case == "wrong-signer-head" { 9 } else { 7 },
                head,
                "elastos.release.head.v1",
            );
            let head_cid = raw_cid(&head);
            publication.content.insert(raw_cid(&release), release);
            publication.content.insert(head_cid.clone(), head);
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = publication.content[&cid].clone();
                Box::pin(async move { Ok(bytes) })
            });
            let error = run_update_for_data_dir_with_mode(
                &data,
                &fetch,
                None,
                false,
                Some(head_cid),
                "0.7.0",
                true,
                true,
                false,
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::Normal,
            )
            .await
            .unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{case}: {error:#}");
            assert_eq!(release_files(&data, &binary), before, "{case}");
            assert!(!InstallTransaction::has_pending_recovery(&binary), "{case}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_v2_rollback_checks_archive_records_before_check_or_binary_fetch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cases =
            [
                (
                    serde_json::Value::Null,
                    "Release capsule records must be a list",
                ),
                (serde_json::json!([{}]), "Capsule record envelope refused"),
                (
                    serde_json::json!([serde_json::from_slice::<serde_json::Value>(
                        &signed_envelope(9, serde_json::json!({}), "elastos.capsule.record.v1")
                    )
                    .unwrap()]),
                    "Capsule record is not signed by an accepted publisher",
                ),
                (serde_json::json!([]), UNDO_WITHOUT_RECORDS),
            ];
        for (records, expected) in cases {
            for check in [true, false] {
                let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
                let before = release_files(&data, &binary);
                let publication = pre_v2_fixture(EMPTY_COMPONENTS, Some(records.clone()));
                let requests = std::sync::Arc::new(AtomicUsize::new(0));
                let observed = requests.clone();
                let binary_cid = raw_cid(b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n");
                let fetch: FetchFn = Box::new(move |cid| {
                    if cid == binary_cid {
                        observed.fetch_add(1, Ordering::SeqCst);
                    }
                    let bytes = publication.content.get(&cid).unwrap().clone();
                    Box::pin(async move { Ok(bytes) })
                });
                let result = run_update_for_data_dir_with_mode(
                    &data,
                    &fetch,
                    None,
                    check,
                    Some(publication.head_cid),
                    "0.7.0",
                    true,
                    true,
                    false,
                    crate::setup::FirstPartyCarrierContext::Setup,
                    ApplyMode::Normal,
                )
                .await;
                let error = result.expect_err("pre-v2 release passed rollback");
                assert!(error.is::<ReleaseRefused>(), "--check={check}: {error:#}");
                assert_eq!(error.to_string(), expected, "--check={check}");
                assert_eq!(
                    requests.load(Ordering::SeqCst),
                    0,
                    "Runtime fetched before archive record refusal"
                );
                assert_eq!(release_files(&data, &binary), before);
            }
        }
    }

    /// Undo from the fixture's 0.7.0 to its 0.6.9 without signed app records.
    #[cfg(unix)]
    const UNDO_WITHOUT_RECORDS: &str = "This Home cannot go back from 0.7.0 to 0.6.9 with Undo. \
        That version has no signed app records, so Home cannot check its apps. Nothing was changed. \
        (update required: this Home's release predates signed capsule records)";

    /// The owner protected this Home's keys with a passphrase. An Undo from a
    /// terminal is a process of its own, so it finds the Home locked. It works
    /// without a key when every file is protected, and otherwise stops before it
    /// activates anything.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_terminal_undo_works_on_a_locked_home_and_activates_nothing_too_early() {
        const FOLDER: &str = "ELASTOS_TEST_LOCKED_UNDO";
        if let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) {
            let (head, content): (String, std::collections::HashMap<String, Vec<u8>>) =
                serde_json::from_slice(&std::fs::read(folder.join("published")).unwrap()).unwrap();
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = content.get(&cid).unwrap().clone();
                Box::pin(async move { Ok(bytes) })
            });
            let data = folder.join("data");
            // release_cmd maps --rollback-to to this head override and force=true.
            let result = run_update_for_data_dir(
                &data,
                &fetch,
                None,
                false,
                Some(head),
                "0.7.1",
                true,
                true,
                false,
            )
            .await;
            let result = result.map_or_else(|error| format!("{error:#}"), |()| "undone".into());
            std::fs::write(folder.join("result"), result).unwrap();
            return;
        }
        // The reason names what is left to do; the journal is a move of files
        // that stopped after its last file and before its own end.
        for refusal in [
            None,
            Some("not protected yet"),
            Some("migration is incomplete"),
        ] {
            let (fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
            let previous_binary = std::fs::read(&binary).unwrap();
            let previous =
                published_release_with_version(&previous_binary, EMPTY_COMPONENTS, None, "0.7.0");
            let next = published_release(NEXT_EXECUTABLE, EMPTY_COMPONENTS, None);
            update_from_published(&data, &binary, &next)
                .await
                .0
                .unwrap();
            let (_, document) =
                crate::auth::reads::locked_startup::locked_root(&data.canonicalize().unwrap())
                    .unwrap();
            match refusal {
                Some("not protected yet") => {
                    std::fs::write(document.with_file_name("plain.md"), b"not protected").unwrap()
                }
                Some(_) => std::fs::write(
                    data.join("ElastOS/System/Auth/principal-root-migration-journal.json"),
                    b"{}",
                )
                .unwrap(),
                None => {}
            }
            let key = data.join("ElastOS/System/Auth/recovery-archive.key.enc");
            let kept = [document, key].map(|path| (std::fs::read(&path).unwrap(), path));
            let installed = release_files(&data, &binary);
            let published = serde_json::to_vec(&(&previous.head_cid, &previous.content)).unwrap();
            std::fs::write(fixture.path().join("published"), published).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update::tests::a_terminal_undo_works_on_a_locked_home_and_activates_nothing_too_early",
                    "--nocapture",
                ])
                .env(FOLDER, fixture.path().canonicalize().unwrap())
                .output()
                .unwrap();
            let printed = String::from_utf8_lossy(&output.stdout);
            let result = std::fs::read_to_string(fixture.path().join("result")).unwrap();
            assert!(printed.contains("Fetching release:"), "{printed}");
            // The update prints this line once it has activated the files.
            assert_eq!(
                printed.contains("Installed binary:"),
                refusal.is_none(),
                "{result}\n{printed}"
            );
            if let Some(refusal) = refusal {
                assert!(result.contains(refusal), "{result}");
                assert_eq!(release_files(&data, &binary), installed);
            } else {
                assert_eq!(result, "undone", "{printed}");
                assert_eq!(std::fs::read(&binary).unwrap(), previous_binary);
            }
            assert!(!InstallTransaction::has_pending_recovery(&binary));
            for (bytes, path) in kept {
                assert_eq!(std::fs::read(&path).unwrap(), bytes, "{}", path.display());
            }
        }
    }

    /// A missing end mark of the audit record is what the owner's check looks
    /// for. An update that is refused may not write a new one, on either way.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_refused_update_of_a_locked_home_leaves_a_missing_end_mark_missing() {
        for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
            let (_fixture, data, _binary, source) = default_apply_fixture(EMPTY_COMPONENTS);
            let (_, document) =
                crate::auth::reads::locked_startup::locked_root(&data.canonicalize().unwrap())
                    .unwrap();
            std::fs::write(document.with_file_name("plain.md"), b"not protected").unwrap();
            let mark = data.join("ElastOS/System/Auth/audit-chain-required.json");
            std::fs::remove_file(&mark).unwrap();
            let error = apply_signed_fixture_with_mode(
                &data,
                &source,
                NEXT_EXECUTABLE,
                EMPTY_COMPONENTS,
                mode,
            )
            .await
            .unwrap_err();
            assert!(!mark.exists(), "{error:#}");
        }
    }

    /// An update repairs the installed release first. When the Home is not ready
    /// for the update, that repair may not touch a file either, although the
    /// source could serve all of it.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_refused_update_of_a_locked_home_repairs_nothing() {
        use crate::setup::release_closure_tests::transport::FILES;
        use sha2::Digest;
        let provider = b"this release provider".to_vec();
        let components = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"home":{"components":["fixture-provider"]}},
            "external":{"fixture-provider":{"install_path":"bin/fixture-provider","platforms":{
                "*":{"release_path":"fixture-provider","cid":raw_cid(&provider),
                    "checksum":format!("sha256:{}", hex::encode(sha2::Sha256::digest(&provider))),
                    "size":provider.len()}}}}
        }))
        .unwrap();
        // The same version only repairs the installed release.
        for (mode, version, ready) in [
            (ApplyMode::Normal, "0.7.1", false),
            (ApplyMode::FrozenOffline, "0.7.1", false),
            (ApplyMode::Normal, "0.7.0", false),
            (ApplyMode::Normal, "0.7.1", true),
            (ApplyMode::Normal, "0.7.0", true),
        ] {
            let (_fixture, data, binary, _) = default_apply_fixture(&components);
            let data = data.canonicalize().unwrap();
            let (_, document) = crate::auth::reads::locked_startup::locked_root(&data).unwrap();
            if !ready {
                std::fs::write(document.with_file_name("plain.md"), b"not protected").unwrap();
            }
            let installed = data.join("bin/fixture-provider");
            let leftover = data.join("bin/.fixture-provider.elastos-replace");
            std::fs::create_dir_all(leftover.join("partial")).unwrap();
            std::fs::write(&installed, b"damaged provider").unwrap();
            let served = [(raw_cid(&provider), provider.clone())];
            let program = match version {
                "0.7.0" => std::fs::read(&binary).unwrap(),
                _ => NEXT_EXECUTABLE.to_vec(),
            };
            let update = apply_signed_fixture_with_version(
                &data,
                &program,
                &components,
                mode,
                version,
                false,
                false,
            );
            let result = FILES.scope(served.into(), update).await;
            let left = std::fs::read(&installed).unwrap();
            if ready {
                // The same Home, ready: the repair is what replaces the file.
                result.unwrap();
                assert_eq!(left, provider);
                assert!(!leftover.exists());
            } else {
                let error = format!("{:#}", result.unwrap_err());
                let why = ["not protected yet", "not encrypted"];
                assert!(why.iter().any(|why| error.contains(why)), "{error}");
                assert_eq!(left, b"damaged provider", "{error}");
                assert!(leftover.join("partial").exists(), "{error}");
            }
        }
    }

    /// v2.0.2 has no signed app records and does not know keys protected by a
    /// passphrase. Undo gives the reason that fits this Home and changes nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn undo_to_a_release_without_app_records_says_why_in_plain_words() {
        for (protected, unreadable) in [(false, false), (true, false), (false, true)] {
            let (fixture, data, _binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
            let key = data.join("ElastOS/System/Auth/recovery-archive.key.enc");
            std::fs::create_dir_all(key.parent().unwrap()).unwrap();
            if protected {
                std::fs::write(&key, b"{}").unwrap();
            } else if unreadable {
                // Undo cannot tell, so it names the reason that costs more.
                let elsewhere = key.with_file_name("elsewhere");
                std::fs::write(&elsewhere, b"{}").unwrap();
                std::os::unix::fs::symlink(&elsewhere, &key).unwrap();
            }
            let before = installer::files(fixture.path(), false);
            let publication = pre_v2_fixture(EMPTY_COMPONENTS, None);
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = publication.content.get(&cid).unwrap().clone();
                Box::pin(async move { Ok(bytes) })
            });
            let error = run_update_for_data_dir_with_mode(
                &data,
                &fetch,
                None,
                false,
                Some(publication.head_cid),
                "0.7.0",
                true,
                true,
                false,
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::Normal,
            )
            .await
            .unwrap_err();
            assert!(error.is::<ReleaseRefused>(), "{error:#}");
            let text = error.to_string();
            assert_eq!(
                text.contains("cannot open keys protected by a Home passphrase"),
                protected || unreadable,
                "{text}"
            );
            assert_eq!(
                text.contains("has no signed app records"),
                !protected && !unreadable,
                "{text}"
            );
            assert!(
                text.starts_with("This Home cannot go back from 0.7.0 to 0.6.9 with Undo.")
                    && text.contains(&crate::capsule_record::UpdateRequired.to_string()),
                "{text}"
            );
            assert_eq!(installer::files(fixture.path(), false), before);
        }
    }

    /// The refusal above is what an owner on 3.0 reads after Undo to 2.0.2. The
    /// two pages that tell people about Undo say it before they need it.
    #[test]
    fn the_documents_say_what_undo_cannot_go_back_to() {
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs");
        let read = |name| {
            let text = std::fs::read_to_string(docs.join(name)).unwrap();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let install = read("INSTALL.md");
        let versioning = read("VERSIONING.md");
        for page in [&install, &versioning] {
            assert!(!page.contains("predates v2 capsule records"));
        }
        let (_, before) = install
            .split_once("### Before you update to 3.0 ")
            .expect("what to copy before the update");
        let (before, undo) = before.split_once("### Undo an update ").unwrap();
        assert!(before.contains("Copy the whole data directory and the Runtime binary"));
        assert!(undo.contains("This Home cannot go back from 3.0.0 to 2.0.2 with Undo."));
        assert!(before.contains("This Home cannot go back from 3.0.0 to 2.1.0-rc.4 with Undo."));
        assert!(versioning.contains("Undo to 2.0.2 or older is refused"));
        let (_, plan) = versioning
            .split_once("### If 3.0.0 is the bad release ")
            .expect("the plan for a bad 3.0.0");
        assert!(plan.contains("Build it from the 3.0.0 source"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_v2_normal_rollback_refuses_without_changing_installed_files() {
        use sha2::Digest as _;
        let scratch = tempfile::tempdir().unwrap();
        std::fs::write(
            scratch.path().join("capsule.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.capsule/v1", "name":"system", "version":"0.1.0",
                "role":"content", "type":"data", "entrypoint":"payload.bin",
                "projections":["content"], "requires":[{"name":"object-provider", "kind":"capsule"}]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(scratch.path().join("payload.bin"), b"older support").unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        for name in ["capsule.json", "payload.bin"] {
            let bytes = std::fs::read(scratch.path().join(name)).unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("pkg/{name}"), bytes.as_slice())
                .unwrap();
        }
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let info = serde_json::json!({
            "release_path":"system.tar.gz", "install_path":"capsules/system", "extract_path":"pkg",
            "cid":raw_cid(&archive), "size":archive.len(),
            "checksum":format!("sha256:{}", hex::encode(sha2::Sha256::digest(&archive)))
        });
        let components = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{},
            "profiles":{"home":{"components":["system"]}},
            "external":{"system":{"type":"data", "install_path":"capsules/system",
                "platforms":{(crate::setup::detect_platform()):info}}}
        }))
        .unwrap();
        let (fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
        let dest = data.join("capsules/system");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("payload.bin"), b"newer support").unwrap();
        let before = release_files(&data, &binary);
        let served = std::collections::HashMap::from([(raw_cid(&archive), archive)]);
        crate::setup::release_closure_tests::transport::FILES
            .scope(served, async {
                // Identical archive and Home, but a row without rollback admission.
                let row = crate::capsule_record::AdmittedRow::for_test(
                    "system",
                    &serde_json::from_value(info).unwrap(),
                );
                let error = crate::setup::install_first_party_component_via_carrier(
                    &data,
                    &row,
                    &dest,
                    crate::setup::FirstPartyCarrierContext::Setup,
                )
                .await
                .unwrap_err();
                assert!(
                    format!("{error:#}").contains("bundle_requirement_unpinned"),
                    "{error:#}"
                );
                assert_eq!(release_files(&data, &binary), before);
                assert_eq!(
                    std::fs::read(dest.join("payload.bin")).unwrap(),
                    b"newer support"
                );
                let whole_tree = installer::files(fixture.path(), false);
                let publication = pre_v2_fixture(&components, None);
                let fetch: FetchFn = Box::new(move |cid| {
                    let bytes = publication.content.get(&cid).unwrap().clone();
                    Box::pin(async move { Ok(bytes) })
                });
                let error = run_update_for_data_dir_with_mode(
                    &data,
                    &fetch,
                    None,
                    false,
                    Some(publication.head_cid),
                    "0.7.0",
                    true,
                    true,
                    false,
                    crate::setup::FirstPartyCarrierContext::Setup,
                    ApplyMode::Normal,
                )
                .await
                .unwrap_err();
                assert!(error.is::<ReleaseRefused>(), "{error:#}");
                assert_eq!(error.to_string(), UNDO_WITHOUT_RECORDS);
                assert_eq!(installer::files(fixture.path(), false), whole_tree);
            })
            .await;
        assert_eq!(
            std::fs::read(dest.join("payload.bin")).unwrap(),
            b"newer support"
        );
        assert_eq!(release_files(&data, &binary), before);
        assert_eq!(
            std::fs::read(data.join("owner-data")).unwrap(),
            b"owner data"
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[test]
    fn rollback_removes_dropped_bin_with_release_metadata() -> anyhow::Result<()> {
        let components = serde_json::to_vec(&serde_json::json!({
            "profiles": {}, "external": {"provider":{
                "platforms": {"*":{"install_path":"bin/provider"}},
                "capsule_metadata":{"install_path":"capsules/provider","platforms":{}}
            }}
        }))?;
        let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
        let bin = data.join("bin/provider");
        std::fs::create_dir_all(data.join("bin"))?;
        std::fs::write(&bin, b"provider")?;
        std::fs::create_dir_all(data.join("capsules/provider"))?;
        std::fs::write(data.join("capsules/provider/capsule.json"), b"metadata")?;
        let mut paths = vec![(PathBuf::from("bin/provider"), PathBuf::new())];
        let planned = paths.iter().map(|(path, _)| path.clone()).collect();
        filter_rollback_removals(&data, &components, &planned, &mut paths)?;
        let tx = InstallTransaction::acquire(&data, &binary)?;
        let files = [
            ReleaseFile::RuntimeBinary,
            ReleaseFile::Components,
            ReleaseFile::Sources,
            ReleaseFile::ReleaseHead,
            ReleaseFile::ReleaseManifest,
        ]
        .map(|id| (id, b"previous".as_slice()));
        tx.prepare(&files)?;
        tx.prepare_release_support(&paths, None)?;
        tx.activate_artifacts_for_support()?;
        tx.commit_checked(|| Ok(()))?;
        assert!(!bin.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn older_rollback_keeps_newer_only_native_provider_after_current_repair() {
        use sha2::Digest as _;
        let provider = b"fixture native did-provider";
        let components = serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
            "external":{"did-provider":{"platforms":{(crate::setup::detect_platform()):{
                "release_path":"did-provider", "install_path":"bin/did-provider",
                "cid":raw_cid(provider), "size":provider.len(),
                "checksum":format!("sha256:{:x}", sha2::Sha256::digest(provider))
            }}}}
        }))
        .unwrap();
        for rollback in [false, true] {
            let (_fixture, data, binary, _) = default_apply_fixture(&components);
            std::fs::create_dir_all(data.join("bin")).unwrap();
            std::fs::write(data.join("bin/did-provider"), provider).unwrap();
            let metadata = data.join("capsules/did-provider");
            std::fs::create_dir_all(&metadata).unwrap();
            std::fs::write(metadata.join("capsule.json"), b"native provider metadata").unwrap();
            std::os::unix::fs::symlink("capsule.json", metadata.join("metadata-link")).unwrap();
            let before = release_files(&data, &binary);
            let publication = published_release_with_version(
                b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n",
                EMPTY_COMPONENTS,
                None,
                "0.6.9",
            );
            let head = publication.head_cid.clone();
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = publication.content.get(&cid).unwrap().clone();
                Box::pin(async move { Ok(bytes) })
            });
            let result = run_update_for_data_dir_with_mode(
                &data,
                &fetch,
                None,
                false,
                Some(head),
                "0.7.0",
                true,
                rollback,
                false,
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::Normal,
            )
            .await;
            if rollback {
                result.unwrap();
                assert_eq!(
                    std::fs::read(&binary).unwrap(),
                    b"#!/bin/sh\nprintf 'elastos 0.6.9\\n'\n"
                );
                assert_eq!(
                    std::fs::read(data.join("components.json")).unwrap(),
                    EMPTY_COMPONENTS
                );
                // CLI downgrade refreshes only the older release's own rows.
                assert_eq!(
                    std::fs::read(data.join("bin/did-provider")).unwrap(),
                    provider
                );
            } else {
                let error = result.unwrap_err();
                assert!(
                    error.to_string().contains("older than installed release"),
                    "{error:#}"
                );
                assert_eq!(release_files(&data, &binary), before);
                assert_eq!(
                    std::fs::read(data.join("bin/did-provider")).unwrap(),
                    provider
                );
            }
            assert_eq!(
                std::fs::read(metadata.join("capsule.json")).unwrap(),
                b"native provider metadata"
            );
            assert!(metadata.join("metadata-link").is_symlink());
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pre_v2_release_is_refused_even_for_explicit_older_rollback() {
        for (version, rollback, repair, records) in [
            ("0.6.9", false, false, "missing v2"),
            ("0.7.0", false, false, "missing v2"),
            ("0.7.1", false, false, "missing v2"),
            ("0.6.9", true, false, "missing v2"),
            ("0.7.0", true, false, "missing v2"),
            ("0.7.1", true, false, "missing v2"),
            ("0.6.9", false, true, "missing v2"),
            ("0.7.0", false, true, "missing v2"),
            ("0.7.1", false, true, "missing v2"),
            ("0.6.9", true, false, "tampered v2"),
            ("0.7.0", false, false, "tampered v2"),
            ("0.7.1", false, false, "tampered v2"),
            ("0.6.9", true, false, "bad v1"),
            ("0.6.9", true, false, "no records"),
            ("0.6.9", false, false, "no records"),
            ("0.7.0", false, false, "no records"),
            ("0.7.1", false, false, "no records"),
            ("0.7.0", true, false, "no records"),
            ("0.7.1", true, false, "no records"),
            ("0.6.9", false, true, "no records"),
            ("0.7.0", false, true, "no records"),
            ("0.7.1", false, true, "no records"),
        ] {
            let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
            let before = release_files(&data, &binary);
            let executable = format!("#!/bin/sh\nprintf 'elastos {version}\\n'\n");
            let mut publication = published_release_with_version(
                executable.as_bytes(),
                EMPTY_COMPONENTS,
                None,
                version,
            );
            let head: serde_json::Value =
                serde_json::from_slice(&publication.content[&publication.head_cid]).unwrap();
            let release: serde_json::Value = serde_json::from_slice(
                &publication.content[head["payload"]["latest_release_cid"].as_str().unwrap()],
            )
            .unwrap();
            let mut payload = release["payload"].clone();
            payload
                .as_object_mut()
                .unwrap()
                .remove("capsule_records_v2");
            match records {
                "tampered v2" => payload["capsule_records_v2"] = serde_json::json!([{}]),
                "bad v1" => payload["capsule_records"] = serde_json::json!([{}]),
                "no records" => {
                    payload.as_object_mut().unwrap().remove("capsule_records");
                }
                _ => {}
            }
            // Sign exactly these fields; the usual fixture helper supplies v2 records.
            let release = signed_envelope(7, payload, "elastos.release.v1");
            let mut head = binding_head(&release);
            head["version"] = serde_json::json!(version);
            let head = binding_envelope(head, "elastos.release.head.v1");
            let head_cid = raw_cid(&head);
            publication.content.insert(raw_cid(&release), release);
            publication.content.insert(head_cid.clone(), head);
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = publication.content.get(&cid).unwrap().clone();
                Box::pin(async move { Ok(bytes) })
            });
            let result = run_update_for_data_dir_with_mode(
                &data,
                &fetch,
                None,
                false,
                Some(head_cid),
                "0.7.0",
                true,
                rollback,
                repair,
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::FrozenOffline,
            )
            .await;
            let error = result.unwrap_err();
            assert!(error.is::<ReleaseRefused>(), "{records}: {error:#}");
            if version == "0.6.9" && !rollback {
                assert!(
                    error.to_string().contains("older than installed release"),
                    "{error:#}"
                );
            } else if matches!(records, "missing v2" | "no records") {
                if version == "0.6.9" {
                    assert_eq!(error.to_string(), UNDO_WITHOUT_RECORDS);
                } else {
                    assert_eq!(
                        error.to_string(),
                        crate::capsule_record::UpdateRequired.to_string()
                    );
                }
            } else if records == "bad v1" {
                assert_eq!(error.to_string(), "Capsule record envelope refused");
            }
            assert_eq!(release_files(&data, &binary), before, "{records}");
            assert_eq!(
                std::fs::read(data.join("owner-data")).unwrap(),
                b"owner data"
            );
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[test]
    fn invalid_installed_version_has_local_repair_hint() {
        let error = compare_release_versions("broken", "0.7.1").unwrap_err();
        assert!(error.to_string().contains("elastos update --force"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn default_signed_update_waits_for_online_host_after_binary_activation() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let (_fixture, data, binary, source) = default_apply_fixture(components);
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let host = crate::host_lock::acquire_host_process_lock(&data, "fixture", "online").unwrap();
        assert!(crate::host_lock::active_host_process(&data)
            .unwrap()
            .is_some());
        let selected_binary = binary.clone();
        let selected_data = data.clone();
        let release_host = async move {
            while std::fs::read(&selected_binary).unwrap() != executable {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            // Keep the host active briefly after activation so apply must wait.
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            assert_eq!(
                load_trusted_sources(&selected_data)
                    .unwrap()
                    .default_source()
                    .unwrap()
                    .installed_version,
                "0.7.0",
                "state must be saved only after the online host releases ownership"
            );
            let head: serde_json::Value = serde_json::from_slice(
                &std::fs::read(installation_release_head_path(&selected_data)).unwrap(),
            )
            .unwrap();
            assert_eq!(head["payload"]["version"], "0.7.0");
            drop(host);
        };
        let apply = apply_signed_fixture_with_mode(
            &data,
            &source,
            executable,
            components,
            ApplyMode::Normal,
        );
        tokio::pin!(apply);
        // An apply that never activates the binary, or does not wait for the
        // host, ends first.
        tokio::select! {
            ended = &mut apply => panic!("apply ended while the host was online: {ended:?}"),
            () = release_host => {}
        }
        apply.await.unwrap();
        assert!(crate::host_lock::active_host_process(&data)
            .unwrap()
            .is_none());
        assert_eq!(std::fs::read(&binary).unwrap(), executable);
        assert_eq!(
            load_trusted_sources(&data)
                .unwrap()
                .default_source()
                .unwrap()
                .installed_version,
            "0.7.1"
        );
        assert_eq!(
            std::fs::read(data.join("owner-data")).unwrap(),
            b"owner data"
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn default_signed_update_refuses_development_support_and_preserves_capsule_cache() {
        let empty =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let (_fixture, data, binary, source) = default_apply_fixture(empty);
        let old_provider_source = data.join("old-provider-source");
        let new_provider_source = data.join("new-provider-source");
        std::fs::write(&old_provider_source, b"old provider").unwrap();
        std::fs::write(&new_provider_source, b"new provider").unwrap();
        std::fs::create_dir_all(data.join("bin")).unwrap();
        std::fs::write(data.join("bin/fixture-provider"), b"old provider").unwrap();
        for name in ["changed", "retained"] {
            std::fs::create_dir_all(data.join("capsules").join(name)).unwrap();
            std::fs::write(
                data.join("capsules").join(name).join("cached.wasm"),
                name.as_bytes(),
            )
            .unwrap();
        }
        let manifest = |provider_source: &Path, version: &str, changed_cid: &str| {
            serde_json::json!({
                "schema": "elastos.components/v1",
                "external": {"fixture-provider": {
                    "version": version, "install_path": "bin/fixture-provider",
                    "platforms": {(crate::setup::detect_platform()): {
                        "strategy": "local-copy", "source": provider_source,
                        "checksum": format!("sha256:{}", hex::encode(<sha2::Sha256 as sha2::Digest>::digest(std::fs::read(provider_source).unwrap()))),
                        "install_path": "bin/fixture-provider"
                    }}
                }},
                "profiles": {},
                "capsules": {
                    "changed": {"cid": changed_cid, "sha256": "a", "size": 1, "platforms": []},
                    "retained": {"cid": "retained-cid", "sha256": "b", "size": 1, "platforms": []}
                }
            })
        };
        let old = serde_json::to_vec(&manifest(&old_provider_source, "0.1.0", "old-cid")).unwrap();
        let new = serde_json::to_vec(&manifest(&new_provider_source, "0.2.0", "new-cid")).unwrap();
        std::fs::write(data.join("components.json"), &old).unwrap();
        publish_installed_fixture(&data, &binary, &source, &old);
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        apply_signed_fixture_with_mode(&data, &source, executable, &new, ApplyMode::Normal)
            .await
            .unwrap_err();
        assert_eq!(
            std::fs::read(data.join("bin/fixture-provider")).unwrap(),
            b"old provider"
        );
        assert_eq!(
            std::fs::read(data.join("capsules/changed/cached.wasm")).unwrap(),
            b"changed"
        );
        assert_eq!(
            std::fs::read(data.join("capsules/retained/cached.wasm")).unwrap(),
            b"retained"
        );
        assert_eq!(std::fs::read(data.join("components.json")).unwrap(), old);
        assert_eq!(
            std::fs::read(&binary).unwrap(),
            b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n"
        );
        assert_eq!(
            std::fs::read(data.join("owner-data")).unwrap(),
            b"owner data"
        );
        assert_eq!(
            load_trusted_sources(&data)
                .unwrap()
                .default_source()
                .unwrap()
                .installed_version,
            "0.7.0"
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn staged_executable_refusals_preserve_installation_and_allow_corrected_retry() {
        let correct = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let components = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}\n";
        let cases = [
            (
                "wrong version",
                b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n".as_slice(),
                "version mismatch",
            ),
            (
                "version substring",
                b"#!/bin/sh\nprintf 'elastos 0.7.10\\n'\n".as_slice(),
                "version mismatch",
            ),
            (
                "prefixed version",
                b"#!/bin/sh\nprintf 'prefix elastos 0.7.1\\n'\n".as_slice(),
                "version mismatch",
            ),
            (
                "stderr-only version",
                b"#!/bin/sh\nprintf 'elastos 0.7.1\\n' >&2\n".as_slice(),
                "version mismatch",
            ),
            (
                "nonzero exit with matching stdout",
                b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\nexit 23\n".as_slice(),
                "version check failed",
            ),
            (
                "loader refusal",
                b"#!/nonexistent-elastos-fixture-interpreter\n".as_slice(),
                "failed to run installed binary",
            ),
            (
                "success with stderr",
                b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\nprintf 'unexpected diagnostic\\n' >&2\n"
                    .as_slice(),
                "version mismatch",
            ),
            (
                "hung version probe",
                b"#!/bin/sh\nexec sleep 60\n".as_slice(),
                "version check timed out",
            ),
            (
                "child retains version pipes",
                b"#!/bin/sh\nsleep 60 &\nprintf 'elastos 0.7.1\\n'\nexit 0\n".as_slice(),
                "version check timed out",
            ),
            (
                "excessive version output",
                b"#!/bin/sh\nprintf '%05000d' 0\n".as_slice(),
                "output limit",
            ),
        ];
        for mode in [ApplyMode::Normal, ApplyMode::FrozenOffline] {
            for (name, executable, error_marker) in cases {
                let name = format!(
                    "{}/{name}",
                    match mode {
                        ApplyMode::Normal => "normal",
                        ApplyMode::FrozenOffline => "frozen offline",
                    }
                );
                let fixture = tempfile::tempdir().unwrap();
                let data = fixture.path().join("data");
                let binary = fixture.path().join("bin/elastos");
                std::fs::create_dir_all(&data).unwrap();
                std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
                let old_binary = b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n";
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    binary.parent().unwrap(),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
                crate::test_support::write_from_child(&binary, old_binary, 0o755);
                let old_components = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}";
                std::fs::write(data.join("components.json"), old_components).unwrap();
                let did = crate::crypto::encode_signing_key_did(
                    &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
                );
                let source: TrustedSource = serde_json::from_value(serde_json::json!({
                    "name": "fixture", "publisher_dids": [did], "channel": "stable",
                    "installed_version": "0.7.0", "install_path": binary
                }))
                .unwrap();
                let mut sources = crate::sources::TrustedSourcesConfig::empty();
                sources.upsert_source(source.clone());
                save_trusted_sources(&data, &sources).unwrap();
                publish_installed_fixture(&data, &binary, &source, old_components);
                let old_sources = std::fs::read(data.join("sources.json")).unwrap();
                let assert_cleanup = || {
                    assert!(
                        !InstallTransaction::has_pending_recovery(&binary),
                        "{name}: journal retained"
                    );
                    match mode {
                        ApplyMode::Normal => {
                            assert!(
                                !binary
                                    .parent()
                                    .unwrap()
                                    .join(".elastos.upgrade.tmp")
                                    .exists(),
                                "{name}: binary temp retained"
                            );
                            assert!(
                                !data.join(".components.upgrade.tmp").exists(),
                                "{name}: components temp retained"
                            );
                        }
                        ApplyMode::FrozenOffline => {
                            for parent in [
                                binary.parent().unwrap().to_path_buf(),
                                data.clone(),
                                installation_release_head_path(&data)
                                    .parent()
                                    .unwrap()
                                    .to_path_buf(),
                                installation_release_manifest_path(&data)
                                    .parent()
                                    .unwrap()
                                    .to_path_buf(),
                            ] {
                                for scratch in [".elastos.update-stage", ".elastos.update-rollback"]
                                {
                                    assert!(
                                        !parent.join(scratch).exists(),
                                        "{name}: {scratch} retained"
                                    );
                                }
                            }
                        }
                    }
                };
                let preserved = [
                    ("config.json", b"owner configuration\n".as_slice()),
                    ("user-data.txt", b"owner data\n".as_slice()),
                ];
                for (path, bytes) in preserved {
                    std::fs::write(data.join(path), bytes).unwrap();
                }

                let attempt =
                    apply_signed_fixture_with_mode(&data, &source, executable, components, mode);
                let result = if error_marker == "version check timed out" {
                    TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE
                        .scope(std::time::Duration::from_secs(1), attempt)
                        .await
                } else {
                    attempt.await
                };
                let error = result.unwrap_err();
                assert!(
                    error.to_string().contains(error_marker),
                    "{name}: {error:#}"
                );
                assert_eq!(std::fs::read(&binary).unwrap(), old_binary, "{name}");
                let restored = std::process::Command::new(&binary)
                    .arg("--version")
                    .output()
                    .unwrap();
                assert!(
                    restored.status.success(),
                    "{name}: previous executable failed"
                );
                assert_eq!(restored.stdout, b"elastos 0.7.0\n", "{name}");
                assert_eq!(
                    std::fs::read(data.join("components.json")).unwrap(),
                    old_components,
                    "{name}"
                );
                assert_eq!(
                    std::fs::read(data.join("sources.json")).unwrap(),
                    old_sources,
                    "{name}"
                );
                assert_cleanup();
                for (path, bytes) in preserved {
                    assert_eq!(
                        std::fs::read(data.join(path)).unwrap(),
                        bytes,
                        "{name}: {path}"
                    );
                }

                apply_signed_fixture_with_mode(&data, &source, correct, components, mode)
                    .await
                    .unwrap_or_else(|error| panic!("{name}: corrected retry failed: {error:#}"));
                assert_eq!(std::fs::read(&binary).unwrap(), correct, "{name}");
                assert_eq!(
                    std::fs::read(data.join("components.json")).unwrap(),
                    components,
                    "{name}"
                );
                let updated = load_trusted_sources(&data).unwrap();
                let updated_source = updated.default_source().unwrap();
                assert_eq!(updated_source.installed_version, "0.7.1", "{name}");
                assert_eq!(
                    PathBuf::from(&updated_source.install_path),
                    std::fs::canonicalize(binary.parent().unwrap())
                        .unwrap()
                        .join("elastos"),
                    "{name}"
                );
                assert_cleanup();
                for (path, bytes) in preserved {
                    assert_eq!(
                        std::fs::read(data.join(path)).unwrap(),
                        bytes,
                        "{name}: {path}"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn offline_signed_update_refusals_preserve_all_owner_files() {
        let old = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}";
        let changed = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{\"home\":{\"components\":[]}},\"capsules\":{}}";
        let executable = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        for (components, active_host, expected) in [
            (b"invalid JSON".as_slice(), false, "expected value"),
            (changed.as_slice(), false, "support change"),
            (old.as_slice(), true, "offline update requires"),
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let data = fixture.path().join("data");
            let binary = fixture.path().join("bin/elastos");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(&binary, b"previous runtime").unwrap();
            std::fs::write(data.join("components.json"), old).unwrap();
            std::fs::write(data.join("owner-data"), b"owner private data").unwrap();
            let did = crate::crypto::encode_signing_key_did(
                &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
            );
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name": "fixture", "publisher_dids": [did], "channel": "stable", "installed_version": "0.7.0", "install_path": binary
            })).unwrap();
            let mut sources = crate::sources::TrustedSourcesConfig::empty();
            sources.upsert_source(source.clone());
            save_trusted_sources(&data, &sources).unwrap();
            publish_installed_fixture(&data, &binary, &source, old);
            let old_head = std::fs::read(installation_release_head_path(&data)).unwrap();
            let source_bytes = std::fs::read(data.join("sources.json")).unwrap();
            let _host = if active_host {
                Some(
                    crate::host_lock::acquire_host_process_lock(&data, "fixture", "offline")
                        .unwrap(),
                )
            } else {
                None
            };
            let error = apply_signed_executable_fixture(&data, &source, executable, components)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
            assert_eq!(std::fs::read(&binary).unwrap(), b"previous runtime");
            assert_eq!(std::fs::read(data.join("components.json")).unwrap(), old);
            assert_eq!(
                std::fs::read(data.join("sources.json")).unwrap(),
                source_bytes
            );
            assert_eq!(
                std::fs::read(data.join("owner-data")).unwrap(),
                b"owner private data"
            );
            assert_eq!(
                std::fs::read(installation_release_head_path(&data)).unwrap(),
                old_head
            );
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn normal_update_recovers_changed_support_offline() -> anyhow::Result<()> {
        use crate::setup::release_closure_tests::transport::FILES;
        use sha2::{Digest, Sha256};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::{fs, io::Write, os::unix::fs::MetadataExt};
        let components = |provider: &[u8], archive: &[u8]| {
            serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.components/v1", "capsules":{},
                "profiles":{"home":{"components":["system","did-provider"]}},
                "external":{
                    "system":update_capsule_component("system", archive),
                    "did-provider":{"platforms":{(crate::setup::detect_platform()):{
                        "release_path":"did-provider", "install_path":"bin/did-provider",
                        "cid":raw_cid(provider), "size":provider.len(),
                        "checksum":format!("sha256:{:x}", Sha256::digest(provider))
                    }}}
                }
            }))
            .unwrap()
        };
        let old = update_capsule_archive("system", b"old support", serde_json::json!([]));
        let new = update_capsule_archive("system", b"new support", serde_json::json!([]));
        let previous = components(b"old provider", &old);
        let next = components(b"new provider", &new);
        let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
        let files = [old, new, b"old provider".to_vec(), b"new provider".to_vec()];
        let executable = |v| format!("#!/bin/sh\nprintf 'elastos {v}\\n'\n");
        let fetches = Arc::new(AtomicUsize::new(0));
        let apply = async |version: &'static str, manifest: &[u8], undo| {
            let exe = executable(version).into_bytes();
            let mode = ApplyMode::Normal;
            let run = apply_signed_fixture_serving(
                &data,
                &exe,
                manifest,
                mode,
                version,
                false,
                undo,
                Vec::new(),
                fetches.clone(),
            );
            let served = files.clone().map(|b| (raw_cid(&b), b));
            FILES.scope(served.into(), run).await
        };
        apply("2.0.2", &previous, false).await?;
        let provider = data.join("bin/did-provider");
        let bundle = data.join("capsules/system");
        let cid = crate::stage_cmd::bundle_cid(&bundle).unwrap();
        let recorded = crate::setup::recorded_install_cid(&data, &bundle);
        assert_eq!(recorded, Some(cid));
        let capsule = || installer::files(&bundle, false);
        let support = || (fs::read(&provider).unwrap(), capsule());
        let snapshot = || (release_files(&data, &binary), support());
        let before = snapshot();
        let auth = crate::auth::auth_state_path(&data)?;
        fs::create_dir_all(auth.parent().unwrap())?;
        fs::write(&auth, b"invalid owner state")?;
        let update = || apply("3.0.0", &next, false);
        let error = format!("{:#}", update().await.unwrap_err());
        assert!(error.contains("original release files restored"), "{error}");
        assert_eq!(snapshot(), before);
        let host = crate::host_lock::acquire_host_process_lock(&data, "fixture", "online")?;
        let original = fs::File::open(&bundle)?;
        let mut held = fs::File::options().write(true).open(&provider)?;
        let before_update = fetches.load(Ordering::SeqCst);
        tokio::select! {
            result = update() => panic!("expected a pending activation: {result:?}"),
            () = async {
                while fs::read(&binary).unwrap() != executable("3.0.0").as_bytes() {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        drop(host);
        assert!(InstallTransaction::has_pending_recovery(&binary));
        assert_eq!(fs::read(&provider)?, b"new provider");
        assert_eq!(fs::read(bundle.join("payload.bin"))?, b"new support");
        held.write_all(b"late writer")?;
        let requests = fetches.load(Ordering::SeqCst);
        assert!(requests > before_update);
        let offline = [("offline".into(), vec![])].into();
        let recover = || InstallTransaction::acquire(&data, &binary)?.recover();
        FILES.sync_scope(offline, recover)?;
        assert_eq!(fetches.load(Ordering::SeqCst), requests);
        assert_eq!(snapshot(), before);
        assert_eq!(original.metadata()?.ino(), fs::metadata(&bundle)?.ino());
        assert!(!InstallTransaction::has_pending_recovery(&binary));
        fs::remove_file(auth)?;
        apply("0.7.0", EMPTY_COMPONENTS, true).await?;
        assert!(!provider.exists() && !bundle.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn normal_owner_refusal_restores_provider_and_capsule() -> anyhow::Result<()> {
        use crate::setup::release_closure_tests::transport::FILES;
        use sha2::{Digest, Sha256};
        use std::fs;

        let (_fixture, data, binary, _) = default_apply_fixture(EMPTY_COMPONENTS);
        let apply = async |version: &str, provider: &[u8], payload: &[u8]| {
            let archive = update_capsule_archive("system", payload, serde_json::json!([]));
            let manifest = serde_json::to_vec(&serde_json::json!({
                "schema":"elastos.components/v1", "capsules":{},
                "profiles":{"home":{"components":["system","did-provider"]}},
                "external":{
                    "system":update_capsule_component("system", &archive),
                    "did-provider":{"platforms":{(crate::setup::detect_platform()):{
                        "release_path":"did-provider", "install_path":"bin/did-provider",
                        "cid":raw_cid(provider), "size":provider.len(),
                        "checksum":format!("sha256:{:x}", Sha256::digest(provider))
                    }}}
                }
            }))?;
            let exe = format!("#!/bin/sh\nprintf 'elastos {version}\\n'\n");
            let files = [
                (raw_cid(provider), provider.to_vec()),
                (raw_cid(&archive), archive),
            ];
            let run = apply_signed_fixture_with_version(
                &data,
                exe.as_bytes(),
                &manifest,
                ApplyMode::Normal,
                version,
                false,
                false,
            );
            FILES.scope(files.into(), run).await
        };
        apply("2.0.2", b"old provider", b"old support").await?;
        let before = release_files(&data, &binary);
        let support = || {
            ["bin/did-provider", "capsules/system/payload.bin"]
                .map(|path| fs::read_to_string(data.join(path)).unwrap())
        };
        let original = support();
        let auth = crate::auth::auth_state_path(&data)?;
        fs::create_dir_all(auth.parent().unwrap())?;
        fs::write(auth, b"invalid owner state")?;
        let error = apply("3.0.0", b"new provider", b"new support")
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("failed to parse auth state"), "{error}");
        assert!(error.contains("original release files restored"), "{error}");
        FILES.sync_scope([("offline".into(), vec![])].into(), || {
            InstallTransaction::acquire(&data, &binary)?.recover()
        })?;
        assert_eq!(release_files(&data, &binary), before);
        assert_eq!(
            support(),
            original,
            "bin/did-provider and capsules/system/payload.bin"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn normal_post_activation_owner_refusal_restores_all_five_original_inputs() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let (_fixture, data, binary, source) = default_apply_fixture(components);
        let auth = crate::auth::auth_state_path(&data).unwrap();
        std::fs::create_dir_all(auth.parent().unwrap()).unwrap();
        std::fs::write(&auth, b"invalid owner state").unwrap();
        let publisher = elastos_common::localhost::publisher_release_head_path(&data);
        std::fs::create_dir_all(publisher.parent().unwrap()).unwrap();
        std::fs::write(&publisher, b"Publisher publication sentinel").unwrap();
        let preserved = [
            binary.clone(),
            data.join("components.json"),
            data.join("sources.json"),
            installation_release_head_path(&data),
            installation_release_manifest_path(&data),
        ]
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        });
        let error = apply_signed_fixture_with_mode(
            &data,
            &source,
            b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n",
            components,
            ApplyMode::Normal,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("original release files restored"),
            "{error:#}"
        );
        for (path, bytes) in preserved {
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
        assert_eq!(std::fs::read(&auth).unwrap(), b"invalid owner state");
        assert_eq!(
            std::fs::read(&publisher).unwrap(),
            b"Publisher publication sentinel"
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn legacy_candidate_and_support_refusals_preserve_absent_consumed_custody() {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
        let support_change = br#"{"schema":"elastos.components/v1","external":{},"profiles":{"home":{"components":[]}},"capsules":{}}"#;
        for (mode, executable, candidate_components, expected) in [
            (
                ApplyMode::Normal,
                b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n".as_slice(),
                components.as_slice(),
                "version mismatch",
            ),
            (
                ApplyMode::FrozenOffline,
                b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n".as_slice(),
                components.as_slice(),
                "version mismatch",
            ),
            (
                ApplyMode::FrozenOffline,
                b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n".as_slice(),
                support_change.as_slice(),
                "support change",
            ),
        ] {
            let (_fixture, data, binary, source) = default_apply_fixture(components);
            let publisher = elastos_common::localhost::publisher_release_head_path(&data)
                .parent()
                .unwrap()
                .to_path_buf();
            std::fs::create_dir_all(publisher.parent().unwrap()).unwrap();
            std::fs::rename(data.join("installation"), &publisher).unwrap();
            let preserved = [
                binary.clone(),
                data.join("components.json"),
                data.join("sources.json"),
                publisher.join("release-head.json"),
                publisher.join("release.json"),
            ]
            .map(|path| {
                let bytes = std::fs::read(&path).unwrap();
                (path, bytes)
            });
            let error = apply_signed_fixture_with_mode(
                &data,
                &source,
                executable,
                candidate_components,
                mode,
            )
            .await
            .unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
            for (path, bytes) in preserved {
                assert_eq!(std::fs::read(path).unwrap(), bytes);
            }
            assert!(!data.join("installation").exists());
            assert!(!data.join(".elastos.installation-migrate").exists());
            assert!(!InstallTransaction::has_pending_recovery(&binary));
            for entry in std::fs::read_dir(binary.parent().unwrap()).unwrap() {
                assert!(!entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".elastos.candidate-check-"));
            }
        }
    }

    #[test]
    fn test_verify_installed_binary_version_accepts_matching_output() {
        let bin = Path::new("/tmp/mock-elastos");
        verify_installed_binary_version_output(bin, "0.1.0", true, b"elastos 0.1.0\n", b"")
            .unwrap();
    }

    #[test]
    fn test_verify_installed_binary_version_rejects_mismatch() {
        let bin = Path::new("/tmp/mock-elastos");
        let err =
            verify_installed_binary_version_output(bin, "0.1.0", true, b"elastos 0.0.9\n", b"")
                .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&bin.display().to_string()));
        assert!(msg.contains("Installed binary version mismatch"));
        assert!(msg.contains("Expected: 0.1.0"));
        assert!(msg.contains("elastos 0.0.9"));
    }

    #[test]
    fn test_verify_installed_binary_version_requires_exact_stdout() {
        let bin = Path::new("/tmp/mock-elastos");
        for stdout in [
            b"elastos 0.1.00\n".as_slice(),
            b"elastos 0.1.0-extra\n".as_slice(),
            b"other 0.1.0\n".as_slice(),
            b"prefix elastos 0.1.0\n".as_slice(),
            b"elastos 0.1.0\nextra\n".as_slice(),
            b"\xffelastos 0.1.0\n".as_slice(),
            b"".as_slice(),
        ] {
            assert!(
                verify_installed_binary_version_output(
                    bin,
                    "0.1.0",
                    true,
                    stdout,
                    b"elastos 0.1.0\n",
                )
                .is_err(),
                "unexpected version output: {stdout:?}",
            );
        }
    }

    #[test]
    fn test_verify_installed_binary_version_rejects_failed_invocation() {
        let bin = Path::new("/tmp/mock-elastos");
        let err =
            verify_installed_binary_version_output(bin, "0.1.0", false, b"", b"permission denied")
                .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(&bin.display().to_string()));
        assert!(msg.contains("Installed binary version check failed"));
        assert!(msg.contains("permission denied"));
    }

    #[tokio::test]
    async fn version_probe_refuses_replacement_before_output_or_child_effect() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("candidate");
        let bytes = b"#!/bin/sh\nprintf 'elastos 0.1.0\\n'\n";
        let checksum = format!(
            "sha256:{}",
            hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes))
        );
        std::fs::write(&bin, bytes).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let marker = dir.path().join("probe-effect");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\ntouch '{}'\nprintf 'elastos 0.1.0\\n'\n",
                marker.display()
            ),
        )
        .unwrap();
        let error = verify_installed_binary_version(
            &bin,
            &checksum,
            "0.1.0",
            TEST_INSTALLED_BINARY_VERSION_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("digest"), "{error:#}");
        assert!(!marker.exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn version_check_outlasts_a_briefly_busy_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let bin = crate::install_transaction::tests::briefly_busy_binary(dir.path(), "0.1.0");
        verify_installed_binary_version(
            &bin,
            &format!(
                "sha256:{}",
                hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
                    std::fs::read(&bin).unwrap()
                ))
            ),
            "0.1.0",
            TEST_INSTALLED_BINARY_VERSION_TIMEOUT,
        )
        .await
        .unwrap();
        assert!(
            crate::install_transaction::TEXT_FILE_BUSY_SEEN.get() >= 1,
            "exec must have reported ETXTBSY"
        );
    }

    #[tokio::test]
    async fn installed_binary_version_check_times_out_with_injected_short_limit() {
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(
            INSTALLED_BINARY_VERSION_TIMEOUT,
            std::time::Duration::from_secs(60)
        );
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("slow-version");
        std::fs::write(&bin, b"#!/bin/sh\nsleep 60\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = verify_installed_binary_version(
            &bin,
            &format!(
                "sha256:{}",
                hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
                    std::fs::read(&bin).unwrap()
                ))
            ),
            "0.1.0",
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "installed binary version check timed out after 1 seconds"
        );
    }

    /// install.sh admission and recovery through the shared installation writer.
    #[cfg(unix)]
    pub(crate) mod installer {
        use super::*;
        use std::collections::BTreeMap;
        use std::os::unix::fs::PermissionsExt;

        fn envelope(seed: u8, payload: serde_json::Value, domain: &str) -> Vec<u8> {
            let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
            let (signature, signer_did) = crate::crypto::domain_separated_sign(
                &key,
                domain,
                &serde_json::to_vec(&payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload, "signature": signature, "signer_did": signer_did
            }))
            .unwrap()
        }

        fn did(seed: u8) -> String {
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(
                &[seed; 32],
            ))
        }

        fn runtime(version: &str) -> Vec<u8> {
            format!("#!/bin/sh\nprintf 'elastos {version}\\n'\n").into_bytes()
        }

        /// The signed pair and source install.sh hands to the writer.
        fn candidate(root: &Path, binary: &Path, version: &str, seed: u8) -> [PathBuf; 4] {
            channel_candidate(root, binary, version, seed, "stable")
        }

        /// install.sh records the signed head's channel in the new source.
        fn channel_candidate(
            root: &Path,
            binary: &Path,
            version: &str,
            seed: u8,
            channel: &str,
        ) -> [PathBuf; 4] {
            use sha2::Digest;
            let executable = runtime(version);
            let release = envelope(
                seed,
                serde_json::json!({
                    "schema": "elastos.release/v1", "version": version, "channel": channel,
                    "platforms": {(detect_release_platform()): {"binary": {
                        "cid": raw_cid(&executable), "size": executable.len(),
                        "sha256": hex::encode(sha2::Sha256::digest(&executable))
                    }}}
                }),
                "elastos.release.v1",
            );
            let mut head = binding_head(&release);
            head["version"] = serde_json::json!(version);
            head["channel"] = serde_json::json!(channel);
            let head = envelope(seed, head, "elastos.release.head.v1");
            let sources = serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.trusted-sources/v1", "default_source": "default",
                "sources": [{"name": "default", "publisher_dids": [did(seed)], "channel": channel,
                    "install_path": binary, "installed_version": version, "head_cid": ""}]
            }))
            .unwrap();
            let directory = root.join(format!("candidate-{version}-{seed}-{channel}"));
            std::fs::create_dir_all(&directory).unwrap();
            let paths = [
                "runtime",
                "sources.json",
                "release-head.json",
                "release.json",
            ]
            .map(|name| directory.join(name));
            for (path, bytes) in paths.iter().zip([executable, sources, head, release]) {
                std::fs::write(path, bytes).unwrap();
            }
            paths
        }

        fn install(data: &Path, binary: &Path, candidate: &[PathBuf; 4]) -> anyhow::Result<()> {
            let paths = candidate.each_ref().map(PathBuf::as_path);
            install_release(data, binary, paths, true)?;
            install_release(data, binary, paths, false)
        }

        /// Stops the writer after staging, or after it activated every file.
        fn interrupt(data: &Path, binary: &Path, candidate: &[PathBuf; 4], activated: bool) {
            let bytes = candidate
                .each_ref()
                .map(|path| std::fs::read(path).unwrap());
            let transaction = InstallTransaction::acquire(data, binary).unwrap();
            transaction
                .prepare(&[
                    (ReleaseFile::RuntimeBinary, &bytes[0][..]),
                    (ReleaseFile::Sources, &bytes[1][..]),
                    (ReleaseFile::ReleaseHead, &bytes[2][..]),
                    (ReleaseFile::ReleaseManifest, &bytes[3][..]),
                ])
                .unwrap();
            if activated {
                // Unwinding skips the writer's own restore, as a killed process would.
                let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    transaction.commit_checked(|| panic!("installer stopped"))
                }));
                assert!(stopped.is_err());
                assert_eq!(std::fs::read(binary).unwrap(), bytes[0]);
            }
            assert!(InstallTransaction::has_pending_recovery(binary));
        }

        #[tokio::test]
        async fn pre_v2_rollback_leaves_an_existing_recovery_journal_untouched() {
            let (fixture, data, binary) = empty();
            let current = candidate(fixture.path(), &binary, "0.7.0", 7);
            install(&data, &binary, &current).unwrap();
            let staged = candidate(fixture.path(), &binary, "0.7.1", 7);
            interrupt(&data, &binary, &staged, false);
            let before = files(fixture.path(), false);
            let publication = pre_v2_fixture(EMPTY_COMPONENTS, None);
            let fetch: FetchFn = Box::new(move |cid| {
                let bytes = publication.content[&cid].clone();
                Box::pin(async move { Ok(bytes) })
            });

            let error = run_update_for_data_dir_with_mode(
                &data,
                &fetch,
                None,
                false,
                Some(publication.head_cid),
                "0.7.0",
                true,
                true,
                false,
                crate::setup::FirstPartyCarrierContext::Setup,
                ApplyMode::Normal,
            )
            .await
            .unwrap_err();
            assert!(error.is::<ReleaseRefused>(), "{error:#}");
            assert_eq!(error.to_string(), UNDO_WITHOUT_RECORDS);
            assert_eq!(files(fixture.path(), false), before);
            assert!(InstallTransaction::has_pending_recovery(&binary));
        }

        fn empty() -> (tempfile::TempDir, PathBuf, PathBuf) {
            let fixture = tempfile::tempdir().unwrap();
            let data = fixture.path().join("data");
            let binary = fixture.path().join("bin/elastos");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            (fixture, data, binary)
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        pub(crate) fn install_only() -> (tempfile::TempDir, PathBuf) {
            let (fixture, data, binary) = empty();
            let release = candidate(fixture.path(), &binary, "3.0.0", 7);
            install(&data, &binary, &release).unwrap();
            (fixture, data)
        }

        /// The installer puts 3.0.0 on this Home, and Home updates itself to 3.0.1.
        #[cfg(all(unix, feature = "product-bundle"))]
        pub(crate) async fn installs_3_0_0_and_updates_to_3_0_1(data: &Path) {
            let (fixture, _, binary) = empty();
            let first = candidate(fixture.path(), &binary, "3.0.0", 7);
            install(data, &binary, &first).unwrap();
            let sources = load_trusted_sources(data).unwrap();
            let source = sources.default_source().unwrap();
            std::fs::write(data.join("components.json"), EMPTY_COMPONENTS).unwrap();
            publish_installed_fixture(data, &binary, source, EMPTY_COMPONENTS);
            let next = runtime("3.0.1");
            apply_signed_fixture_with_version(
                data,
                &next,
                EMPTY_COMPONENTS,
                ApplyMode::Normal,
                "3.0.1",
                false,
                false,
            )
            .await
            .unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), next);
        }

        /// This Home has `version` with `apps`. Then it updates to 3.0.0, which
        /// brings only those of them that this product still has.
        #[cfg(all(
            feature = "passphrase-unlock",
            not(elastos_unsupported_os_check),
            any(
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )
        ))]
        pub(crate) async fn updates_from_an_earlier_release(
            data: &Path,
            version: &str,
            apps: &[&str],
        ) {
            use crate::setup::release_closure_tests::transport::FILES;
            let (fixture, _, binary) = empty();
            let first = candidate(fixture.path(), &binary, "0.7.0", 7);
            install(data, &binary, &first).unwrap();
            let sources = load_trusted_sources(data).unwrap();
            let source = sources.default_source().unwrap();
            std::fs::write(data.join("components.json"), EMPTY_COMPONENTS).unwrap();
            publish_installed_fixture(data, &binary, source, EMPTY_COMPONENTS);

            let archives: Vec<_> = apps
                .iter()
                .map(|app| {
                    (
                        *app,
                        update_capsule_archive(app, b"app", serde_json::json!([])),
                    )
                })
                .collect();
            let components = |kept: &dyn Fn(&str) -> bool| {
                let kept: Vec<_> = archives.iter().filter(|(app, _)| kept(app)).collect();
                let names: Vec<_> = kept.iter().map(|(app, _)| *app).collect();
                let external: serde_json::Map<_, _> = kept
                    .iter()
                    .map(|(app, bytes)| (app.to_string(), update_capsule_component(app, bytes)))
                    .collect();
                serde_json::to_vec(&serde_json::json!({
                    "schema": "elastos.components/v1", "capsules": {},
                    "profiles": {"home": {"components": names}}, "external": external
                }))
                .unwrap()
            };
            let apply = async |version: &str, components: &[u8]| {
                let exe = runtime(version);
                let run = apply_signed_fixture_with_version(
                    data,
                    &exe,
                    components,
                    ApplyMode::Normal,
                    version,
                    false,
                    false,
                );
                let served = archives
                    .iter()
                    .map(|(_, bytes)| (raw_cid(bytes), bytes.clone()))
                    .collect();
                FILES.scope(served, run).await.unwrap();
                assert_eq!(std::fs::read(&binary).unwrap(), exe);
            };

            apply(version, &components(&|_| true)).await;
            for app in apps {
                assert!(
                    data.join("capsules").join(app).is_dir(),
                    "{version} has {app}"
                );
            }
            let product: serde_json::Value =
                serde_json::from_str(include_str!("../../../../components.json")).unwrap();
            let next = components(&|app| product["external"].get(app).is_some());
            apply("3.0.0", &next).await;
        }

        /// Every file's mode and bytes; unchanged means identical.
        pub(super) fn files(root: &Path, skip_locks: bool) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let mut files = BTreeMap::new();
            let mut pending = vec![root.to_path_buf()];
            while let Some(directory) = pending.pop() {
                for entry in std::fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    let metadata = std::fs::symlink_metadata(&path).unwrap();
                    if metadata.is_dir() {
                        pending.push(path);
                    } else if !(skip_locks && path.extension().is_some_and(|name| name == "lock")) {
                        files.insert(
                            path.clone(),
                            (
                                metadata.permissions().mode() & 0o7777,
                                std::fs::read(&path).unwrap(),
                            ),
                        );
                    }
                }
            }
            files
        }

        /// 0.7.0 installed and then updated to 0.7.1 by the signed update path.
        async fn migrated() -> (tempfile::TempDir, PathBuf, PathBuf) {
            let fixture = tempfile::tempdir().unwrap();
            let data = fixture.path().join("data");
            let binary = fixture.path().join("bin/elastos");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(&binary, runtime("0.7.0")).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            let components = b"{\"schema\":\"elastos.components/v1\",\"external\":{},\"profiles\":{},\"capsules\":{}}";
            std::fs::write(data.join("components.json"), components).unwrap();
            std::fs::write(data.join("user-data.txt"), b"owner data\n").unwrap();
            let source: TrustedSource = serde_json::from_value(serde_json::json!({
                "name": "fixture", "publisher_dids": [did(7)], "channel": "stable",
                "installed_version": "0.7.0", "install_path": binary
            }))
            .unwrap();
            let mut sources = crate::sources::TrustedSourcesConfig::empty();
            sources.upsert_source(source.clone());
            save_trusted_sources(&data, &sources).unwrap();
            publish_installed_fixture(&data, &binary, &source, components);
            apply_signed_executable_fixture(&data, &source, &runtime("0.7.1"), components)
                .await
                .unwrap();
            (fixture, data, binary)
        }

        /// A Home brought from another computer or account names a program that is
        /// not this account's. The start says what to do, and the installer then
        /// installs here and records the new place.
        #[cfg(unix)]
        #[test]
        fn a_home_from_elsewhere_is_installed_again_in_its_new_place() {
            for elsewhere in ["/nowhere/alice/.local/bin/elastos", "/usr/bin/env"] {
                if elsewhere.starts_with("/usr") && !owned_by_another_account(Path::new("/usr/bin"))
                {
                    continue; // The tests run as root here.
                }
                let (_fixture, data, binary) = empty();
                let candidates = tempfile::tempdir().unwrap();
                let first = candidate(candidates.path(), &binary, "0.7.0", 7);
                install(&data, &binary, &first).unwrap();
                let records = data.join("sources.json");
                let mut sources: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&records).unwrap()).unwrap();
                sources["sources"][0]["install_path"] = elsewhere.into();
                std::fs::write(&records, serde_json::to_vec(&sources).unwrap()).unwrap();
                std::fs::remove_file(&binary).unwrap();
                std::fs::write(data.join("letter"), b"mine").unwrap();
                let home = data.canonicalize().unwrap();
                // The same folder name on another computer names its program there.
                let place = match elsewhere.starts_with("/usr") {
                    true => home.as_path(),
                    false => Path::new("/nowhere/alice/elastos"),
                };
                let receipt = |data_dir: &Path, binary: &Path| {
                    use std::os::unix::fs::PermissionsExt;
                    let directory = data.join("update-controller");
                    std::fs::create_dir_all(&directory).unwrap();
                    let mode = std::fs::Permissions::from_mode;
                    std::fs::set_permissions(&directory, mode(0o700)).unwrap();
                    let receipt = serde_json::json!({
                        "schema": "elastos.update-controller/v1", "data_dir": data_dir,
                        "binary": binary, "controller": data_dir.join("update-controller/runtime"),
                        "controller_sha256": "", "signed_controller_release": "",
                        "trusted_source": sources["sources"][0], "launch_sha256": "",
                        "launch": {"args": [], "environment": [], "cwd": ""},
                    });
                    let path = directory.join("receipt.json");
                    std::fs::write(&path, receipt.to_string()).unwrap();
                    std::fs::set_permissions(&path, mode(0o600)).unwrap();
                    path
                };
                let brought = receipt(place, Path::new(elsewhere));
                let copy = brought.with_file_name("runtime");
                // A run that is cut leaves the receipt, and the next one finishes.
                std::fs::create_dir(&copy).unwrap();
                install(&data, &binary, &first).unwrap_err();
                assert!(brought.exists());
                std::fs::remove_dir(&copy).unwrap();
                std::fs::write(&copy, b"the controller of the old place").unwrap();
                assert!(crate::install_transaction::acquire_installed_writer(&data).is_err());

                let refused = crate::binaries::signed_runtime_install(&data).unwrap_err();
                let refused = format!("{refused:#}");
                assert!(
                    Path::new(elsewhere).exists()
                        || refused.contains(elsewhere)
                            && refused.contains("run the ElastOS installer"),
                    "{refused}"
                );
                install(&data, &binary, &first).unwrap();
                let source = load_trusted_sources(&data).unwrap();
                let installed = &source.default_source().unwrap().install_path;
                assert_eq!(
                    std::fs::canonicalize(installed).unwrap(),
                    std::fs::canonicalize(&binary).unwrap()
                );
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.0"));
                assert_eq!(std::fs::read(data.join("letter")).unwrap(), b"mine");
                // Setup and the next start pass; this Home's own receipt stays.
                assert!(!brought.exists() && !copy.exists());
                let writer = crate::install_transaction::acquire_installed_writer(&data);
                assert!(writer.unwrap().is_some());
                let own = receipt(&home, &binary.canonicalize().unwrap());
                install(&data, &binary, &first).unwrap();
                assert!(own.exists());
            }
        }

        #[tokio::test]
        async fn custom_install_directory_is_used_by_updates_and_reruns_under_one_lock() {
            use crate::install_transaction::InstallationGuard;
            use std::os::unix::fs::MetadataExt;

            let (fixture, data, default_binary) = empty();
            let binary = fixture.path().join("custom install/bin/elastos");
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            let candidates = tempfile::tempdir().unwrap();
            let first = candidate(candidates.path(), &binary, "0.7.0", 7);
            install(&data, &binary, &first).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.0"));
            let source = load_trusted_sources(&data).unwrap();
            let source = source.default_source().unwrap();
            assert_eq!(Path::new(&source.install_path), binary);

            // Complete the setup-owned components before using the signed update path.
            let components =
                br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
            std::fs::write(data.join("components.json"), components).unwrap();
            publish_installed_fixture(&data, &binary, source, components);
            std::fs::write(data.join("owner-data"), b"owner data").unwrap();
            let next = candidate(candidates.path(), &binary, "0.7.1", 7);
            let parent = std::fs::canonicalize(binary.parent().unwrap()).unwrap();
            let lock_path = parent.join(".elastos.install.lock");
            let lock = std::fs::metadata(&lock_path).unwrap();
            let writer = InstallationGuard::acquire(&parent).unwrap();
            let before = files(fixture.path(), false);
            for check in [true, false] {
                let error =
                    install_release(&data, &binary, next.each_ref().map(PathBuf::as_path), check)
                        .unwrap_err();
                assert!(format!("{error:#}").contains("another writer owns the installation lock"));
            }
            let error =
                apply_signed_executable_fixture(&data, source, &runtime("0.7.1"), components)
                    .await
                    .unwrap_err();
            assert!(format!("{error:#}").contains("another writer owns the installation lock"));
            assert_eq!(files(fixture.path(), false), before);
            drop(writer);

            apply_signed_executable_fixture(&data, source, &runtime("0.7.1"), components)
                .await
                .unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.1"));
            install(&data, &binary, &next).unwrap();
            let source = load_trusted_sources(&data).unwrap();
            let source = source.default_source().unwrap();
            assert_eq!(
                std::fs::canonicalize(&source.install_path).unwrap(),
                parent.join("elastos")
            );
            assert_eq!(source.installed_version, "0.7.1");
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.1"));
            let after_lock = std::fs::metadata(lock_path).unwrap();
            assert_eq!(
                (after_lock.dev(), after_lock.ino()),
                (lock.dev(), lock.ino())
            );
            assert!(!default_binary.exists());
            assert_eq!(
                std::fs::read(data.join("owner-data")).unwrap(),
                b"owner data"
            );
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }

        #[tokio::test]
        async fn installer_refuses_a_different_custom_path_without_changing_files() {
            let (fixture, data, installed) = migrated().await;
            let binary = fixture.path().join("other install/bin/elastos");
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(&binary, b"preserve other executable").unwrap();
            let candidates = tempfile::tempdir().unwrap();
            let next = candidate(candidates.path(), &binary, "0.7.2", 7);
            let before = files(fixture.path(), false);
            for check in [true, false] {
                let error =
                    install_release(&data, &binary, next.each_ref().map(PathBuf::as_path), check)
                        .unwrap_err();
                let parent = std::fs::canonicalize(installed.parent().unwrap()).unwrap();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("--install-dir {}", parent.display())),
                    "{error:#}"
                );
                assert_eq!(files(fixture.path(), false), before);
                assert!(!InstallTransaction::has_pending_recovery(&binary));
                assert!(!binary.with_file_name(".elastos.install.lock").exists());
            }
        }

        #[tokio::test]
        async fn older_installer_after_update_is_refused_without_changes() {
            let (fixture, data, binary) = migrated().await;
            let candidates = tempfile::tempdir().unwrap();
            let older = candidate(candidates.path(), &binary, "0.7.0", 7);
            let before = files(fixture.path(), false);
            for check in [true, false] {
                let paths = older.each_ref().map(PathBuf::as_path);
                let error = install_release(&data, &binary, paths, check).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("older than the installed release 0.7.1"),
                    "{error:#}"
                );
                assert_eq!(files(fixture.path(), false), before);
            }
        }

        /// Home's advice for a lost passphrase leads to a new Home: what it
        /// tells the owner to rename is exactly what the installer needs moved.
        #[test]
        fn the_way_back_after_a_lost_passphrase_installs_a_new_home() {
            let advice = crate::api::home_lock_gateway::FAILED;
            let candidates = tempfile::tempdir().unwrap();
            let (fixture, data, binary) = empty();
            let release = candidate(candidates.path(), &binary, "0.8.0", 7);
            install(&data, &binary, &release).unwrap();
            std::fs::write(data.join("private"), "the owner's").unwrap();

            // The data folder alone is not enough: the program stands in the way.
            let kept = fixture.path().join("earlier-data");
            assert!(advice.contains("data folder"), "{advice}");
            std::fs::rename(&data, &kept).unwrap();
            std::fs::create_dir_all(&data).unwrap();
            let error = install(&data, &binary, &release).unwrap_err();
            assert!(
                error.to_string().contains("(sources.json) is missing"),
                "{error:#}"
            );

            if advice.contains("the program ~/.local/bin/elastos other names") {
                std::fs::rename(&binary, fixture.path().join("earlier-program")).unwrap();
            }
            install(&data, &binary, &release).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.8.0"));
            assert!(!data.join("private").exists());
            let private = std::fs::read(kept.join("private")).unwrap();
            assert_eq!(private, b"the owner's");
        }

        #[tokio::test]
        async fn installer_moves_a_canary_home_to_stable_but_never_stable_to_canary() {
            let candidates = tempfile::tempdir().unwrap();
            let (_canary_fixture, data, binary) = empty();
            let alpha =
                channel_candidate(candidates.path(), &binary, "0.8.0-alpha.16", 7, "canary");
            install(&data, &binary, &alpha).unwrap();
            // The canary Home refuses an unsigned stable head and one signed by
            // another key while install.sh pins the trusted signer.
            let stable = channel_candidate(candidates.path(), &binary, "0.8.0", 7, "stable");
            let other = channel_candidate(candidates.path(), &binary, "0.8.0", 8, "stable");
            let mut unsigned: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&stable[2]).unwrap()).unwrap();
            unsigned.as_object_mut().unwrap().remove("signature");
            for (case, head, release, expected) in [
                (
                    "unsigned",
                    serde_json::to_vec(&unsigned).unwrap(),
                    std::fs::read(&stable[3]).unwrap(),
                    "Missing signature in envelope",
                ),
                (
                    "wrong signer",
                    std::fs::read(&other[2]).unwrap(),
                    std::fs::read(&other[3]).unwrap(),
                    "Signer key mismatch",
                ),
            ] {
                let directory = candidates.path().join(case);
                std::fs::create_dir_all(&directory).unwrap();
                let refused = [
                    "runtime",
                    "sources.json",
                    "release-head.json",
                    "release.json",
                ]
                .map(|name| directory.join(name));
                std::fs::copy(&stable[0], &refused[0]).unwrap();
                std::fs::copy(&stable[1], &refused[1]).unwrap();
                std::fs::write(&refused[2], head).unwrap();
                std::fs::write(&refused[3], release).unwrap();
                let before = files(&data, false);
                for check in [true, false] {
                    let paths = refused.each_ref().map(PathBuf::as_path);
                    let error = install_release(&data, &binary, paths, check).unwrap_err();
                    assert!(format!("{error:#}").contains(expected), "{case}: {error:#}");
                    assert_eq!(files(&data, false), before, "{case}");
                }
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.8.0-alpha.16"));
            }
            install(&data, &binary, &stable).unwrap();
            let sources = load_trusted_sources(&data).unwrap();
            let source = sources.default_source().unwrap();
            assert_eq!(
                (source.channel.as_str(), source.installed_version.as_str()),
                ("stable", "0.8.0")
            );
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.8.0"));

            let (fixture, data, binary) = empty();
            let stable = channel_candidate(candidates.path(), &binary, "0.8.0", 7, "stable");
            install(&data, &binary, &stable).unwrap();
            let canary =
                channel_candidate(candidates.path(), &binary, "0.8.1-alpha.1", 7, "canary");
            let before = files(fixture.path(), false);
            for check in [true, false] {
                let paths = canary.each_ref().map(PathBuf::as_path);
                let error = install_release(&data, &binary, paths, check).unwrap_err();
                assert!(
                    error.to_string().contains("differs from trusted source")
                        && error.to_string().contains(
                            "run: elastos source switch-channel --name 'default' 'canary', then try again"
                        ),
                    "{error:#}"
                );
                assert_eq!(files(fixture.path(), false), before);
            }
        }

        #[tokio::test]
        async fn installer_moves_a_home_off_a_non_public_channel_to_canary_or_stable() {
            let candidates = tempfile::tempdir().unwrap();
            for (version, target) in [("0.8.1-alpha.1", "canary"), ("0.8.1", "stable")] {
                let (_fixture, data, binary) = empty();
                let jetson =
                    channel_candidate(candidates.path(), &binary, "0.8.0", 7, "jetson-test");
                install(&data, &binary, &jetson).unwrap();
                let release = channel_candidate(candidates.path(), &binary, version, 7, target);
                install(&data, &binary, &release).unwrap();
                let sources = load_trusted_sources(&data).unwrap();
                let source = sources.default_source().unwrap();
                assert_eq!(
                    (source.channel.as_str(), source.installed_version.as_str()),
                    (target, version)
                );
                assert_eq!(std::fs::read(&binary).unwrap(), runtime(version));
            }
            // Between two non-public channels the subscription stays exact.
            let (fixture, data, binary) = empty();
            let jetson = channel_candidate(candidates.path(), &binary, "0.8.0", 7, "jetson-test");
            install(&data, &binary, &jetson).unwrap();
            let other = channel_candidate(candidates.path(), &binary, "0.8.1", 7, "nightly");
            let before = files(fixture.path(), false);
            let paths = other.each_ref().map(PathBuf::as_path);
            let error = install_release(&data, &binary, paths, true).unwrap_err();
            assert!(
                error.to_string().contains("differs from trusted source"),
                "{error:#}"
            );
            assert_eq!(files(fixture.path(), false), before);
        }

        /// What the installer cannot protect after it replaced Runtime stops it
        /// before. The release that is installed stays whole and still starts.
        #[test]
        fn installer_changes_nothing_when_a_file_cannot_be_protected() {
            let candidates = tempfile::tempdir().unwrap();
            let (_fixture, data, binary) = empty();
            let first = candidate(candidates.path(), &binary, "0.8.0", 7);
            install(&data, &binary, &first).unwrap();
            let owner = "person:local:owner";
            crate::auth::store_test_principal_root_protection(&data, owner);
            let root = crate::auth::principal_localhost_root(owner);
            let documents = elastos_common::localhost::rooted_localhost_fs_path(&data, &root)
                .unwrap()
                .join("Documents");
            std::fs::create_dir_all(&documents).unwrap();
            let large = documents.join("film.mov");
            let file = std::fs::File::create(&large).unwrap();
            file.set_len(17 << 20).unwrap();
            let next = candidate(candidates.path(), &binary, "0.8.1", 7);
            let paths = next.each_ref().map(PathBuf::as_path);
            for check in [true, false] {
                let error = install_release(&data, &binary, paths, check).unwrap_err();
                let error = format!("{error:#}");
                assert!(
                    error.starts_with("this installation was not changed"),
                    "{error}"
                );
                assert!(
                    error.contains("Documents/film.mov is not encrypted"),
                    "{error}"
                );
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.8.0"));
            }
            std::fs::remove_file(&large).unwrap();
            install(&data, &binary, &next).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.8.1"));
        }

        /// A power cut left half of an approved update, and an older Home does
        /// not start with it. The installer is the way out, so it goes on.
        #[tokio::test]
        async fn installer_goes_on_beside_a_cut_update_request() {
            use std::os::unix::fs::PermissionsExt;
            for cut in ["", "{\"id\":\"aaaa", "\0\0\0\0"] {
                let (_fixture, data, binary) = migrated().await;
                let request = data.join("update-controller/request.json");
                std::fs::create_dir_all(request.parent().unwrap()).unwrap();
                std::fs::write(&request, cut).unwrap();
                let private = std::fs::Permissions::from_mode(0o600);
                std::fs::set_permissions(&request, private).unwrap();
                let candidates = tempfile::tempdir().unwrap();
                let newer = candidate(candidates.path(), &binary, "0.7.2", 7);
                let paths = newer.each_ref().map(PathBuf::as_path);
                // Beside a running Home it is still that Home's.
                let running =
                    crate::host_lock::acquire_host_process_lock(&data, "gateway", "test").unwrap();
                install_release(&data, &binary, paths, true).unwrap_err();
                assert!(request.exists());
                drop(running);
                install(&data, &binary, &newer).unwrap();
                assert!(!request.exists());
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.2"));
            }
        }

        #[tokio::test]
        async fn installer_is_refused_while_a_home_update_is_pending() {
            for pending in ["restart journal", "queued request"] {
                let (fixture, data, binary) = migrated().await;
                if pending == "restart journal" {
                    use sha2::Digest;
                    let transaction = InstallTransaction::acquire(&data, &binary).unwrap();
                    transaction
                        .prepare(
                            &[
                                ReleaseFile::RuntimeBinary,
                                ReleaseFile::Components,
                                ReleaseFile::Sources,
                                ReleaseFile::ReleaseHead,
                                ReleaseFile::ReleaseManifest,
                            ]
                            .map(|id| (id, b"candidate".as_slice())),
                        )
                        .unwrap();
                    transaction
                        .prepare_restart(RestartPlan {
                            request_id: "a".repeat(32),
                            controller_sha256: "b".repeat(64),
                            launch_plan_sha256: "c".repeat(64),
                            support_sha256: "d".repeat(64),
                            previous_version: "0.7.1".into(),
                            candidate_version: "0.7.2".into(),
                            previous_binary_sha256: hex::encode(sha2::Sha256::digest(
                                std::fs::read(&binary).unwrap(),
                            )),
                            support_paths: Default::default(),
                        })
                        .unwrap();
                } else {
                    std::fs::create_dir_all(data.join("update-controller")).unwrap();
                    std::fs::write(data.join("update-controller/request.json"), b"{}").unwrap();
                }
                let candidates = tempfile::tempdir().unwrap();
                let newer = candidate(candidates.path(), &binary, "0.7.2", 7);
                let before = files(fixture.path(), false);
                for check in [true, false] {
                    let paths = newer.each_ref().map(PathBuf::as_path);
                    let error = install_release(&data, &binary, paths, check).unwrap_err();
                    assert!(
                        error
                            .to_string()
                            .contains("Home update is still in progress"),
                        "{pending}: {error:#}"
                    );
                    assert_eq!(files(fixture.path(), false), before, "{pending}");
                }
            }
        }

        /// The installer takes a Home that ran 2.1, with and without a record of the
        /// release, and leaves the payments that 2.1 wrote down as they are.
        #[tokio::test]
        async fn installer_takes_a_home_that_ran_2_1_and_keeps_its_payments() {
            for recorded in [true, false] {
                let (fixture, data, binary) = empty();
                let candidates = tempfile::tempdir().unwrap();
                if recorded {
                    let first = candidate(candidates.path(), &binary, "2.1.0", 7);
                    install(&data, &binary, &first).unwrap();
                }
                let payments = data.join(
                    "Users/0123456789abcdef01234567/.AppData/ElastOS/Runtime/transaction-effects-v2.json",
                );
                std::fs::create_dir_all(payments.parent().unwrap()).unwrap();
                std::fs::write(&payments, "{}").unwrap();
                let next = candidate(candidates.path(), &binary, "3.0.0", 7);
                let before = files(fixture.path(), true);
                let paths = next.each_ref().map(PathBuf::as_path);
                install_release(&data, &binary, paths, true).unwrap();
                assert_eq!(files(fixture.path(), true), before);
                install(&data, &binary, &next).unwrap();
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("3.0.0"));
                assert_eq!(std::fs::read(&payments).unwrap(), b"{}");
            }
        }

        #[tokio::test]
        async fn fresh_install_then_concurrent_writer_is_refused() {
            let (fixture, data, binary) = empty();
            let candidates = tempfile::tempdir().unwrap();
            let first = candidate(candidates.path(), &binary, "0.7.1", 7);
            install(&data, &binary, &first).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.1"));
            assert!(!data.join("components.json").exists());
            let installation = installation_release_head_path(&data);
            assert_eq!(
                std::fs::metadata(installation.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            for (path, source) in [
                (installation, &first[2]),
                (installation_release_manifest_path(&data), &first[3]),
                (data.join("sources.json"), &first[1]),
            ] {
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    std::fs::read(source).unwrap()
                );
                assert_eq!(
                    std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }

            let next = candidate(candidates.path(), &binary, "0.7.2", 7);
            let writer = crate::install_transaction::InstallationGuard::acquire(
                &std::fs::canonicalize(binary.parent().unwrap()).unwrap(),
            )
            .unwrap();
            let before = files(fixture.path(), false);
            for check in [true, false] {
                let paths = next.each_ref().map(PathBuf::as_path);
                let error = install_release(&data, &binary, paths, check).unwrap_err();
                assert!(
                    format!("{error:#}").contains("another writer owns the installation lock"),
                    "{error:#}"
                );
                assert_eq!(files(fixture.path(), false), before);
            }
            drop(writer);
            install(&data, &binary, &next).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.2"));
        }

        /// A 0.7.x Home: legacy publisher pair, Runtime pinned to the old key, user data.
        fn legacy() -> (tempfile::TempDir, PathBuf, PathBuf) {
            use elastos_common::localhost::{
                publisher_release_head_path, publisher_release_manifest_path,
            };
            let fixture = tempfile::tempdir().unwrap();
            let data = fixture.path().join("data");
            let binary = fixture.path().join("bin/elastos");
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            crate::test_support::write_from_child(&binary, runtime("0.7.0"), 0o755);
            let legacy = candidate(fixture.path(), &binary, "0.7.0", 7);
            for (path, bytes) in [
                (
                    data.join("sources.json"),
                    std::fs::read(&legacy[1]).unwrap(),
                ),
                (
                    publisher_release_head_path(&data),
                    std::fs::read(&legacy[2]).unwrap(),
                ),
                (
                    publisher_release_manifest_path(&data),
                    std::fs::read(&legacy[3]).unwrap(),
                ),
                (data.join("components.json"), b"{\"note\":\"old\"}".to_vec()),
                (
                    data.join("identity/device.key"),
                    b"device identity".to_vec(),
                ),
                (
                    data.join("auth-state.json"),
                    b"{\"accounts\":[\"alice\"]}".to_vec(),
                ),
                (
                    data.join("Users/alice/notes.txt"),
                    b"user files stay\n".to_vec(),
                ),
            ] {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, bytes).unwrap();
            }
            (fixture, data, binary)
        }

        #[tokio::test]
        async fn legacy_first_hop_retrusts_only_through_installer_and_survives_interruption() {
            let (fixture, data, binary) = legacy();
            let candidates = tempfile::tempdir().unwrap();
            let new_key = candidate(candidates.path(), &binary, "0.7.1", 9);
            let old_install = files(fixture.path(), true);

            // `elastos update` keeps refusing the new key and names install.sh.
            let head = std::fs::read(&new_key[2]).unwrap();
            let head_cid = raw_cid(&head);
            let fetch: FetchFn = Box::new(move |_| {
                let bytes = head.clone();
                Box::pin(async move { Ok(bytes) })
            });
            let error = run_update_for_data_dir(
                &data,
                &fetch,
                None,
                true,
                Some(head_cid),
                "0.7.0",
                true,
                false,
                false,
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(error.contains("Signer key mismatch"), "{error}");
            assert!(error.contains("Run the publisher's install.sh"), "{error}");
            assert_eq!(files(fixture.path(), false), old_install);

            // The installer stops after activating; recovery leaves the old Home working.
            interrupt(&data, &binary, &new_key, true);
            assert_eq!(
                crate::install_transaction::recovery_instruction(&binary).unwrap(),
                "An interrupted installation requires recovery. Run install.sh again before starting Home."
            );
            recover_pending_installation(&data).unwrap();
            assert_eq!(files(fixture.path(), true), old_install);
            let recovered = candidates.path().join("recovered/elastos");
            std::fs::create_dir_all(recovered.parent().unwrap()).unwrap();
            crate::test_support::write_from_child(
                &recovered,
                std::fs::read(&binary).unwrap(),
                0o755,
            );
            let version = std::process::Command::new(&recovered)
                .arg("--version")
                .output()
                .unwrap();
            assert_eq!(version.stdout, b"elastos 0.7.0\n");

            // Rerunning install.sh upgrades, re-trusts and keeps every user file.
            install(&data, &binary, &new_key).unwrap();
            assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.1"));
            let source = load_trusted_sources(&data).unwrap();
            assert_eq!(source.default_source().unwrap().publisher_dids, [did(9)]);
            assert_eq!(
                std::fs::read(installation_release_head_path(&data)).unwrap(),
                std::fs::read(&new_key[2]).unwrap()
            );
            let after = files(fixture.path(), true);
            let changed = old_install
                .keys()
                .chain(after.keys())
                .filter(|path| old_install.get(*path) != after.get(*path))
                .map(|path| path.strip_prefix(fixture.path()).unwrap().to_path_buf())
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(
                changed,
                [
                    "bin/elastos",
                    "data/sources.json",
                    "data/installation/release-head.json",
                    "data/installation/release.json",
                ]
                .into_iter()
                .map(PathBuf::from)
                .collect()
            );
        }

        #[tokio::test]
        async fn legacy_retrust_refuses_old_key_undo_and_accepts_current_key_undo() {
            use sha2::Digest;

            let (fixture, data, binary) = legacy();
            let candidates = tempfile::tempdir().unwrap();
            let components =
                br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;
            std::fs::write(data.join("components.json"), components).unwrap();
            // Bind the same components to both releases so Undo changes only release files.
            let signed_candidate = |version: &str, seed: u8| {
                let paths = candidate(candidates.path(), &binary, version, seed);
                let mut release: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&paths[3]).unwrap()).unwrap();
                release["payload"]["platforms"][detect_release_platform()]["components"] = serde_json::json!({
                    "cid": raw_cid(components), "size": components.len(),
                    "sha256": hex::encode(sha2::Sha256::digest(components))
                });
                release["payload"]["capsule_records"] = serde_json::json!([]);
                release["payload"]["capsule_records_v2"] = serde_json::json!([]);
                let release = envelope(seed, release["payload"].clone(), "elastos.release.v1");
                let mut head = binding_head(&release);
                head["version"] = serde_json::json!(version);
                std::fs::write(&paths[3], &release).unwrap();
                std::fs::write(&paths[2], envelope(seed, head, "elastos.release.head.v1")).unwrap();
                paths
            };
            let new_key = signed_candidate("0.7.1", 9);
            install(&data, &binary, &new_key).unwrap();
            std::fs::write(
                data.join("Users/alice/notes.txt"),
                b"written after update\n",
            )
            .unwrap();
            std::fs::write(data.join("Users/alice/new.txt"), b"new user file\n").unwrap();
            let before = files(fixture.path(), false);

            for seed in [7, 9] {
                let previous = signed_candidate("0.7.0", seed);
                let bytes = previous.each_ref().map(|path| std::fs::read(path).unwrap());
                let head_cid = raw_cid(&bytes[2]);
                let artifacts = BTreeMap::from([
                    (head_cid.clone(), bytes[2].clone()),
                    (raw_cid(&bytes[3]), bytes[3].clone()),
                    (raw_cid(&bytes[0]), bytes[0].clone()),
                    (raw_cid(components), components.to_vec()),
                ]);
                let fetch: FetchFn = Box::new(move |cid| {
                    let bytes = artifacts.get(&cid).expect("unexpected fixture CID").clone();
                    Box::pin(async move { Ok(bytes) })
                });
                // release_cmd maps --rollback-to to this head override and force=true.
                let result = run_update_for_data_dir(
                    &data,
                    &fetch,
                    None,
                    false,
                    Some(head_cid.clone()),
                    "0.7.1",
                    true,
                    true,
                    false,
                )
                .await;
                if seed == 7 {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains("Signer key mismatch"), "{error}");
                    assert!(error.contains(&did(7)), "{error}");
                    assert!(error.contains(&did(9)), "{error}");
                    assert!(
                        error.contains("this installation was not changed"),
                        "{error}"
                    );
                    assert_eq!(files(fixture.path(), false), before);
                } else {
                    result.unwrap();
                    assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.0"));
                    let sources = load_trusted_sources(&data).unwrap();
                    let source = sources.default_source().unwrap();
                    assert_eq!(source.installed_version, "0.7.0");
                    assert_eq!(source.publisher_dids, [did(9)]);
                    assert_eq!(source.head_cid, head_cid);
                    assert_eq!(
                        std::fs::read(installation_release_head_path(&data)).unwrap(),
                        bytes[2]
                    );
                    assert_eq!(
                        std::fs::read(installation_release_manifest_path(&data)).unwrap(),
                        bytes[3]
                    );
                    for (path, contents) in &before {
                        if path.starts_with(data.join("Users"))
                            || path.starts_with(data.join("identity"))
                            || path == &data.join("auth-state.json")
                        {
                            assert_eq!(files(fixture.path(), false).get(path), Some(contents));
                        }
                    }
                    assert!(!InstallTransaction::has_pending_recovery(&binary));
                }
            }
        }

        #[test]
        fn interrupted_fresh_install_blocks_home_and_installer_rerun_completes() {
            for activated in [false, true] {
                let (_fixture, data, binary) = empty();
                let candidates = tempfile::tempdir().unwrap();
                let first = candidate(candidates.path(), &binary, "0.7.1", 7);
                interrupt(&data, &binary, &first, activated);
                let error = crate::install_transaction::authorize_host_start(&data, &binary)
                    .unwrap_err()
                    .to_string();
                assert!(error.contains("Run install.sh again"), "{error}");
                install(&data, &binary, &first).unwrap();
                assert_eq!(std::fs::read(&binary).unwrap(), runtime("0.7.1"));
                assert!(!InstallTransaction::has_pending_recovery(&binary));
                crate::install_transaction::authorize_host_start(&data, &binary).unwrap();
            }
        }

        #[test]
        fn existing_runtime_without_a_release_record_is_refused() {
            for record in [
                None,
                Some(b"not json".as_slice()),
                Some(br#"{"schema":"elastos.trusted-sources/v1","sources":[{"name":"default"}]}"#),
            ] {
                let (fixture, data, binary) = empty();
                std::fs::write(&binary, runtime("0.7.2")).unwrap();
                if let Some(record) = record {
                    std::fs::write(data.join("sources.json"), record).unwrap();
                }
                let candidates = tempfile::tempdir().unwrap();
                let older = candidate(candidates.path(), &binary, "0.7.1", 7);
                let before = files(fixture.path(), true);
                for check in [true, false] {
                    let paths = older.each_ref().map(PathBuf::as_path);
                    let error = install_release(&data, &binary, paths, check).unwrap_err();
                    assert!(error.to_string().contains("release record"), "{error:#}");
                    assert_eq!(files(fixture.path(), true), before);
                }
            }
        }

        #[test]
        fn tampered_or_foreign_signed_candidates_are_refused_without_changes() {
            let (fixture, data, binary) = empty();
            let candidates = tempfile::tempdir().unwrap();
            install(
                &data,
                &binary,
                &candidate(candidates.path(), &binary, "0.7.1", 7),
            )
            .unwrap();
            for (case, expected) in [
                ("tampered binary", "differs from its signed checksum"),
                ("foreign release signer", "Signer key mismatch"),
                ("foreign head signer", "Signer key mismatch"),
            ] {
                let next = candidate(candidates.path(), &binary, "0.7.2", 7);
                let foreign = candidate(candidates.path(), &binary, "0.7.2", 9);
                match case {
                    "tampered binary" => std::fs::write(&next[0], runtime("0.7.3")).unwrap(),
                    "foreign release signer" => {
                        std::fs::copy(&foreign[3], &next[3]).map(drop).unwrap()
                    }
                    _ => std::fs::copy(&foreign[2], &next[2]).map(drop).unwrap(),
                }
                let before = files(fixture.path(), false);
                for check in [true, false] {
                    let paths = next.each_ref().map(PathBuf::as_path);
                    let error = install_release(&data, &binary, paths, check).unwrap_err();
                    assert!(format!("{error:#}").contains(expected), "{case}: {error:#}");
                    assert_eq!(files(fixture.path(), false), before, "{case}");
                }
            }
        }
    }

    const EMPTY_COMPONENTS: &[u8] =
        br#"{"schema":"elastos.components/v1","external":{},"profiles":{},"capsules":{}}"#;

    fn components_pinning_network(config: &[u8]) -> Vec<u8> {
        let parsed: serde_json::Value = serde_json::from_slice(config).unwrap();
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.components/v1", "external": {}, "profiles": {}, "capsules": {},
            "collaboration_network": {
                "head_cid": crate::setup::catalog_head_cid(config).unwrap(),
                "expected_network_id": parsed["expected_network_id"],
                "trusted_profile_signer_dids": parsed["trusted_profile_signer_dids"],
            },
        }))
        .unwrap()
    }

    /// A flat signed publication that `Publication` admits, and the content a
    /// Carrier source serves from it: the publisher imports exactly the
    /// admitted artifacts and the two metadata envelopes, addressed by CID.
    #[cfg(unix)]
    struct PublishedRelease {
        _input: tempfile::TempDir,
        head_cid: String,
        content: std::collections::HashMap<String, Vec<u8>>,
    }

    #[cfg(unix)]
    fn published_release(
        executable: &[u8],
        components: &[u8],
        network: Option<&[u8]>,
    ) -> PublishedRelease {
        published_release_with_version(executable, components, network, "0.7.1")
    }

    #[cfg(unix)]
    fn published_release_with_version(
        executable: &[u8],
        components: &[u8],
        network: Option<&[u8]>,
        version: &str,
    ) -> PublishedRelease {
        use sha2::Digest;
        let input = tempfile::tempdir().unwrap();
        // Publication admission refuses symlinked ancestors such as macOS /var.
        let root = input.path().canonicalize().unwrap();
        let platform = detect_release_platform();
        let installer = b"#!/bin/sh\n# fixture installer\n";
        let mut files = vec![
            (format!("elastos-{platform}"), executable),
            (format!("components-{platform}.json"), components),
            ("install.sh".to_string(), installer.as_slice()),
        ];
        if let Some(network) = network {
            files.push((
                crate::collaboration_release_network::RELEASE_COLLABORATION_NETWORK_FILE
                    .to_string(),
                network,
            ));
        }
        for (name, bytes) in &files {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid": raw_cid(bytes), "sha256": hex::encode(sha2::Sha256::digest(bytes)),
                "size": bytes.len()
            })
        };
        let release = binding_envelope(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": version, "channel": "stable",
                "source": {"commit": "a".repeat(40), "tree": "b".repeat(40)},
                "released_at": 1, "prev_release_cid": null,
                "installer_sha256": hex::encode(sha2::Sha256::digest(installer)),
                "platforms": {(platform): {
                    "binary": descriptor(executable), "components": descriptor(components)
                }}
            }),
            "elastos.release.v1",
        );
        let did =
            crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[7; 32]));
        let mut head = binding_head(&release);
        head["version"] = serde_json::json!(version);
        head["signer_did"] = serde_json::json!(did);
        head["updated_at"] = serde_json::json!(2);
        head["prev_head_cid"] = serde_json::Value::Null;
        let head = binding_envelope(head, "elastos.release.head.v1");
        std::fs::write(root.join("release.json"), &release).unwrap();
        std::fs::write(root.join("release-head.json"), &head).unwrap();
        let publication = crate::release_publication::Publication::open_flat(&root, &did).unwrap();
        let mut content = std::collections::HashMap::from([
            (raw_cid(&head), head.clone()),
            (publication.release_cid().to_string(), release),
        ]);
        for artifact in publication.artifacts() {
            content.insert(
                artifact.cid.clone(),
                publication.read_verified_artifact(&artifact.name).unwrap(),
            );
        }
        PublishedRelease {
            _input: input,
            head_cid: raw_cid(&head),
            content,
        }
    }

    /// Runs a normal update against a source that answers only for content
    /// it published, like a Carrier `content_fetch`. Returns each requested
    /// CID with whether the installed binary was still the previous one.
    #[cfg(unix)]
    async fn update_from_published(
        data: &Path,
        binary: &Path,
        published: &PublishedRelease,
    ) -> (anyhow::Result<()>, Vec<(String, bool)>) {
        let previous_binary = std::fs::read(binary).unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = requests.clone();
        let content = published.content.clone();
        let binary = binary.to_path_buf();
        let fetch: FetchFn = Box::new(move |cid| {
            let before_activation = std::fs::read(&binary).unwrap() == previous_binary;
            observed
                .lock()
                .unwrap()
                .push((cid.clone(), before_activation));
            let served = content
                .get(&cid)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("content {cid} is not published by this source"));
            Box::pin(async move { served })
        });
        let result = run_update_for_data_dir(
            data,
            &fetch,
            None,
            false,
            Some(published.head_cid.clone()),
            "0.7.0",
            true,
            false,
            false,
        )
        .await;
        let requests = requests.lock().unwrap().clone();
        (result, requests)
    }

    #[cfg(unix)]
    fn release_files(data: &Path, binary: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        [
            binary.to_path_buf(),
            data.join("components.json"),
            data.join("sources.json"),
            installation_release_head_path(data),
            installation_release_manifest_path(data),
        ]
        .into_iter()
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect()
    }

    fn startup_config(data: &Path) -> PathBuf {
        data.join(crate::collaboration_startup::COLLABORATION_STARTUP_CONFIG_FILE)
    }

    const NEXT_EXECUTABLE: &[u8] = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";

    #[cfg(unix)]
    #[tokio::test]
    async fn update_fetches_the_pinned_network_before_activation_and_joins_it() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_fixture, data, binary, _source) = default_apply_fixture(EMPTY_COMPONENTS);
        let components = components_pinning_network(&chain[0]);
        let published = published_release(NEXT_EXECUTABLE, &components, Some(&chain[0]));

        let (result, requests) = update_from_published(&data, &binary, &published).await;

        result.unwrap();
        let network_cid = crate::setup::catalog_head_cid(&chain[0]).unwrap();
        assert_eq!(
            requests.iter().find(|(cid, _)| *cid == network_cid),
            Some(&(network_cid, true)),
            "the network is fetched once, before the binary changes: {requests:?}"
        );
        assert_eq!(std::fs::read(startup_config(&data)).unwrap(), chain[0]);
        assert_eq!(std::fs::read(&binary).unwrap(), NEXT_EXECUTABLE);
        assert_eq!(
            std::fs::read(data.join("components.json")).unwrap(),
            components
        );
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn undo_keeps_joined_network_revision_and_data_written_after_update() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(2);
        for previous_pins_network in [false, true] {
            let previous_network = previous_pins_network.then_some(chain[0].as_slice());
            let previous_components = previous_network
                .map(components_pinning_network)
                .unwrap_or_else(|| EMPTY_COMPONENTS.to_vec());
            let (_fixture, data, binary, _source) = default_apply_fixture(&previous_components);
            let previous_binary = std::fs::read(&binary).unwrap();
            let previous = published_release_with_version(
                &previous_binary,
                &previous_components,
                previous_network,
                "0.7.0",
            );
            let components = components_pinning_network(&chain[1]);
            let next = published_release(NEXT_EXECUTABLE, &components, Some(&chain[1]));
            update_from_published(&data, &binary, &next)
                .await
                .0
                .unwrap();
            crate::collaboration_startup::load_and_accept_collaboration_startup_configuration(
                &data,
            )
            .unwrap();
            let accepted_path = data.join("collaboration/config/accepted-profile-head-v1.json");
            let accepted = std::fs::read(&accepted_path).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&accepted).unwrap()["revision"],
                2
            );
            std::fs::write(data.join("owner-data"), b"written after update").unwrap();

            let content = previous.content.clone();
            let fetch: FetchFn = Box::new(move |cid| {
                let served = content.get(&cid).cloned().ok_or_else(|| {
                    anyhow::anyhow!("content {cid} is not published by this source")
                });
                Box::pin(async move { served })
            });
            // release_cmd maps --rollback-to to this head override and force=true.
            run_update_for_data_dir(
                &data,
                &fetch,
                None,
                false,
                Some(previous.head_cid),
                "0.7.1",
                true,
                true,
                false,
            )
            .await
            .unwrap();

            assert_eq!(std::fs::read(&binary).unwrap(), previous_binary);
            assert_eq!(
                std::fs::read(data.join("components.json")).unwrap(),
                previous_components
            );
            assert_eq!(
                load_trusted_sources(&data)
                    .unwrap()
                    .default_source()
                    .unwrap()
                    .installed_version,
                "0.7.0"
            );
            assert_eq!(std::fs::read(startup_config(&data)).unwrap(), chain[1]);
            assert_eq!(std::fs::read(&accepted_path).unwrap(), accepted);
            assert_eq!(
                std::fs::read(data.join("owner-data")).unwrap(),
                b"written after update"
            );
            crate::collaboration_startup::load_and_accept_collaboration_startup_configuration(
                &data,
            )
            .unwrap();
            assert!(!InstallTransaction::has_pending_recovery(&binary));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_of_an_isolated_home_fetches_no_network() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_fixture, data, binary, _source) = default_apply_fixture(EMPTY_COMPONENTS);
        crate::collaboration_release_network::choose_isolated(&data).unwrap();
        let components = components_pinning_network(&chain[0]);
        let published = published_release(NEXT_EXECUTABLE, &components, Some(&chain[0]));

        let (result, requests) = update_from_published(&data, &binary, &published).await;

        result.unwrap();
        assert_eq!(
            requests.len(),
            4,
            "head, release, binary, components: {requests:?}"
        );
        assert!(std::fs::symlink_metadata(startup_config(&data)).is_err());
        assert!(crate::collaboration_release_network::is_isolated(&data));
        assert_eq!(std::fs::read(&binary).unwrap(), NEXT_EXECUTABLE);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_refuses_network_bytes_that_differ_from_the_pin_before_activation() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_other, other_chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_fixture, data, binary, _source) = default_apply_fixture(EMPTY_COMPONENTS);
        let components = components_pinning_network(&chain[0]);
        let mut published = published_release(NEXT_EXECUTABLE, &components, Some(&chain[0]));
        published.content.insert(
            crate::setup::catalog_head_cid(&chain[0]).unwrap(),
            other_chain[0].clone(),
        );
        let original = release_files(&data, &binary);

        let (result, _requests) = update_from_published(&data, &binary, &published).await;

        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("does not match the pinned"), "{error}");
        assert_eq!(release_files(&data, &binary), original);
        assert!(std::fs::symlink_metadata(startup_config(&data)).is_err());
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_restores_release_files_when_the_network_install_fails() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_fixture, data, binary, _source) = default_apply_fixture(EMPTY_COMPONENTS);
        // A directory where the configuration belongs makes the last support
        // step fail after the binary was activated.
        std::fs::create_dir(startup_config(&data)).unwrap();
        let components = components_pinning_network(&chain[0]);
        let published = published_release(NEXT_EXECUTABLE, &components, Some(&chain[0]));
        let original = release_files(&data, &binary);

        let (result, _requests) = update_from_published(&data, &binary, &published).await;

        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("original release files restored"), "{error}");
        assert_eq!(release_files(&data, &binary), original);
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_of_an_unpinned_release_leaves_collaboration_unchanged() {
        let (_fixture, data, binary, _source) = default_apply_fixture(EMPTY_COMPONENTS);
        let published = published_release(NEXT_EXECUTABLE, EMPTY_COMPONENTS, None);

        let (result, requests) = update_from_published(&data, &binary, &published).await;

        result.unwrap();
        assert_eq!(requests.len(), 4, "{requests:?}");
        assert!(std::fs::symlink_metadata(startup_config(&data)).is_err());
        assert!(!crate::collaboration_release_network::is_isolated(&data));
        assert_eq!(std::fs::read(&binary).unwrap(), NEXT_EXECUTABLE);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn offline_update_refuses_a_changed_network_pin() {
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_fixture, data, binary, source) = default_apply_fixture(EMPTY_COMPONENTS);
        let original = release_files(&data, &binary);

        let error = apply_signed_executable_fixture(
            &data,
            &source,
            NEXT_EXECUTABLE,
            &components_pinning_network(&chain[0]),
        )
        .await
        .unwrap_err();

        assert!(
            format!("{error:#}").contains("support change in collaboration_network"),
            "{error:#}"
        );
        assert_eq!(release_files(&data, &binary), original);
        assert!(std::fs::symlink_metadata(startup_config(&data)).is_err());
        assert!(!InstallTransaction::has_pending_recovery(&binary));
    }
}
