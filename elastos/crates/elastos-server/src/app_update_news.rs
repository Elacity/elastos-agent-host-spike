//! Home says by itself that an installed app has a new version.
//!
//! A running Home reads the signed list of each installed app's publisher for
//! withdrawals (`app_catalog_sync`). The same list names the newest versions, so
//! the news costs no request. This file only remembers and tells: nothing here
//! loads an app, and an owner's press on Update names one exact version.
use crate::{
    app_catalog::AppCatalogPayload,
    app_catalog_sync::{approved, trust_now},
    app_install::{self, InstalledAppRecord},
    auth_state_files as custody,
    host_lock::FileLock,
    update::compare_release_versions,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

pub(crate) const FILE: &str = "ElastOS/System/Auth/app-update-news.json";
pub(crate) const CARD: &str = "app-update-available:";
const SCHEMA: &str = "elastos.apps.update-news/v1";
const MAX_BYTES: usize = 512 * 1024;
const MAX_PEOPLE: usize = 256;
const NOT_KEPT: &str = say!("server.home_could_not_save_your_choice_check_that");

/// Not strict on purpose: a later Home may add a field, and this one still reads it.
#[derive(Serialize, Deserialize)]
struct News {
    schema: String,
    /// By publisher, what their newest list has for the apps installed from them.
    publishers: BTreeMap<String, Vec<NewVersion>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct NewVersion {
    app_name: String,
    version: String,
    cid: String,
    found_at: u64,
    /// Who read this news or put it away.
    #[serde(default)]
    people: BTreeMap<String, Seen>,
    /// The newest list does not have it, so Home tells nobody. It stays for the
    /// people who put it away, in case the publisher lists it again.
    #[serde(default)]
    left: bool,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Seen {
    read: bool,
    away: bool,
}

/// The name of one news: this version of this publisher's app. Two publishers can
/// list the same files, so the CID alone does not say whose app a press is for.
pub(crate) fn id_of(publisher_did: &str, app_name: &str, cid: &str) -> String {
    let app = Sha256::digest(format!("{publisher_did}\n{app_name}"));
    format!("{}:{cid}", hex::encode(app))
}

/// One version that Home tells a person about.
pub(crate) struct Told {
    pub id: String,
    pub app: InstalledAppRecord,
    pub cid: String,
    pub version: String,
    pub found_at: u64,
    pub read: bool,
    pub load: Option<Load>,
}

impl Told {
    pub(crate) fn card_id(&self) -> String {
        format!("{CARD}{}", self.id)
    }
}

/// What became of an owner's press on Update.
#[derive(Clone)]
pub(crate) enum Load {
    Runs,
    Failed(String),
}

fn read(dir: &Path) -> Result<News> {
    let path = dir.join(FILE);
    let missing = std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if missing {
        return Ok(News {
            schema: SCHEMA.into(),
            publishers: BTreeMap::new(),
        });
    }
    let bytes = crate::collaboration_config::read_owner_only_file(&path, MAX_BYTES, "app news")?;
    let news: News = serde_json::from_slice(&bytes)?;
    ensure!(news.schema == SCHEMA, "Unknown format of the app news");
    Ok(news)
}

/// Change the news under their lock. `change` says whether there is anything to write.
fn edit(dir: &Path, repair: bool, change: impl FnOnce(&mut News) -> Result<bool>) -> Result<()> {
    static LOCKS: custody::HomeMutexes = std::sync::OnceLock::new();
    let _guard = custody::home_mutex(&LOCKS, dir)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = dir.join(FILE);
    custody::ensure_regular_auth_parent(dir, path.parent().context("no folder")?)?;
    let lock = custody::open_regular_lock_file(&path.with_extension("json.lock"), "app news")?;
    let _lock = FileLock::exclusive(lock)?;
    let (mut news, damaged) = match read(dir) {
        Ok(news) => (news, false),
        Err(error) if repair => {
            tracing::warn!("The news of new app versions are written again: {error:#}");
            let publishers = BTreeMap::new();
            let schema = SCHEMA.into();
            (News { schema, publishers }, true)
        }
        Err(error) => return Err(error),
    };
    if change(&mut news)? || damaged {
        ensure!(serde_json::to_vec_pretty(&news)?.len() <= MAX_BYTES);
        custody::write_secret_json_atomic(&path, &news)?;
    }
    Ok(())
}

/// Keep what this publisher's newest list has for the installed apps. The caller
/// holds the lock of the publisher's sequence and has refused an older list, so
/// the last writer here has the newest one.
pub(crate) fn learned(dir: &Path, catalog: &AppCatalogPayload) -> Result<()> {
    let installed = app_install::list_installed_apps(dir)?;
    edit(dir, true, |news| {
        let count = news.publishers.len();
        news.publishers
            .retain(|did, _| installed.iter().any(|app| app.publisher_did == *did));
        let removed = news.publishers.len() != count;
        let before = news.publishers.remove(&catalog.publisher_did);
        let before = before.unwrap_or_default();
        let mut now = Vec::new();
        for app in &installed {
            if app.publisher_did != catalog.publisher_did {
                continue;
            }
            let is_newer = |version: &str| {
                compare_release_versions(&app.active_version, version).map(|order| order.is_gt())
            };
            let known = || before.iter().filter(|new| new.app_name == app.app_name);
            let mut apps = catalog.entries.iter().filter(|e| e.is_app());
            let entry = apps.find(|e| e.name == app.app_name);
            if let Some(entry) = entry {
                if is_newer(&entry.version)? {
                    // The same version keeps its answers, so Home says it once.
                    let same = known().find(|new| new.cid == entry.bundle_cid).cloned();
                    let new = same.unwrap_or_else(|| NewVersion {
                        app_name: entry.name.clone(),
                        version: entry.version.clone(),
                        cid: entry.bundle_cid.clone(),
                        found_at: crate::auth::now_ts(),
                        people: BTreeMap::new(),
                        left: false,
                    });
                    now.push(NewVersion { left: false, ..new });
                }
            }
            // One for each app, the last that left the list, so this stays small.
            let left = known().find(|new| {
                entry.is_none_or(|entry| entry.bundle_cid != new.cid)
                    && new.people.values().any(|seen| seen.away)
            });
            if let Some(left) = left {
                if is_newer(&left.version)? {
                    let left = left.clone();
                    now.push(NewVersion { left: true, ..left });
                }
            }
        }
        let changed = removed || now != before;
        if !now.is_empty() {
            news.publishers.insert(catalog.publisher_did.clone(), now);
        }
        // Why a load failed goes with its card. A load that runs stays.
        let mut told = BTreeSet::new();
        for (did, all) in &news.publishers {
            let all = all.iter().filter(|new| !new.left);
            told.extend(all.map(|new| id_of(did, &new.app_name, &new.cid)));
        }
        loads().retain(|(home, id), load| {
            home != dir || matches!(load, Load::Runs) || told.contains(id)
        });
        Ok(changed)
    })
}

/// The new versions that nobody decided about yet, whoever asks.
fn open(dir: &Path) -> Result<Vec<(InstalledAppRecord, NewVersion)>> {
    let news = read(dir)?;
    if news.publishers.is_empty() {
        return Ok(Vec::new());
    }
    let withdrawn = crate::bundle_revocation::load_revocations(dir)?;
    let mut found = Vec::new();
    for app in app_install::list_installed_apps(dir)? {
        let Some(new) = news.publishers.get(&app.publisher_did) else {
            continue;
        };
        let Some(new) = (new.iter()).find(|new| new.app_name == app.app_name && !new.left) else {
            continue;
        };
        // One that waits for more rights has a card of its own, and a no to
        // that card is a no to this version. Files that are here already are no
        // news either, whatever number the list gives them.
        let pending = app.pending_update.as_ref().map(|update| &update.cid);
        let known = [pending, app.declined_cid.as_ref(), Some(&app.active_cid)];
        let decided = known.contains(&Some(&new.cid));
        if !decided
            && compare_release_versions(&app.active_version, &new.version)?.is_gt()
            && !withdrawn.contains_key(&(app.publisher_did.clone(), new.cid.clone()))
        {
            let new = new.clone();
            found.push((app, new));
        }
    }
    Ok(found)
}

/// What Home tells this person. Nothing of a publisher whom the owner does not
/// trust any more; while nobody can tell whom they trust, the card stays.
pub(crate) fn for_person(dir: &Path, person: &str) -> Result<Vec<Told>> {
    told(dir, Some(person))
}

/// The new versions that Marketplace offers. "Not now" puts the card in Inbox
/// away, and the version can still be loaded here.
pub(crate) fn offered(dir: &Path) -> Result<Vec<Told>> {
    told(dir, None)
}

fn told(dir: &Path, person: Option<&str>) -> Result<Vec<Told>> {
    let found = open(dir)?;
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let trust = trust_now(dir);
    if let Err(error) = &trust {
        tracing::warn!("Home cannot read which publishers you trust: {error:#}");
    }
    let told = found.into_iter().filter_map(|(app, new)| {
        let seen = person.and_then(|person| new.people.get(person));
        let seen = seen.cloned().unwrap_or_default();
        let refused =
            (trust.as_ref()).is_ok_and(|trust| approved(trust, &app.publisher_did).is_err());
        let id = id_of(&app.publisher_did, &app.app_name, &new.cid);
        let load = loads().get(&(dir.to_owned(), id.clone())).cloned();
        (!seen.away && !refused).then_some(Told {
            id,
            app,
            cid: new.cid,
            version: new.version,
            found_at: new.found_at,
            read: seen.read,
            load,
        })
    });
    Ok(told.collect())
}

/// The installed app that this news is about and the CID of the new version,
/// while the news still stands and the owner trusts the publisher.
pub(crate) fn standing(dir: &Path, id: &str) -> Result<(InstalledAppRecord, String)> {
    let mut found = open(dir)?.into_iter();
    let found = found.find(|(app, new)| id_of(&app.publisher_did, &app.app_name, &new.cid) == id);
    let (app, new) = found.context(app_install::NO_LONGER_NEW)?;
    approved(&trust_now(dir)?, &app.publisher_did)?;
    Ok((app, new.cid))
}

/// This person read the news, or does not want this version now. That is about
/// them alone, and the publisher's next version is new again.
pub(crate) fn seen(dir: &Path, person: &str, id: &str, away: bool) -> Result<()> {
    let kept = edit(dir, false, |news| {
        let mut all = (news.publishers.iter_mut())
            .flat_map(|(did, all)| all.iter_mut().map(move |new| (did, new)));
        let new = all.find(|(did, new)| id_of(did, &new.app_name, &new.cid) == id);
        let Some((_, new)) = new else {
            return Ok(false);
        };
        let full = new.people.len() >= MAX_PEOPLE;
        let seen = match new.people.entry(person.into()) {
            Entry::Occupied(seen) => seen.into_mut(),
            Entry::Vacant(place) => {
                ensure!(!full, "Too many people");
                place.insert(Seen::default())
            }
        };
        let news = !seen.read || (away && !seen.away);
        seen.read = true;
        seen.away |= away;
        Ok(news)
    });
    kept.map_err(|error| {
        tracing::warn!("An answer to the news of an app was not saved: {error:#}");
        anyhow::anyhow!(NOT_KEPT)
    })
}

/// The versions that this Home loads now, or that did not arrive. A load ends
/// with the Home that runs it, so this needs no file.
type Loads = BTreeMap<(PathBuf, String), Load>;
static LOADS: Mutex<Loads> = Mutex::new(BTreeMap::new());

fn loads() -> MutexGuard<'static, Loads> {
    LOADS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One load at a time for each version. It ends when this is dropped, however
/// the load ended.
pub(crate) struct Loading(PathBuf, String);

impl Loading {
    /// None while another press on the same card still loads it.
    pub(crate) fn begin(dir: &Path, id: &str) -> Option<Self> {
        let key = (dir.to_owned(), id.to_owned());
        let mut loads = loads();
        if matches!(loads.get(&key), Some(Load::Runs)) {
            return None;
        }
        loads.insert(key, Load::Runs);
        Some(Self(dir.into(), id.into()))
    }

    /// The card says why it did not arrive, until somebody presses again. The
    /// reason takes the place in one step, and the drop finds nothing to end.
    pub(crate) fn failed(mut self, why: &str) {
        let key = (std::mem::take(&mut self.0), std::mem::take(&mut self.1));
        loads().insert(key, Load::Failed(why.into()));
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        loads().remove(&(std::mem::take(&mut self.0), std::mem::take(&mut self.1)));
    }
}

/// The person who pressed heard the reason already. A load that began since
/// then goes on.
pub(crate) fn heard(dir: &Path, id: &str) {
    let key = (dir.to_owned(), id.to_owned());
    let mut loads = loads();
    if matches!(loads.get(&key), Some(Load::Failed(_))) {
        loads.remove(&key);
    }
}

/// Whether Home loads this version now.
pub(crate) fn loads_now(dir: &Path, id: &str) -> bool {
    let key = (dir.to_owned(), id.to_owned());
    matches!(loads().get(&key), Some(Load::Runs))
}

/// How many answers this Home still keeps about loads.
#[cfg(all(test, unix))]
pub(crate) fn loads_kept(dir: &Path) -> usize {
    loads().keys().filter(|(home, _)| home == dir).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Between the end of a load and its reason, no other window finds the place
    /// empty and starts a load of its own.
    #[test]
    fn a_load_that_failed_leaves_no_moment_without_an_answer() {
        let dir = Path::new("a home whose loads fail");
        let fail = || Loading::begin(dir, "one").unwrap().failed("no answer");
        fail();
        let ended = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                (0..200_000).for_each(|_| fail());
                ended.store(true, Ordering::Release);
            });
            while !ended.load(Ordering::Acquire) {
                let key = (dir.to_owned(), "one".to_owned());
                assert!(loads().contains_key(&key), "the place was empty");
            }
        });
        heard(dir, "one");
    }

    /// Who heard why the last load failed takes nothing from the one after it.
    #[test]
    fn hearing_of_a_failure_does_not_end_the_next_load() {
        let dir = Path::new("a home whose second load runs");
        Loading::begin(dir, "one").unwrap().failed("no answer");
        let second = Loading::begin(dir, "one").unwrap();
        heard(dir, "one");
        assert!(Loading::begin(dir, "one").is_none(), "loaded twice");
        second.failed("no answer");
        heard(dir, "one");
        assert!(Loading::begin(dir, "one").is_some());
    }
}
