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
    let client = carrier::CarrierClient::connect_known_endpoint(endpoint, peer.into(), 10)
        .await
        .context("publisher_not_reached")?;
    let mut fetched = Vec::with_capacity(2);
    let mismatch = "announcement_manifest_mismatch";
    for cid in std::iter::once(&p.bundle_cid).chain(p.provider.iter().map(|s| &s.bundle_cid)) {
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
    // Everything that can refuse the app is asked before any of it is stored.
    app_install::may_install(home, p, fetched.get(1).map(|t| &t.0))?;
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    for (bundle, ..) in &fetched {
        let cid = bundle.cid().to_string();
        crate::bundle_admission::check_bundle_not_revoked(&withdrawn, &cid, &p.publisher_did)?;
    }
    let manifest = crate::bundle_admission::admit_bundle_manifest(&fetched[0].0)?.manifest;
    crate::app_data::check_asks(&p.publisher_did, &manifest)?;
    let component = fetched[0].0.entry(&manifest.entrypoint);
    let component = component.context("app_cannot_open")?.to_vec();
    ComponentProvider::check_v2_startable(component)
        .await
        .map_err(|error| {
            tracing::warn!(%error, app = %p.name, "The published app cannot open");
            anyhow::anyhow!("app_cannot_open")
        })?;
    // The helper goes first, because the app is refused without it.
    let asked = crate::provider_install::waiting(home)?;
    let installed = async {
        for (_, folder, sig, _temp) in fetched.into_iter().rev() {
            stage_cmd::stage_bundle(runtime, home, &folder, &sig).await?;
        }
        // The one list of installed apps. Home launches, updates and removes from it.
        app_install::install_or_update_staged_app(runtime, home, &p.bundle_cid).await
    }
    .await;
    if installed.is_err() {
        // Storing can still fail. Nobody is asked about a helper without its app.
        let mut new = crate::provider_install::waiting(home).unwrap_or_default();
        new.retain(|cid| !asked.contains(cid) && p.provider.iter().any(|h| h.bundle_cid == *cid));
        if let Err(error) = app_install::drop_unlisted_helpers(home, &new).await {
            tracing::warn!(%error, app = %p.name, "The helper of a refused app stays");
        }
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
