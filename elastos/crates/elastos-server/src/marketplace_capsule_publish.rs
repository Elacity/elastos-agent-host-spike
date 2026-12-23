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
/// How the name of a private copy starts.
const COPY: &str = ".publish-";

/// Sign and store an app this Home offers. A running Home announces what is
/// stored here, so this is also the whole of the command-line publish.
///
/// Signing adds the publisher's record to an app, and that gives it another
/// content ID. So this Home signs a copy of its own first and offers that. The
/// person's folder stays as it is, whatever happens here. The same app signed
/// again with the same key has the same content ID.
pub fn publish_signed_third_party_bundle(
    home: &Path,
    holder: String,
    folder: &Path,
) -> Result<CapsuleAnnouncementV1> {
    // The one read of the folder, within the limits of an app and without links.
    let built = staged_bundle(folder)?;
    let key = publisher_key::open_publisher_key(home)?;
    // Most refusals come here, before anything is written.
    preview(&built, key.did(), holder.clone(), 0, String::new())?;
    let root = home.join("marketplace-published");
    crate::auth_state_files::ensure_regular_auth_parent(home, &root)?;
    // Only what the published list names is ever offered. One publish works
    // here at a time, so any other copy was left by a command that was killed.
    let lock =
        crate::auth_state_files::open_regular_lock_file(&root.join("publish.lock"), "publish")?;
    let _lock = crate::host_lock::FileLock::exclusive(lock)?;
    for left in fs::read_dir(&root)? {
        let left = left?;
        if left.file_type()?.is_dir() && left.file_name().to_string_lossy().starts_with(COPY) {
            fs::remove_dir_all(left.path())?;
        }
    }
    let temp = tempfile::Builder::new().prefix(COPY).tempdir_in(&root)?;
    let copy = temp.path().join("app");
    fs::create_dir(&copy)?;
    for entry in built.entries() {
        let dest = copy.join(&entry.path);
        fs::create_dir_all(dest.parent().context("bundle path")?)?;
        fs::write(&dest, &entry.content)?;
    }
    let sealed = publisher_key::sign_bundle(home, &copy, Some(&temp.path().join("sig.json")))?;
    let app = staged_bundle(&copy)?;
    let cid = app.cid().to_string();
    let matches = sealed.cid == cid && sealed.signer_did == key.did();
    ensure!(matches, "published_slot_mismatch");
    let sk = key.signing_key();
    let signature =
        crate::crypto::domain_separated_sign(sk, BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes()).0;
    let now = crate::auth::now_ts();
    let listing = preview(&app, key.did(), holder, now, signature)?;
    let notice = sign_capsule_announcement(&key, listing)?;
    // Whatever can refuse this app does so before Home stores or offers it.
    // The same version goes into the signed catalog, so Homes that installed an
    // earlier one get it with a refresh. An older version is refused here.
    carrier::has_room_for_bundle(home, &app)?;
    crate::app_catalog::publish_catalog_app(home, &copy)?;
    let slot = root.join(&cid);
    if slot.try_exists()? {
        let current = staged_bundle(&slot)?.cid();
        ensure!(current == app.cid(), "published_slot_mismatch");
    } else {
        for entry in app.entries() {
            let file = copy.join(&entry.path);
            let mut mode = file.metadata()?.permissions();
            mode.set_readonly(true);
            fs::set_permissions(file, mode)?;
        }
        fs::rename(&copy, &slot)?;
    }
    let signed =
        publisher_key::sign_bundle(home, &slot, Some(&root.join(format!("{cid}.sig.json"))))?;
    let matches = signed.cid == cid && signed.signer_did == key.did();
    ensure!(matches, "published_slot_mismatch");
    carrier::record_published_bundle(home, &cid)?;
    let path = root.join(format!("{cid}.notice"));
    crate::auth_state_files::write_secret_bytes_atomic(&path, &serde_json::to_vec(&notice)?)?;
    Ok(notice)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::PathBuf;

    const INDEX: &str = "marketplace-published-capsules.json";

    /// An app as a build leaves it: nobody has signed it.
    fn built(root: &Path, name: &str) -> Result<PathBuf> {
        let folder = root.join(name);
        fs::create_dir_all(&folder)?;
        let mut manifest: Value =
            serde_json::from_str(&crate::runtime::tests::component_manifest_json(name))?;
        manifest["bus_contract"] = json!(elastos_common::ELASTOS_BUS_V2_CONTRACT);
        manifest["wit_world_sha256"] = json!(elastos_common::elastos_bus_v2_wit_sha256());
        fs::write(folder.join("capsule.json"), manifest.to_string())?;
        let wat = include_str!("../../../tests/fixtures/components/v2-resident.wat");
        fs::write(folder.join("app.component.wasm"), wat::parse_str(wat)?)?;
        Ok(folder)
    }

    fn publish(home: &Path, folder: &Path) -> Result<CapsuleAnnouncementV1> {
        let holder = publisher_key::open_publisher_key(home)?.did().to_string();
        publish_signed_third_party_bundle(home, holder, folder)
    }

    fn catalog(home: &Path) -> Result<Vec<u8>> {
        let root = elastos_common::localhost::publisher_root_path(home);
        Ok(fs::read(root.join("app-catalog.json"))?)
    }

    /// A Home offers 64 apps. One more is refused before Home stores, lists or
    /// catalogs it. An app on the list can still be published again.
    #[test]
    fn a_full_list_refuses_one_more_app_before_it_is_stored() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let first = built(work, "first")?;
        let cid = publish(&home, &first)?.bundle_cid().to_string();
        let mut index: Value = serde_json::from_slice(&fs::read(home.join(INDEX))?)?;
        let listed = index["bundles"].as_array_mut().context("no list")?;
        let filler = built(work, "filler")?;
        while listed.len() < 64 {
            fs::write(filler.join("number"), listed.len().to_string())?;
            listed.push(json!({"cid": crate::stage_cmd::bundle_cid(&filler)?}));
        }
        fs::write(home.join(INDEX), index.to_string())?;
        let state = || -> Result<_> {
            let names = fs::read_dir(home.join("marketplace-published"))?;
            let mut names = names
                .map(|entry| Ok(entry?.file_name()))
                .collect::<Result<Vec<_>>>()?;
            names.sort_unstable();
            Ok((names, fs::read(home.join(INDEX))?, catalog(&home)?))
        };
        let before = state()?;
        let refused = publish(&home, &built(work, "one-more")?).err().unwrap();
        assert_eq!(refused.to_string(), "published capsule store is full");
        assert_eq!(state()?, before);
        assert_eq!(publish(&home, &first)?.bundle_cid(), cid);
        Ok(())
    }

    /// A publish was killed when the catalog had the app already and Home had
    /// stored nothing, or only the app without its signature. Home does not
    /// offer it then. The same command again finishes the work.
    #[test]
    fn the_same_publish_again_finishes_one_that_was_killed() -> Result<()> {
        for stored in [false, true] {
            let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let (home, work) = (home.path().canonicalize()?, work.path());
            let folder = built(work, "notes")?;
            let copy = built(&work.join("copy"), "notes")?;
            let cid = publisher_key::sign_bundle(&home, &copy, None)?.cid;
            crate::app_catalog::publish_catalog_app(&home, &copy)?;
            let slots = home.join("marketplace-published");
            if stored {
                crate::auth_state_files::ensure_regular_auth_parent(&home, &slots)?;
                fs::create_dir(slots.join(&cid))?;
                for file in fs::read_dir(&copy)? {
                    let file = file?;
                    let dest = slots.join(&cid).join(file.file_name());
                    fs::copy(file.path(), &dest)?;
                    let mut mode = dest.metadata()?.permissions();
                    mode.set_readonly(true);
                    fs::set_permissions(dest, mode)?;
                }
            }
            assert!(!home.join(INDEX).exists());

            assert_eq!(publish(&home, &folder)?.bundle_cid(), cid, "{stored}");
            assert!(!folder.join("record.json").exists());
            assert!(fs::read_to_string(home.join(INDEX))?.contains(&cid));
            assert_eq!(crate::stage_cmd::bundle_cid(&slots.join(&cid))?, cid);
            for file in ["sig.json", "notice"] {
                assert!(slots.join(format!("{cid}.{file}")).is_file(), "{file}");
            }
        }
        Ok(())
    }
}
