use super::{valid_hash, Journal, Phase, ReleaseFile, RestartPhase, RestartPlan};
use anyhow::bail;
use std::collections::BTreeSet;

pub(super) fn validate_restart_plan(plan: &RestartPlan) -> anyhow::Result<()> {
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

pub(super) fn validate_restart_record(journal: &Journal) -> anyhow::Result<()> {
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
