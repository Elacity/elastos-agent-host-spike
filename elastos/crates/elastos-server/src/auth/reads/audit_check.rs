//! The owner's check of the signed audit record this Home saved.
//!
//! It saves nothing, so it can run beside a running Home. It waits for Home's own
//! lock only when the end mark is missing, because Home may be writing its first one.
//! The verdict on the record is the one Home itself uses at start. The end mark is
//! judged more strictly here: when only the mark is missing, a start takes that for
//! a first save that was interrupted and writes a new mark, and this check refuses.

use std::path::Path;

use super::super::*;

#[cfg(unix)]
const SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// Far above a sign-in file with all its kept records.
#[cfg(unix)]
const PART_LIMIT: u64 = 64 * 1024 * 1024;
#[cfg(unix)]
const NOT_READABLE: &str = say!("server.the_audit_record_cannot_be_read_check_the");
const MARK_MISSING: &str = say!("server.the_signed_end_mark_of_the_audit_record_is");
#[cfg(unix)]
const SAVING: &str = say!("server.home_is_saving_new_records_right_now_run_this");
const MARK_CHANGED: &str = say!("server.the_signed_end_mark_of_the_audit_record_was");

/// The kept part of the record, after every check passed.
pub struct HomeAuditRecord {
    pub first: u64,
    pub last: u64,
    pub last_type: String,
    pub last_at: String,
    /// The signed hash of the last record. It covers every record before it.
    pub check_value: String,
    pub signer: String,
    /// The owner's records from before `first`: how many, the first, the last.
    pub owners: Option<(usize, u64, u64)>,
    /// Whether they are the ones that Home saved last.
    pub owners_fit: bool,
    /// When Home last found that they did not, and began a new list.
    pub owners_lost_at: Option<String>,
}

/// Check the record saved in `data_dir`.
pub fn check_home_audit(data_dir: &Path) -> anyhow::Result<HomeAuditRecord> {
    let record = saved_record(data_dir)?
        .ok_or_else(|| anyhow!(say!("server.this_home_has_no_audit_record_yet_home_writes")))?;
    anyhow::ensure!(record.owners_fit, owner_audit::FINDING);
    Ok(record)
}

/// The first sentence of every refusal, for the owner's command and for a start.
pub fn not_intact(why: &anyhow::Error) -> String {
    format!(
        say!("server.this_homes_audit_record_is_not_intact_why"),
        why = why
    )
}

/// What a person reads when Home did not start and its audit record is the reason.
/// Nothing when the record is not the reason: this only names a refusal that the
/// start already gave, and it decides nothing. A start accepts a record whose end
/// mark is missing, so that one is never why Home did not start.
#[cfg(unix)]
pub(crate) fn start_refusal(data_dir: &Path) -> Option<String> {
    let why = saved_record(data_dir).err()?;
    if [MARK_MISSING, SAVING].contains(&why.to_string().as_str()) {
        return None;
    }
    Some(format!(
        "Home did not start. {}\n\
         Home changed nothing in the record. It does not go on from a record like this, because the record would then prove nothing.\n\
         To check it again, run: elastos security verify-audit\n\
         The record is in this Home's sign-in file, ElastOS/System/Auth/auth-state.json.\n\
         To use this Home again, put back a complete backup of its folder. A single file from a backup is not enough. {}",
        not_intact(&why),
        crate::gateway_cmd::A_NEW_HOME
    ))
}

/// The checked record, or nothing when it is in order and has no entry yet.
pub(crate) fn saved_record(data_dir: &Path) -> anyhow::Result<Option<HomeAuditRecord>> {
    let (mark, state) = read_saved(data_dir)?;
    let Some(state) = state else {
        anyhow::ensure!(
            mark.is_none(),
            say!("server.the_audit_record_is_gone_but_its_signed_end")
        );
        return Ok(None);
    };
    if !matches!(
        observe_runtime_device_key_file_identity(data_dir),
        Ok(Some(_))
    ) {
        anyhow::bail!(say!("server.this_homes_device_key_cannot_be_read_so_its"));
    }
    if verify_audit_chain(data_dir, &state).is_err() {
        anyhow::bail!(what_is_wrong(&state));
    }
    let (Some(chain), Some(checkpoint)) = (
        state.audit_chain_state.as_ref(),
        audit_chain_checkpoint(&state)?,
    ) else {
        anyhow::bail!(say!("server.the_audit_record_was_removed_from_this_homes"));
    };
    let Some(mark) = mark else {
        anyhow::bail!(MARK_MISSING);
    };
    anyhow::ensure!(mark_holds(&mark, &chain.signer_did), MARK_CHANGED);
    if checkpoint.head_sequence < mark.checkpoint.head_sequence {
        anyhow::bail!(
            say!("server.the_newest_records_are_missing_the_record"),
            head_sequence = checkpoint.head_sequence,
            head_sequence_2 = mark.checkpoint.head_sequence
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
        anyhow::bail!(say!("server.the_audit_record_and_its_signed_end_mark_do"));
    }
    let (Some(first), Some(last), Some(event)) = (
        state.audit_chain.first(),
        state.audit_chain.last(),
        state.audit.last(),
    ) else {
        return Ok(None);
    };
    Ok(Some(HomeAuditRecord {
        first: first.sequence,
        last: last.sequence,
        last_type: event.event_type.clone(),
        last_at: crate::rfc3339_utc(event.occurred_at),
        check_value: last.chain_hash.clone(),
        signer: last.signer_did.clone(),
        owners: state.owner_audit.as_ref().and_then(|list| list.kept()),
        owners_fit: owner_audit::fits(data_dir, &state),
        owners_lost_at: owner_audit::lost_at(&state).map(crate::rfc3339_utc),
    }))
}

/// The sign-in state as a start of Home would take it, for a question that must
/// write nothing. It refuses in the words of a start. A start also takes a
/// record whose end mark is missing, and writes a new mark. This takes it and
/// leaves the mark missing, so that the owner's check still finds it.
pub(crate) fn state_as_saved(data_dir: &Path) -> anyhow::Result<AuthState> {
    // The end mark first: a record read after it is never behind it.
    let mark = load_audit_chain_activation_unlocked(data_dir)?;
    let mut again = 0..3;
    let state = loop {
        match read_auth_state_bytes(data_dir) {
            // A running Home saved the file meanwhile.
            Err(error) if error.is::<AuthStateReadRace>() && again.next().is_some() => {}
            read => break read?,
        }
    };
    let state = state.map(|(bytes, _)| parse_auth_state(data_dir, &bytes));
    let state = state.transpose()?;
    let there = state.is_some();
    let mut state = state.unwrap_or_default();
    verify_audit_chain(data_dir, &state)?;
    match (state.audit_chain_state.as_ref(), mark) {
        (Some(chain), Some(mark)) => {
            anyhow::ensure!(
                chain.activated_at == mark.activated_at,
                "audit chain state does not match its activation record"
            );
            let checkpoint = audit_chain_checkpoint(&state)?
                .expect("audit chain state must produce a checkpoint");
            validate_checkpoint_progress(&mark.checkpoint, &checkpoint)?;
        }
        (Some(_), None) => {}
        (None, Some(_)) => anyhow::bail!("audit chain state is required after activation"),
        (None, None) => anyhow::ensure!(
            !there || !auth_state_requires_audit_chain(&state),
            "unchained auth state is unsupported; preserve and back up the existing data root, then use a fresh data root; no automatic migration or offline migration script is provided"
        ),
    }
    prune_auth_state(&mut state, now_ts());
    crate::agents::merge_into(data_dir, &mut state);
    Ok(state)
}

/// Whether any part of the audit record is there. An end mark without its record
/// counts, so that a caller meets the refusal and does not take it for a new Home.
pub(crate) fn has_saved_state(data_dir: &Path) -> anyhow::Result<bool> {
    #[cfg(unix)]
    {
        let Some(folder) = open_folder(data_dir)? else {
            return Ok(false);
        };
        let there = |name| open_part(&folder, name).map(|part| part.is_some());
        let found =
            there(AUTH_STATE_FILE).and_then(|yes| Ok(yes || there(AUDIT_CHAIN_REQUIRED_FILE)?));
        found.map_err(|_| anyhow!(NOT_READABLE))
    }
    #[cfg(not(unix))]
    Ok(auth_state_path(data_dir)?.try_exists()?)
}

/// Whether Home has no sign-in folder yet. A link in its place is an error. When the
/// folder of Home itself is away, nobody knows what stood in it: that is no yes.
pub(in crate::auth) fn has_no_folder(data_dir: &Path) -> anyhow::Result<bool> {
    #[cfg(unix)]
    return Ok(data_dir.is_dir() && open_folder(data_dir)?.is_none());
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        Ok(false)
    }
}

/// The end mark, not yet checked, and the sign-in file with the record.
type Saved = (Option<AuditChainActivationV2>, Option<AuthState>);

#[cfg(not(unix))]
fn read_saved(_data_dir: &Path) -> anyhow::Result<Saved> {
    anyhow::bail!(say!("server.this_computers_system_cannot_check_the_audit"))
}

/// Both files are read from one opened folder, so nothing put in their place can
/// lead the check to another record. The end mark is read first. A record read
/// after it is never behind it, also when Home saves a new one in between.
#[cfg(unix)]
fn read_saved(data_dir: &Path) -> anyhow::Result<Saved> {
    let Some(folder) = open_folder(data_dir)? else {
        return Ok((None, None));
    };
    let read = || -> anyhow::Result<_> {
        let mark = read_part(&folder, AUDIT_CHAIN_REQUIRED_FILE)?;
        Ok((mark, read_part(&folder, AUTH_STATE_FILE)?))
    };
    let (mut mark, mut state) = read()?;
    if mark.is_none() && state.is_some() {
        wait_for_home(&folder)?;
        (mark, state) = read()?;
    }
    let mark = mark.map(|bytes| serde_json::from_slice(&bytes));
    let mark = mark.transpose().map_err(|_| anyhow!(MARK_CHANGED))?;
    let state = state.map(|bytes| parse_auth_state(data_dir, &bytes));
    let state = state
        .transpose()
        .map_err(|_| anyhow!(say!("server.the_audit_record_cannot_be_read_its_file_was")))?;
    Ok((mark, state))
}

/// The sign-in folder, or nothing when Home has none yet. No part of its path
/// inside the data folder may be a link.
#[cfg(unix)]
fn open_folder(data_dir: &Path) -> anyhow::Result<Option<File>> {
    match crate::audit_record::open(data_dir, AUTH_STATE_ROOT) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        folder => folder.map(Some).map_err(|_| anyhow!(NOT_READABLE)),
    }
}

/// One ordinary file of the opened folder, or nothing when it is not there.
#[cfg(unix)]
fn open_part(folder: &File, name: &str) -> std::io::Result<Option<File>> {
    use nix::fcntl::{openat, OFlag};
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file: File = match openat(folder, name, flags, nix::sys::stat::Mode::empty()) {
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        file => file?.into(),
    };
    if !file.metadata()?.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(Some(file))
}

#[cfg(unix)]
fn read_part(folder: &File, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let read = || -> std::io::Result<Option<Vec<u8>>> {
        let Some(file) = open_part(folder, name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(PART_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > PART_LIMIT {
            return Err(ErrorKind::FileTooLarge.into());
        }
        Ok(Some(bytes))
    };
    read().map_err(|_| anyhow!(NOT_READABLE))
}

/// Home holds this lock while it saves a record and then its end mark. A Home that
/// never saved an end mark has no lock file, and there is nothing to wait for.
#[cfg(unix)]
fn wait_for_home(folder: &File) -> anyhow::Result<()> {
    let name = format!("{AUDIT_CHAIN_REQUIRED_FILE}.lock");
    let Some(file) = open_part(folder, &name).map_err(|_| anyhow!(NOT_READABLE))? else {
        return Ok(());
    };
    match FileLock::exclusive_within(file, SAVE_WAIT) {
        Ok(lock) => Ok(lock.release()?),
        Err(error) if error.kind() == ErrorKind::WouldBlock => {
            anyhow::bail!(SAVING)
        }
        Err(_) => anyhow::bail!(NOT_READABLE),
    }
}

/// The end mark is signed by the key that signed the record, which the record's
/// own check has already compared with this Home's device key.
fn mark_holds(mark: &AuditChainActivationV2, signer: &str) -> bool {
    mark.schema == AUDIT_CHAIN_ACTIVATION_SCHEMA
        && mark.signer_did == signer
        && audit_chain_activation_payload(mark.activated_at, &mark.checkpoint).is_ok_and(|bytes| {
            crate::crypto::verify_domain_separated_signature(
                signer,
                AUDIT_CHAIN_ACTIVATION_DOMAIN,
                &bytes,
                &mark.signature,
            )
            .is_ok()
        })
}

#[cfg(all(test, unix))]
#[path = "audit_check_tests.rs"]
mod tests;

/// Why the record was refused. The refusal does not depend on this text.
fn what_is_wrong(state: &AuthState) -> String {
    let (events, links) = (&state.audit, &state.audit_chain);
    let start = state.audit_chain_anchor.as_ref().map_or(0, |a| a.sequence);
    let mut expected = start.saturating_add(1);
    for (index, link) in links.iter().enumerate() {
        if link.sequence != expected {
            return format!(
                say!("server.record_expected_is_missing_or_out_of_order"),
                expected = expected
            );
        }
        let Some(event) = events.get(index) else {
            return format!(
                say!("server.record_expected_is_missing"),
                expected = expected
            );
        };
        if event.event_id != link.event_id {
            return format!(
                say!("server.record_expected_is_missing_or_out_of_order"),
                expected = expected
            );
        }
        let hash = serde_json::to_vec(event).map(|bytes| hex::encode(Sha256::digest(bytes)));
        if !hash.is_ok_and(|hash| link.event_hash == format!("sha256:{hash}")) {
            return format!(
                say!("server.record_expected_was_changed"),
                expected = expected
            );
        }
        expected = expected.saturating_add(1);
    }
    let last = expected - 1;
    match state.audit_chain_state.as_ref() {
        _ if events.len() > links.len() => {
            say!("server.it_holds_a_record_that_home_did_not_sign").into()
        }
        Some(head) if head.head_sequence > last => format!(
            say!("server.the_newest_records_are_missing_the_record_2"),
            last = last,
            head_sequence = head.head_sequence
        ),
        _ => say!("server.it_was_changed_or_another_key_signed_it").into(),
    }
}
