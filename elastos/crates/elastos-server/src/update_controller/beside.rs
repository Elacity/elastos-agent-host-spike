//! What else goes on in this Home while an update runs.
use super::*;

/// A terminal command that changes the installed release waits for an update that
/// System started. That update replaces the same files and holds this Home's
/// updater, without which Home does not start. A request whose updater is gone
/// holds nothing back: the next start of Home retires it.
pub fn refuse_beside_system_update(data_dir: &Path) -> Result<()> {
    anyhow::ensure!(
        !(has_queued_update(data_dir)? && controller_lease_held(&data_dir.join(DIRECTORY))),
        say!("cli.home_is_installing_an_update_that_was_started")
    );
    Ok(())
}

/// The installation writer of a command in a terminal. An update from System keeps
/// its Home and its updater until it ends, so the command does not start beside it.
/// Asked with the lock in hand: System takes the same lock before it downloads.
pub(crate) fn terminal_writer(data_dir: &Path, binary: &Path) -> Result<InstallTransaction> {
    let writer = InstallTransaction::acquire(data_dir, binary);
    refuse_beside_system_update(data_dir)?;
    writer
}

/// Another program on Home's port is no failed start of this Home, so every start
/// looks at the port before it counts or starts anything.
pub(super) fn refuse_taken_home_port(data_dir: &Path) -> Result<()> {
    let port = BROWSER_HOME_PORT;
    // A fixture names the port that stands for Home's. Without one any free port does.
    #[cfg(test)]
    let port = fs::read_to_string(data_dir.join("home-port"))
        .map_or(0, |named| named.trim().parse().unwrap_or(port));
    refuse_browser_home_port_in_use(data_dir, port)
}

/// In progress only: a journal beside the installed binary, or an active request with the lease
/// held. A damaged or copied receipt is not one, and this read does not hash the controller binary.
pub fn update_can_roll_back(data_dir: &Path) -> bool {
    let dir = data_dir.join(DIRECTORY);
    let journal =
        rollback_binary(data_dir).is_some_and(|bin| InstallTransaction::has_pending_recovery(&bin));
    journal
        || (fs::symlink_metadata(dir.join(ACTIVE_REQUEST)).is_ok() && controller_lease_held(&dir))
}

#[cfg(unix)]
fn controller_lease_held(directory: &Path) -> bool {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(directory.join("controller.lock"))
        .is_ok_and(|file| FileLock::try_exclusive(file).is_err())
}

#[cfg(not(unix))]
fn controller_lease_held(_: &Path) -> bool {
    false
}

/// A cut can leave an update that no updater takes up again. The start of Home does
/// it, and goes on with the program that is installed then.
#[cfg(unix)]
pub(super) fn finish_cut_update(data: &Path, binary: &Path) -> Result<()> {
    use crate::first_update::Finish;
    if !InstallTransaction::has_pending_recovery(binary) {
        return Ok(());
    }
    // From this version on, System's updater takes up its own request again.
    if InstallTransaction::system_goes_on(data, binary)? {
        return Ok(());
    }
    let finished = crate::first_update::finish_cut_update(data, binary)
        .map_err(|error| crate::install_transaction::explain_recovery(binary, error))?;
    // Not every system runs the entry of a sign-in.
    if matches!(finished, Finish::Done { .. }) {
        crate::first_update::put_away_if_over(data, binary);
    }
    if finished
        == (Finish::Done {
            other_program: true,
        })
    {
        eprintln!(say!("cli.the_update_was_cut_off_the_version_before"));
        let mut installed = std::process::Command::new(binary);
        installed.args(std::env::args_os().skip(1));
        // It returns only when that program cannot start.
        let error =
            crate::install_transaction::retry_text_file_busy(|| Err::<(), _>(installed.exec()));
        return Err(error.unwrap_err().into());
    }
    Ok(())
}

/// Whether System's updater is at work in this Home, or a Home that it opened.
#[cfg(unix)]
pub(crate) fn updater_runs(data_dir: &Path) -> bool {
    controller_lease_held(&data_dir.join(DIRECTORY))
}
