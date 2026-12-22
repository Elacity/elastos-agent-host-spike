use crate::{
    auth_state_files as custody, carrier, host_lock::FileLock, marketplace_capsule_discovery::*,
    runtime::Runtime, stage_cmd,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
struct InstalledCapsulesStore(PathBuf, BTreeMap<String, Value>, FileLock);
impl InstalledCapsulesStore {
    fn open(home: &Path) -> Result<Self> {
        let dir = home.join("ElastOS/System/Auth");
        custody::ensure_regular_auth_parent(home, &dir)?;
        let file = dir.join("installed-capsules.json");
        // Nonblocking ledger lock first, then staging's provider lifecycle lock. Fetch before both.
        let path = file.with_extension("json.lock");
        let lock =
            FileLock::try_exclusive(custody::open_regular_lock_file(&path, "installed apps")?)?;
        let rows: BTreeMap<String, Value> = if file.try_exists()? {
            let meta = file.symlink_metadata()?;
            let regular = meta.is_file() && meta.len() <= 10_000_000;
            ensure!(regular, "invalid_install_store");
            serde_json::from_reader(std::fs::File::open(&file)?.take(10_000_001))?
        } else {
            BTreeMap::new()
        };
        ensure!(rows.len() <= 128, "install_store_full");
        Ok(Self(file, rows, lock))
    }
    fn save(self) -> Result<()> {
        custody::write_secret_bytes_atomic(&self.0, &serde_json::to_vec(&self.1)?)?;
        Ok(self.2.release()?)
    }
}
pub enum InstallOutcome {
    PublisherTrustRequired {
        publisher_did: String,
        fingerprint: String,
        human_summary: Value,
    },
    Installed(Value),
}
pub async fn install_discovered_capsule(
    runtime: &Runtime,
    endpoint: &iroh::Endpoint,
    home: &Path,
    notice: &CapsuleAnnouncementV1,
) -> Result<InstallOutcome> {
    verify_capsule_announcement(notice)?;
    let p = &notice.payload;
    let installed = crate::api::capsule_inventory::installed_external_component_names(home)
        .context("inventory_unavailable")?;
    let name = p.name.to_ascii_lowercase();
    let reserved = "system inbox shell people library documents browser marketplace services chat-room assistant archive-manager gba-emulator";
    let taken = name.starts_with("home")
        || name.starts_with("wallet")
        || reserved.split_ascii_whitespace().any(|n| n == name)
        || installed.iter().any(|n| n.eq_ignore_ascii_case(&name));
    ensure!(!taken, "resident_name_reserved");
    if !p.trusted(runtime.signature_verifier().await.approved_publishers()) {
        return Ok(InstallOutcome::PublisherTrustRequired {
            publisher_did: p.publisher_did.clone(),
            fingerprint: p.publisher_fingerprint.clone(),
            human_summary: p.view(None, false),
        });
    }
    let peer = carrier::did_to_public_key(&p.holder_did).context("invalid_holder")?;
    let client = carrier::CarrierClient::connect_known_endpoint(endpoint, peer.into(), 10).await?;
    let mut fetched = Vec::with_capacity(2);
    let mismatch = "announcement_manifest_mismatch";
    for cid in std::iter::once(&p.bundle_cid).chain(p.provider.iter().map(|s| &s.bundle_cid)) {
        let temp = client.fetch_published_bundle_to_tempdir(cid).await?;
        let folder = temp.path().join("bundle");
        let signature = temp.path().join(format!("{cid}.sig.json"));
        let bundle = stage_cmd::staged_bundle(&folder)?;
        let actual = bundle.cid();
        ensure!(actual.to_string() == *cid, mismatch);
        let accepted = runtime.check_bundle_signature(&signature, &actual).await?;
        ensure!(accepted.signer_did == p.publisher_did, "publisher_mismatch");
        if fetched.is_empty() {
            let file: Value = serde_json::from_slice(&accepted.file)?;
            ensure!(file["signature"] == p.detached_signature, mismatch);
        }
        fetched.push((bundle, folder, signature, temp));
    }
    client.close().await;
    let actual = crate::marketplace_capsule_publish::preview(
        &fetched[0].0,
        fetched.get(1).map(|t| &t.0),
        &p.publisher_did,
        p.holder_did.clone(),
        p.published_at,
        p.detached_signature.clone(),
    )?;
    ensure!(json!(actual) == json!(p), mismatch);
    let mut store = InstalledCapsulesStore::open(home)?;
    let existing = store.1.contains_key(&p.bundle_cid);
    ensure!(store.1.len() < 128 || existing, "install_store_full");
    let row = json!({"bundle_cid":p.bundle_cid,"name":p.name,"version":p.version,"description":p.description,"asks":p.asks,
        "publisher_did":p.publisher_did,"publisher_fingerprint":p.publisher_fingerprint,"bus_contract":p.bus_contract,
        "provider_cid":p.provider.as_ref().map(|s|&s.bundle_cid),"provider_scheme":p.provider.as_ref().map(|s|&s.scheme),"installed_at":crate::auth::now_ts()});
    for (_, folder, sig, _temp) in fetched.into_iter().rev() {
        stage_cmd::stage_bundle(runtime, home, &folder, &sig).await?;
    }
    store.1.insert(p.bundle_cid.clone(), row.clone());
    store.save()?;
    Ok(InstallOutcome::Installed(row))
}
pub async fn uninstall_third_party_capsule(
    runtime: &Runtime,
    registry: &BTreeMap<String, String>,
    home: &Path,
    cid: &str,
) -> Result<()> {
    let mut store = InstalledCapsulesStore::open(home)?;
    let row = store.1.remove(cid).context("app_not_installed")?;
    for (session, bundle) in registry {
        if bundle == cid {
            runtime.stop_capsule_by_id(session).await?;
        }
    }
    if let Some(pin) = row["provider_cid"]
        .as_str()
        .filter(|id| !store.1.values().any(|r| r["provider_cid"] == *id))
    {
        crate::provider_install::uninstall_provider_bundle(home, pin).await?;
    }
    store.save()
}
