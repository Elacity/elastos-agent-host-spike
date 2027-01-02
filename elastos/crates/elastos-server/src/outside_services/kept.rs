//! What Home keeps about the services of other makers.
//!
//! The owner's yes is in the store of [`crate::provider_install`]. Beside it
//! Home remembers where a maker answered, for updates, and the update that the
//! owner declined. A service's own files are in `other-services/<name>/files`.
//! They follow its name, so an update finds them, and a removal leaves them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use elastos_common::outside_service as names;
use serde::{Deserialize, Serialize};

use super::{Service, MAX_OF_ONE_MAKER, MAX_SERVICES};
use crate::provider_install as install;

const SCHEMA: &str = "elastos.other-services/v1";
const FILE: &str = "ElastOS/System/Auth/other-services.json";
const MAX_LIST_BYTES: usize = 128 * 1024;
const FOLDER: &str = "other-services";
const FILES: &str = "files";
/// The files as the version before an update left them, until it is settled.
const BEFORE: &str = "before-";
/// Files that nobody needs any more, on their way out.
const ASIDE: &str = "aside";

#[derive(Serialize, Deserialize)]
struct List {
    schema: String,
    services: BTreeMap<String, Remembered>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Remembered {
    pub publisher_did: String,
    /// Where the maker answered at the last installation. It is no trust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_ticket: Option<String>,
    /// The update the owner declined. A refresh does not offer it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_cid: Option<String>,
}

#[cfg(unix)]
fn read(home: &Path) -> Result<List> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join(FILE))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(List {
                schema: SCHEMA.into(),
                services: BTreeMap::new(),
            })
        }
        Err(error) => return Err(error.into()),
    };
    ensure!(
        file.metadata()?.is_file(),
        "The list of services is not a file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_LIST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_LIST_BYTES,
        "The list of services is too large"
    );
    let list: List = serde_json::from_slice(&bytes)?;
    ensure!(
        list.schema == SCHEMA,
        "The list of services has another format"
    );
    for (name, service) in &list.services {
        ensure!(
            names::parse(name).is_some(),
            "The list of services has a wrong name"
        );
        crate::crypto::decode_did_key(&service.publisher_did)?;
    }
    Ok(list)
}

#[cfg(not(unix))]
fn read(_: &Path) -> Result<List> {
    anyhow::bail!("Services of other makers are not available on this system")
}

/// Changes the list under its lock. An error from `change` writes nothing.
#[cfg(unix)]
fn edit<T>(home: &Path, change: impl FnOnce(&mut BTreeMap<String, Remembered>) -> T) -> Result<T> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    static LOCKS: custody::HomeMutexes = std::sync::OnceLock::new();
    let _guard = custody::home_mutex(&LOCKS, home)
        .lock()
        .map_err(|_| anyhow::anyhow!("The list of services is not available"))?;
    let path = home.join(FILE);
    custody::ensure_regular_auth_parent(home, path.parent().context("no folder")?)?;
    let lock = custody::open_regular_lock_file(&path.with_extension("json.lock"), "services")?;
    let _lock = FileLock::exclusive(lock)?;
    let mut list = read(home)?;
    let done = change(&mut list.services);
    // Names that Home has nothing about any more give way to new ones.
    let here = names_here(home)?;
    if list.services.len() > 2 * MAX_SERVICES {
        list.services.retain(|name, _| here.contains(name));
    }
    custody::write_secret_json_atomic(&path, &list)?;
    Ok(done)
}

#[cfg(not(unix))]
fn edit<T>(_: &Path, _: impl FnOnce(&mut BTreeMap<String, Remembered>) -> T) -> Result<T> {
    anyhow::bail!("Services of other makers are not available on this system")
}

pub(crate) fn remembered(home: &Path) -> Result<BTreeMap<String, Remembered>> {
    Ok(read(home)?.services)
}

/// Where this maker answered, from any of their services.
pub(crate) fn ticket_of(home: &Path, publisher_did: &str) -> Result<Option<String>> {
    let services = remembered(home)?.into_values();
    Ok(services
        .filter(|service| service.publisher_did == publisher_did)
        .find_map(|service| service.publisher_ticket))
}

/// A service was stored and waits for the owner, or its update was taken. A
/// version the owner declined before and now asks for is no longer declined.
pub(crate) fn remember(
    home: &Path,
    name: &str,
    publisher_did: &str,
    ticket: Option<String>,
) -> Result<()> {
    edit(home, |services| {
        let service = services.entry(name.to_owned()).or_default();
        service.publisher_did = publisher_did.to_owned();
        service.publisher_ticket = ticket.or(service.publisher_ticket.take());
        service.declined_cid = None;
    })
}

/// The owner said no to a bundle. When a version of the service stays, a
/// refresh does not ask about that bundle again.
pub(crate) fn declined(home: &Path, name: &str, cid: &str) -> Result<()> {
    let stays = here(home)?.remove(name);
    edit(home, |services| match stays {
        None => drop(services.remove(name)),
        Some(bundles) => {
            // One that came from a terminal has no entry yet.
            let service = services.entry(name.to_owned()).or_default();
            service.publisher_did = bundles.publisher_did;
            service.declined_cid = Some(cid.to_owned());
        }
    })
}

pub(crate) fn forget(home: &Path, name: &str) -> Result<()> {
    edit(home, |services| drop(services.remove(name)))
}

/// The bundles that Home has for one name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bundles {
    pub publisher_did: String,
    /// The one the owner said yes to.
    pub active: Option<String>,
    /// The one that waits for the owner.
    pub waiting: Option<String>,
    /// Every one of them, also one that an update has just replaced.
    pub all: BTreeSet<String>,
}

impl Bundles {
    /// A withdrawn version stays in the inventory for updates and removal.
    /// The app can install while a replacement waits in Inbox.
    pub(crate) fn meets_need(&self, withdrawn: &crate::bundle_revocation::RevocationSet) -> bool {
        self.active
            .iter()
            .chain(&self.waiting)
            .any(|cid| !withdrawn.contains_key(&(self.publisher_did.clone(), cid.clone())))
    }

    /// An approved update is taking over now. It ends by itself.
    pub(crate) fn is_changing(&self) -> bool {
        let settled = [&self.active, &self.waiting].into_iter().flatten().count();
        self.all.len() > settled
    }
}

/// The services of other makers that are here or wait for the owner.
pub(crate) fn here(home: &Path) -> Result<BTreeMap<String, Bundles>> {
    install::with_store(home, false, |store| {
        let mut found: BTreeMap<String, Bundles> = BTreeMap::new();
        let mut note = |request: &install::InstallRequest, waits: bool, replaced: bool| {
            if names::parse(&request.scheme).is_none() {
                return;
            }
            let bundles = found.entry(request.scheme.clone()).or_default();
            bundles.publisher_did.clone_from(&request.publisher_did);
            bundles.all.insert(request.bundle_cid.clone());
            if waits {
                bundles.waiting = Some(request.bundle_cid.clone());
            } else if !replaced {
                bundles.active = Some(request.bundle_cid.clone());
            }
        };
        for (cid, grant) in &store.grants {
            let successor = |(new, old): (&String, &String)| {
                new != old && old == cid && store.grants.contains_key(new)
            };
            note(
                &grant.request,
                false,
                store.replacements.iter().any(successor),
            );
        }
        for request in store.pending.values() {
            note(request, true, false);
        }
        Ok((found, false))
    })
}

pub(crate) fn names_here(home: &Path) -> Result<BTreeSet<String>> {
    Ok(here(home)?.into_keys().collect())
}

/// What Home says to a service before any of it is stored: there is a place for
/// it, and an update is newer than the version that is here.
pub(crate) fn may_come(home: &Path, service: &Service, cid: &str) -> Result<()> {
    let here = here(home)?;
    let Some(bundles) = here.get(&service.name) else {
        let of_maker = |it: &&Bundles| it.publisher_did == service.publisher_did;
        let full = here.len() >= MAX_SERVICES
            || here.values().filter(of_maker).count() >= MAX_OF_ONE_MAKER;
        ensure!(!full, TOO_MANY);
        return Ok(());
    };
    if [&bundles.active, &bundles.waiting].contains(&&Some(cid.to_owned())) {
        return Ok(());
    }
    ensure!(!bundles.is_changing(), CHANGING);
    let versions = bundles.active.iter().chain(&bundles.waiting);
    for known in versions {
        let Some(known) = super::stored(home, known, &service.publisher_did)? else {
            continue;
        };
        let order = crate::update::compare_release_versions(&known.version, &service.version)?;
        ensure!(order.is_gt(), NOT_NEWER);
    }
    Ok(())
}

pub(crate) const TOO_MANY: &str = say!("server.there_is_no_room_for_one_more_service_remove");
pub(crate) const CHANGING: &str = say!("server.home_is_still_changing_this_service_to_its");
pub(crate) const NOT_NEWER: &str = say!("server.you_have_this_version_of_the_service_or_a");

// -- the folder of a service -------------------------------------------------

fn folder(home: &Path, name: &str) -> PathBuf {
    home.join(FOLDER).join(name)
}

/// The one folder that the service may use.
pub(crate) fn files(home: &Path, name: &str) -> PathBuf {
    folder(home, name).join(FILES)
}

/// Makes the place of a service's folder and gives the folder's path. The place
/// has nothing else to read for the service than its own folder.
#[cfg(unix)]
pub(crate) fn ready(home: &Path, name: &str) -> Result<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut at = home.to_path_buf();
    for part in [FOLDER, name] {
        at.push(part);
        match fs::create_dir(&at) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(error.into())
            }
            _ => {}
        }
        let is = fs::symlink_metadata(&at)?;
        // SAFETY: geteuid takes nothing and cannot fail.
        let mine = is.uid() == unsafe { libc::geteuid() };
        ensure!(
            is.is_dir() && mine,
            "The folder of this service is not one of Home's"
        );
        if is.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(&at, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(at.join(FILES))
}

#[cfg(not(unix))]
pub(crate) fn ready(_: &Path, _: &str) -> Result<PathBuf> {
    anyhow::bail!("Services of other makers are not available on this system")
}

/// How much a folder holds. It stops counting when it is over `limit`.
pub(crate) fn size(path: &Path, limit: u64) -> std::io::Result<u64> {
    let mut total = 0u64;
    let mut left = vec![path.to_path_buf()];
    while let Some(folder) = left.pop() {
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            // A file that goes away while it is counted takes no room.
            let entry = entry?;
            let is = match entry.metadata() {
                Ok(is) => is,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if is.is_dir() {
                left.push(entry.path());
            }
            // Each entry counts for something, also an empty file.
            total = total.saturating_add(room(&is)).saturating_add(512);
            if total > limit {
                return Ok(total);
            }
        }
    }
    Ok(total)
}

/// The room it takes on the disk. A file with holes takes less than its length.
#[cfg(unix)]
fn room(is: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    match is.is_dir() {
        true => 0,
        false => is.blocks().saturating_mul(512).max(is.len().min(4096)),
    }
}

#[cfg(not(unix))]
fn room(is: &fs::Metadata) -> u64 {
    is.len()
}

/// Copies a folder of the service. It has regular files and folders. A link
/// stays a link and is not followed.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir(to)?;
    let permissions = fs::symlink_metadata(from)?.permissions();
    for entry in fs::read_dir(from)? {
        let (entry, is) = {
            let entry = entry?;
            let is = entry.file_type()?;
            (entry, is)
        };
        let target = to.join(entry.file_name());
        if is.is_dir() {
            copy(&entry.path(), &target)?;
        } else if is.is_file() {
            fs::copy(entry.path(), &target)?;
        } else if is.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, &target)?;
        }
    }
    // A read-only folder must still accept its children while we copy it.
    fs::set_permissions(to, permissions)
}

fn before(home: &Path, name: &str, cid: &str) -> PathBuf {
    folder(home, name).join(format!("{BEFORE}{cid}"))
}

/// Keeps the files as the old version left them, before the new one touches
/// them. A copy that is there already is from an earlier try of this update,
/// and it is the one that the old version can still read.
pub(crate) fn keep_for_going_back(home: &Path, name: &str, cid: &str) -> Result<()> {
    let (files, kept) = (files(home, name), before(home, name, cid));
    if kept.try_exists()? || !files.try_exists()? {
        return Ok(());
    }
    let half = folder(home, name).join("copying");
    discard(home, &half)?;
    copy(&files, &half)?;
    // Its name says that it is whole, also after a power cut.
    #[cfg(unix)]
    crate::setup::sync_tree(&half)?;
    fs::rename(&half, &kept)?;
    #[cfg(unix)]
    crate::setup::sync_path(&folder(home, name))?;
    Ok(())
}

/// The new version did not start. The old one gets its files back. Each step can
/// be done again, so one that stopped halfway is finished by the next.
pub(crate) fn go_back(home: &Path, name: &str, cid: &str) -> Result<()> {
    let (files, kept) = (files(home, name), before(home, name, cid));
    if !kept.try_exists()? {
        return Ok(());
    }
    if files.try_exists()? {
        put_aside(home, name, &files)?;
    }
    fs::rename(&kept, &files)?;
    // The files of the old version have their place before the others go.
    #[cfg(unix)]
    crate::setup::sync_path(&folder(home, name))?;
    clear_aside(home, name);
    Ok(())
}

/// A version starts that is no update. If an update before it was given up and
/// its files are still here, they are the ones that this version left.
pub(crate) fn end_given_up_update(home: &Path, name: &str) -> Result<()> {
    for cid in left_from_before(home, name) {
        go_back(home, name, &cid)?;
    }
    Ok(())
}

/// The update is settled. Nobody goes back to the files before it.
pub(crate) fn update_settled(home: &Path, name: &str) {
    for cid in left_from_before(home, name) {
        // In one step it is no longer a copy that somebody goes back to.
        if let Err(error) = put_aside(home, name, &before(home, name, &cid)) {
            tracing::warn!(%error, service = %name, "The copy from before an update stays");
        }
    }
    clear_aside(home, name);
}

fn left_from_before(home: &Path, name: &str) -> Vec<String> {
    let entries = fs::read_dir(folder(home, name)).into_iter().flatten();
    let names = entries.flatten().map(|entry| entry.file_name());
    names
        .filter_map(|name| Some(name.to_str()?.strip_prefix(BEFORE)?.to_owned()))
        .collect()
}

/// Only discarded service trees may be opened up for deletion. A missing
/// tree is already gone. Errors inside an existing tree must reach the caller.
fn discard(home: &Path, path: &Path) -> std::io::Result<()> {
    use elastos_common::held_path::HeldName;
    let relative = path.strip_prefix(home).map_err(std::io::Error::other)?;
    let held = match HeldName::hold(home, relative) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if held.kind()?.is_none() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        held.remove_private_tree()
    }
    #[cfg(not(unix))]
    {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Moves a folder to where nothing reads it, and where it is deleted.
fn put_aside(home: &Path, name: &str, what: &Path) -> std::io::Result<()> {
    let aside = folder(home, name).join(ASIDE);
    discard(home, &aside)?;
    fs::rename(what, aside)
}

fn clear_aside(home: &Path, name: &str) {
    if let Err(error) = discard(home, &folder(home, name).join(ASIDE)) {
        tracing::warn!(%error, service = %name, "Old files of a service stay");
    }
}

/// Deletes the files of a service that is no longer here. Only the owner asks
/// for this.
pub(crate) fn delete_files(home: &Path, name: &str) -> Result<()> {
    ensure!(
        names::parse(name).is_some() && !names_here(home)?.contains(name),
        say!("server.remove_the_service_first")
    );
    discard(home, &folder(home, name))?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_service_of_another_maker_is_known_after_an_undo() {
        let home = tempfile::tempdir().unwrap();
        let maker = "did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe";
        let name = names::name("ab12cd34ef567890abcd", "notes").unwrap();
        let remembered = Remembered {
            publisher_did: maker.into(),
            declined_cid: Some("bafy".into()),
            ..Default::default()
        };
        let kept = List {
            schema: SCHEMA.into(),
            services: BTreeMap::from([(name.clone(), remembered)]),
        };
        let place = format!("/services/{name}");
        let later = crate::home_secrets::of_a_later_version(&kept, &["", &place]);
        fs::create_dir_all(home.path().join(FILE).parent().unwrap()).unwrap();
        fs::write(home.path().join(FILE), later.to_string()).unwrap();
        let read = read(home.path()).unwrap();
        assert_eq!(read.services[&name].declined_cid.as_deref(), Some("bafy"));
    }
}
