use crate::{
    app_install::{self, InstalledAppRecord},
    bundle_admission::BundleRefusal,
    carrier,
    marketplace_capsule_discovery::*,
    runtime::Runtime,
    stage_cmd,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
pub enum InstallOutcome {
    PublisherTrustRequired {
        publisher_did: String,
        fingerprint: String,
        human_summary: Value,
    },
    /// This version asks for more. The owner decides in Inbox.
    PermissionsWaiting,
    Installed(Box<InstalledAppRecord>),
}
/// Neither Home's own apps nor its components have this app's name.
fn name_is_free(home: &Path, p: &Listing) -> Result<()> {
    let installed = crate::api::capsule_inventory::installed_external_component_names(home)
        .context("inventory_unavailable")?;
    let name = p.name.to_ascii_lowercase();
    let taken = crate::runtime::reserved_resident_name(&name)
        || installed.iter().any(|n| n.eq_ignore_ascii_case(&name));
    ensure!(!taken, "resident_name_reserved");
    Ok(())
}
/// What this Home knows already can refuse an app.
fn may_store(home: &Path, p: &Listing) -> Result<()> {
    app_install::may_install(home, p)?;
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    crate::bundle_admission::check_bundle_not_revoked(&withdrawn, &p.bundle_cid, &p.publisher_did)?;
    Ok(())
}
/// Whether this Home would refuse the app, without asking its publisher. A
/// person asks this before they pay for it.
pub(crate) fn could_install(home: &Path, notice: &CapsuleAnnouncementV1) -> Result<()> {
    verify_capsule_announcement(notice)?;
    name_is_free(home, &notice.payload)?;
    may_store(home, &notice.payload)
}
/// Fetch an offered app from its publisher into a folder of its own, and refuse
/// it for all that an install refuses. Nothing of it is stored on this Home. Buy
/// asks this before it asks for money: with `unbought` only the pass itself is
/// not asked for, and the install asks for that. The answer is the folder and
/// the publisher's address.
pub(crate) async fn fetch_offered(
    runtime: &Runtime,
    endpoint: &iroh::Endpoint,
    home: &Path,
    p: &Listing,
    unbought: bool,
) -> Result<(tempfile::TempDir, String)> {
    let peer = carrier::did_to_public_key(&p.holder_did).context("invalid_holder")?;
    let client = carrier::CarrierClient::connect_known_endpoint(endpoint, peer.into(), 10)
        .await
        .context("publisher_not_reached")?;
    let (cid, mismatch) = (&p.bundle_cid, "announcement_manifest_mismatch");
    let temp = client.fetch_published_bundle_to_tempdir(cid).await;
    let temp = temp.map_err(|error| {
        // The publisher's Home answered, so it is never "not reached".
        let code = match error.to_string().as_str() {
            carrier::FETCHED_OTHER_FILES => mismatch,
            "not_published" => "offer_ended",
            "publisher_busy" => "publisher_busy",
            _ => "transfer_failed",
        };
        error.context(code)
    })?;
    let ticket = carrier::known_peer_ticket(endpoint, peer).await;
    client.close().await;
    let (folder, signature) = fetched(&temp, cid);
    let (bundle, report) = stage_cmd::staged_walk(&folder)?;
    ensure!(bundle.cid().to_string() == *cid, mismatch);
    let accepted = runtime
        .check_bundle_signature(&signature, &bundle.cid())
        .await?;
    ensure!(accepted.signer_did == p.publisher_did, "publisher_mismatch");
    let file: Value = serde_json::from_slice(&accepted.file)?;
    ensure!(file["signature"] == p.detached_signature, mismatch);
    let actual = crate::marketplace_capsule_publish::preview(
        &bundle,
        &p.publisher_did,
        p.holder_did.clone(),
        p.published_at,
        p.detached_signature.clone(),
    )?;
    ensure!(json!(actual) == json!(p), mismatch);
    // What Home knows already can refuse the app before anything of it is stored.
    may_store(home, p)?;
    // The app and all it pins are admitted, and only then is it opened once.
    // Storing and listing it later check again, because Home can have changed,
    // and what they refuse then can leave its files in the store.
    runtime
        .admit_app_offer(home, &signature, &bundle, &report, unbought)
        .await
        .map_err(|refusal| match refusal {
            BundleRefusal::StartFailed(why) => {
                tracing::warn!(%why, app = %p.name, "The published app cannot open");
                anyhow::anyhow!("app_cannot_open")
            }
            refusal => refusal.into(),
        })?;
    Ok((temp, ticket))
}
/// Where a fetched app and its signature are.
fn fetched(temp: &tempfile::TempDir, cid: &str) -> (PathBuf, PathBuf) {
    let signature = temp.path().join(format!("{cid}.sig.json"));
    (temp.path().join("bundle"), signature)
}
pub async fn install_discovered_capsule(
    runtime: &Runtime,
    endpoint: &iroh::Endpoint,
    home: &Path,
    notice: &CapsuleAnnouncementV1,
) -> Result<InstallOutcome> {
    verify_capsule_announcement(notice)?;
    let p = &notice.payload;
    name_is_free(home, p)?;
    // Read before anything is loaded: this is the installation the owner sees.
    let listed = app_install::list_number(home)?;
    let before = app_install::active_app(home, &p.publisher_did, &p.name)?;
    if !p.trusted(runtime.signature_verifier().await.approved_publishers()) {
        return Ok(InstallOutcome::PublisherTrustRequired {
            publisher_did: p.publisher_did.clone(),
            fingerprint: p.publisher_fingerprint.clone(),
            human_summary: p.view(None, false),
        });
    }
    let (temp, ticket) = fetch_offered(runtime, endpoint, home, p, false).await?;
    let cid = &p.bundle_cid;
    let (folder, signature) = fetched(&temp, cid);
    #[cfg(all(test, unix))]
    hold::before_storing(home).await;
    // These files take the place of stored ones that were changed since.
    stage_cmd::set_changed_aside(home, &cid.parse()?, &p.publisher_did).await?;
    stage_cmd::stage_bundle(runtime, home, &folder, &signature).await?;
    // The one list of installed apps. Home launches, updates and removes from it.
    let app = match before {
        Some((_, number)) => app_install::update_installed_app(runtime, home, cid, number).await,
        None => app_install::install_new_app(runtime, home, cid, listed).await,
    }?;
    // The app is installed, also when its publisher's address cannot be kept.
    if let Err(error) = app_install::remember_publisher(home, &p.publisher_did, ticket) {
        tracing::warn!(%error, app = %p.name, "The publisher's address was not saved");
    }
    Ok(match app.active_cid == p.bundle_cid {
        true => InstallOutcome::Installed(Box::new(app)),
        false => InstallOutcome::PermissionsWaiting,
    })
}

/// Lets a test act between the check of an app and its storing.
#[cfg(unix)]
#[cfg(test)]
pub(crate) mod hold {
    use std::{collections::HashMap, path::Path, path::PathBuf, sync::Mutex};
    use tokio::sync::oneshot::{channel, Receiver, Sender};

    type Held = (Sender<()>, Receiver<()>);
    static HELD: Mutex<Option<HashMap<PathBuf, Held>>> = Mutex::new(None);

    /// The next install into `home` says on the first that it is there, and goes
    /// on after the second.
    pub(crate) fn next_install(home: &Path) -> (Receiver<()>, Sender<()>) {
        let ((there, reached), (go_on, wait)) = (channel(), channel());
        let mut held = HELD.lock().unwrap();
        let held = held.get_or_insert_with(HashMap::new);
        held.insert(home.to_owned(), (there, wait));
        (reached, go_on)
    }

    pub(super) async fn before_storing(home: &Path) {
        let held = HELD
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|all| all.remove(home));
        if let Some((there, wait)) = held {
            let _ = there.send(());
            let _ = wait.await;
        }
    }
}
