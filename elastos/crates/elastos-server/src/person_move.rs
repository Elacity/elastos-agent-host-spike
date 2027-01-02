//! A person takes everything they have on this Home to another Home, or brings
//! it here from one.
//!
//! [`leaving`] is the side that the person leaves, [`arriving`] the side they
//! go to, [`wire`] the few questions between the two Homes, and [`traces`] the
//! search for what still names a person. `docs/MOVE_TO_ANOTHER_HOME.md` tells
//! the steps and the decisions. The routes for System are in
//! `api/gateway_person_move.rs`.
//!
//! The owner of a Home turns this on with `person_move = true` in `config.toml`.
//! Off, no route answers and no other Home gets one. Only one thing goes on
//! then: a person who finished a move stays closed here, so that no message
//! ends in a place that nobody looks at any more.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use anyhow::{ensure, Context as _, Result};
use elastos_person_parcel::{Head, List, ParcelId, Secret};
use rand::RngCore as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::auth;

pub(crate) mod arriving;
pub(crate) mod leaving;
pub(crate) mod traces;
pub(crate) mod wire;

/// At the start of Home: other Homes can ask, and moves to here go on.
pub async fn wire_up(
    data_dir: &Path,
    registry: &std::sync::Arc<elastos_runtime::provider::ProviderRegistry>,
) -> Result<()> {
    wire::let_homes_ask(data_dir, registry).await?;
    arriving::go_on(data_dir, registry);
    Ok(())
}

/// The one switch, in `config.toml`.
pub const SWITCH: &str = "person_move";

const FOLDER: &str = "ElastOS/System/Moves";
const HEAD_DOMAIN: &str = "elastos.person-move.head.v1";
const RECEIPT_DOMAIN: &str = "elastos.person-move.receipt.v1";
const CLEARED_DOMAIN: &str = "elastos.person-move.cleared.v1";

pub(crate) const CLOSED: &str = say!("server.you_finished_your_move_to_another_home_this");

pub(crate) fn enabled(data_dir: &Path) -> bool {
    crate::config_file::read(data_dir)
        .ok()
        .and_then(|config| config.get(SWITCH)?.as_bool())
        .unwrap_or(false)
}

/// Words that a page may show as they are.
#[derive(Debug)]
pub(crate) struct Told(pub(crate) String);

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Told {}

pub(crate) fn told(words: impl Into<String>) -> anyhow::Error {
    Told(words.into()).into()
}

/// The words for a page. What nobody wrote for a person goes to the log.
pub(crate) fn words(error: &anyhow::Error) -> String {
    #[cfg(unix)]
    if error.is::<crate::home_key_custody::HomeLockedError>() {
        return say!("server.this_home_is_locked_unlock_it_and_try_again").into();
    }
    if let Some(changing) = error.downcast_ref::<elastos_person_parcel::Changing>() {
        return format!(
            say!("server.changing_close_the_app_that_uses_it_and_try"),
            changing = changing
        );
    }
    if let Some(same) = error.downcast_ref::<elastos_person_parcel::SameName>() {
        return same.to_string();
    }
    if let Some(full) = error.downcast_ref::<elastos_common::NotEnoughFreeSpace>() {
        return format!(say!("server.there_is_full"), full = full);
    }
    if let Some(told) = error.downcast_ref::<Told>() {
        return told.to_string();
    }
    tracing::warn!("a move did not go on: {error:#}");
    say!("server.something_went_wrong_on_this_home_try_again").into()
}

/// Somebody on this Home: their account and its folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Person {
    pub(crate) id: String,
    pub(crate) root: String,
}

impl Person {
    pub(crate) fn of(record: &auth::PrincipalRecord) -> Self {
        Self {
            id: record.principal_id.clone(),
            root: record.localhost_root.clone(),
        }
    }

    /// The last part of `localhost://Users/<name>`.
    pub(crate) fn folder_name(&self) -> Result<&str> {
        self.root
            .strip_prefix("localhost://Users/")
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .context("a person has a folder under Users")
    }

    pub(crate) fn folder(&self, data_dir: &Path) -> Result<PathBuf> {
        let folder = data_dir.join("Users").join(self.folder_name()?);
        auth::ensure_no_symlink_components(data_dir, &folder)?;
        Ok(folder)
    }
}

/// The folder of one move: `leaving/<move>` or `arriving/<move>`.
fn folder(data_dir: &Path, side: &str, parcel: &ParcelId) -> PathBuf {
    data_dir.join(FOLDER).join(side).join(parcel.as_str())
}

/// Every move on one side, by its record. A record that cannot be read is
/// passed over: it must not keep anybody else from their Home.
fn records<T: DeserializeOwned>(data_dir: &Path, side: &str) -> Result<Vec<T>> {
    let entries = match std::fs::read_dir(data_dir.join(FOLDER).join(side)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let folder = entry?.path();
        match read::<T>(&folder.join(RECORD)) {
            Ok(Some(record)) => found.push(record),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(folder = %folder.display(), "a move cannot be read: {error:#}")
            }
        }
    }
    Ok(found)
}

const RECORD: &str = "record.json";

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| path.display().to_string()),
    }
}

fn save(data_dir: &Path, folder: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    auth::create_owner_only_dir_all(data_dir, folder)?;
    elastos_common::durable_file::replace(&folder.join(name), bytes, Some(0o600))
        .with_context(|| format!("{name} of a move was not saved"))
}

/// Each round has a list of its own, so the record never names one that is
/// not there: the new list is saved before the record, and the old one goes
/// after it.
fn list_name(round: u32) -> String {
    format!("{round}-list.json")
}

/// A list with the place of each digest in it.
struct Known {
    list: List,
    by_digest: BTreeMap<String, usize>,
}

/// The last lists, each by its digest.
type Lists = Vec<(String, Arc<Known>)>;

/// The list in `folder` that `head` was signed for. The page and the new Home
/// ask for it again and again, so the last ones stay in memory.
fn known_list(folder: &Path, head: &Head) -> Result<Arc<Known>> {
    const KEPT: usize = 4;
    static LISTS: LazyLock<Mutex<Lists>> = LazyLock::new(Default::default);
    let lists = || LISTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, known)) = lists().iter().find(|(name, _)| *name == head.list) {
        return Ok(known.clone());
    }
    let list = List::read(&std::fs::read(folder.join(list_name(head.round)))?, head)?;
    let by_digest = list
        .files
        .iter()
        .enumerate()
        .map(|(at, file)| (file.digest.clone(), at))
        .collect();
    let known = Arc::new(Known { list, by_digest });
    let mut lists = lists();
    if lists.len() >= KEPT {
        lists.remove(0);
    }
    lists.push((head.list.clone(), known.clone()));
    Ok(known)
}

/// One change of the records at a time.
fn change() -> std::sync::MutexGuard<'static, ()> {
    static CHANGE: Mutex<()> = Mutex::new(());
    CHANGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes the folder of one move.
fn remove_folder(data_dir: &Path, side: &str, parcel: &ParcelId) -> Result<()> {
    let relative = Path::new(FOLDER).join(side).join(parcel.as_str());
    elastos_common::owned_removal::remove_owned(data_dir, &relative, None)?;
    Ok(())
}

/// Something that only this Home can open, and only while it is unlocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sealed {
    nonce: String,
    sealed: String,
}

impl Sealed {
    fn seal(data_dir: &Path, about: &str, plain: &[u8]) -> Result<Self> {
        let key = auth::archive_custody::load_or_create_recovery_archive_key(data_dir)?;
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        Ok(Self {
            nonce: auth::b64_url(&nonce),
            sealed: auth::encrypt_aes256_gcm_bytes_with_aad(
                key.as_ref(),
                &nonce,
                plain,
                about.as_bytes(),
            )?,
        })
    }

    fn open(&self, data_dir: &Path, about: &str) -> Result<Zeroizing<Vec<u8>>> {
        let key = auth::reads::load_existing_recovery_archive_key(data_dir)?;
        let nonce = auth::b64_url_decode(&self.nonce)?;
        ensure!(nonce.len() == 12, "a sealed text of a move is damaged");
        auth::decrypt_aes256_gcm_bytes_with_aad(
            key.as_ref(),
            &nonce,
            &auth::b64_url_decode(&self.sealed)?,
            about.as_bytes(),
        )
    }
}

/// What travels last, and never lies on a disk without a seal: the person's
/// keys, and what Wallet noted about their payments. Two lines of JSON.
pub(crate) struct Keys(Zeroizing<Vec<u8>>);

impl Keys {
    pub(crate) fn new(bundle: &[u8], payments: &serde_json::Value) -> Result<Self> {
        ensure!(!bundle.contains(&b'\n'), "the keys are more than one line");
        let payments = Zeroizing::new(serde_json::to_vec(payments)?);
        Ok(Self(Zeroizing::new([bundle, b"\n", &payments].concat())))
    }

    fn split(&self) -> Result<(&[u8], &[u8])> {
        let line = memchr::memchr(b'\n', &self.0).context("the keys of the move are not whole")?;
        Ok((&self.0[..line], &self.0[line + 1..]))
    }

    pub(crate) fn bundle(&self) -> Result<&[u8]> {
        Ok(self.split()?.0)
    }

    fn payments(&self) -> Result<&[u8]> {
        Ok(self.split()?.1)
    }
}

fn seal_secret(data_dir: &Path, parcel: &ParcelId, secret: &Secret) -> Result<Sealed> {
    let about = format!("elastos.person-move.secret/{}", parcel.as_str());
    Sealed::seal(data_dir, &about, secret.as_bytes())
}

fn open_secret(data_dir: &Path, parcel: &ParcelId, sealed: &Sealed) -> Result<Secret> {
    let about = format!("elastos.person-move.secret/{}", parcel.as_str());
    Secret::from_slice(&sealed.open(data_dir, &about)?)
}

/// What one Home says to another, with its signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Signed<T> {
    pub(crate) says: T,
    home: String,
    signature: String,
}

impl<T: Serialize> Signed<T> {
    fn sign(data_dir: &Path, domain: &str, says: T) -> Result<Self> {
        let key = elastos_identity::runtime_signer(data_dir)?;
        let bytes = serde_json::to_vec(&says)?;
        let (signature, home) = crate::crypto::sign_in_domain(&key, domain, &bytes)?;
        Ok(Self {
            says,
            home,
            signature,
        })
    }

    fn check(&self, domain: &str, home: &str) -> Result<&T> {
        ensure!(self.home == home, "another Home signed this");
        let bytes = serde_json::to_vec(&self.says)?;
        crate::crypto::verify_domain_separated_signature(home, domain, &bytes, &self.signature)?;
        Ok(&self.says)
    }
}

/// The old Home cleared what it had of the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cleared {
    pub(crate) parcel: ParcelId,
    pub(crate) from: String,
    pub(crate) cleared_at: u64,
    pub(crate) files: u64,
    /// What still names the person there, and why.
    pub(crate) left: Vec<elastos_person_parcel::Stays>,
}

fn this_home(data_dir: &Path) -> Result<String> {
    elastos_identity::runtime_did(data_dir)
}

/// The people whose last step runs right now in this process. A stop in the
/// middle forgets them, and the person is back as before.
static CLOSING: LazyLock<Mutex<BTreeSet<(PathBuf, String)>>> = LazyLock::new(Default::default);

struct Closing((PathBuf, String));

impl Closing {
    fn begin(data_dir: &Path, person: &str) -> Result<Self> {
        let who = (data_dir.to_path_buf(), person.to_string());
        let mut closing = CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
        ensure!(
            closing.insert(who.clone()),
            told(say!("server.this_home_is_already_finishing_your_move"))
        );
        Ok(Self(who))
    }

    fn holds(data_dir: &Path, person: &str) -> bool {
        let who = (data_dir.to_path_buf(), person.to_string());
        let closing = CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
        closing.contains(&who)
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        let mut closing = CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
        closing.remove(&self.0);
    }
}

/// Whether anybody ever began to leave this Home. Every request that changes
/// something asks this first, and on most Homes nobody did.
pub(crate) fn anybody_leaves(data_dir: &Path) -> bool {
    let closing = CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
    !closing.is_empty() || data_dir.join(FOLDER).join("leaving").is_dir()
}

/// Whether this person finished a move away from here. Then Home saves nothing
/// for them and takes no messages: both would stay where nobody looks.
pub(crate) fn closed(data_dir: &Path, person: &str) -> bool {
    Closing::holds(data_dir, person)
        || leaving::of(data_dir, person)
            .ok()
            .flatten()
            .is_some_and(|leaving| leaving.is_closed())
}

/// Refuses a message for somebody who moved away. Their contacts keep it and
/// send it to the new Home as soon as they know it.
pub(crate) fn ensure_here(data_dir: &Path, person: &str) -> Result<()> {
    ensure!(
        !closed(data_dir, person),
        "this person moved to another Home"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) fn turn_on_for_test(data_dir: &Path) {
    crate::config_file::update(data_dir, |config| {
        config.insert(SWITCH.into(), toml::Value::Boolean(true));
        Ok(())
    })
    .unwrap();
}
