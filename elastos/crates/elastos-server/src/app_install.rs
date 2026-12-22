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
/// Removals that have started and not ended.
const MAX_OPEN_REMOVALS: usize = 32;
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
    /// Removals that have started and not ended. The next start of Home stops
    /// what still runs of these apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    open_removals: Vec<Removal>,
    /// Earlier test versions wrote these two. They are read and forgotten.
    #[serde(default, skip_serializing, rename = "kept_data")]
    _kept_data: serde::de::IgnoredAny,
    #[serde(default, skip_serializing, rename = "kept_data_incomplete")]
    _kept_data_incomplete: serde::de::IgnoredAny,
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
    /// The helper services of the version in use and of one that waits for the
    /// owner's answer. They go when the app goes.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub helpers: BTreeSet<String>,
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
            self.open_removals.len() <= MAX_OPEN_REMOVALS,
            "Too many apps are being removed"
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
                open_removals: Vec::new(),
                _kept_data: Default::default(),
                _kept_data_incomplete: Default::default(),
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

/// The other publisher whose installed app uses these files, if there is one.
/// A stored bundle has one signature, so a second publisher of the same files
/// would take that app over.
pub(crate) fn installed_from_another(
    data_dir: &Path,
    cid: &str,
    publisher_did: &str,
) -> Result<Option<String>> {
    let apps = list_installed_apps(data_dir)?;
    Ok(used_by_another(&apps, cid, publisher_did))
}

fn used_by_another(apps: &[InstalledAppRecord], cid: &str, publisher_did: &str) -> Option<String> {
    let uses = |app: &InstalledAppRecord| {
        let waits = app.pending_update.as_ref().map(|update| &update.cid);
        let bundles = [
            Some(&app.active_cid),
            app.previous_cid.as_ref(),
            app.declined_cid.as_ref(),
            waits,
        ];
        bundles.into_iter().flatten().any(|used| used == cid)
    };
    let mut others = apps.iter().filter(|app| app.publisher_did != publisher_did);
    others
        .find(|app| uses(app))
        .map(|app| app.publisher_did.clone())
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

/// Whether this stored bundle is a helper service, and not an app.
pub(crate) fn is_service(dir: &Path, cid: &str) -> Result<bool> {
    use crate::bundle_admission::{admit_staged_provider, bundle_slot};
    let slot = bundle_slot(dir, &cid.parse()?);
    Ok(slot.try_exists()?
        && admit_staged_provider(&crate::stage_cmd::staged_bundle(&slot)?)?.is_some())
}

/// The helper services one version of an app pins. A pin can also be another
/// app, and that one is never counted: it may be installed in its own right.
fn helper_services(dir: &Path, cid: &str) -> Result<BTreeSet<String>> {
    use crate::bundle_admission::{bundle_slot, pinned_provider_cids};
    let mut services = BTreeSet::new();
    let slot = bundle_slot(dir, &cid.parse()?);
    if slot.try_exists()? {
        for pin in pinned_provider_cids(&crate::stage_cmd::staged_bundle(&slot)?)? {
            if is_service(dir, &pin)? {
                services.insert(pin);
            }
        }
    }
    Ok(services)
}

/// The helper services only this app uses. They go when the app is removed.
pub(crate) fn unshared_services(
    apps: &[InstalledAppRecord],
    app: &InstalledAppRecord,
) -> Vec<String> {
    let shared = |cid: &&String| {
        apps.iter().any(|other| {
            (&other.publisher_did, &other.app_name) != (&app.publisher_did, &app.app_name)
                && other.helpers.contains(*cid)
        })
    };
    app.helpers
        .iter()
        .filter(|cid| !shared(cid))
        .cloned()
        .collect()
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
    if !app.asks.is_empty() {
        for line in crate::capability_summary::summarize_app_asks(&app.name, &app.asks).lines {
            text.push_str(&format!("\n  {}", line.text));
        }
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

/// On the heap, because a refresh and a page wait for it deep in other work.
fn install<'a>(
    runtime: &'a Runtime,
    data_dir: &'a Path,
    cid: &'a str,
    request: Request,
) -> futures_util::future::BoxFuture<'a, Result<InstalledAppRecord>> {
    Box::pin(async move {
        let admitted = runtime.admit_app_install(data_dir, cid).await?;
        let app = install_admitted(data_dir, cid, admitted, request).await?;
        drop_unneeded_helpers(data_dir, &app).await;
        Ok(app)
    })
}

/// The owner keeps the version they have. The helpers that came for the other
/// one go, so Inbox no longer asks about them.
pub(crate) async fn decline_app_update(data_dir: &Path, cid: &str) -> Result<()> {
    let (dir, offer) = (data_dir.to_owned(), cid.to_owned());
    let declined = move || clear_pending_app_update(&dir, &offer);
    let app = tokio::task::spawn_blocking(declined).await??;
    drop_unneeded_helpers(data_dir, &app).await;
    Ok(())
}

/// Take away those of these helper services that no app on the list has. The
/// list is read under the lock that bundles are stored and installed under, so
/// an app that is being installed keeps its helper or is refused.
pub(crate) async fn drop_unlisted_helpers(data_dir: &Path, helpers: &[String]) -> Result<()> {
    if helpers.is_empty() {
        return Ok(());
    }
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let stored = hold_stored_bundles(&dir).await?;
    let apps = list_installed_apps(&dir)?;
    for cid in helpers {
        if !apps.iter().any(|app| app.helpers.contains(cid)) {
            crate::provider_install::uninstall_held(&stored, &dir, cid).await?;
        }
    }
    Ok(())
}

/// The helpers that neither the version in use nor a waiting one needs go: the
/// owner took another version, or none. One that cannot go now stays with the
/// app and goes with its next change or its removal.
async fn drop_unneeded_helpers(data_dir: &Path, app: &InstalledAppRecord) {
    if app.helpers.is_empty() {
        return;
    }
    let dropped = async {
        let dir = shared_home_bundle_and_trust_dir(data_dir);
        let stored = hold_stored_bundles(&dir).await?;
        let apps = list_installed_apps(&dir)?;
        let same = |other: &InstalledAppRecord| {
            other.publisher_did == app.publisher_did && other.app_name == app.app_name
        };
        let Some(now) = apps.iter().find(|other| same(other)) else {
            return Ok(());
        };
        let mut left = now.helpers.clone();
        let waits = now.pending_update.as_ref().map(|update| &update.cid);
        for version in std::iter::once(&now.active_cid).chain(waits) {
            let slot = crate::bundle_admission::bundle_slot(&dir, &version.parse()?);
            let bundle = crate::stage_cmd::staged_bundle(&slot)?;
            for pin in crate::bundle_admission::pinned_provider_cids(&bundle)? {
                left.remove(&pin);
            }
        }
        for cid in &left {
            if !apps.iter().any(|a| !same(a) && a.helpers.contains(cid)) {
                crate::provider_install::uninstall_held(&stored, &dir, cid).await?;
            }
        }
        if left.is_empty() {
            return Ok(());
        }
        edit_ledger(&dir, |ledger| {
            if let Some(now) = ledger.apps.iter_mut().find(|other| same(other)) {
                now.helpers.retain(|cid| !left.contains(cid));
            }
            Ok(())
        })
    };
    if let Err(error) = dropped.await {
        tracing::warn!(%error, app = %app.app_name, "A helper that the app no longer needs stays");
    }
}

/// Checking an app takes time. A withdrawal that arrived meanwhile decides, so
/// it never takes the place of a version that works.
pub(crate) async fn install_admitted(
    data_dir: &Path,
    cid: &str,
    admitted: crate::runtime::AdmittedApp,
    request: Request,
) -> Result<InstalledAppRecord> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let crate::runtime::AdmittedApp {
        members,
        manifest,
        signatures,
    } = admitted;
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
        helpers: BTreeSet::new(),
        updated_at: crate::auth::now_ts(),
    };
    // Two locks, always in this order: the one under which bundles and their
    // signatures are stored, and inside `commit` the one of the list. So the
    // list never names a publisher that the stored files do not have.
    let stored = hold_stored_bundles(&dir).await?;
    tokio::task::spawn_blocking(move || {
        // Held here and not by the caller: a request that is cancelled goes
        // away, and this work goes on.
        let _stored = stored;
        commit(&dir, app, &members, &signatures, request)
    })
    .await?
}

/// Another process may hold the lock for a moment, so wait a little for it.
async fn hold_stored_bundles(dir: &Path) -> Result<crate::provider_install::ProviderLifecycle> {
    let busy = |error: &anyhow::Error| {
        let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
        kind == Some(io::ErrorKind::WouldBlock)
    };
    for _ in 0..100 {
        match crate::provider_install::lock_lifecycle(dir).await {
            Err(error) if busy(&error) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            held => return held,
        }
    }
    anyhow::bail!(BUSY)
}

#[cfg(unix)]
static INSTALLED_APP_LOCKS: crate::auth_state_files::HomeMutexes = std::sync::OnceLock::new();

#[cfg(unix)]
fn commit(
    dir: &Path,
    mut app: InstalledAppRecord,
    members: &BundleMembers,
    signatures: &[(String, crate::bundle_admission::AcceptedSignature)],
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
    app.helpers = helper_services(dir, &app.active_cid)?;
    let mut ledger = read_ledger(dir)?;
    // Their files are installed, so the stored signature changed since. Only the
    // first publisher's own signature brings that app back.
    if let Some(first) = used_by_another(&ledger.apps, &app.active_cid, &app.publisher_did) {
        let key = crate::bundle_admission::short_key(&first);
        return Err(crate::bundle_admission::BundleRefusal::PublisherChanged(key).into());
    }
    crate::bundle_admission::check_stored_signatures(dir, signatures)?;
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
            Ordering::Less => anyhow::bail!(DOWNGRADE),
            Ordering::Equal => anyhow::bail!(SAME_VERSION),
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
            old.helpers.append(&mut app.helpers);
            old.updated_at = app.updated_at;
            app = old.clone();
        } else {
            app.previous_cid = Some(old.active_cid.clone());
            app.publisher_ticket = old.publisher_ticket.clone();
            app.install_number = old.install_number;
            app.helpers.append(&mut old.helpers);
            *old = app.clone();
        }
    } else {
        ensure!(!approve, "This app has no pending update");
        // The owner removed the app while this refresh was downloading.
        if request == Request::Refresh {
            return Ok(app);
        }
        // A person could not tell the two apart.
        ensure!(
            !ledger.apps.iter().any(|old| {
                old.app_name != app.app_name && old.app_name.eq_ignore_ascii_case(&app.app_name)
            }),
            SAME_NAME
        );
        app.install_number = next;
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

pub(crate) fn clear_pending_app_update(dir: &Path, cid: &str) -> Result<InstalledAppRecord> {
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
        Ok(app.clone())
    })
}

pub(crate) const NOT_INSTALLED: &str = "This app is not installed";
pub(crate) const DOWNGRADE: &str = "Cannot downgrade an installed app";
pub(crate) const SAME_VERSION: &str = "This version already has an active bundle";
const BUSY: &str = "Home is busy with other files. Try again.";
pub(crate) const APPS_CHANGED: &str = "The installed apps changed since this was asked";
pub(crate) const SAME_NAME: &str =
    "An installed app has the same name, with other capital letters. Remove that one first.";

/// Why an app was not installed or removed, in words for the owner, when they are known.
pub(crate) fn told_to_owner(error: &anyhow::Error) -> Option<String> {
    use crate::bundle_admission::BundleRefusal;
    if let Some(refusal) = error.downcast_ref::<BundleRefusal>() {
        let mut cause = refusal;
        while let BundleRefusal::Requirement { refusal, .. } = cause {
            cause = refusal;
        }
        return match cause {
            BundleRefusal::Revoked { .. } => {
                Some("The publisher withdrew this app or its helper. It was not installed.".into())
            }
            BundleRefusal::AsksForAnotherAppsData(_) => Some(
                "This app asks for the saved data of another app. Home does not allow that.".into(),
            ),
            BundleRefusal::AskTooWide(_) => Some(
                "This app asks for more than one app may have. Home does not allow that.".into(),
            ),
            _ => cause.advice(),
        };
    }
    let text = error.to_string();
    Some(match text.as_str() {
        DOWNGRADE => "You have a newer version of this app. It stays.".into(),
        SAME_VERSION => "You have this version with other files. It stays. The publisher has to give the new files a higher version number.".into(),
        SAME_NAME | BUSY => text,
        NOT_INSTALLED => "This app is not installed.".into(),
        APPS_CHANGED => "This app was installed again since you asked. Look at it and ask again.".into(),
        _ => return None,
    })
}

/// One installation that the owner removes. Its saved data always stays, in the
/// folder of this publisher's app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Removal {
    pub publisher_did: String,
    pub app_name: String,
    pub install_number: u64,
    /// The helper services only that app used. The list fills this in when the
    /// removal begins, and they go with the app.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub helpers: Vec<String>,
}

/// Take one installation off the list, so Home no longer offers or launches it.
/// Its staged files stay, and the owner can still open one by its CID unless it
/// was withdrawn. The removal is written down, so a Home that stops halfway
/// ends it when it starts again.
pub(crate) fn begin_removal(dir: &Path, removal: &Removal) -> Result<()> {
    let begun = edit_ledger(dir, |ledger| {
        let helpers = unshared_services(&ledger.apps, removal.listed(&ledger.apps)?);
        ledger.apps.retain(|app| {
            app.publisher_did != removal.publisher_did || app.app_name != removal.app_name
        });
        ledger.open_removals.push(Removal {
            helpers,
            ..removal.clone()
        });
        ledger.number += 1;
        Ok(())
    });
    // The new list can be in place although writing it reported an error. What
    // the list says is what happened.
    match begun {
        Err(error) => match read_ledger(dir) {
            Ok(ledger) if ledger.open_removals.iter().any(|open| open.is(removal)) => {
                tracing::warn!(%error, app = %removal.app_name, "The app list was saved with an error");
                Ok(())
            }
            _ => Err(error),
        },
        begun => begun,
    }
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
            ..Default::default()
        };
        ledger.apps.push(app);
        Ok(removal)
    })
}

/// The app's copies have stopped.
pub(crate) fn end_removal(dir: &Path, removal: &Removal) -> Result<()> {
    edit_ledger(dir, |ledger| {
        ledger.open_removals.retain(|open| !open.is(removal));
        Ok(())
    })
}

/// The helpers a removal still has to take away. One that an installed app
/// needs by now stays.
pub(crate) fn left_helpers(dir: &Path, removal: &Removal) -> Result<Vec<String>> {
    let ledger = read_ledger(dir)?;
    let open = ledger
        .open_removals
        .into_iter()
        .find(|open| open.is(removal));
    let mut helpers = open.map(|open| open.helpers).unwrap_or_default();
    helpers.retain(|cid| !ledger.apps.iter().any(|app| app.helpers.contains(cid)));
    Ok(helpers)
}

/// The removals a stopped Home left halfway.
pub(crate) fn open_removals(data_dir: &Path) -> Result<Vec<Removal>> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.open_removals)
}

impl Removal {
    fn is(&self, other: &Self) -> bool {
        (&self.publisher_did, &self.app_name, self.install_number)
            == (&other.publisher_did, &other.app_name, other.install_number)
    }

    /// The installation this removal means, if the list still has it.
    pub(crate) fn listed<'a>(
        &self,
        apps: &'a [InstalledAppRecord],
    ) -> Result<&'a InstalledAppRecord> {
        let app = apps
            .iter()
            .find(|app| app.publisher_did == self.publisher_did && app.app_name == self.app_name)
            .ok_or_else(|| anyhow::anyhow!(NOT_INSTALLED))?;
        ensure!(app.install_number == self.install_number, APPS_CHANGED);
        Ok(app)
    }
}

#[cfg(not(unix))]
fn commit(
    _: &Path,
    _: InstalledAppRecord,
    _: &BundleMembers,
    _: &[(String, crate::bundle_admission::AcceptedSignature)],
    _: Request,
) -> Result<InstalledAppRecord> {
    anyhow::bail!("Installed app storage unsupported")
}
