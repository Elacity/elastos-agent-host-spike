//! What the owner of this Home let in, on disk: `built-webspaces/<name>/`.
//!
//! The file of a WebSpace and the keys of its members are public things. What
//! members put in is never here: that is in the guest's sealed space and in
//! each member's own Documents.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::key::{self, MemberKey, TakenBack};
use super::sealed::{self, Sealed};

const FOLDER: &str = "built-webspaces";
const SPACE: &str = "space.wasm";
const LET_IN: &str = "let-in.json";
const KEYS: &str = "keys";
const TAKEN_BACK: &str = "taken-back.json";
const NOTE: &str = "note.txt";
const LET_IN_SCHEMA: &str = "elastos.webspace.let-in/v1";
const MAX_KEYS: usize = 256;

/// The owner's yes to one file of one operator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LetIn {
    schema: String,
    pub name: String,
    pub operator: String,
    pub sha256: String,
    pub at: u64,
    /// Where it was found, when it came through Marketplace and not as a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub came: Option<Came>,
}

/// The offer that a WebSpace came with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Came {
    pub bundle_cid: String,
    pub version: String,
    /// Where its maker answered, to ask there what they withdrew.
    pub ticket: String,
}

fn folder(home: &Path, name: &str) -> PathBuf {
    home.join(FOLDER).join(name)
}

/// The file, or `None` when there is none.
fn read(path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "{} is too large", path.display());
    Ok(Some(bytes))
}

fn names_in(folder: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The WebSpaces that have a folder here, let in or not.
pub fn known(home: &Path) -> Result<Vec<String>> {
    let all = home.join(FOLDER);
    let mut names = names_in(&all)?;
    // A computer leaves files of its own in folders.
    names.retain(|name| all.join(name).is_dir());
    Ok(names)
}

/// The owner's yes for this name, or `None` when it is not let in.
pub fn let_in_as(home: &Path, name: &str) -> Result<Option<LetIn>> {
    let Some(bytes) = read(&folder(home, name).join(LET_IN), key::MAX_BYTES)? else {
        return Ok(None);
    };
    let let_in: LetIn = serde_json::from_slice(&bytes)?;
    ensure!(
        let_in.schema == LET_IN_SCHEMA && let_in.name == name,
        "{LET_IN} of {name} is not what Home wrote"
    );
    Ok(Some(let_in))
}

/// Whether a WebSpace that people built has this name here now.
pub fn is_let_in(home: &Path, name: &str) -> Result<bool> {
    let name = name.to_ascii_lowercase();
    // Only a name that has a folder here is ever used as a path.
    Ok(known(home)?.contains(&name) && let_in_as(home, &name)?.is_some())
}

/// Let `sealed` in. A name stays with its operator until the owner ends it.
pub fn let_in(home: &Path, sealed: &Sealed, at: u64) -> Result<LetIn> {
    let_in_from(home, sealed, at, None)
}

pub(super) fn let_in_from(
    home: &Path,
    sealed: &Sealed,
    at: u64,
    came: Option<Came>,
) -> Result<LetIn> {
    let name = &sealed.about.name;
    if let Some(now) = let_in_as(home, name)? {
        ensure!(
            now.operator == sealed.operator,
            say!("server.name_is_here_from_another_operator_end_that"),
            name = name
        );
    }
    let let_in = LetIn {
        schema: LET_IN_SCHEMA.into(),
        name: name.clone(),
        operator: sealed.operator.clone(),
        sha256: sealed.sha256.clone(),
        at,
        came,
    };
    let folder = folder(home, name);
    crate::auth::atomic_write(&folder.join(SPACE), &sealed.wasm)?;
    // The yes comes last: without it the file is only a file.
    crate::auth::atomic_write(&folder.join(LET_IN), &serde_json::to_vec_pretty(&let_in)?)?;
    Ok(let_in)
}

/// The makers whose WebSpaces are here through Marketplace, each with the place
/// where they answered. One damaged file never keeps Home from asking the others,
/// and what is damaged does not open.
pub(crate) fn makers(home: &Path) -> Result<Vec<(String, String)>> {
    let mut makers = Vec::new();
    for name in known(home)? {
        match let_in_as(home, &name) {
            Ok(Some(LetIn { operator, came, .. })) => {
                makers.extend(came.map(|came| (operator, came.ticket)));
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%name, "the owner's yes cannot be read: {error}"),
        }
    }
    Ok(makers)
}

/// Whether its maker withdrew this WebSpace. An error is no answer.
pub(crate) fn is_withdrawn(home: &Path, let_in: &LetIn) -> Result<bool> {
    let Some(came) = &let_in.came else {
        return Ok(false);
    };
    let home = crate::runtime::shared_home_bundle_and_trust_dir(home);
    let withdrawn = crate::bundle_revocation::current_revocations(&home)?;
    Ok(withdrawn.contains_key(&(let_in.operator.clone(), came.bundle_cid.clone())))
}

/// The WebSpace that `let_in` is about, checked again.
pub fn space(home: &Path, let_in: &LetIn) -> Result<Sealed> {
    let path = folder(home, &let_in.name).join(SPACE);
    let wasm = read(&path, sealed::MAX_BYTES)?.context("its file is missing")?;
    let sealed = Sealed::read(wasm)?;
    ensure!(
        sealed.sha256 == let_in.sha256
            && sealed.operator == let_in.operator
            && sealed.about.name == let_in.name,
        "its file is not the one that was let in"
    );
    Ok(sealed)
}

/// Whether there was a yes to take away. The members' keys stay for another time.
pub fn end(home: &Path, name: &str) -> Result<bool> {
    ensure!(
        known(home)?.iter().any(|known| known == name),
        "there is no WebSpace called {name} here"
    );
    let folder = folder(home, name);
    let mut was = false;
    for file in [LET_IN, SPACE] {
        match std::fs::remove_file(folder.join(file)) {
            Ok(()) => was = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(was)
}

/// Take a member's key. It must come from the operator that the owner let in.
pub fn add_key(home: &Path, bytes: &[u8]) -> Result<MemberKey> {
    let key = MemberKey::read(bytes)?;
    let let_in = let_in_as_named(home, &key.space, &key.operator)?;
    let folder = folder(home, &let_in.name).join(KEYS);
    let file = format!("{}.json", key.id);
    let there = names_in(&folder)?;
    ensure!(
        there.len() < MAX_KEYS || there.contains(&file),
        "{} has {MAX_KEYS} keys here already",
        let_in.name
    );
    crate::auth::atomic_write(&folder.join(file), bytes)?;
    Ok(key)
}

/// Take the operator's newest list of keys that are no longer good.
pub fn take_back(home: &Path, bytes: &[u8]) -> Result<TakenBack> {
    let list = TakenBack::read(bytes)?;
    let let_in = let_in_as_named(home, &list.space, &list.operator)?;
    if let Some(now) = taken_back(home, &let_in.name, &let_in.operator)? {
        ensure!(
            list.number > now.number,
            "this list is older than the one that is here (number {})",
            now.number
        );
    }
    let path = folder(home, &let_in.name).join(TAKEN_BACK);
    crate::auth::atomic_write(&path, bytes)?;
    Ok(list)
}

fn let_in_as_named(home: &Path, name: &str, operator: &str) -> Result<LetIn> {
    let let_in = match is_let_in(home, name)? {
        true => let_in_as(home, name)?,
        false => None,
    };
    match let_in {
        Some(let_in) if let_in.operator == operator => Ok(let_in),
        Some(_) => bail!("this is from another operator than the {name} that is let in here"),
        None => bail!("{name} is not let in here"),
    }
}

fn taken_back(home: &Path, name: &str, operator: &str) -> Result<Option<TakenBack>> {
    let Some(bytes) = read(&folder(home, name).join(TAKEN_BACK), key::MAX_BYTES)? else {
        return Ok(None);
    };
    let list = TakenBack::read(&bytes)?;
    Ok((list.space == name && list.operator == operator).then_some(list))
}

/// The keys that are good now. Each file is checked again. When the list of
/// keys that were taken back cannot be read, no key is good.
pub fn keys(home: &Path, let_in: &LetIn, now: u64) -> Result<Vec<MemberKey>> {
    let LetIn { name, operator, .. } = let_in;
    let back = taken_back(home, name, operator)?.unwrap_or_default().ids;
    let folder = folder(home, name).join(KEYS);
    let mut keys = Vec::new();
    for file in names_in(&folder)?.into_iter().take(MAX_KEYS) {
        let Some(bytes) = read(&folder.join(&file), key::MAX_BYTES)? else {
            continue;
        };
        let Ok(key) = MemberKey::read(&bytes) else {
            tracing::warn!(%name, %file, "a member's key is damaged and is not used");
            continue;
        };
        let ours = key.space == *name && key.operator == *operator;
        if ours && key.is_good_at(now) && !back.contains(&key.id) {
            keys.push(key);
        }
    }
    Ok(keys)
}

/// What the running Home last did with this WebSpace, for `show`.
pub fn note(home: &Path, name: &str, text: &str) {
    // A folder that somebody removed stays away.
    if !folder(home, name).is_dir() {
        return;
    }
    if let Err(error) = crate::auth::atomic_write(&folder(home, name).join(NOTE), text.as_bytes()) {
        tracing::warn!(%name, "the note about a WebSpace is not saved: {error}");
    }
}

pub fn last_note(home: &Path, name: &str) -> Option<String> {
    let bytes = read(&folder(home, name).join(NOTE), key::MAX_BYTES).ok()??;
    String::from_utf8(bytes).ok()
}
