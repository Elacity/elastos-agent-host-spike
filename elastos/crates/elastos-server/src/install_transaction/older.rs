//! What a power cut left of an update that an updater before 3.0 ran.
//!
//! Those updaters delete a replaced app folder, and at the end the saved copies,
//! in their own places. A cut in the middle leaves half a folder that is neither
//! the old one nor the new one, and they and [`super::support`] refuse it. They
//! also refuse a Home start that was claimed and has no process number, because
//! it could still run. A reboot ends it. On the same boot the gateway can
//! supply the missing process receipt if that exact start has ended.
//! Everything here first proves that what goes is part of a saved, checked copy
//! or that the installed set is whole without it.
use super::*;
use support::{remove, scratch, state, SCRATCH};

/// What is left to do after [`InstallTransaction::settle_after_power_cut`].
#[derive(Debug, PartialEq)]
pub(crate) enum Settled {
    /// No update is pending any more. The installed program can be another one now.
    Finished,
    /// The updater finishes this one when Home starts.
    HomeFinishes,
}

impl InstallTransaction {
    /// Which program is installed: its bytes, by their hash.
    pub(crate) fn installed_program_state(binary: &Path) -> anyhow::Result<Option<String>> {
        Ok(file_state(binary)?.map(|(hash, _, _)| hash))
    }

    /// Whether the updater of System takes this update up again, which it had begun
    /// and did not plan the restart of Home for.
    pub(crate) fn system_goes_on(data_dir: &Path, binary: &Path) -> anyhow::Result<bool> {
        let requested = crate::update_controller::has_active_request(data_dir);
        let journal = read_host_start_journal_at(data_dir, binary)?;
        Ok(journal.is_some_and(|journal| {
            journal.restart.is_none() && matches!(journal.recovery(requested), Recovery::Home)
        }))
    }

    /// `restarted`: the computer has started again since this update began. The
    /// caller holds the host lock and knows that no updater runs.
    pub(crate) fn settle_after_power_cut(&self, restarted: bool) -> anyhow::Result<Settled> {
        let Some(mut journal) = self.read_journal()? else {
            return Ok(Settled::Finished);
        };
        self.finish_deletions(&journal)?;
        let Some(restart) = &mut journal.restart else {
            // Nothing has started. What System asked for stays for the updater,
            // which then says what became of it.
            self.recover()?;
            return Ok(Settled::Finished);
        };
        let unclaimed = match restart.phase {
            RestartPhase::CandidateStartClaimed => RestartPhase::CandidatePending,
            RestartPhase::PreviousStartClaimed => RestartPhase::Restored,
            _ => return Ok(Settled::HomeFinishes),
        };
        if restarted {
            restart.phase = unclaimed;
            restart.clear_claim();
            self.write_journal(&journal)?;
        } else {
            // Keep the claim unless the gateway itself recorded this start.
            // Restore the receipt so the controller still checks the group
            // and cleans up its children before it attempts a rollback.
            use crate::runtime_control::{gateway_runtime_coord_path, read_private_runtime_coords};
            use elastos_common::process_identity::{
                generation_gone, process_identity, same_kernel_birth_format,
            };
            let path = gateway_runtime_coord_path(&self.data_dir);
            if let Some(home) = read_private_runtime_coords(&path) {
                let birth = &home.process_start;
                if home.is_gateway_runtime()
                    && home.generation == restart.generation
                    && home.pid > 0
                    && birth.len() <= 128
                    && process_identity(std::process::id())?
                        .is_some_and(|here| same_kernel_birth_format(&here, birth))
                    && Some(&home.binary_sha256)
                        == Self::installed_program_state(&self.binary)?.as_ref()
                    && generation_gone(home.pid, birth)?
                {
                    self.record_started(&restart.generation, home.pid, home.process_start)?;
                }
            }
        }
        Ok(Settled::HomeFinishes)
    }

    /// Takes to its end what those updaters had begun to delete.
    fn finish_deletions(&self, journal: &Journal) -> anyhow::Result<()> {
        if matches!(journal.phase, Phase::Committing | Phase::Recovering) {
            for (index, entry) in journal.support.iter().enumerate() {
                let live = self.data_dir.join(&entry.path);
                let now = state(&live)?;
                if now.is_none() {
                    // A cut in the lines below left it under the name of a removal.
                    remove(&live)?;
                    continue;
                }
                if now == entry.original || now == entry.candidate {
                    continue;
                }
                for (candidate, whole) in [(false, &entry.original), (true, &entry.candidate)] {
                    let saved = scratch(self, index, candidate);
                    if whole.is_some() && state(&saved)? == *whole && is_part_of(&live, &saved)? {
                        remove(&live)?;
                        sync_directory(live.parent().unwrap())?;
                        break;
                    }
                }
            }
        }
        self.finish_clean_up(journal)
    }

    /// Once the installed set is whole and exact, the saved copies are not needed
    /// any more, so it does not matter how much of them is left.
    fn finish_clean_up(&self, journal: &Journal) -> anyhow::Result<()> {
        let copies = self.data_dir.join(SCRATCH);
        let retired = copies.with_added_extension(&journal.transaction_id);
        if !copies.exists() {
            // A cut in the lines below left these.
            return remove(&retired);
        }
        let restart = journal.restart.as_ref().map(|restart| restart.phase);
        let previous = match (journal.phase, restart) {
            (Phase::Committed, None) | (_, Some(RestartPhase::CandidateReady)) => false,
            (Phase::Recovering, None) | (_, Some(RestartPhase::PreviousReady)) => true,
            _ => return Ok(()),
        };
        if retired.try_exists()? || !self.is_installed(journal, previous)? {
            return Ok(());
        }
        check_private_directory(&copies)?;
        for item in fs::read_dir(&copies)? {
            let path = item?.path();
            let ours = (0..journal.support.len()).any(|index| {
                [false, true].into_iter().any(|candidate| {
                    path == scratch(self, index, candidate)
                        || path == support::delivery(self, index, candidate)
                })
            });
            anyhow::ensure!(ours, "foreign release support scratch");
        }
        fs::rename(&copies, &retired)?;
        sync_directory(&self.data_dir)?;
        remove(&retired)?;
        sync_directory(&self.data_dir)
    }

    fn is_installed(&self, journal: &Journal, previous: bool) -> anyhow::Result<bool> {
        for entry in &journal.entries {
            let (hash, mode) = match previous {
                true => (entry.original_sha256.as_deref(), entry.original_mode),
                false => (Some(entry.staged_sha256.as_str()), Some(entry.staged_mode)),
            };
            if !state_matches(&file_state(&self.destinations[&entry.id])?, hash, mode) {
                return Ok(false);
            }
        }
        for entry in &journal.support {
            let whole = if previous {
                &entry.original
            } else {
                &entry.candidate
            };
            if state(&self.data_dir.join(&entry.path))? != *whole {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Whether everything in `left` stands in `whole` too, with the same bytes. Then
/// deleting `left` loses nothing.
fn is_part_of(left: &Path, whole: &Path) -> anyhow::Result<bool> {
    let (part, all) = (fs::symlink_metadata(left)?, fs::symlink_metadata(whole)?);
    if !part.is_dir() || !all.is_dir() {
        return Ok(state(left)? == state(whole)?);
    }
    for child in fs::read_dir(left)? {
        let child = child?;
        let other = whole.join(child.file_name());
        if fs::symlink_metadata(&other).is_err() || !is_part_of(&child.path(), &other)? {
            return Ok(false);
        }
    }
    Ok(true)
}
