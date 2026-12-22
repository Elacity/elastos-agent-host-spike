//! The Home owns the active version. Staged slots and principal data stay in place.
use crate::runtime::{shared_home_bundle_and_trust_dir, BundleMembers, Runtime};
use crate::update::compare_release_versions;
use anyhow::{ensure, Result};
use elastos_bundle_identity::LabCid;
use elastos_common::{CapsuleManifest, ManifestAsk};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::BTreeSet, fs, io, path::Path};

const SCHEMA: &str = "elastos.apps.installed-ledger/v1";
const MAX_INSTALLED_APPS: usize = 128;
const MAX_KEPT_DATA: usize = 256;
/// Removals that run at the same time get a record even when the rest is full.
const MAX_RUNNING_REMOVALS: usize = 32;
const MAX_LEDGER_BYTES: usize = 256 * 1024;
const FILE: &str = "ElastOS/System/Auth/installed-apps.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema: String,
    apps: Vec<InstalledAppRecord>,
    /// Counts every change to this list. An approval names the count it
    /// was given for, so it works once and only for what the owner saw.
    #[serde(default)]
    number: u64,
    /// Removed apps whose saved data may still be here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept_data: Vec<KeptData>,
    /// A removed app found no place in `kept_data`. Home then deletes nobody's
    /// saved data, because it cannot tell whose it is.
    #[serde(default)]
    kept_data_incomplete: bool,
}

/// A data folder is named after the app alone, so another publisher's app of
/// that name uses the same one. This remembers whose data is in it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeptData {
    publisher_did: String,
    app_name: String,
    /// The installation that was removed. Only its own removal may delete.
    #[serde(default)]
    install_number: u64,
    /// The helper services only that app used. They go with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    helpers: Vec<String>,
    /// The removal has started and not ended. The next start of Home ends it.
    #[serde(default)]
    unfinished: bool,
    /// The person whose saved data this removal deletes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delete_for: Option<String>,
    /// The people who had their own copy deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deleted_for: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledAppRecord {
    pub publisher_did: String,
    pub app_name: String,
    pub active_cid: String,
    pub active_version: String,
    pub approved_asks: Vec<ManifestAsk>,
    pub previous_cid: Option<String>,
    pub pending_update: Option<PendingAppUpdate>,
    /// The update the owner declined. Refresh does not offer this bundle again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_cid: Option<String>,
    /// Where the publisher answered at the last install. A refresh asks there.
    /// It says nothing about trust and is never used for Home's own releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_ticket: Option<String>,
    /// Each installation has its own number. An update keeps it.
    #[serde(default)]
    pub install_number: u64,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingAppUpdate {
    pub cid: String,
    pub version: String,
    pub asks: Vec<ManifestAsk>,
}

impl InstalledAppRecord {
    fn widens(&self, asks: &[ManifestAsk]) -> bool {
        asks.iter().any(|ask| {
            !self.approved_asks.iter().any(|old| {
                old.resource == ask.resource && ask.actions.iter().all(|a| old.actions.contains(a))
            })
        })
    }

    // Only the fields guaranteed by program admission. No launch or interface authority.
    pub(crate) fn catalog_manifest(&self) -> Result<CapsuleManifest> {
        let manifest: CapsuleManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.capsule/v1", "name":self.app_name, "version":self.active_version,
            "role":"app", "type":"wasm", "runtime_abi":"elastos.component/v1",
            "bus_contract":elastos_common::ELASTOS_BUS_V2_CONTRACT,
            "wit_world_sha256":elastos_common::elastos_bus_v2_wit_sha256(),
            "execution":"component", "entrypoint":"", "asks":self.approved_asks
        }))?;
        manifest.validate().map_err(anyhow::Error::msg)?;
        Ok(manifest)
    }
}

impl Ledger {
    fn validate(&self) -> Result<()> {
        ensure!(self.schema == SCHEMA, "Unknown installed app ledger format");
        ensure!(
            self.apps.len() <= MAX_INSTALLED_APPS,
            "Too many installed apps"
        );
        ensure!(
            self.kept_data.len() <= MAX_KEPT_DATA + MAX_RUNNING_REMOVALS,
            "Too many removed apps"
        );
        let mut keys = BTreeSet::new();
        for app in &self.apps {
            ensure!(
                keys.insert((&app.publisher_did, &app.app_name)),
                "Duplicate installed app"
            );
            crate::crypto::decode_did_key(&app.publisher_did)?;
            app.active_cid.parse::<LabCid>()?;
            compare_release_versions("", &app.active_version)?;
            let mut manifest = app.catalog_manifest()?;
            if let Some(old) = &app.previous_cid {
                old.parse::<LabCid>()?;
                ensure!(old != &app.active_cid, "Invalid previous app version");
            }
            if let Some(declined) = &app.declined_cid {
                declined.parse::<LabCid>()?;
            }
            if let Some(p) = &app.pending_update {
                p.cid.parse::<LabCid>()?;
                ensure!(
                    p.cid != app.active_cid
                        && app.widens(&p.asks)
                        && compare_release_versions(&app.active_version, &p.version)?
                            == Ordering::Greater,
                    "Invalid pending app update"
                );
                manifest.asks.clone_from(&p.asks);
                manifest.validate().map_err(anyhow::Error::msg)?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular installed app ledger"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_LEDGER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    fs::symlink_metadata(path)?;
    Err(io::ErrorKind::Unsupported.into())
}

fn read_ledger(dir: &Path) -> Result<Ledger> {
    let read = || {
        let mut parent = dir.to_owned();
        for part in ["ElastOS", "System", "Auth"] {
            parent.push(part);
            if !fs::symlink_metadata(&parent)?.is_dir() {
                return Err(io::Error::other("Invalid installed app directory"));
            }
        }
        read_file(&dir.join(FILE))
    };
    let bytes = match read() {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Ledger {
                schema: SCHEMA.into(),
                apps: Vec::new(),
                number: 0,
                kept_data: Vec::new(),
                kept_data_incomplete: false,
            })
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(
        bytes.len() <= MAX_LEDGER_BYTES,
        "Installed app ledger too large"
    );
    let ledger: Ledger = serde_json::from_slice(&bytes)?;
    ledger.validate()?;
    Ok(ledger)
}

pub fn list_installed_apps(data_dir: &Path) -> Result<Vec<InstalledAppRecord>> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.apps)
}

/// The bundle Home opens for this publisher's app, and the number of that
/// installation, if it is installed.
pub(crate) fn active_app(
    data_dir: &Path,
    publisher_did: &str,
    app_name: &str,
) -> Result<Option<(String, u64)>> {
    Ok(list_installed_apps(data_dir)?
        .into_iter()
        .find(|app| app.publisher_did == publisher_did && app.app_name == app_name)
        .map(|app| (app.active_cid, app.install_number)))
}

/// Keep the address an app was installed from with every app of its publisher.
pub(crate) fn remember_publisher(dir: &Path, publisher_did: &str, ticket: String) -> Result<()> {
    edit_ledger(dir, |ledger| {
        for app in &mut ledger.apps {
            if app.publisher_did == publisher_did {
                app.publisher_ticket = Some(ticket.clone());
            }
        }
        Ok(())
    })
}

/// The publisher of an installed app, as a place to ask for its catalog.
pub fn publisher_source(
    data_dir: &Path,
    publisher_did: &str,
) -> Result<Option<crate::sources::TrustedSource>> {
    let apps = list_installed_apps(data_dir)?;
    let known = apps
        .into_iter()
        .filter(|app| app.publisher_did == publisher_did)
        .find_map(|app| app.publisher_ticket);
    Ok(known.map(|connect_ticket| crate::sources::TrustedSource {
        name: "app-publisher".into(),
        publisher_dids: vec![publisher_did.into()],
        channel: String::new(),
        discovery_uri: String::new(),
        connect_ticket,
        gateways: Vec::new(),
        install_path: String::new(),
        installed_version: String::new(),
        head_cid: String::new(),
        publisher_node_id: String::new(),
        ipns_name: String::new(),
    }))
}

/// Whether the list has a place for this app, or already holds it.
pub(crate) fn room_for(data_dir: &Path, publisher_did: &str, app_name: &str) -> Result<()> {
    let apps = list_installed_apps(data_dir)?;
    let listed = apps
        .iter()
        .any(|app| app.publisher_did == publisher_did && app.app_name == app_name);
    ensure!(
        listed || apps.len() < MAX_INSTALLED_APPS,
        "install_store_full"
    );
    Ok(())
}

/// The helper services one app's bundles pin. A pin can also be another app,
/// and that one is never counted: it may be installed in its own right.
fn helper_services(dir: &Path, app: &InstalledAppRecord) -> Result<BTreeSet<String>> {
    use crate::bundle_admission::{admit_staged_provider, bundle_slot, pinned_provider_cids};
    let mut services = BTreeSet::new();
    for cid in std::iter::once(&app.active_cid).chain(&app.previous_cid) {
        let slot = bundle_slot(dir, &cid.parse()?);
        if !slot.try_exists()? {
            continue;
        }
        for pin in pinned_provider_cids(&crate::stage_cmd::staged_bundle(&slot)?)? {
            let slot = bundle_slot(dir, &pin.parse()?);
            if slot.try_exists()?
                && admit_staged_provider(&crate::stage_cmd::staged_bundle(&slot)?)?.is_some()
            {
                services.insert(pin);
            }
        }
    }
    Ok(services)
}

/// The helper services only this app uses. They go when the app is removed.
pub(crate) fn unshared_services(dir: &Path, app: &InstalledAppRecord) -> Result<Vec<String>> {
    let mut services = helper_services(dir, app)?;
    for other in list_installed_apps(dir)? {
        if other.publisher_did != app.publisher_did || other.app_name != app.app_name {
            for shared in helper_services(dir, &other)? {
                services.remove(&shared);
            }
        }
    }
    Ok(services.into_iter().collect())
}

/// The manifest of a staged app, from files that still match its CID.
pub(crate) fn staged_app(data_dir: &Path, cid: &str) -> Result<CapsuleManifest> {
    use crate::bundle_admission::{admit_bundle_manifest, bundle_slot};
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let cid: LabCid = cid.parse()?;
    let slot = bundle_slot(&dir, &cid);
    ensure!(
        slot.try_exists()?,
        "This app is not here yet. Run stage-bundle first."
    );
    let bundle = crate::stage_cmd::staged_bundle(&slot)?;
    ensure!(bundle.cid() == cid, "The files of this app were changed.");
    Ok(admit_bundle_manifest(&bundle)?.manifest)
}

/// What a staged app is and asks for, to read before installing it.
pub fn describe_staged_app(data_dir: &Path, cid: &str) -> Result<String> {
    let app = staged_app(data_dir, cid)?;
    let mut text = format!("{} {}", app.name, app.version);
    if app.asks.is_empty() {
        text.push_str(" asks for no permissions.");
    } else {
        text.push_str(" may ask you for these permissions:");
    }
    for ask in &app.asks {
        let actions = ask.actions.iter().map(|a| a.as_str()).collect::<Vec<_>>();
        let resource = ask.resource.escape_debug();
        text.push_str(&format!("\n  {} on {resource}", actions.join(", ")));
    }
    Ok(text)
}

/// Who moves an app to a bundle, which decides what the ledger may do with it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Request {
    /// The owner asks for this bundle, even one declined before. An approval
    /// from a terminal names the list it was given for.
    Owner(Option<u64>),
    /// A catalog refresh offers it. A bundle the owner declined stays declined.
    Refresh,
    /// The owner approves the permissions of the pending bundle.
    Approve,
}

pub async fn install_or_update_staged_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::Owner(None)).await
}

/// An install the owner approved while the list had this number.
pub(crate) async fn install_approved_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    number: Option<u64>,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::Owner(number)).await
}

/// The number of the list of installed apps, which every change to it moves on.
pub fn list_number(data_dir: &Path) -> Result<u64> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.number)
}

/// The decision is read again under the ledger's lock, so a refresh that was
/// already downloading cannot undo a denial made meanwhile.
pub(crate) async fn offer_staged_update(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::Refresh).await
}

/// The owner approves only the pending CID, rechecked under current trust.
pub async fn approve_pending_app_update(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::Approve).await
}

async fn install(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    request: Request,
) -> Result<InstalledAppRecord> {
    let admitted = runtime.admit_app_install(data_dir, cid).await?;
    install_admitted(data_dir, cid, admitted, request).await
}

/// Checking an app takes time. A withdrawal that arrived meanwhile decides, so
/// it never takes the place of a version that works.
pub(crate) async fn install_admitted(
    data_dir: &Path,
    cid: &str,
    (members, manifest): (BundleMembers, CapsuleManifest),
    request: Request,
) -> Result<InstalledAppRecord> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let (_, publisher_did) = members
        .first()
        .ok_or_else(|| anyhow::anyhow!("The app has no publisher"))?;
    let app = InstalledAppRecord {
        publisher_did: publisher_did.clone(),
        app_name: manifest.name,
        active_cid: cid.into(),
        active_version: manifest.version,
        approved_asks: manifest.asks,
        previous_cid: None,
        pending_update: None,
        declined_cid: None,
        publisher_ticket: None,
        install_number: 0,
        updated_at: crate::auth::now_ts(),
    };
    tokio::task::spawn_blocking(move || commit(&dir, app, &members, request)).await?
}

#[cfg(unix)]
static INSTALLED_APP_LOCKS: crate::auth_state_files::HomeMutexes = std::sync::OnceLock::new();

#[cfg(unix)]
fn commit(
    dir: &Path,
    mut app: InstalledAppRecord,
    members: &BundleMembers,
    request: Request,
) -> Result<InstalledAppRecord> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    let approve = request == Request::Approve;
    let _guard = custody::home_mutex(&INSTALLED_APP_LOCKS, dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("Installed app lock failed"))?;
    let path = dir.join(FILE);
    custody::ensure_regular_auth_parent(dir, path.parent().unwrap())?;
    let lock =
        custody::open_regular_lock_file(&path.with_extension("json.lock"), "installed apps")?;
    let _lock = FileLock::exclusive(lock)?;
    crate::runtime::check_members(members, &crate::bundle_revocation::load_revocations(dir)?)?;
    let mut ledger = read_ledger(dir)?;
    if let Request::Owner(Some(number)) = request {
        ensure!(ledger.number == number, APPS_CHANGED);
    }
    let next = ledger.number + 1;
    let current = ledger
        .apps
        .iter_mut()
        .find(|old| old.publisher_did == app.publisher_did && old.app_name == app.app_name);
    if let Some(old) = current {
        if !approve && old.active_cid == app.active_cid {
            return Ok(old.clone());
        }
        if request == Request::Refresh && old.declined_cid.as_ref() == Some(&app.active_cid) {
            return Ok(old.clone());
        }
        match compare_release_versions(&old.active_version, &app.active_version)? {
            Ordering::Less => anyhow::bail!("Cannot downgrade an installed app"),
            Ordering::Equal => anyhow::bail!("This version already has an active bundle"),
            Ordering::Greater => {}
        }
        if approve {
            ensure!(
                old.pending_update
                    .as_ref()
                    .is_some_and(|p| p.cid == app.active_cid
                        && p.version == app.active_version
                        && p.asks == app.approved_asks),
                "Pending app update changed"
            );
        }
        if !approve && old.widens(&app.approved_asks) {
            old.pending_update = Some(PendingAppUpdate {
                cid: app.active_cid,
                version: app.active_version,
                asks: app.approved_asks,
            });
            old.declined_cid = None;
            old.updated_at = app.updated_at;
            app = old.clone();
        } else {
            app.previous_cid = Some(old.active_cid.clone());
            app.publisher_ticket = old.publisher_ticket.clone();
            app.install_number = old.install_number;
            *old = app.clone();
        }
    } else {
        ensure!(!approve, "This app has no pending update");
        // The owner removed the app while this refresh was downloading.
        if request == Request::Refresh {
            return Ok(app);
        }
        // On some systems both would share one folder for their saved data.
        ensure!(
            !ledger.apps.iter().any(|old| {
                old.app_name != app.app_name && old.app_name.eq_ignore_ascii_case(&app.app_name)
            }),
            SAME_NAME
        );
        app.install_number = next;
        // A removal of the app that is still running has lost its place.
        for kept in &mut ledger.kept_data {
            if kept.publisher_did == app.publisher_did && kept.app_name == app.app_name {
                kept.unfinished = false;
                kept.delete_for = None;
            }
        }
        ledger.apps.push(app.clone());
    }
    ledger.number = next;
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        "Installed app ledger too large"
    );
    custody::write_secret_json_atomic(&path, &ledger)?;
    Ok(app)
}

/// Change the ledger under its locks. An error from `change` writes nothing.
#[cfg(unix)]
fn edit_ledger<T>(dir: &Path, change: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    let _guard = custody::home_mutex(&INSTALLED_APP_LOCKS, dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("Installed app lock failed"))?;
    let path = dir.join(FILE);
    custody::ensure_regular_auth_parent(dir, path.parent().unwrap())?;
    let lock =
        custody::open_regular_lock_file(&path.with_extension("json.lock"), "installed apps")?;
    let _lock = FileLock::exclusive(lock)?;
    let mut ledger = read_ledger(dir)?;
    let done = change(&mut ledger)?;
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        "Installed app ledger too large"
    );
    custody::write_secret_json_atomic(&path, &ledger)?;
    Ok(done)
}

#[cfg(not(unix))]
fn edit_ledger<T>(_: &Path, _: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    anyhow::bail!("Installed app storage unsupported")
}

pub fn clear_pending_app_update(dir: &Path, cid: &str) -> Result<()> {
    edit_ledger(dir, |ledger| {
        let Some(app) = ledger.apps.iter_mut().find(|app| {
            app.pending_update
                .as_ref()
                .is_some_and(|pending| pending.cid == cid)
        }) else {
            anyhow::bail!("This app update is no longer pending.");
        };
        app.pending_update = None;
        app.declined_cid = Some(cid.to_owned());
        ledger.number += 1;
        Ok(())
    })
}

pub(crate) const NOT_INSTALLED: &str = "This app is not installed";
pub(crate) const APPS_CHANGED: &str = "The installed apps changed since this was asked";
pub(crate) const SAME_NAME: &str =
    "An installed app has the same name, with other capital letters. Remove that one first.";
pub(crate) const SHARED_DATA: &str = "This app shares its data folder";

/// What a removal did with the owner's saved data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SavedState {
    Kept,
    Deleted,
    /// There was none.
    None,
    /// The app is off the list. Something did not stop or could not be deleted
    /// yet, and the next start of Home ends it.
    Pending,
}

/// A removal that has started. It is written down before anything is deleted,
/// so a Home that stops halfway ends it when it starts again.
#[derive(Clone, Debug)]
pub(crate) struct Removal {
    pub publisher_did: String,
    pub app_name: String,
    pub install_number: u64,
}

/// Take one installation off the list, so Home no longer offers or launches it.
/// Its staged files stay, and the owner can still open one by its CID unless it
/// was withdrawn. `delete_for` is the person whose saved data goes with it.
pub(crate) fn begin_removal(
    dir: &Path,
    removal: &Removal,
    delete_for: Option<&str>,
) -> Result<InstalledAppRecord> {
    edit_ledger(dir, |ledger| {
        let Some(at) = ledger.apps.iter().position(|app| removal.is_of(app)) else {
            anyhow::bail!(NOT_INSTALLED);
        };
        ensure!(
            ledger.apps[at].install_number == removal.install_number,
            APPS_CHANGED
        );
        let helpers = unshared_services(dir, &ledger.apps[at])?;
        ledger.kept_data.retain(|kept| !removal.left(kept));
        ledger.number += 1;
        ledger.kept_data.push(KeptData {
            publisher_did: removal.publisher_did.clone(),
            app_name: removal.app_name.clone(),
            install_number: removal.install_number,
            helpers,
            unfinished: true,
            delete_for: delete_for.map(Into::into),
            deleted_for: Vec::new(),
        });
        Ok(ledger.apps.remove(at))
    })
}

impl Removal {
    fn is_of(&self, app: &InstalledAppRecord) -> bool {
        self.publisher_did == app.publisher_did && self.app_name == app.app_name
    }

    fn left(&self, kept: &KeptData) -> bool {
        self.publisher_did == kept.publisher_did && self.app_name == kept.app_name
    }

    /// Whether the list still names this installation as the one last removed.
    fn is_current(&self, ledger: &Ledger) -> bool {
        !ledger.apps.iter().any(|app| self.is_of(app))
            && ledger
                .kept_data
                .iter()
                .any(|kept| self.left(kept) && kept.install_number == self.install_number)
    }
}

/// End a removal: delete the saved data it was approved for, if any. The list
/// stays locked from the check to the end. A stale removal deletes nothing.
pub(crate) fn finish_removal(dir: &Path, removal: &Removal) -> Result<SavedState> {
    edit_ledger(dir, |ledger| {
        if !removal.is_current(ledger) {
            return Ok(SavedState::Kept);
        }
        let kept = ledger.kept_data.iter_mut().find(|kept| removal.left(kept));
        let kept = kept.ok_or_else(|| anyhow::anyhow!(NOT_INSTALLED))?;
        let mut state = SavedState::Kept;
        if let Some(person) = kept.delete_for.clone() {
            let (did, name) = (&removal.publisher_did, &removal.app_name);
            match saved_state_folder(dir, &person, did, name) {
                Ok(folder) => {
                    state = match fs::remove_dir_all(folder) {
                        Ok(()) => SavedState::Deleted,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => SavedState::None,
                        Err(error) => return Err(error.into()),
                    };
                    kept.deleted_for.push(person);
                }
                // Another app uses the folder by now, so it stays.
                Err(error) if error.to_string() == SHARED_DATA => {}
                // Home cannot tell right now. The removal stays open.
                Err(error) => return Err(error),
            }
        }
        kept.unfinished = false;
        kept.delete_for = None;
        if ledger.kept_data.len() > MAX_KEPT_DATA {
            ledger.kept_data.retain(|kept| !removal.left(kept));
            ledger.kept_data_incomplete = true;
        }
        Ok(state)
    })
}

/// The helpers a removal still has to take away. One that an installed app
/// needs by now stays.
pub(crate) fn left_helpers(dir: &Path, removal: &Removal) -> Result<Vec<String>> {
    let ledger = read_ledger(dir)?;
    if !removal.is_current(&ledger) {
        return Ok(Vec::new());
    }
    let mut needed = BTreeSet::new();
    for app in &ledger.apps {
        needed.extend(helper_services(dir, app)?);
    }
    let kept = ledger.kept_data.into_iter().find(|kept| removal.left(kept));
    let helpers = kept.map(|kept| kept.helpers).unwrap_or_default();
    Ok(helpers
        .into_iter()
        .filter(|cid| !needed.contains(cid))
        .collect())
}

/// The removals a stopped Home left halfway.
pub(crate) fn unfinished_removals(data_dir: &Path) -> Result<Vec<Removal>> {
    let ledger = read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?;
    let unfinished = ledger.kept_data.into_iter().filter(|kept| kept.unfinished);
    Ok(unfinished
        .map(|kept| Removal {
            publisher_did: kept.publisher_did,
            app_name: kept.app_name,
            install_number: kept.install_number,
        })
        .collect())
}

#[cfg(test)]
pub(crate) fn list_app_for_test(dir: &Path, mut app: InstalledAppRecord) -> Result<Removal> {
    edit_ledger(dir, |ledger| {
        ledger.number += 1;
        app.install_number = ledger.number;
        let removal = Removal {
            publisher_did: app.publisher_did.clone(),
            app_name: app.app_name.clone(),
            install_number: app.install_number,
        };
        ledger.apps.push(app);
        Ok(removal)
    })
}

/// The folder where one person's copy of an app keeps its data, when deleting
/// it cannot touch anyone else's. Folder names ignore case on some systems, so
/// a name Home or another app uses in any spelling is refused.
pub(crate) fn saved_state_folder(
    dir: &Path,
    principal_id: &str,
    publisher_did: &str,
    app_name: &str,
) -> Result<std::path::PathBuf> {
    let plain = !app_name.is_empty()
        && app_name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let own = crate::api::capsule_inventory::installed_external_component_names(dir)
        .ok_or_else(|| anyhow::anyhow!("installed component inventory unavailable"))?;
    let ledger = read_ledger(&shared_home_bundle_and_trust_dir(dir))?;
    // The same app is the same publisher and exactly the same name. On some
    // systems "Notes" and "notes" are two apps with one folder.
    let other_app = |did: &str, name: &str| {
        name.eq_ignore_ascii_case(app_name) && (did != publisher_did || name != app_name)
    };
    let shared = matches!(app_name, "elastos" | "localhost" | "agents")
        || crate::runtime::reserved_resident_name(app_name)
        || own.iter().any(|name| name.eq_ignore_ascii_case(app_name))
        || ledger.kept_data_incomplete
        || ledger
            .apps
            .iter()
            .any(|app| other_app(&app.publisher_did, &app.app_name))
        || ledger.kept_data.iter().any(|kept| {
            other_app(&kept.publisher_did, &kept.app_name)
                && !kept.deleted_for.iter().any(|person| person == principal_id)
        });
    ensure!(plain && !shared, SHARED_DATA);
    // A recovered owner keeps the folder of their first Home, so ask for it.
    let person = crate::auth::ResolvedPrincipalRoot::resolve(dir, dir, principal_id)?;
    let root = person.localhost_root();
    let folder = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        &format!("{root}/.AppData/{app_name}"),
    )
    .ok_or_else(|| anyhow::anyhow!("This app has no data folder"))?;
    crate::auth::ensure_no_symlink_components(dir, &folder)?;
    Ok(folder)
}

#[cfg(not(unix))]
fn commit(
    _: &Path,
    _: InstalledAppRecord,
    _: &BundleMembers,
    _: Request,
) -> Result<InstalledAppRecord> {
    anyhow::bail!("Installed app storage unsupported")
}
