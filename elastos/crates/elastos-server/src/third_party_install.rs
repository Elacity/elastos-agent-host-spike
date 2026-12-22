use crate::{
    app_install::{self, InstalledAppRecord},
    carrier,
    marketplace_capsule_discovery::*,
    runtime::Runtime,
    stage_cmd,
};
use anyhow::{ensure, Context, Result};
use elastos_compute::providers::ComponentProvider;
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
    let away = "publisher_not_reached";
    let client = carrier::CarrierClient::connect_known_endpoint(endpoint, peer.into(), 10)
        .await
        .context(away)?;
    let mut fetched = Vec::with_capacity(2);
    let mismatch = "announcement_manifest_mismatch";
    for cid in std::iter::once(&p.bundle_cid).chain(p.provider.iter().map(|s| &s.bundle_cid)) {
        let temp = client.fetch_published_bundle_to_tempdir(cid).await;
        let temp = temp.map_err(|error| {
            let other = error.to_string() == carrier::FETCHED_OTHER_FILES;
            error.context(if other { mismatch } else { away })
        })?;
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
    let ticket = carrier::known_peer_ticket(endpoint, peer).await;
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
    // Refuse before anything is staged: files that are installed from another
    // publisher, a full list, and an app that cannot open.
    let cid = &p.bundle_cid;
    let taken = app_install::installed_from_another(home, cid, &p.publisher_did)?;
    ensure!(taken.is_none(), "installed_from_another_publisher");
    app_install::room_for(home, &p.publisher_did, &p.name)?;
    let manifest = crate::bundle_admission::admit_bundle_manifest(&fetched[0].0)?.manifest;
    let component = fetched[0].0.entry(&manifest.entrypoint);
    let component = component.context("app_cannot_open")?.to_vec();
    ComponentProvider::check_v2_startable(component)
        .await
        .map_err(|error| {
            tracing::warn!(%error, app = %p.name, "The published app cannot open");
            anyhow::anyhow!("app_cannot_open")
        })?;
    // The helper goes first, because the app is refused without it.
    let mut new_helpers = Vec::new();
    let installed = async {
        for (_, folder, sig, _temp) in fetched.into_iter().rev() {
            let staged = stage_cmd::stage_bundle(runtime, home, &folder, &sig).await?;
            if staged.files_written && staged.cid != p.bundle_cid {
                new_helpers.push(staged.cid);
            }
        }
        // The one list of installed apps. Home launches, updates and removes from it.
        app_install::install_or_update_staged_app(runtime, home, &p.bundle_cid).await
    }
    .await;
    // Nobody is asked about a helper whose app was not installed.
    if let Err(error) = app_install::drop_unlisted_helpers(home, &new_helpers).await {
        tracing::warn!(%error, app = %p.name, "The helper of a refused app stays");
    }
    let app = installed?;
    if let Some(ticket) = ticket {
        app_install::remember_publisher(home, &p.publisher_did, ticket)?;
    }
    Ok(match app.active_cid == p.bundle_cid {
        true => InstallOutcome::Installed(Box::new(app)),
        false => InstallOutcome::PermissionsWaiting,
    })
}
