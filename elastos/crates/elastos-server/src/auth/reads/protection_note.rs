//! The note of a started protection.

use super::super::*;

/// Stands from before a root gets its protection until its last file has it.
/// Without it a stop in between would leave files that a start must refuse, and
/// a Home with a passphrase could then never be unlocked to protect them.
pub(super) fn path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    Ok(auth_state_path(data_dir)?.with_file_name("principal-root-protection-started"))
}

pub(in crate::auth) fn protection_is_noted(data_dir: &Path) -> anyhow::Result<bool> {
    match path(data_dir)?.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(in crate::auth) fn note_protection_started(data_dir: &Path) -> anyhow::Result<()> {
    atomic_write(&path(data_dir)?, b"")
}

pub(in crate::auth) fn note_protection_finished(data_dir: &Path) -> anyhow::Result<()> {
    let path = path(data_dir)?;
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        removed => removed?,
    }
    sync_parent_directory(&path)
}

impl PrincipalRootProtectionActivationWithPlaintext {
    /// The key of this root could not be made or stored. Then no protection began,
    /// and this run takes its note back: a locked Home would tell its owner that it
    /// was stopped while it protected files. The note stays when it is an earlier
    /// run's, and when the root has its protection or nobody can tell.
    pub(crate) fn did_not_begin(&self, data_dir: &Path, person: &PrincipalRecord) {
        let taken_back = || -> anyhow::Result<()> {
            if self.noted
                && load_principal_root_protection(
                    data_dir,
                    &person.principal_id,
                    &person.localhost_root,
                )?
                .is_none()
            {
                note_protection_finished(data_dir)?;
            }
            Ok(())
        };
        if let Err(error) = taken_back() {
            tracing::warn!("the note of a protection that did not begin stays: {error:#}");
        }
    }
}
