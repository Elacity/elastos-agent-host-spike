use crate::{
    bundle_admission::*, carrier, marketplace_capsule_discovery::*, publisher_key,
    stage_cmd::staged_bundle,
};
use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::CheckedBundle;
use std::{fs, path::Path};
pub(crate) fn preview(
    app: &CheckedBundle,
    did: &str,
    holder: String,
    published_at: u64,
    detached_signature: String,
) -> Result<Listing> {
    admit_module_record(app, did)?;
    let admitted = admit_bundle_manifest(app)?;
    let m = admitted.manifest;
    let v2 = m.bus_contract.as_deref() == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT);
    let program = admitted.kind == BundleKind::Program;
    ensure!(program && v2, "app_requires_bus_v2");
    ensure!(admitted.pins.is_empty(), crate::app_install::NEEDS_HELPER);
    Ok(Listing {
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
    })
}
/// Sign and store an app this Home offers. A running Home announces what is
/// stored here, so this is also the whole of the command-line publish.
pub fn publish_signed_third_party_bundle(
    home: &Path,
    holder: String,
    folder: &Path,
) -> Result<CapsuleAnnouncementV1> {
    let built = staged_bundle(folder)?;
    let key = publisher_key::open_publisher_key(home)?;
    // An app that nobody may offer stays as it was built.
    preview(&built, key.did(), holder.clone(), 0, String::new())?;
    // Signing adds the publisher's record to the app, so the content ID is
    // known only afterwards.
    let scratch = tempfile::tempdir_in(home.join("publisher"))?;
    let sealed = publisher_key::sign_bundle(home, folder, Some(&scratch.path().join("sig.json")))?;
    let app = staged_bundle(folder)?;
    let cid = app.cid().to_string();
    ensure!(cid == sealed.cid, "Bundle changed after signing");
    let sk = key.signing_key();
    let signature =
        crate::crypto::domain_separated_sign(sk, BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes()).0;
    let now = crate::auth::now_ts();
    let listing = preview(&app, key.did(), holder, now, signature)?;
    let notice = sign_capsule_announcement(&key, listing)?;
    let root = home.join("marketplace-published");
    crate::auth_state_files::ensure_regular_auth_parent(home, &root)?;
    let slot = root.join(&cid);
    if slot.try_exists()? {
        let current = staged_bundle(&slot)?.cid();
        ensure!(current == app.cid(), "published_slot_mismatch");
    } else {
        let temp = tempfile::tempdir_in(&root)?;
        for entry in app.entries() {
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
        publisher_key::sign_bundle(home, &slot, Some(&root.join(format!("{cid}.sig.json"))))?;
    let matches = signed.cid == cid && signed.signer_did == key.did();
    ensure!(matches, "published_slot_mismatch");
    carrier::record_published_bundle(home, &cid)?;
    // The same version goes into the signed catalog, so Homes that installed an
    // earlier one get it with a refresh. An older version is refused here.
    crate::app_catalog::publish_catalog_app(home, folder)?;
    let path = root.join(format!("{cid}.notice"));
    crate::auth_state_files::write_secret_bytes_atomic(&path, &serde_json::to_vec(&notice)?)?;
    Ok(notice)
}
