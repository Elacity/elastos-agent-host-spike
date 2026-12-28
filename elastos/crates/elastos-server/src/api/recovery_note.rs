//! What Home knows about a person's Recovery Kit beside the protection record.
//!
//! An import brings the account back first and its Wallet accounts last. The note
//! stands from before the account is back until every Wallet account of the kit is
//! here, so a stop in between is told truthfully. After that it names the
//! accounts that this kit holds. It also names what the last saved kit had to go
//! without. It keeps no address: an account stands there as a digest that only the
//! same person's same account gives.
//!
//! A note that cannot be read counts as none. Then Home asks for a new kit.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SCHEMA: &str = "elastos.recovery.kit-note/v1";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct KitNote {
    schema: String,
    /// Wallet accounts of an imported kit that are not here yet.
    waiting: BTreeSet<String>,
    /// Wallet accounts that came from the last imported kit.
    held: BTreeSet<String>,
    /// Parts that the last saved kit does not have.
    left_out: Vec<String>,
}

impl KitNote {
    pub(super) fn waits_for_wallet(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(super) fn lacks_a_part(&self) -> bool {
        !self.left_out.is_empty()
    }

    #[cfg(unix)]
    pub(super) fn holds(&self, principal_id: &str, account_id: &str) -> bool {
        self.held.contains(&digest(&[principal_id, account_id]))
    }
}

fn digest(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    hex::encode(digest.finalize())
}

fn path(data_dir: &Path, principal_id: &str) -> anyhow::Result<PathBuf> {
    let name = format!("recovery-kit-note-{}.json", &digest(&[principal_id])[..32]);
    Ok(crate::auth::auth_state_path(data_dir)?.with_file_name(name))
}

pub(super) fn read(data_dir: &Path, principal_id: &str) -> KitNote {
    let read = || -> anyhow::Result<KitNote> {
        match std::fs::read(path(data_dir, principal_id)?) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(KitNote::default()),
            bytes => Ok(serde_json::from_slice(&bytes?)?),
        }
    };
    read().unwrap_or_else(|error| {
        tracing::warn!("Home cannot read its note about a Recovery Kit: {error:#}");
        KitNote::default()
    })
}

fn change(
    data_dir: &Path,
    principal_id: &str,
    change: impl FnOnce(&mut KitNote),
) -> anyhow::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER
        .lock()
        .map_err(|_| anyhow::anyhow!("the Recovery Kit note is locked"))?;
    let before = read(data_dir, principal_id);
    let mut note = before.clone();
    change(&mut note);
    if note == before {
        return Ok(());
    }
    note.schema = SCHEMA.to_string();
    crate::auth_state_files::write_secret_json_atomic(&path(data_dir, principal_id)?, &note)
}

fn digests<'a>(
    principal_id: &str,
    accounts: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    accounts
        .into_iter()
        .map(|account| digest(&[principal_id, account]))
        .collect()
}

/// Before the account comes back. The answer says whether this call began the
/// waiting, for [`import_refused`].
pub(super) fn import_begins(
    data_dir: &Path,
    principal_id: &str,
    accounts: &BTreeSet<String>,
) -> anyhow::Result<bool> {
    let mut began = false;
    change(data_dir, principal_id, |note| {
        began = !note.waits_for_wallet();
        note.waiting
            .extend(digests(principal_id, accounts.iter().map(String::as_str)));
    })?;
    Ok(began)
}

/// The import changed nothing, so nothing waits because of it.
pub(super) fn import_refused(data_dir: &Path, principal_id: &str) {
    tell(change(data_dir, principal_id, |note| note.waiting.clear()));
}

/// Every Wallet account of the kit is here. `left_out` names what the kit itself
/// was saved without.
pub(super) fn wallet_came_back(
    data_dir: &Path,
    principal_id: &str,
    accounts: &BTreeSet<String>,
    left_out: &[&str],
) {
    tell(change(data_dir, principal_id, |note| {
        note.held = digests(principal_id, accounts.iter().map(String::as_str));
        let held = &note.held;
        note.waiting.retain(|account| !held.contains(account));
        note.left_out = left_out.iter().map(|part| part.to_string()).collect();
    }));
}

/// A kit saved now holds every account of this Home itself, except the parts that
/// it was saved without.
pub(super) fn kit_saved(
    data_dir: &Path,
    principal_id: &str,
    left_out: &[&str],
) -> anyhow::Result<()> {
    change(data_dir, principal_id, |note| {
        note.held.clear();
        note.left_out = left_out.iter().map(|part| part.to_string()).collect();
    })
}

/// What the person asked for is done. Home then asks for a kit once too often,
/// and never once too little.
fn tell(noted: anyhow::Result<()>) {
    if let Err(error) = noted {
        tracing::warn!("Home could not write its note about a Recovery Kit: {error:#}");
    }
}
