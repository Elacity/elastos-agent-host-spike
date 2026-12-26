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
    let program = admitted.kind == BundleKind::Program;
    ensure!(program && m.uses_bounded_bus(), "app_requires_bus_v2");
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
        access: m.access,
        wit_interfaces: m.wit_interfaces,
        bus_contract: m.bus_contract,
    })
}
const TOO_MANY_NAMES: &str =
    "Other Homes show 8 apps of one publisher, and you offer 8 already. This app was not published. A new version of an app that you offer can always be published. \
     An app makes room when you have withdrawn every version of it that you offer. `elastos catalog revoke` withdraws one version and lists what you still offer. \
     A withdrawn version also stops for the people who have it.";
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
    let name = preview(&built, key.did(), holder.clone(), 0, String::new())?.name;
    let homes_own = crate::runtime::reserved_resident_name(&name);
    ensure!(!homes_own, crate::app_install::CHOOSE_ANOTHER_NAME);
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
    let names = carrier::offered_names(home);
    let shown = names.len() < MAX_NAMES || names.contains(&name);
    ensure!(shown, TOO_MANY_NAMES);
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
    let path = root.join(format!("{cid}.notice"));
    crate::auth_state_files::write_secret_bytes_atomic(&path, &serde_json::to_vec(&notice)?)?;
    // The notice is there first, so one write of the list puts this version in
    // the place of the one before.
    carrier::record_published_bundle(home, &cid)?;
    Ok(notice)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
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

    /// An app with the manifest that `capsule init` writes, as a build leaves it.
    pub(crate) fn built_from_init(root: &Path, name: &str) -> Result<PathBuf> {
        crate::init::init_bus2_capsule_in(root, name)?;
        let (project, folder) = (root.join(name), root.join(format!("{name}-bundle")));
        fs::create_dir(&folder)?;
        fs::copy(project.join("capsule.json"), folder.join("capsule.json"))?;
        let wat = include_str!("../../../tests/fixtures/components/v2-resident.wat")
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0");
        let program = folder.join(format!("{name}.component.wasm"));
        fs::write(program, wat::parse_str(wat)?)?;
        Ok(folder)
    }

    fn publish(home: &Path, folder: &Path) -> Result<CapsuleAnnouncementV1> {
        let holder = publisher_key::open_publisher_key(home)?.did().to_string();
        publish_signed_third_party_bundle(home, holder, folder)
    }

    fn version(folder: &Path, version: &str) -> Result<PathBuf> {
        let file = folder.join("capsule.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&file)?)?;
        manifest["version"] = json!(version);
        fs::write(file, manifest.to_string())?;
        Ok(folder.to_path_buf())
    }

    /// The Guide sends an app from `capsule init` through its build to this
    /// publish. Another Home accepts the notice. An app of the earlier interface
    /// is still refused.
    #[test]
    fn an_app_from_capsule_init_is_offered_to_other_homes() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let notice = publish(&home, &built_from_init(work, "notes")?)?;
        assert_eq!(carrier::offered(&home), [notice.bundle_cid()]);
        MarketplaceCapsuleDiscovery::default().receive(&serde_json::to_string(&notice)?)?;

        let earlier = built(work, "earlier")?;
        let manifest = crate::runtime::tests::component_manifest_json("earlier");
        fs::write(earlier.join("capsule.json"), manifest)?;
        assert!(publish(&home, &earlier).is_err());
        assert_eq!(carrier::offered(&home), [notice.bundle_cid()]);
        Ok(())
    }

    fn catalog(home: &Path) -> Result<Vec<u8>> {
        let root = elastos_common::localhost::publisher_root_path(home);
        Ok(fs::read(root.join("app-catalog.json"))?)
    }

    /// A price is read for the item that the offer names. The install makes the
    /// offer again from the app itself, so another item there is another offer.
    #[test]
    fn an_offer_names_the_item_that_opens_a_paid_app() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let free = json!(publish(&home, &built(work, "free")?)?);
        assert!(free["payload"].get("access").is_none(), "{free}");
        let folder = built(work, "paid")?;
        let mut manifest: Value = serde_json::from_slice(&fs::read(folder.join("capsule.json"))?)?;
        let item = json!({"chain": "base-mainnet", "contract": format!("0x{}", "ab".repeat(20)), "item_id": "7"});
        manifest["access"] = item.clone();
        fs::write(folder.join("capsule.json"), manifest.to_string())?;
        let notice = publish(&home, &folder)?;
        let p = &notice.payload;
        assert_eq!(json!(p)["access"], item);
        let stored = staged_bundle(&home.join("marketplace-published").join(&p.bundle_cid))?;
        let again = preview(
            &stored,
            &p.publisher_did,
            p.holder_did.clone(),
            p.published_at,
            p.detached_signature.clone(),
        )?;
        assert_eq!(json!(again), json!(p));
        let mut other = p.clone();
        other.access.as_mut().context("no item")?.item_id = "8".into();
        assert_ne!(json!(again), json!(other));
        Ok(())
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
        // So can a newer version of it, which needs no other place.
        version(&first, "9.0.0")?;
        let newer = publish(&home, &first)?;
        assert_ne!(newer.bundle_cid(), cid);
        assert_eq!(carrier::offered(&home), [newer.bundle_cid()]);
        // A withdrawal gives the place back.
        assert!(publish(&home, &built(work, "one-more")?).is_err());
        crate::app_catalog::publish_catalog_revocation(&home, newer.bundle_cid(), "A fault")?;
        publish(&home, &built(work, "one-more")?)?;
        Ok(())
    }

    /// The manifest of `capsule init` names each interface package and no whole
    /// contract. The app is offered with these same names, and another Home takes
    /// the offer. It takes none whose names it does not have, or that mixes both.
    #[test]
    fn a_new_app_is_offered_with_the_interfaces_it_names() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let folder = built(work, "made")?;
        crate::init::init_bus2_capsule_in(work, "notes")?;
        let manifest = fs::read(work.join("notes/capsule.json"))?;
        fs::write(folder.join("capsule.json"), &manifest)?;
        fs::rename(
            folder.join("app.component.wasm"),
            folder.join("notes.component.wasm"),
        )?;
        let named = serde_json::from_slice::<Value>(&manifest)?["wit_interfaces"].take();

        let offer = publish(&home, &folder)?;
        let sent = json!(offer);
        assert_eq!(sent["payload"]["wit_interfaces"], named);
        assert_eq!(sent["payload"].get("bus_contract"), None);
        MarketplaceCapsuleDiscovery::default().receive(&sent.to_string())?;

        let key = publisher_key::open_publisher_key(&home)?;
        let (core, ui) = ("elastos:core@0.1", "elastos:ui@0.2");
        let of = |id: &str| named[id].clone();
        for (names, contract) in [
            (json!({}), None),
            (json!({ ui: of(ui) }), None),
            (json!({ core: of(ui) }), None),
            (json!({ core: of(core), "elastos:later@0.1": of(ui) }), None),
            (json!({}), Some(elastos_common::ELASTOS_BUS_V1_CONTRACT)),
            (named.clone(), Some(elastos_common::ELASTOS_BUS_V2_CONTRACT)),
        ] {
            let mut listing = offer.payload.clone();
            listing.wit_interfaces = serde_json::from_value(names)?;
            listing.bus_contract = contract.map(String::from);
            let refused = sign_capsule_announcement(&key, listing).err().unwrap();
            assert_eq!(refused.to_string(), "invalid_announcement");
        }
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

    /// Every Home shows eight apps of one publisher. The ninth is refused with
    /// the reason, and nothing of it is stored. The eight can go on. One of them
    /// makes room when each version of it that is offered is withdrawn.
    #[test]
    fn a_ninth_app_is_refused_and_a_new_version_is_not() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let mut seen = MarketplaceCapsuleDiscovery::default();
        let mut cids = vec![];
        for at in 0..MAX_NAMES {
            let notice = publish(&home, &built(work, &format!("app-{at}"))?)?;
            seen.receive(&serde_json::to_string(&notice)?)?;
            cids.push(notice.bundle_cid().to_string());
        }
        assert_eq!(seen.entries().len(), 8);
        let before = (fs::read(home.join(INDEX))?, catalog(&home)?);
        let refused = publish(&home, &built(work, "app-8")?).err().unwrap();
        assert_eq!(refused.to_string(), TOO_MANY_NAMES);
        assert_eq!((fs::read(home.join(INDEX))?, catalog(&home)?), before);
        let next = publish(&home, &version(&built(work, "app-3")?, "0.2.0")?)?;
        assert!(!carrier::offered(&home).contains(&cids[3]));
        // An earlier release of Home kept both versions on the list.
        cids.push(next.bundle_cid().to_string());
        keep_on_the_list(&home, &cids)?;

        let withdraw = |cid: &str| crate::app_catalog::withdraw_app(&home, cid, "Ended", false);
        let (_, told) = withdraw(next.bundle_cid())?;
        assert!(told.contains(&format!("  {}", cids[3])), "{told}");
        let refused = publish(&home, &built(work, "app-8")?).err().unwrap();
        let every = "when you have withdrawn every version of it that you offer.";
        assert!(refused.to_string().contains(every), "{refused}");
        withdraw(&cids[3])?;
        publish(&home, &built(work, "app-8")?)?;
        assert_eq!(carrier::offered_names(&home).len(), MAX_NAMES);
        Ok(())
    }

    /// No Home installs an app with one of Home's own names.
    #[test]
    fn a_name_that_every_home_refuses_is_not_published() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let home = home.path().canonicalize()?;
        let refused = publish(&home, &built(work.path(), "homework")?)
            .err()
            .unwrap();
        assert_eq!(refused.to_string(), crate::app_install::CHOOSE_ANOTHER_NAME);
        assert!(!home.join("marketplace-published").exists());
        Ok(())
    }

    /// The list as an earlier release of Home left it, with every version.
    fn keep_on_the_list(home: &Path, cids: &[String]) -> Result<()> {
        let rows = cids.iter().map(|cid| json!({ "cid": cid }));
        let mut index: Value = serde_json::from_slice(&fs::read(home.join(INDEX))?)?;
        index["bundles"] = rows.collect();
        Ok(fs::write(home.join(INDEX), index.to_string())?)
    }

    fn listed_as(home: &Path, cid: &str) -> String {
        let slot = home.join("marketplace-published").join(cid);
        let manifest = fs::read(slot.join("capsule.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        manifest["name"].as_str().unwrap().to_string()
    }

    /// An earlier release of Home kept every version on its list of 64 places.
    /// Another app takes the place of a withdrawn one there first, and then that
    /// of the oldest version that a newer one replaced. What is offered in its
    /// newest version keeps its place. A new version takes the places of all
    /// earlier versions of its app.
    #[test]
    fn a_full_list_makes_room_for_a_new_version() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let other = publish(&home, &built(work, "other")?)?;
        let notes = built(work, "notes")?;
        let mut cids = vec![other.bundle_cid().to_string()];
        for minor in 1..64 {
            let notice = publish(&home, &version(&notes, &format!("0.{minor}.0"))?)?;
            cids.push(notice.bundle_cid().to_string());
        }
        let listed = || -> Result<Vec<String>> {
            let index: Value = serde_json::from_slice(&fs::read(home.join(INDEX))?)?;
            let rows = index["bundles"].as_array().context("no list")?;
            Ok(rows
                .iter()
                .map(|row| row["cid"].as_str().unwrap().to_string())
                .collect())
        };
        assert_eq!(listed()?, [cids[0].clone(), cids[63].clone()]);
        crate::app_catalog::publish_catalog_revocation(&home, &cids[5], "A fault")?;
        keep_on_the_list(&home, &cids)?;
        for (name, leaves) in [("third", 5), ("fourth", 1), ("fifth", 1)] {
            let notice = publish(&home, &built(work, name)?)?;
            cids.remove(leaves);
            cids.push(notice.bundle_cid().to_string());
            assert_eq!(listed()?, cids, "{name}");
            assert_eq!(carrier::offered(&home), cids);
        }
        let mut names = carrier::offered_names(&home);
        names.sort_unstable();
        assert_eq!(names, ["fifth", "fourth", "notes", "other", "third"]);
        let notice = publish(&home, &version(&notes, "0.64.0")?)?;
        cids.retain(|cid| listed_as(&home, cid) != "notes");
        cids.push(notice.bundle_cid().to_string());
        assert_eq!(listed()?, cids);
        assert_eq!(cids.len(), 5);
        Ok(())
    }

    /// Home offers one version of an app, the one that was published last. When
    /// that one is withdrawn, the version before it does not come back by
    /// itself. The publisher can publish it again.
    #[test]
    fn an_earlier_version_is_not_offered_again_after_a_withdrawal() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        let offers = || carrier::offered(&home);
        let other = publish(&home, &built(work, "letters")?)?;
        let notes = built(work, "notes")?;
        version(&notes, "0.1.0")?;
        let first = publish(&home, &notes)?;
        assert_eq!(offers(), [other.bundle_cid(), first.bundle_cid()]);
        version(&notes, "0.2.0")?;
        let second = publish(&home, &notes)?;
        assert_eq!(offers(), [other.bundle_cid(), second.bundle_cid()]);
        // Home keeps its copy of the earlier one.
        let stored = home.join("marketplace-published").join(first.bundle_cid());
        assert!(stored.is_dir());

        crate::app_catalog::publish_catalog_revocation(&home, second.bundle_cid(), "A fault")?;
        assert_eq!(offers(), [other.bundle_cid()]);
        version(&notes, "0.1.0")?;
        assert_eq!(publish(&home, &notes)?.bundle_cid(), first.bundle_cid());
        assert_eq!(offers(), [other.bundle_cid(), first.bundle_cid()]);
        Ok(())
    }

    /// Other Homes show eight apps of one publisher. Home says so at the ninth
    /// and publishes nothing. Each of the eight can still have a new version.
    #[test]
    fn a_ninth_app_is_refused_and_the_eight_can_go_on() -> Result<()> {
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (home, work) = (home.path().canonicalize()?, work.path());
        for i in 0..MAX_NAMES {
            publish(&home, &built(work, &format!("app-{i}"))?)?;
        }
        let before = (carrier::offered(&home), catalog(&home)?);
        let ninth = built(work, "ninth")?;
        let refused = publish(&home, &ninth).err().unwrap().to_string();
        assert_eq!(refused, TOO_MANY_NAMES);
        assert_eq!((carrier::offered(&home), catalog(&home)?), before);

        version(&work.join("app-3"), "0.2.0")?;
        let newer = publish(&home, &work.join("app-3"))?;
        let offers = carrier::offered(&home);
        assert_eq!(offers.len(), 8);
        assert!(offers.contains(&newer.bundle_cid().to_string()));
        crate::app_catalog::publish_catalog_revocation(&home, newer.bundle_cid(), "A fault")?;
        publish(&home, &ninth)?;
        Ok(())
    }
}
