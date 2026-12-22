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
use std::path::Path;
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
    let taken = crate::runtime::reserved_resident_name(&name)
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
    let folder = temp.path().join("bundle");
    let signature = temp.path().join(format!("{cid}.sig.json"));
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
    app_install::may_install(home, p)?;
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    crate::bundle_admission::check_bundle_not_revoked(&withdrawn, cid, &p.publisher_did)?;
    // The app and all it pins are admitted, and only then is it opened once.
    // Storing and listing it below check again, because Home can have changed,
    // and what they refuse then can leave its files in the store.
    runtime
        .admit_app_offer(home, &signature, &bundle, &report)
        .await
        .map_err(|refusal| match refusal {
            BundleRefusal::StartFailed(why) => {
                tracing::warn!(%why, app = %p.name, "The published app cannot open");
                anyhow::anyhow!("app_cannot_open")
            }
            refusal => refusal.into(),
        })?;
    stage_cmd::stage_bundle(runtime, home, &folder, &signature).await?;
    // The one list of installed apps. Home launches, updates and removes from it.
    let app = app_install::install_or_update_staged_app(runtime, home, cid).await?;
    // The app is installed, also when its publisher's address cannot be kept.
    if let Some(ticket) = ticket {
        if let Err(error) = app_install::remember_publisher(home, &p.publisher_did, ticket) {
            tracing::warn!(%error, app = %p.name, "The publisher's address was not saved");
        }
    }
    Ok(match app.active_cid == p.bundle_cid {
        true => InstallOutcome::Installed(Box::new(app)),
        false => InstallOutcome::PermissionsWaiting,
    })
}
