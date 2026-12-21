//! The Home owns the active version. Staged slots and principal data stay in place.
use crate::runtime::{shared_home_bundle_and_trust_dir, Runtime};
use crate::update::compare_release_versions;
use anyhow::{ensure, Result};
use elastos_bundle_identity::LabCid;
use elastos_common::{CapsuleManifest, ManifestAsk};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::BTreeSet, fs, io, path::Path};

const SCHEMA: &str = "elastos.apps.installed-ledger/v1";
const MAX_INSTALLED_APPS: usize = 128;
const MAX_LEDGER_BYTES: usize = 256 * 1024;
const FILE: &str = "ElastOS/System/Auth/installed-apps.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema: String,
    apps: Vec<InstalledAppRecord>,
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

pub async fn install_or_update_staged_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, false).await
}

/// The owner approves only the pending CID, rechecked under current trust.
pub async fn approve_pending_app_update(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, true).await
}

async fn install(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    approve: bool,
) -> Result<InstalledAppRecord> {
    let (publisher_did, manifest) = runtime.admit_app_install(data_dir, cid).await?;
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let app = InstalledAppRecord {
        publisher_did,
        app_name: manifest.name,
        active_cid: cid.into(),
        active_version: manifest.version,
        approved_asks: manifest.asks,
        previous_cid: None,
        pending_update: None,
        declined_cid: None,
        updated_at: crate::auth::now_ts(),
    };
    tokio::task::spawn_blocking(move || commit(&dir, app, approve)).await?
}

#[cfg(unix)]
static INSTALLED_APP_LOCKS: crate::auth_state_files::HomeMutexes = std::sync::OnceLock::new();

#[cfg(unix)]
fn commit(dir: &Path, mut app: InstalledAppRecord, approve: bool) -> Result<InstalledAppRecord> {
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
    let current = ledger
        .apps
        .iter_mut()
        .find(|old| old.publisher_did == app.publisher_did && old.app_name == app.app_name);
    if let Some(old) = current {
        if !approve && old.active_cid == app.active_cid {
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
            *old = app.clone();
        }
    } else {
        ensure!(!approve, "This app has no pending update");
        ledger.apps.push(app.clone());
    }
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        "Installed app ledger too large"
    );
    custody::write_secret_json_atomic(&path, &ledger)?;
    Ok(app)
}

#[cfg(unix)]
pub fn clear_pending_app_update(dir: &Path, cid: &str) -> Result<()> {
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
    {
        let Some(app) = ledger.apps.iter_mut().find(|app| {
            app.pending_update
                .as_ref()
                .is_some_and(|pending| pending.cid == cid)
        }) else {
            anyhow::bail!("This app update is no longer pending.");
        };
        app.pending_update = None;
        app.declined_cid = Some(cid.to_owned());
    }
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        "Installed app ledger too large"
    );
    custody::write_secret_json_atomic(&path, &ledger)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn clear_pending_app_update(_: &Path, _: &str) -> Result<()> {
    anyhow::bail!("Installed app storage unsupported")
}

#[cfg(not(unix))]
fn commit(_: &Path, _: InstalledAppRecord, _: bool) -> Result<InstalledAppRecord> {
    anyhow::bail!("Installed app storage unsupported")
}
