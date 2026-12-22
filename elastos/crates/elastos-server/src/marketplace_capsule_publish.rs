use crate::{
    bundle_admission::*, carrier, marketplace_capsule_discovery::*,
    provider_install::install_request_from_surface, publisher_key, stage_cmd::staged_bundle,
};
use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::CheckedBundle;
use std::{fs, path::Path};
pub(crate) fn preview(
    app: &CheckedBundle,
    service: Option<&CheckedBundle>,
    did: &str,
    holder: String,
    published_at: u64,
    detached_signature: String,
) -> Result<Listing> {
    for b in service.into_iter().chain([app]) {
        admit_module_record(b, did)?;
    }
    let admitted = admit_bundle_manifest(app)?;
    let m = admitted.manifest;
    let v2 = m.bus_contract.as_deref() == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT);
    let program = admitted.kind == BundleKind::Program;
    ensure!(program && v2, "app_requires_bus_v2");
    let pins = pinned_provider_cids(app)?;
    let pin = service.map(|b| b.cid().to_string());
    ensure!(pins == pin.as_slice(), "provider_pin_mismatch");
    let mut listing = Listing {
        schema: SCHEMA.into(),
        publisher_did: did.into(),
        holder_did: holder,
        published_at,
        detached_signature,
        publisher_fingerprint: publisher_key::fingerprint(&crate::crypto::decode_did_key(did)?),
        bundle_cid: app.cid().to_string(),
        name: m.name,
        version: m.version,
        description: m.description,
        asks: m.asks,
        bus_contract: m.bus_contract.context("missing contract")?,
        provider: None,
        provider_authority: None,
        provides: None,
        provider_asks: None,
    };
    if let Some(b) = service {
        let s = admit_staged_provider(b)?.context("provider_required")?;
        let leaf = s.kind == BundleKind::Provider && s.pins.is_empty();
        let named = admitted.pins[0].0 == s.manifest.name;
        ensure!(leaf && named, "provider_pin_mismatch");
        let cid = b.cid().to_string();
        listing.provider = Some(install_request_from_surface(&cid, did, &s.surface)?);
        listing.provider_asks = Some(s.surface.needs);
        listing.provider_authority = s.surface.authority;
        listing.provides = s.surface.provides;
    }
    Ok(listing)
}
/// Sign and store an app this Home offers. A running Home announces what is
/// stored here, so this is also the whole of the command-line publish.
pub fn publish_signed_third_party_bundle(
    home: &Path,
    holder: String,
    folder: &Path,
    provider: Option<&Path>,
) -> Result<CapsuleAnnouncementV1> {
    let app = staged_bundle(folder)?;
    let service = provider.map(staged_bundle).transpose()?;
    let key = publisher_key::open_publisher_key(home)?;
    let cid = app.cid().to_string();
    let sk = key.signing_key();
    let signature =
        crate::crypto::domain_separated_sign(sk, BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes()).0;
    let now = crate::auth::now_ts();
    let listing = preview(&app, service.as_ref(), key.did(), holder, now, signature)?;
    let notice = sign_capsule_announcement(&key, listing)?;
    let root = home.join("marketplace-published");
    crate::auth_state_files::ensure_regular_auth_parent(home, &root)?;
    for bundle in service.iter().chain([&app]) {
        let id = bundle.cid().to_string();
        let slot = root.join(&id);
        if slot.try_exists()? {
            let current = staged_bundle(&slot)?.cid();
            ensure!(current == bundle.cid(), "published_slot_mismatch");
        } else {
            let temp = tempfile::tempdir_in(&root)?;
            for entry in bundle.entries() {
                let dest = temp.path().join(&entry.path);
                fs::create_dir_all(dest.parent().context("bundle path")?)?;
                fs::write(&dest, &entry.content)?;
                let mut mode = dest.metadata()?.permissions();
                mode.set_readonly(true);
                fs::set_permissions(dest, mode)?;
            }
            fs::rename(temp.path(), &slot)?;
        }
        let signed =
            publisher_key::sign_bundle(home, &slot, Some(&root.join(format!("{id}.sig.json"))))?;
        let matches = signed.cid == id && signed.signer_did == key.did();
        ensure!(matches, "published_slot_mismatch");
        carrier::record_published_bundle(home, &id)?;
    }
    // The same version goes into the signed catalog with its helper, so Homes
    // that installed an earlier one get both with a refresh. An older version
    // is refused here.
    crate::app_catalog::publish_app_and_helper(home, folder, provider)?;
    let path = root.join(format!("{cid}.notice"));
    crate::auth_state_files::write_secret_bytes_atomic(&path, &serde_json::to_vec(&notice)?)?;
    Ok(notice)
}
