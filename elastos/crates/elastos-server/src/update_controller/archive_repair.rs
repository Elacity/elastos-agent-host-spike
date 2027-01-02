use super::*;

/// Home-ready wait plus the post-journal lock attempts. The v2 controller
/// keeps the journal until this Home is ready, so a shorter budget gives up
/// before that clear and leaves the providers unregistered.
pub(super) fn signed_archive_repair_budget() -> Duration {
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

/// Repair reads and hashes every installed program without a pause. On a thread
/// that answers requests, all of Home would stand still meanwhile, so it has a
/// thread of its own. A Home that stops drops this future, and the repair then
/// ends where it waits next: for the updater, a lock, a page or a download.
pub(super) async fn repair_signed_archives_beside_home(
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

pub(super) async fn repair_signed_archives_until(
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
        #[cfg(unix)]
        crate::first_update::put_away_if_over(data, binary);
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
pub(super) fn signed_archive_repair_should_wait(error: &anyhow::Error) -> bool {
    error.is::<crate::install_transaction::InstallationLockBusy>()
        || error.is::<SignedArchiveJournalPending>()
        || error.is::<crate::installed_release::PendingRecoveryOwner>()
}

pub(super) fn request_home_restart_after_archive_repair(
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
