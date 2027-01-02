//! An update tries the new program before it changes anything: a copy beside the
//! installed one says its version, and goes away again.
#[cfg(unix)]
use super::installed_binary_version_timeout;
use super::verify_installed_binary_version;
use crate::install_transaction::InstallTransaction;
#[cfg(unix)]
use anyhow::Context as _;
use std::path::Path;

/// Keep the measured limit in diagnostics. The controller can offer another
/// attempt without interpreting output from the program it just ran.
#[derive(Debug)]
pub(crate) struct VersionCheckTimeout(pub(crate) std::time::Duration);

impl std::fmt::Display for VersionCheckTimeout {
    fn fmt(&self, words: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            words,
            "installed binary version check timed out after {} seconds",
            self.0.as_secs()
        )
    }
}

impl std::error::Error for VersionCheckTimeout {}

#[cfg(all(test, unix))]
type Started = tokio::sync::oneshot::Sender<(u32, tokio::process::ChildStdin)>;

#[cfg(all(test, unix))]
tokio::task_local! {
    pub(super) static TEST_START: std::cell::Cell<Option<Started>>;
}

/// The program answered, and not as it should, or this computer cannot load it.
/// Any other failure of a check says nothing about the program.
#[cfg(unix)]
#[derive(Debug)]
pub(super) struct DoesNotRunHere(pub(super) anyhow::Error);

#[cfg(unix)]
impl std::fmt::Display for DoesNotRunHere {
    fn fmt(&self, words: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(words, "{:#}", self.0)
    }
}

#[cfg(unix)]
impl std::error::Error for DoesNotRunHere {}

/// Whether a program that an update tried came to its own end: it said something,
/// or it broke. Every other signal comes from outside.
#[cfg(unix)]
pub(super) fn came_to_an_end(status: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    let broke = [
        libc::SIGABRT,
        libc::SIGBUS,
        libc::SIGFPE,
        libc::SIGILL,
        libc::SIGSEGV,
        libc::SIGSYS,
        libc::SIGTRAP,
    ];
    status.signal().is_none_or(|signal| broke.contains(&signal))
}

/// The copy while an update tries it. Whoever removes what cut updates left passes
/// one that is held.
#[cfg(unix)]
struct Candidate {
    path: tempfile::TempPath,
    _held: crate::host_lock::FileLock,
}

/// How the name of the copy starts with which an update tries the new program.
#[cfg(unix)]
pub(crate) const CANDIDATE_CHECK: &str = ".elastos.candidate-check-";

pub(super) async fn verify_candidate_before_migration(
    transaction: &InstallTransaction,
    bytes: &[u8],
    version: &str,
) -> anyhow::Result<()> {
    let path = write_candidate(transaction.binary_path(), bytes)?;
    start_candidate(&path.path, bytes, version).await
}

/// The owned probe lives beside the installed binary and closes before migration.
#[cfg(unix)]
fn write_candidate(installed: &Path, bytes: &[u8]) -> anyhow::Result<Candidate> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let parent = installed
        .parent()
        .context("installed Runtime parent missing")?;
    crate::install_transaction::require_controller_update_space(
        parent,
        bytes.len() as u64 + 64 * 1024,
    )?;
    let mut probe = tempfile::Builder::new()
        .prefix(CANDIDATE_CHECK)
        .tempfile_in(parent)?;
    probe
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    probe.write_all(bytes)?;
    probe.as_file().sync_all()?;
    // Linux requires the writer descriptor to close before executing these bytes.
    let path = probe.into_temp_path();
    let held = crate::host_lock::FileLock::exclusive(std::fs::File::open(&path)?)?;
    Ok(Candidate { path, _held: held })
}

/// Whether an update tries this copy just now.
#[cfg(unix)]
pub(crate) fn is_tried_now(path: &Path) -> bool {
    std::fs::File::open(path)
        .is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

#[cfg(unix)]
async fn start_candidate(path: &Path, bytes: &[u8], version: &str) -> anyhow::Result<()> {
    tell!("cli.version_check_in_progress");
    verify_installed_binary_version(
        path,
        &format!(
            "sha256:{}",
            hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes))
        ),
        version,
        installed_binary_version_timeout(),
    )
    .await
    .map_err(|error| {
        if error.is::<VersionCheckTimeout>() {
            error.context(say!("cli.version_check_timed_out"))
        } else {
            error
        }
    })
}

/// Only the program that uses the system's C library can fail to start here
/// although it is the right one for this platform: the system can be older
/// than the program needs. The update then goes on with the static program, and
/// this Home stays with that. So a check that did not come to an answer ends the
/// update instead.
pub(super) async fn update_program_starts(
    platform: &serde_json::Value,
    program: &serde_json::Value,
    installed: &Path,
    bytes: &[u8],
    version: &str,
) -> anyhow::Result<bool> {
    if !crate::release_program::is_glibc(platform, program) {
        return Ok(true);
    }
    let path = write_candidate(installed, bytes)?;
    if let Err(error) = start_candidate(&path.path, bytes, version).await {
        if error.is::<VersionCheckTimeout>() {
            return Err(error);
        }
        #[cfg(unix)]
        if !error.is::<DoesNotRunHere>() {
            return Err(error.context(say!("cli.home_could_not_try_the_new_program")));
        }
        tracing::warn!("the program for this system's C library does not start: {error:#}");
        tell!("cli.the_program_that_can_load_connection_modules");
        tell!("cli.going_on_with_the_one_that_runs_on_every");
        return Ok(false);
    }
    Ok(true)
}

#[cfg(windows)]
struct Candidate {
    path: tempfile::TempPath,
}

#[cfg(windows)]
fn write_candidate(_installed: &Path, _bytes: &[u8]) -> anyhow::Result<Candidate> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "update candidate executable custody is unsupported on Windows",
    )
    .into())
}

#[cfg(windows)]
async fn start_candidate(path: &Path, _bytes: &[u8], version: &str) -> anyhow::Result<()> {
    verify_installed_binary_version(path, version).await
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::{
        INSTALLED_BINARY_VERSION_TIMEOUT, TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE,
    };
    use super::*;
    use std::time::Duration;

    // Only the test owns the write end. The program cannot report a version
    // until the test clock reaches the chosen time and we close the pipe.
    async fn version_after(limit: Duration, answer: Option<Duration>) {
        let home = tempfile::tempdir().unwrap();
        let bytes = b"#!/bin/sh\nread -r start\nprintf 'elastos 0.7.1\\n'\n";
        let probe = write_candidate(&home.path().join("elastos"), bytes).unwrap();
        let (tx, started) = tokio::sync::oneshot::channel();
        let run = start_candidate(&probe.path, bytes, "0.7.1");
        let run = TEST_INSTALLED_BINARY_VERSION_TIMEOUT_OVERRIDE.scope(limit, run);
        let run = TEST_START.scope(Some(tx).into(), run);
        tokio::pin!(run);
        let (pid, input) = tokio::select! {
            result = &mut run => panic!("probe ended before start: {result:?}"),
            ready = started => ready.unwrap(),
        };
        let start = tokio::time::Instant::now();
        let before = answer.unwrap_or(limit - Duration::from_millis(1));
        tokio::time::advance(before).await;
        assert!(futures_lite::future::poll_once(&mut run).await.is_none());
        if answer.is_some() {
            // Real pipe readiness now drives the test, without automatically
            // advancing the clock to the deadline while the shell runs.
            tokio::time::resume();
            drop(input);
            run.await.unwrap();
        } else {
            tokio::time::advance(Duration::from_millis(1)).await;
            let error = run.await.unwrap_err();
            assert_eq!(start.elapsed(), limit);
            assert!(error.is::<VersionCheckTimeout>(), "{error:#}");
            assert_eq!(error.to_string(), say!("cli.version_check_timed_out"));
            drop(input);
        }
        let gone = elastos_common::process_identity::observe_exit(pid).unwrap_err();
        assert_eq!(gone.raw_os_error(), Some(libc::ECHILD));
    }

    #[tokio::test(start_paused = true)]
    async fn first_start_accepts_a_version_after_eight_seconds() {
        version_after(
            INSTALLED_BINARY_VERSION_TIMEOUT,
            Some(Duration::from_secs(8)),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_version_probe_is_killed_and_reaped() {
        version_after(Duration::from_secs(5), None).await;
        version_after(INSTALLED_BINARY_VERSION_TIMEOUT, None).await;
    }

    /// A program that breaks does not run here. One that was stopped, as when the
    /// computer shuts down, was not tried to the end.
    #[test]
    fn only_its_own_end_says_something_about_a_program() {
        use std::os::unix::process::ExitStatusExt;
        let ended = |status| came_to_an_end(std::process::ExitStatus::from_raw(status));
        assert!(ended(0) && ended(1 << 8));
        for broke in [libc::SIGABRT, libc::SIGILL, libc::SIGSEGV, libc::SIGSYS] {
            assert!(ended(broke), "{broke}");
        }
        for from_outside in [libc::SIGKILL, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            assert!(!ended(from_outside), "{from_outside}");
        }
    }

    /// Somebody else removes what a cut update left while this one tries its program.
    #[tokio::test]
    async fn a_program_that_an_update_tries_stays_until_it_was_tried() {
        let home = tempfile::tempdir().unwrap();
        let installed = home.path().join("bin/elastos");
        let bin = installed.parent().unwrap();
        std::fs::create_dir(bin).unwrap();
        let bytes = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
        let left = bin.join(format!("{CANDIDATE_CHECK}left"));
        std::fs::write(&left, bytes).unwrap();
        let tried = write_candidate(&installed, bytes).unwrap();
        crate::setup::remove_cut_update(home.path(), &installed);
        assert!(!left.exists());
        start_candidate(&tried.path, bytes, "0.7.1").await.unwrap();
        let path = tried.path.to_path_buf();
        assert!(path.exists());
        drop(tried);
        assert!(!path.exists());
    }
}
