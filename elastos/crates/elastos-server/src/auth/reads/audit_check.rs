//! The owner's check of the signed audit record this Home saved.
//!
//! It saves nothing, so it can run beside a running Home. It waits for Home's own
//! lock only when the end mark is missing, because Home may be writing its first one.
//! The verdict is the one Home itself uses at start. The sentences below only
//! say in plain words what that verdict found.

use std::path::Path;

use super::super::*;

const TRIES: usize = 5;
const SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
const STILL_SAVING: &str = "Home is saving new records right now. Run this check again.";

/// The kept part of the record, after every check passed.
pub struct HomeAuditRecord {
    pub first: u64,
    pub last: u64,
    pub last_type: String,
    pub last_at: String,
    /// The signed hash of the last record. It covers every record before it.
    pub check_value: String,
    pub signer: String,
}

/// Check the record saved in `data_dir`.
pub fn check_home_audit(data_dir: &Path) -> anyhow::Result<HomeAuditRecord> {
    anyhow::ensure!(
        cfg!(unix),
        "This computer's system cannot check the audit record."
    );
    let (mark, state) = read_saved(data_dir)?;
    let Some(state) = state else {
        let Some(mark) = mark else {
            anyhow::bail!("This Home has no audit record yet. Home writes the first record when its owner is set up.");
        };
        anyhow::bail!(
            "The audit record is gone. Its signed end mark says that it reached record {}.",
            mark.checkpoint.head_sequence
        );
    };
    if verify_audit_chain(data_dir, &state).is_err() {
        anyhow::bail!(what_is_wrong(&state));
    }
    let (Some(chain), Some(checkpoint)) = (
        state.audit_chain_state.as_ref(),
        audit_chain_checkpoint(&state)?,
    ) else {
        anyhow::bail!("The audit record was removed from this Home's sign-in file.");
    };
    let Some(mark) = mark else {
        anyhow::bail!("The signed end mark of the audit record is missing. Without it, a removed newest record cannot be noticed.");
    };
    if checkpoint.head_sequence < mark.checkpoint.head_sequence {
        anyhow::bail!(
            "The newest records are missing. The record ends at {}, and its signed end mark says {}. An older copy was put back.",
            checkpoint.head_sequence,
            mark.checkpoint.head_sequence
        );
    }
    // Home saves a record before its end mark, so the record may be ahead of the mark.
    let marked = state
        .audit_chain
        .iter()
        .find(|link| link.sequence == mark.checkpoint.head_sequence);
    if chain.activated_at != mark.activated_at
        || validate_checkpoint_progress(&mark.checkpoint, &checkpoint).is_err()
        || marked.is_some_and(|link| link.chain_hash != mark.checkpoint.head_hash)
    {
        anyhow::bail!("The audit record and its signed end mark do not belong together. One of them was replaced.");
    }
    let (Some(first), Some(last), Some(event)) = (
        state.audit_chain.first(),
        state.audit_chain.last(),
        state.audit.last(),
    ) else {
        anyhow::bail!(
            "This Home's audit record is empty. Home writes the first record when its owner is set up."
        );
    };
    Ok(HomeAuditRecord {
        first: first.sequence,
        last: last.sequence,
        last_type: event.event_type.clone(),
        last_at: crate::rfc3339_utc(event.occurred_at),
        check_value: last.chain_hash.clone(),
        signer: last.signer_did.clone(),
    })
}

/// Whether any part of the audit record is there. An end mark without its record
/// counts, so that a caller meets the refusal and does not take it for a new Home.
pub(crate) fn has_saved_state(data_dir: &Path) -> anyhow::Result<bool> {
    for path in [
        auth_state_path(data_dir)?,
        audit_chain_activation_path(data_dir)?,
    ] {
        match path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            found => return Ok(found.map(|_| true)?),
        }
    }
    Ok(false)
}

type Saved = (Option<AuditChainActivationV2>, Option<AuthState>);

/// The end mark is read first. A record read after it is never behind it,
/// also when Home saves a new one in between.
fn read_saved(data_dir: &Path) -> anyhow::Result<Saved> {
    let mut waited = false;
    for _ in 0..TRIES {
        let marked = observe_audit_chain_activation_file_identity(data_dir);
        let mark = match marked {
            Ok(None) => None,
            _ => {
                if !matches!(
                    observe_runtime_device_key_file_identity(data_dir),
                    Ok(Some(_))
                ) {
                    anyhow::bail!("This Home's device key cannot be read, so its audit record cannot be checked.");
                }
                let mark = load_audit_chain_activation_unlocked(data_dir);
                Some(mark.ok().flatten().ok_or_else(|| {
                    anyhow!("The signed end mark of the audit record was changed, or another key signed it.")
                })?)
            }
        };
        match read_auth_state_bytes(data_dir) {
            Ok(None) => return Ok((mark, None)),
            Ok(Some(_)) if mark.is_none() && !waited => {
                waited = true;
                wait_for_home(data_dir)?;
            }
            Ok(Some((bytes, _))) => {
                let state = parse_auth_state(data_dir, &bytes).map_err(|_| {
                    anyhow!("The audit record cannot be read. Its file was changed or damaged.")
                })?;
                return Ok((mark, Some(state)));
            }
            Err(error) if error.is::<AuthStateReadRace>() => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => anyhow::bail!(
                "The audit record cannot be read. Check the owner and type of its file."
            ),
        }
    }
    anyhow::bail!(STILL_SAVING)
}

/// Home holds this lock while it saves a record and then its end mark. A Home that
/// never saved an end mark has no lock file, and there is nothing to wait for.
fn wait_for_home(data_dir: &Path) -> anyhow::Result<()> {
    let path = audit_chain_activation_lock_path(data_dir)?;
    let mut options = OpenOptions::new();
    options.read(true);
    // Neither a link nor a pipe in its place can lead this open away or hold it.
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let lock = options.open(path).and_then(|file| {
        if !file.metadata()?.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        FileLock::exclusive_within(file, SAVE_WAIT)
    });
    match lock {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Ok(lock) => Ok(lock.release()?),
        Err(error) if error.kind() == ErrorKind::WouldBlock => anyhow::bail!(STILL_SAVING),
        Err(_) => anyhow::bail!("The audit record cannot be read. Check the owner of its files."),
    }
}

/// Why the record was refused. The refusal does not depend on this text.
fn what_is_wrong(state: &AuthState) -> String {
    let (events, links) = (&state.audit, &state.audit_chain);
    let start = state.audit_chain_anchor.as_ref().map_or(0, |a| a.sequence);
    let mut expected = start.saturating_add(1);
    for (index, link) in links.iter().enumerate() {
        if link.sequence != expected {
            return format!("Record {expected} is missing or out of order.");
        }
        let Some(event) = events.get(index) else {
            return format!("Record {expected} is missing.");
        };
        if event.event_id != link.event_id {
            return format!("Record {expected} is missing or out of order.");
        }
        let hash = serde_json::to_vec(event).map(|bytes| hex::encode(Sha256::digest(bytes)));
        if !hash.is_ok_and(|hash| link.event_hash == format!("sha256:{hash}")) {
            return format!("Record {expected} was changed.");
        }
        expected = expected.saturating_add(1);
    }
    let last = expected - 1;
    match state.audit_chain_state.as_ref() {
        _ if events.len() > links.len() => "It holds a record that Home did not sign.".into(),
        Some(head) if head.head_sequence > last => format!(
            "The newest records are missing. The record ends at {last}, and its signature covers {}.",
            head.head_sequence
        ),
        _ => "It was changed, or another key signed it.".into(),
    }
}
