//! `elastos stage-bundle`: put a signed bundle into this Home's store of
//! bundles named by CID.
//!
//! The store is `<data_dir>/capsules/by-cid/`: a folder `<cid>/` with the
//! bundle's files and a file `<cid>.sig.json` beside it with the publisher's
//! signature. Only this command writes there, and only bytes it has checked.
//! Staging starts nothing; a later start checks the slot again and trusts
//! nothing this command did.

use std::fs;
use std::path::Path;

use elastos_bundle_identity::{
    checked_bundle_within, checked_bundle_within_reported, Budget, CheckedBundle, LabCid,
    WalkReport,
};

use crate::bundle_admission::{
    bundle_signature_path, bundle_slot, walk_refusal, AcceptedSignature, BundleRefusal,
    BUNDLE_WALK_BUDGET,
};
use crate::runtime::Runtime;
use elastos_compute::CapsuleHandle;

// Staging retains its 4,096-entry limit before signature admission. Release
// archives can have more entries; the remaining walk limits are shared.
pub(crate) const STAGING_BUNDLE_WALK_BUDGET: Budget = Budget {
    max_entries: 4_096,
    ..BUNDLE_WALK_BUDGET
};

/// What staging did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// The bundle's name: the CID of the files that were walked.
    pub cid: String,
    /// The publisher whose signature over that name was checked.
    pub signer_did: String,
    /// False when the slot already held this bundle and was left alone.
    pub files_written: bool,
    /// Empty folders the walk listed and did not store, sorted by path.
    pub empty_folders: Vec<String>,
}

/// The name a publisher signs: the CID of the bundle in `folder`, from the
/// same walk under the same limits as staging. It checks no signature and
/// stages nothing.
pub(crate) fn staged_bundle(folder: &Path) -> Result<CheckedBundle, BundleRefusal> {
    Ok(staged_walk(folder)?.0)
}

/// The same walk with what it counted, for an admission that shares its budget.
pub(crate) fn staged_walk(folder: &Path) -> Result<(CheckedBundle, WalkReport), BundleRefusal> {
    let mut report = WalkReport::default();
    let bundle = checked_bundle_within_reported(folder, STAGING_BUNDLE_WALK_BUDGET, &mut report)
        .map_err(walk_refusal)?;
    Ok((bundle, report))
}

pub fn bundle_cid(folder: &Path) -> Result<String, BundleRefusal> {
    staged_bundle(folder).map(|bundle| bundle.cid().to_string())
}

/// A legacy Component folder selects a staged bundle by its walked CID.
/// Execution uses only the staged slot, after its publisher and full pinned
/// closure pass the same checks as `run --bundle`.
pub async fn run_staged_folder(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    args: Vec<String>,
) -> Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
    run_staged_folder_expected(runtime, data_dir, folder, args, None).await
}

pub async fn run_staged_folder_expected(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    args: Vec<String>,
    expected_cid: Option<&LabCid>,
) -> Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
    let cid = named_bundle(folder, expected_cid)?.to_string();
    runtime.run_by_bundle(data_dir, &cid, args, None).await
}

/// The name of the stored bundle that a start of `folder` uses.
pub(crate) fn named_bundle(
    folder: &Path,
    expected_cid: Option<&LabCid>,
) -> Result<LabCid, BundleRefusal> {
    match expected_cid {
        Some(asked) => bundle_named_by_asked(folder, asked),
        None => staged_bundle(folder).map(|bundle| bundle.cid()),
    }
}

/// A CID lookup has room for one extra `_elastos_object.json`. The signed payload
/// is still judged against `budget`.
pub(crate) const fn folder_walk_budget(budget: Budget, by_cid: bool) -> Budget {
    if !by_cid {
        return budget;
    }
    Budget {
        max_entries: budget.max_entries.saturating_add(1),
        max_total_bytes: budget
            .max_total_bytes
            .saturating_add(crate::content::MAX_LOCAL_OBJECT_MANIFEST_BYTES),
        max_depth: budget.max_depth,
        max_path_bytes: budget.max_path_bytes,
    }
}

const NAMING_BUNDLE_WALK_BUDGET: Budget = folder_walk_budget(STAGING_BUNDLE_WALK_BUDGET, true);

/// The CID a start may use for `folder` when the caller asked for `asked`.
///
/// Publication prints the directory CID of the signed files plus a generated
/// `_elastos_object.json`. The signature and the staged slot name the signed
/// files alone. The folder is read once and not changed.
pub(crate) fn bundle_named_by_asked(
    folder: &Path,
    asked: &LabCid,
) -> Result<LabCid, BundleRefusal> {
    let mut report = WalkReport::default();
    let bundle = checked_bundle_within_reported(folder, NAMING_BUNDLE_WALK_BUDGET, &mut report)
        .map_err(walk_refusal)?;
    identity_for_asked(&bundle, &mut report, asked, STAGING_BUNDLE_WALK_BUDGET)
}

/// Charge the closure for exactly the files named by the returned CID.
pub(crate) fn identity_for_asked(
    bundle: &CheckedBundle,
    report: &mut WalkReport,
    asked: &LabCid,
    limit: Budget,
) -> Result<LabCid, BundleRefusal> {
    let transport = crate::content::CONTENT_OBJECT_MANIFEST_PATH;
    let transport_bytes = bundle.entry(transport);
    let small = transport_bytes
        .is_none_or(|bytes| bytes.len() as u64 <= crate::content::MAX_LOCAL_OBJECT_MANIFEST_BYTES);
    let omit = transport_bytes.is_some() && small;
    let payload_entries = report.entries.saturating_sub(usize::from(omit));
    let payload_bytes = report.bytes.saturating_sub(match transport_bytes {
        Some(bytes) if omit => bytes.len() as u64,
        _ => 0,
    });
    let full_fits = report.entries <= limit.max_entries && report.bytes <= limit.max_total_bytes;
    let payload_fits =
        payload_entries <= limit.max_entries && payload_bytes <= limit.max_total_bytes;
    if !full_fits && !payload_fits {
        return Err(walk_over(report.entries, limit));
    }
    let full = bundle.cid();
    let payload = if omit {
        bundle
            .cid_replacing(transport, None)
            .map_err(walk_refusal)?
    } else {
        full
    };
    // A real publication also matches the full folder CID. Prefer the
    // signed payload, and reuse its counts for the remaining closure.
    let staging = STAGING_BUNDLE_WALK_BUDGET;
    if payload_fits
        && (payload == *asked
            || (small
                && payload_entries <= staging.max_entries
                && payload_bytes <= staging.max_total_bytes
                && crate::content::publication_cid(bundle).ok() == Some(*asked)))
    {
        report.entries = payload_entries;
        report.bytes = payload_bytes;
        return Ok(payload);
    }
    if full_fits && full == *asked {
        return Ok(full);
    }
    if !full_fits {
        return Err(walk_over(report.entries, limit));
    }
    Err(BundleRefusal::CidMismatch {
        asked: asked.to_string(),
        computed: full.to_string(),
    })
}

fn walk_over(entries: usize, limit: Budget) -> BundleRefusal {
    walk_refusal(elastos_bundle_identity::Refusal::OverBudget {
        limit: if entries > limit.max_entries {
            "entries"
        } else {
            "total bytes"
        },
        path: ".".into(),
    })
}

/// Stage the bundle in `folder`, signed by the file at `signature`, into the
/// store of the Home at `data_dir`, against the keys `runtime` trusts.
pub async fn stage_bundle(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    signature: &Path,
) -> Result<Staged, BundleRefusal> {
    stage_bundle_observed(runtime, data_dir, folder, signature, || {}).await
}

/// [`stage_bundle`], telling `after_walk` when the one walk of `folder` is
/// done. Tests change the folder at that moment, as another process could.
#[rustfmt::skip]
async fn stage_bundle_observed(
    runtime: &Runtime,
    data_dir: &Path,
    folder: &Path,
    signature: &Path,
    after_walk: impl FnOnce(),
) -> Result<Staged, BundleRefusal> {
    // Enforce all walk limits before checking whether a signature exists.
    // The one walk of the source. Everything written below comes from this
    // value; the folder is not read again. Empty folders are named, not stored.
    let mut report = WalkReport::default();
    let bundle = checked_bundle_within_reported(folder, STAGING_BUNDLE_WALK_BUDGET, &mut report)
        .map_err(walk_refusal)?;
    after_walk();
    let cid = bundle.cid();

    // Admit the signed root and its pins before the lifecycle lock can create
    // the store. Persist only the root bytes and signature we checked.
    let (accepted, provider) = runtime
        .admit_staged_bundle(signature, &bundle, &report, STAGING_BUNDLE_WALK_BUDGET, data_dir)
        .await?;

    // Wait up to 10 s for another process that holds the signature lock.
    // The list is read only after this lock is held.
    let _lifecycle = crate::app_install::wait_for_signature_lock(data_dir)
        .await
        .map_err(|e| BundleRefusal::Store(e.to_string()))?;
    if let Some(provider) = &provider {
        let service = crate::outside_services::Service::of(&bundle, provider, &accepted.signer_did)?;
        if let Some(service) = service {
            service.program_here()?;
            crate::outside_services::kept::may_come(data_dir, &service, &cid.to_string())
                .map_err(|e| BundleRefusal::ServiceRefused(e.to_string()))?;
        }
    }
    let _no_update = hold_off_updates(data_dir)?;
    // Hold install custody across preflight and all bundle writes. A refused publisher
    // or unapprovable card leaves the first publisher's slot and signature intact.
    let persist = || -> anyhow::Result<bool> {
    let files_written = !stored_whole(data_dir, &cid, &accepted.signer_did)?;
    if files_written {
        write_slot(&bundle_slot(data_dir, &cid), &cid, &bundle)?;
    }

    // The signature that was just checked goes beside the slot, replacing
    // any earlier one in one step.
    let signature_path = bundle_signature_path(data_dir, &cid);
    elastos_common::durable_file::replace(&signature_path, &accepted.file, Some(0o600))
        .map_err(store)?;

    Ok(files_written)
    };
    let files_written = if let Some(provider) = provider {
        crate::provider_install::stage_provider(
            data_dir,
            &cid.to_string(),
            &accepted.signer_did,
            &provider.surface,
            Some(&provider.manifest.name),
            provider.kind,
            persist,
        )
    } else { persist() }.map_err(|e| match e.downcast::<BundleRefusal>() {
        Ok(refusal) => refusal, Err(error) => BundleRefusal::Store(error.to_string()),
    })?;
    Ok(Staged {
        cid: cid.to_string(),
        signer_did: accepted.signer_did,
        files_written,
        empty_folders: report.empty_folders,
    })
}

/// An update of Home checks that everything under `capsules/` is the same before
/// and after it changes the files of the release, and this store is a part of
/// it. So an update that is open keeps the store as it is, and while a bundle is
/// stored no update begins. Another writer may hold the lock for a moment.
fn hold_off_updates(
    data_dir: &Path,
) -> Result<Option<crate::install_transaction::InstallationGuard>, BundleRefusal> {
    use crate::install_transaction::{acquire_installed_writer_within, WriterUnavailable};
    let wait = std::time::Duration::from_secs(1);
    acquire_installed_writer_within(data_dir, wait).map_err(|error| {
        if error.is::<WriterUnavailable>() {
            return BundleRefusal::HomeIsUpdating;
        }
        BundleRefusal::Store(format!("{error:#}"))
    })
}

/// Stored files of `cid` that were changed since go into a folder of their own
/// beside the slot. An install calls this when it has got the app from its
/// publisher and checked it, so that [`stage_bundle`] can store it again.
/// Whatever else is wrong with the slot is for staging to say.
pub(crate) async fn set_changed_aside(
    data_dir: &Path,
    cid: &LabCid,
    signer: &str,
) -> Result<(), BundleRefusal> {
    let slot = bundle_slot(data_dir, cid);
    if fs::symlink_metadata(&slot).is_err() {
        return Ok(());
    }
    let _lifecycle = crate::app_install::wait_for_signature_lock(data_dir)
        .await
        .map_err(|e| BundleRefusal::Store(e.to_string()))?;
    let _no_update = hold_off_updates(data_dir)?;
    let changed =
        |why: &anyhow::Error| matches!(why.downcast_ref(), Some(BundleRefusal::SlotDiffers { .. }));
    if !stored_whole(data_dir, cid, signer).is_err_and(|why| changed(&why)) {
        return Ok(());
    }
    let store_dir = parent_of(&slot)?;
    let aside = tempfile::Builder::new()
        .prefix(".changed-")
        .tempdir_in(store_dir)
        .map_err(store)?
        .keep();
    fs::rename(&slot, aside.join(cid.to_string())).map_err(store)?;
    #[cfg(unix)]
    crate::setup::sync_path(store_dir).map_err(store)?;
    Ok(())
}

/// Whether the store already holds `cid` whole. Refuses what no approval of
/// `signer` changes: files that are installed from another publisher, and a
/// slot that holds something else. Writes nothing.
pub(crate) fn stored_whole(data_dir: &Path, cid: &LabCid, signer: &str) -> anyhow::Result<bool> {
    crate::app_install::check_staging_publisher(data_dir, &cid.to_string(), signer)?;
    let slot = bundle_slot(data_dir, cid);
    if fs::symlink_metadata(&slot).is_err() {
        return Ok(false);
    }
    // A slot is written whole, once, under its own name. One that does
    // not recompute to that name is not repaired and not replaced here.
    let found = match checked_bundle_within(&slot, STAGING_BUNDLE_WALK_BUDGET) {
        Ok(found) if found.cid() == *cid => return Ok(true),
        Ok(found) => found.cid().to_string(),
        Err(refusal) => refusal.to_string(),
    };
    Err(BundleRefusal::SlotDiffers {
        cid: cid.to_string(),
        found,
    }
    .into())
}

/// Write the checked bytes to the new slot of `cid`: into a temporary folder
/// beside it, each file read-only; that folder is walked and must give `cid`
/// before it is renamed into place. A failure on the way leaves no slot.
fn write_slot(slot: &Path, cid: &LabCid, bundle: &CheckedBundle) -> Result<(), BundleRefusal> {
    let store_dir = parent_of(slot)?;
    fs::create_dir_all(store_dir).map_err(store)?;
    let staging = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(store_dir)
        .map_err(store)?;
    for entry in bundle.entries() {
        // The walk refused every path with an empty, `.` or `..` part.
        let path = staging.path().join(&entry.path);
        fs::create_dir_all(parent_of(&path)?).map_err(store)?;
        fs::write(&path, &entry.content).map_err(store)?;
        let mut permissions = fs::metadata(&path).map_err(store)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).map_err(store)?;
    }
    let written =
        checked_bundle_within(staging.path(), STAGING_BUNDLE_WALK_BUDGET).map_err(walk_refusal)?;
    if written.cid() != *cid {
        return Err(BundleRefusal::SlotDiffers {
            cid: cid.to_string(),
            found: written.cid().to_string(),
        });
    }
    // A slot under its name is never repaired, so its files are on the disk
    // before the name is.
    #[cfg(unix)]
    crate::setup::sync_tree(staging.path()).map_err(store)?;
    elastos_common::durable_file::step().map_err(store)?;
    // After the rename the temporary folder's own clean-up finds nothing.
    fs::rename(staging.path(), slot).map_err(store)?;
    elastos_common::durable_file::step().map_err(store)?;
    #[cfg(unix)]
    crate::setup::sync_path(store_dir).map_err(store)?;
    Ok(())
}

fn parent_of(path: &Path) -> Result<&Path, BundleRefusal> {
    path.parent()
        .ok_or_else(|| BundleRefusal::Store(format!("{} has no parent folder", path.display())))
}

fn store(error: std::io::Error) -> BundleRefusal {
    BundleRefusal::Store(error.to_string())
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_admission::tests::{did, file_for, key, sign_by_hand, signed, CID_A};
    use crate::bundle_admission::BUNDLE_SIGNATURE_DOMAIN;
    use ed25519_dalek::SigningKey;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    /// The lab's `web-app` fixture, whose recorded CID is `CID_A`.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../lab/capsule-identity/fixtures")
            .join(name)
    }

    /// Every file under `root`, as (path relative to it, bytes), sorted;
    /// read with `std::fs`, not with the code under test.
    fn files_of(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
            for item in fs::read_dir(dir).unwrap() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, found);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned();
                    found.push((relative, fs::read(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(root, root, &mut found);
        found.sort();
        found
    }

    fn copy_of(source: &Path, target: &Path) {
        for (path, bytes) in files_of(source) {
            let path = target.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }

    struct Home {
        runtime: Runtime,
        dir: tempfile::TempDir,
    }

    impl Home {
        async fn trusting(keys: &[&SigningKey], dev_mode: bool) -> Home {
            let (runtime, dir) = crate::runtime::tests::test_runtime().await;
            let keys: Vec<String> = keys
                .iter()
                .map(|key| hex::encode(key.verifying_key().to_bytes()))
                .collect();
            runtime
                .configure_capsule_admission(dir.path(), &keys, dev_mode)
                .await
                .unwrap();
            Home { runtime, dir }
        }

        fn data(&self) -> PathBuf {
            self.dir.path().join("data")
        }

        fn store(&self) -> PathBuf {
            self.data().join("capsules").join("by-cid")
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        async fn stage(&self, folder: &Path, signature: &Path) -> Result<Staged, BundleRefusal> {
            stage_bundle(&self.runtime, &self.data(), folder, signature).await
        }

        /// What the store holds: nothing at all, or its sorted entry names.
        fn store_names(&self) -> Vec<String> {
            let Ok(listing) = fs::read_dir(self.store()) else {
                return Vec::new();
            };
            let mut names: Vec<String> = listing
                .map(|item| item.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    fn closure_root(home: &Home, requirement: serde_json::Value) -> PathBuf {
        let source = home.dir.path().join("root");
        copy_of(&fixture("web-app"), &source);
        let manifest = source.join("capsule.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        value["name"] = "root".into();
        value["requires"] = serde_json::json!([requirement]);
        fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        source
    }

    #[tokio::test]
    async fn stage_refuses_unpinned_requirements_without_creating_the_store() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let root = closure_root(
            &home,
            serde_json::json!({"name": "example-web-app", "kind": "capsule"}),
        );
        let signature = home.write(
            "root.sig.json",
            &signed(&bundle_cid(&root).unwrap(), &publisher),
        );

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_requirement_unpinned");
        assert!(!home.data().exists());
    }

    #[tokio::test]
    async fn stage_refuses_missing_pinned_slots_without_creating_the_store() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let root = closure_root(
            &home,
            serde_json::json!({"name": "example-web-app", "kind": "capsule", "cid": CID_A}),
        );
        let signature = home.write(
            "root.sig.json",
            &signed(&bundle_cid(&root).unwrap(), &publisher),
        );

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_missing");
        assert!(!home.data().exists());
    }

    #[tokio::test]
    async fn stage_refuses_one_changed_byte_in_the_root_or_its_pinned_slot() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let root = closure_root(
            &home,
            serde_json::json!({"name": "example-web-app", "kind": "capsule", "cid": CID_A}),
        );
        let root_cid = bundle_cid(&root).unwrap();
        let signature = home.write("root.sig.json", &signed(&root_cid, &publisher));
        let root_file = root.join("browser/index.html");
        let original = fs::read(&root_file).unwrap();
        let mut changed = original.clone();
        changed[0] ^= 1;
        fs::write(&root_file, &changed).unwrap();

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_signature_names_another_cid");
        assert!(!home.data().exists());
        fs::write(root_file, original).unwrap();

        let dep_signature = home.write("dep.sig.json", &signed(CID_A, &publisher));
        home.stage(&fixture("web-app"), &dep_signature)
            .await
            .unwrap();
        let dep_file = home.store().join(CID_A).join("browser/index.html");
        let mut changed = fs::read(&dep_file).unwrap();
        changed[0] ^= 1;
        fs::remove_file(&dep_file).unwrap();
        fs::write(&dep_file, changed).unwrap();
        let before = home.store_names();

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert_eq!(refusal.code(), "bundle_cid_mismatch");
        assert_eq!(home.store_names(), before);
    }

    #[tokio::test]
    async fn stage_distinguishes_bad_pinned_slot_paths_from_missing_slots() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let root = closure_root(
            &home,
            serde_json::json!({"name": "example-web-app", "kind": "capsule", "cid": CID_A}),
        );
        let signature = home.write(
            "root.sig.json",
            &signed(&bundle_cid(&root).unwrap(), &publisher),
        );
        let store = home.store();
        fs::create_dir_all(store.parent().unwrap()).unwrap();
        fs::write(&store, b"not a directory").unwrap();

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert!(matches!(refusal, BundleRefusal::Requirement { refusal, .. }
            if matches!(*refusal, BundleRefusal::Store(_))));
        assert!(!home.data().join(".provider-bundle.lock").exists());

        fs::remove_file(&store).unwrap();
        fs::create_dir(&store).unwrap();
        std::os::unix::fs::symlink(home.dir.path().join("absent"), store.join(CID_A)).unwrap();

        let refusal = home.stage(&root, &signature).await.unwrap_err();
        assert_ne!(refusal.code(), "bundle_missing");
        assert_eq!(home.store_names(), [CID_A]);
        assert!(!home.data().join(".provider-bundle.lock").exists());
    }

    #[tokio::test]
    async fn staging_leaves_lifecycle_free_during_walk_and_verification() {
        use std::future::Future;
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let source = home.dir.path().join("source");
        copy_of(&fixture("web-app"), &source);
        let signature = home.write("offered.sig.json", &signed(CID_A, &publisher));
        let data = home.data();
        stage_bundle_observed(&home.runtime, &data, &source, &signature, || {
            let mut uninstall = Box::pin(crate::provider_install::uninstall_provider_bundle(
                &data, CID_A,
            ));
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(
                matches!(
                    uninstall.as_mut().poll(&mut context),
                    std::task::Poll::Ready(Ok(()))
                ),
                "walk held the lifecycle lock before verification"
            );
        })
        .await
        .unwrap();
        crate::provider_install::uninstall_provider_bundle(&data, CID_A)
            .await
            .unwrap();
        assert!(home.store_names().is_empty());
    }

    #[tokio::test]
    async fn refused_stage_leaves_home_and_lifecycle_lock_uncreated() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let data = home.dir.path().join("uncreated-home");
        let source = home.dir.path().join("missing-source");
        assert!(stage_bundle(&home.runtime, &data, &source, &source)
            .await
            .is_err());
        assert!(!data.exists());

        let stranger = key(7);
        let signature = home.write("untrusted.sig.json", &signed(CID_A, &stranger));
        let data = home.dir.path().join("untrusted-home");
        let refusal = stage_bundle(&home.runtime, &data, &fixture("web-app"), &signature)
            .await
            .unwrap_err();
        assert_eq!(refusal, BundleRefusal::SignatureNotAccepted);
        assert!(
            !data.exists(),
            "signature refusal created a Home or lifecycle lock"
        );
    }

    #[tokio::test]
    async fn stage_carrier_library_for_review_and_refuse_stdio_claims() {
        use sha2::{Digest, Sha256};

        let publisher = key(215);
        let signer = did(&publisher.verifying_key());
        let home = Home::trusting(&[&publisher], false).await;
        let source = home.dir.path().join("library");
        fs::create_dir(&source).unwrap();
        let bytes = b"test library";
        fs::write(source.join("module"), bytes).unwrap();
        let mut record = serde_json::json!({
            "creator_did": signer, "dependencies": [],
            "module_sha256": hex::encode(Sha256::digest(bytes)),
            "name": "example", "schema": "elastos.module.v1"
        });
        record["signature"] =
            sign_by_hand(&publisher, "elastos.module.v1", &record.to_string()).into();
        fs::write(source.join("record.json"), record.to_string()).unwrap();
        let offer = |abi: &str, claim: &str| {
            let manifest = serde_json::json!({
                "schema": "elastos.capsule/v1", "name": "example", "version": "0.1.0",
                "role": "provider", "type": "native-provider", "execution": "native-provider",
                "runtime_abi": abi, "entrypoint": "module", "provides": claim,
                "authority": {"reason": "Serve the example", "capabilities": [
                    {"resource": "elastos://carrier/*", "actions": ["read"], "operations": ["get"]}
                ], "audit_events": ["example.read"]}
            });
            fs::write(source.join("capsule.json"), manifest.to_string()).unwrap();
            let cid = bundle_cid(&source).unwrap();
            let sig = home.write("offered.sig.json", &signed(&cid, &publisher));
            (cid, sig)
        };

        let (cid, sig) = offer("elastos.carrier-library/v1", "elastos://carrier");
        let result = stage_bundle(&home.runtime, &home.data(), &source, &sig).await;
        assert!(result.is_ok(), "{result:?}");
        let staged = result.unwrap();
        assert!(staged.files_written);
        assert_eq!(staged.cid, cid);
        assert_eq!(staged.signer_did, signer);
        assert_eq!(files_of(&home.store().join(&cid)), files_of(&source));
        let pending = crate::provider_install::pending(&home.data()).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].bundle_cid, cid);
        assert_eq!(pending[0].publisher_did, signer);
        assert_eq!(pending[0].scheme, "carrier");
        assert_eq!(pending[0].operations, ["get"]);

        let stored = home.store_names();
        for claim in ["elastos://carrier", "elastos://carrier/*"] {
            let (_, sig) = offer("elastos.provider-stdio/v1", claim);
            let refusal = home.stage(&source, &sig).await.unwrap_err();
            assert_eq!(
                refusal.to_string(),
                "bundle_not_a_component: elastos://carrier requires runtime_abi \
                 elastos.carrier-library/v1, not elastos.provider-stdio/v1",
                "{claim}: {refusal}"
            );
            assert_eq!(home.store_names(), stored);
            assert_eq!(
                crate::provider_install::pending(&home.data()).unwrap(),
                pending
            );
        }
    }

    #[tokio::test]
    async fn refused_provider_manifest_leaves_home_and_lifecycle_lock_uncreated() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let source = home.dir.path().join("refused-provider");
        copy_of(&fixture("provider"), &source);
        // This legacy provider walks successfully, but its capabilities field
        // is outside the bundle-admission manifest surface.
        let cid = bundle_cid(&source).unwrap();
        let signature = home.write("refused-provider.sig.json", &signed(&cid, &publisher));
        let data = home.dir.path().join("refused-provider-home");
        let refusal = stage_bundle(&home.runtime, &data, &source, &signature)
            .await
            .unwrap_err();
        assert_eq!(
            refusal,
            BundleRefusal::ManifestFieldRefused("capabilities".into())
        );
        assert!(
            !data.exists(),
            "manifest refusal created a Home or lifecycle lock"
        );
    }

    #[tokio::test]
    async fn staging_writes_the_checked_bytes_read_only_with_the_signature_beside() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let source = home.dir.path().join("source");
        copy_of(&fixture("web-app"), &source);
        let offered = signed(CID_A, &publisher);
        let signature = home.write("offered.sig.json", &offered);

        // The source changes right after the walk, as another process could
        // change it. The store must hold what was walked.
        let staged =
            stage_bundle_observed(&home.runtime, &home.data(), &source, &signature, || {
                fs::write(source.join("browser/app.js"), b"changed after the walk").unwrap();
            })
            .await
            .expect("staged");

        assert_eq!(
            staged,
            Staged {
                cid: CID_A.into(),
                signer_did: did(&publisher.verifying_key()),
                files_written: true,
                empty_folders: Vec::new(),
            }
        );
        // The slot is under the recorded CID and holds the fixture's bytes,
        // file for file, not the changed source's.
        let slot = home.store().join(CID_A);
        assert_eq!(files_of(&slot), files_of(&fixture("web-app")));
        assert_ne!(files_of(&slot), files_of(&source));
        for (path, _) in files_of(&slot) {
            let mode = fs::metadata(slot.join(&path)).unwrap().permissions();
            assert!(mode.readonly(), "{path} is writable");
        }
        // The signature is beside the folder, byte for byte as offered, and
        // nothing else is left in the store.
        assert_eq!(
            home.store_names(),
            [CID_A.to_string(), format!("{CID_A}.sig.json")]
        );
        assert_eq!(
            fs::read(home.store().join(format!("{CID_A}.sig.json"))).unwrap(),
            offered
        );
    }

    #[test]
    fn an_unpublishable_bundle_still_matches_only_its_full_or_payload_cid() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        copy_of(&fixture("web-app"), folder);
        // A backslash is valid in a Unix filename but not in a publication path.
        fs::write(folder.join(r"a\b"), b"data").unwrap();
        let payload = staged_bundle(folder).unwrap().cid();
        let transport = crate::content::CONTENT_OBJECT_MANIFEST_PATH;
        fs::write(folder.join(transport), b"{}").unwrap();
        let bundle = staged_bundle(folder).unwrap();
        let full = bundle.cid();
        assert_ne!(full, payload);
        assert!(matches!(
            crate::content::publication_cid(&bundle),
            Err(BundleRefusal::ManifestInvalid(_))
        ));
        assert_eq!(bundle_named_by_asked(folder, &full), Ok(full));
        assert_eq!(bundle_named_by_asked(folder, &payload), Ok(payload));
        assert_eq!(
            bundle_named_by_asked(folder, &CID_A.parse().unwrap()),
            Err(BundleRefusal::CidMismatch {
                asked: CID_A.into(),
                computed: full.to_string(),
            })
        );
    }

    #[tokio::test]
    async fn the_name_a_publisher_signs_is_the_recorded_cid_under_the_same_limits() {
        let home = Home::trusting(&[], false).await;
        assert_eq!(bundle_cid(&fixture("web-app")), Ok(CID_A.to_string()));
        let deep = bundle_with(&home, "name-depth-17", |folder| {
            let dir = folder.join("d/d/d/d/d/d/d/d/d/d/d/d/d/d/d/d");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("f"), b"x").unwrap();
        });
        let refusal = bundle_cid(&deep).expect_err("name-depth-17");
        assert_eq!(refusal.code(), "bundle_walk_over_budget", "{refusal}");
        assert!(home.store_names().is_empty());
    }

    #[tokio::test]
    async fn a_slot_holding_something_else_is_refused_and_nothing_is_written() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let signature = home.write("offered.sig.json", &signed(CID_A, &publisher));
        let slot = home.store().join(CID_A);

        // Another valid bundle sits under this bundle's name.
        copy_of(&fixture("content-sample"), &slot);
        let before = files_of(&slot);
        let refusal = home
            .stage(&fixture("web-app"), &signature)
            .await
            .expect_err("other bytes");
        assert_eq!(refusal.code(), "bundle_slot_differs", "{refusal}");
        assert_eq!(files_of(&slot), before);
        assert_eq!(home.store_names(), [CID_A.to_string()]);

        // So does a folder that is no bundle at all.
        fs::remove_file(slot.join("capsule.json")).unwrap();
        let refusal = home
            .stage(&fixture("web-app"), &signature)
            .await
            .expect_err("no bundle");
        assert_eq!(refusal.code(), "bundle_slot_differs", "{refusal}");
        assert_eq!(home.store_names(), [CID_A.to_string()]);
    }

    #[tokio::test]
    async fn staging_again_with_another_trusted_key_replaces_the_signature_and_leaves_the_files() {
        let (first, second, stranger) = (key(1), key(2), key(7));
        let home = Home::trusting(&[&first, &second], false).await;
        let by_first = home.write("first.sig.json", &signed(CID_A, &first));
        let by_second = home.write("second.sig.json", &signed(CID_A, &second));
        let by_stranger = home.write("stranger.sig.json", &signed(CID_A, &stranger));
        let slot = home.store().join(CID_A);
        let stored = home.store().join(format!("{CID_A}.sig.json"));
        let inodes = |slot: &Path| -> Vec<u64> {
            let mut inodes = vec![fs::metadata(slot).unwrap().ino()];
            for (path, _) in files_of(slot) {
                inodes.push(fs::metadata(slot.join(path)).unwrap().ino());
            }
            inodes
        };

        home.stage(&fixture("web-app"), &by_first)
            .await
            .expect("first");
        let files_before = inodes(&slot);
        assert_eq!(fs::read(&stored).unwrap(), signed(CID_A, &first));

        let again = home
            .stage(&fixture("web-app"), &by_second)
            .await
            .expect("second");
        assert_eq!(again.signer_did, did(&second.verifying_key()));
        assert!(!again.files_written);
        assert_eq!(
            inodes(&slot),
            files_before,
            "the slot's files were written again"
        );
        assert_eq!(fs::read(&stored).unwrap(), signed(CID_A, &second));

        // A signature that is not accepted replaces nothing.
        let refusal = home
            .stage(&fixture("web-app"), &by_stranger)
            .await
            .expect_err("stranger");
        assert_eq!(refusal, BundleRefusal::SignatureNotAccepted);
        assert_eq!(fs::read(&stored).unwrap(), signed(CID_A, &second));
        assert_eq!(
            home.store_names(),
            [CID_A.to_string(), format!("{CID_A}.sig.json")]
        );
    }

    /// Power goes at every step while a bundle gets its slot and its signature.
    /// The slot is whole or not there, and the same command then finishes.
    #[tokio::test]
    async fn a_stop_while_a_bundle_is_stored_never_spoils_its_slot() {
        let publisher = key(1);
        for steps in 0.. {
            assert!(steps < 20, "the slot has no place to stop it");
            let home = Home::trusting(&[&publisher], false).await;
            let signature = home.write("app.sig.json", &signed(CID_A, &publisher));
            let source = fixture("web-app");
            let mut staging = Box::pin(home.stage(&source, &signature));
            // The writes happen in one go on this thread, after the last wait.
            let done = loop {
                let mut context = std::task::Context::from_waker(std::task::Waker::noop());
                let poll = elastos_common::durable_file::stop_after(steps, || {
                    std::future::Future::poll(staging.as_mut(), &mut context)
                });
                match poll {
                    Some(std::task::Poll::Pending) => tokio::task::yield_now().await,
                    Some(std::task::Poll::Ready(done)) => break Some(done),
                    None => break None,
                }
            };
            drop(staging);
            let slot = home.store().join(CID_A);
            if slot.exists() {
                assert_eq!(bundle_cid(&slot).unwrap(), CID_A, "step {steps}");
            }
            let again = home.stage(&source, &signature).await.unwrap();
            assert_eq!(again.cid, CID_A);
            assert_eq!(files_of(&slot), files_of(&source));
            let names = [CID_A.to_string(), format!("{CID_A}.sig.json")];
            // A stop can leave the second file of the helper; nothing reads it.
            let mut stored = home.store_names();
            stored.retain(|name| !name.starts_with('.'));
            assert_eq!(stored, names, "step {steps}");
            if let Some(done) = done {
                done.unwrap();
                assert_eq!(steps, 6);
                break;
            }
        }
    }

    #[tokio::test]
    async fn a_refused_signature_stages_nothing_whatever_dev_mode_says() {
        let (publisher, stranger) = (key(1), key(7));
        let trusted_did = did(&publisher.verifying_key());
        let forged = file_for(
            CID_A,
            &trusted_did,
            &sign_by_hand(&stranger, BUNDLE_SIGNATURE_DOMAIN, CID_A),
        );
        let other_cid = "bafybeicesxlwcolv5hifwotsyafyyaclaq23gyzwl7esuvhwlownrhatym";
        for dev_mode in [false, true] {
            let home = Home::trusting(&[&publisher], dev_mode).await;
            // A valid signature file, padded with spaces past the size cap.
            let mut padded = signed(CID_A, &publisher);
            padded.resize(4097, b' ');
            let cases: [(&str, Option<Vec<u8>>, &str); 6] = [
                ("no file", None, "bundle_unsigned"),
                ("not json", Some(b"{".to_vec()), "bundle_signature_unparsed"),
                (
                    "too large",
                    Some(padded.clone()),
                    "bundle_signature_unparsed",
                ),
                (
                    "for another bundle",
                    Some(signed(other_cid, &publisher)),
                    "bundle_signature_names_another_cid",
                ),
                (
                    "trusted name, bad signature",
                    Some(forged.clone()),
                    "bundle_signature_not_accepted",
                ),
                (
                    "valid, not trusted",
                    Some(signed(CID_A, &stranger)),
                    "bundle_signature_not_accepted",
                ),
            ];
            for (case, file, code) in cases {
                let case = format!("{case}, dev_mode {dev_mode}");
                let signature = match file {
                    Some(bytes) => home.write("offered.sig.json", &bytes),
                    None => home.dir.path().join("absent.sig.json"),
                };
                let refusal = home
                    .stage(&fixture("web-app"), &signature)
                    .await
                    .expect_err(&case);
                assert_eq!(refusal.code(), code, "{case}: {refusal}");
                assert!(
                    home.store_names().is_empty(),
                    "{case}: {:?}",
                    home.store_names()
                );
            }
            // The controls: the same Home stages the same bundle when it is
            // signed, also with the file padded to exactly the size cap.
            let signature = home.write("offered.sig.json", &signed(CID_A, &publisher));
            home.stage(&fixture("web-app"), &signature)
                .await
                .expect("signed");
            padded.truncate(4096);
            let signature = home.write("offered.sig.json", &padded);
            home.stage(&fixture("web-app"), &signature)
                .await
                .expect("at the cap");
        }

        // A Home that trusts no key refuses a valid signature, and an absent
        // one as unsigned, with dev_mode on.
        let home = Home::trusting(&[], true).await;
        let signature = home.write("offered.sig.json", &signed(CID_A, &publisher));
        let refusal = home
            .stage(&fixture("web-app"), &signature)
            .await
            .expect_err("no trust");
        assert_eq!(refusal, BundleRefusal::TrustSetEmpty);
        // It gives that same answer for a signature file over the size cap:
        // the trust set is asked before the file is read.
        let mut over = signed(CID_A, &publisher);
        over.resize(4097, b' ');
        let signature = home.write("over.sig.json", &over);
        let refusal = home
            .stage(&fixture("web-app"), &signature)
            .await
            .expect_err("no trust, too large");
        assert_eq!(refusal, BundleRefusal::TrustSetEmpty);
        let absent = home.dir.path().join("absent.sig.json");
        let refusal = home
            .stage(&fixture("web-app"), &absent)
            .await
            .expect_err("unsigned");
        assert_eq!(refusal, BundleRefusal::Unsigned);
        assert!(home.store_names().is_empty());
    }

    /// A bundle of `capsule.json` (the fixture's) and whatever `add` adds.
    fn bundle_with(home: &Home, name: &str, add: impl FnOnce(&Path)) -> PathBuf {
        let folder = home.dir.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::copy(
            fixture("web-app").join("capsule.json"),
            folder.join("capsule.json"),
        )
        .unwrap();
        add(&folder);
        folder
    }

    /// Stage `folder` unsigned: a walk within the limits gets as far as the
    /// signature and is refused there; a walk over a limit never does.
    async fn walk_of(home: &Home, folder: &Path) -> BundleRefusal {
        let absent = home.dir.path().join("absent.sig.json");
        home.stage(folder, &absent).await.expect_err("unsigned")
    }

    async fn assert_within(home: &Home, folder: &Path) {
        let name = folder.file_name().unwrap().to_string_lossy();
        assert_eq!(
            walk_of(home, folder).await,
            BundleRefusal::Unsigned,
            "{name}"
        );
    }

    async fn assert_past(home: &Home, folder: &Path, limit: &str) {
        let name = folder.file_name().unwrap().to_string_lossy();
        let refusal = walk_of(home, folder).await;
        assert_eq!(
            refusal.code(),
            "bundle_walk_over_budget",
            "{name}: {refusal}"
        );
        let text = format!("passes the walk's limit on {limit}");
        assert!(refusal.to_string().ends_with(&text), "{name}: {refusal}");
    }

    #[tokio::test]
    async fn the_walk_at_staging_is_under_the_four_limits() {
        use elastos_common::test_process::TestCommand as _;
        let home = Home::trusting(&[&key(1)], false).await;
        let nested = |folder: &Path, levels: usize| {
            let mut dir = folder.to_path_buf();
            for _ in 0..levels {
                dir.push("d");
            }
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("f"), b"x").unwrap();
        };
        let many = |folder: &Path, files: usize| {
            for index in 0..files {
                fs::write(folder.join(format!("f{index}")), b"").unwrap();
            }
        };
        // A path of exactly `bytes` bytes: folders of 200 bytes and a file
        // name that makes up the rest. Made one step at a time from inside
        // the folder, because one system this runs on takes no whole path
        // that long.
        let long = |folder: &Path, bytes: usize| {
            let mut steps = String::new();
            let mut left = bytes;
            while left > 201 {
                steps.push_str(&format!("mkdir {0} && cd {0} && ", "p".repeat(200)));
                left -= 201;
            }
            let made = std::process::Command::new("sh")
                .current_dir(folder)
                .args(["-c", &format!("{steps}: > {}", "n".repeat(left))])
                .test_status()
                .unwrap();
            assert!(made.success());
        };
        // A file of `bytes` bytes that takes no room on disk.
        let sized = |folder: &Path, bytes: u64| {
            fs::File::create(folder.join("big"))
                .unwrap()
                .set_len(bytes)
                .unwrap();
        };

        // Depth: a path of 16 parts passes (15 folders and a file); one of
        // 17 parts does not, and its last folder is not entered.
        assert_within(
            &home,
            &bundle_with(&home, "depth-16", |folder| nested(folder, 15)),
        )
        .await;
        assert_past(
            &home,
            &bundle_with(&home, "depth-17", |folder| nested(folder, 16)),
            "depth",
        )
        .await;

        // Entries: the manifest and 4,095 files pass, one more does not.
        assert_within(
            &home,
            &bundle_with(&home, "entries-4096", |folder| many(folder, 4_095)),
        )
        .await;
        assert_past(
            &home,
            &bundle_with(&home, "entries-4097", |folder| many(folder, 4_096)),
            "entries",
        )
        .await;

        // Path: 1,024 bytes pass, 1,025 do not.
        assert_within(
            &home,
            &bundle_with(&home, "path-1024", |folder| long(folder, 1_024)),
        )
        .await;
        assert_past(
            &home,
            &bundle_with(&home, "path-1025", |folder| long(folder, 1_025)),
            "path bytes",
        )
        .await;

        // Bytes: a file that would take the total past 64 MiB is refused
        // from its size, before it is read. The same folder with a small
        // file passes. (The crate's own tests hold the exact boundary.)
        let folder = bundle_with(&home, "bytes-over", |folder| {
            sized(folder, 64 * 1024 * 1024)
        });
        assert_past(&home, &folder, "total bytes").await;
        sized(&folder, 1024);
        assert_within(&home, &folder).await;

        assert!(home.store_names().is_empty());
    }

    #[tokio::test]
    async fn an_empty_folder_is_named_and_is_not_stored_or_renamed() {
        let publisher = key(1);
        let home = Home::trusting(&[&publisher], false).await;
        let source = home.dir.path().join("source");
        copy_of(&fixture("web-app"), &source);
        fs::create_dir(source.join("spare")).unwrap();
        fs::create_dir_all(source.join("nest/inner")).unwrap();
        // The CID rule is unchanged: the two empty folders are not in the name.
        assert_eq!(bundle_cid(&source).unwrap(), CID_A);
        let signature = home.write("offered.sig.json", &signed(CID_A, &publisher));
        let staged = home.stage(&source, &signature).await.expect("staged");
        assert_eq!(
            staged.empty_folders,
            vec!["nest/inner".to_string(), "spare".to_string()]
        );
        let slot = home.store().join(CID_A);
        assert!(
            !slot.join("spare").exists(),
            "the slot stored an empty folder"
        );
        assert!(!slot.join("nest").exists(), "the slot stored a folder");
        assert_eq!(files_of(&slot), files_of(&fixture("web-app")));
        // A directory put into the slot after staging does not change the name
        // the start recomputes. The start reads that name and not the report.
        fs::create_dir(slot.join("later")).unwrap();
        assert_eq!(bundle_cid(&slot).unwrap(), CID_A);
        let guide = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/CAPSULE_AUTHORING.md"),
        )
        .unwrap();
        assert!(guide.contains("Empty folders are not part of a bundle's name or its stored bytes"));
        let cli = include_str!("main.rs");
        assert!(cli.contains("\"empty_folders\": staged.empty_folders"));
        // The sentence stands in words/, and the command names it.
        let key = "\"cli.empty_folders_are_not_part_of_a_bundles_name\"";
        assert!(cli.contains(key));
        assert!(
            include_str!("../../../../words/en/cli.json").contains(&format!(
                "{key}: \"Empty folders are not part of a bundle's name or its stored bytes"
            ))
        );
    }

    #[test]
    fn the_server_walks_a_bundle_only_under_its_budget() {
        // The crate's other ways to name a folder take no budget. No file of
        // the server may call one, and every bounded walk takes the server's
        // one budget. The needles are split so this file does not match.
        let unbounded = [
            ["checked_bundle", "("].concat(),
            ["checked_bundle", "_observed("].concat(),
            ["lab_cid", "("].concat(),
            ["lab_cid", "_observed("].concat(),
            ["check_name", "("].concat(),
            ["Budget::", "UNLIMITED"].concat(),
            // The encoder takes entries a caller already holds, under no
            // budget. The server hands it none.
            ["encode_entries", "("].concat(),
            ["encode_listed_files", "("].concat(),
        ];
        let bounded = ["checked_bundle", "_within("].concat();
        let reported = ["checked_bundle", "_within_reported("].concat();
        fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
            for item in fs::read_dir(dir).unwrap() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    rust_files(&path, found);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    found.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rust_files(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(files.len() > 50, "found {} files", files.len());
        let (mut walks, mut of_a_start) = (0, 0);
        for file in &files {
            let text = fs::read_to_string(file).unwrap();
            for needle in &unbounded {
                assert!(
                    !text.contains(needle.as_str()),
                    "{} names {needle}",
                    file.display()
                );
            }
            for line in text
                .lines()
                .filter(|line| line.contains(reported.as_str()) || line.contains(bounded.as_str()))
            {
                // The start by CID walks each bundle of a closure under what
                // is left of one budget. That this budget is the server's,
                // and that it only shrinks, is held by the start's own pin
                // (`the_start_by_cid_reads_each_slot_once_and_fetches_nothing`).
                let closure_walk = ["checked_bundle", "_within_reported(folder, budget,"].concat();
                let what_is_left =
                    file.ends_with("bundle_admission.rs") && line.contains(&closure_walk);
                // The reported walk takes the report after the budget, so the
                // budget is followed by a comma there and by `)` on the others.
                let server_budget =
                    line.contains("BUNDLE_WALK_BUDGET)") || line.contains("BUNDLE_WALK_BUDGET,");
                assert!(
                    server_budget || what_is_left,
                    "{}: a walk without the server's budget: {}",
                    file.display(),
                    line.trim()
                );
                walks += 1;
                of_a_start += usize::from(what_is_left);
            }
        }
        // Staging makes four (the name, the source, a slot that is there,
        // the slot it wrote). The closure verifier makes one: a start calls
        // it with what is left of the budget, and an install calls it with
        // the server budget. Agent admission makes one (the launch folder).
        // An install makes one, of the folder it wrote, for its record. The
        // folder gate reuses the closure walk for the loaded folder and
        // walks the by-CID slot it accepts. The approved provider start
        // uses the closure walk for its signed root below.
        // Update comparison makes one counted walk site for the stored old
        // and new authority surfaces.
        // The CLI share regression fixture also computes the CID to sign.
        // That bounded walk is test setup, not a second walk at launch.
        // Publication naming walks once, with room for the transport file.
        // Catalog publish and catalog refresh both reuse the staging name
        // walk, so they add no site of their own.
        assert_eq!(walks, 11, "the walks the server makes");
        assert_eq!(of_a_start, 1, "the one walk under what is left");
        // The same budget binds all twenty-five calls: the bundle verifiers,
        // folder walks, artifact closure, legacy archive root and acquired
        // capsule checks. Release payload parity streams file digests; an
        // explicit bundle CID still enters the bounded identity walk.
        // folder_or_archive_cid uses the release budget for admission.
        // Legacy pin recovery walks each installed slot under what is left, and
        // an install walks each part that the app pins in the same way: both
        // through `walk_under`, which has the one call.
        let mut closure_walks = 0;
        for file in &files {
            closure_walks += closure_calls_under_budget(file, &fs::read_to_string(file).unwrap());
        }
        // Trusted standalone admission adds its root walk. The preview snapshot
        // checks its copied bytes with the same bounded walk. A release child
        // adds its folder walk and the comparison with its kept archive. A
        // connection module adds the walk of its slot at each load.
        assert_eq!(closure_walks, 25, "the closure walks the server makes");
    }

    /// One folder walk or closure check. Its span names `BUNDLE_WALK_BUDGET`,
    /// `*left`, or `budget` when that name is the enclosing parameter (or the
    /// call is a test, which may pass a smaller budget under the same name).
    fn closure_calls_under_budget(file: &Path, text: &str) -> usize {
        let needles = [
            ["walk_", "folder("].concat(),
            ["verify_", "bundle_closure("].concat(),
            ["verify_", "bundle_closure_", "async("].concat(),
            ["verify_", "release_", "artifact_", "closure_", "async("].concat(),
            ["artifact_", "files("].concat(),
            ["open_", "artifact("].concat(),
        ];
        let lines: Vec<&str> = text.lines().collect();
        let test_file = file
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("_tests.rs") || name == "tests.rs");
        // Some files have production functions after their test modules.
        let test_items = if test_file {
            Vec::new()
        } else {
            crate::start_census_tests::test_item_ranges(text)
        };
        let mut production = 0;
        let mut offset = 0;
        for (index, (line, raw)) in lines.iter().zip(text.split_inclusive('\n')).enumerate() {
            let line_start = offset;
            offset += raw.len();
            for needle in &needles {
                let mut from = 0;
                while let Some(rel) = line[from..].find(needle.as_str()) {
                    let at = from + rel;
                    from = at + needle.len();
                    if call_is_hidden(line, at) {
                        continue;
                    }
                    let span = call_span(&lines, index, at + needle.len() - 1);
                    let in_test = test_file
                        || test_items
                            .iter()
                            .any(|range| range.contains(&(line_start + at)));
                    let signature = enclosing_signature(&lines, index);
                    assert!(
                        closure_budget_is_named(&span, &signature, in_test),
                        "{}:{} a closure walk whose argument is not the server budget:\n{}",
                        file.display(),
                        index + 1,
                        span
                    );
                    if !in_test {
                        production += 1;
                    }
                }
            }
        }
        production
    }

    fn call_is_hidden(line: &str, at: usize) -> bool {
        let bytes = line.as_bytes();
        let mut in_string = false;
        let mut index = 0;
        while index < at && index < bytes.len() {
            if !in_string && bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
                return true;
            }
            if bytes[index] == b'"' && (index == 0 || bytes[index - 1] != b'\\') {
                in_string = !in_string;
            }
            index += 1;
        }
        in_string || line[..at].trim_end().ends_with("fn")
    }

    fn call_span(lines: &[&str], line_index: usize, open_at: usize) -> String {
        let mut span = String::new();
        let mut depth = 0;
        for (index, line) in lines.iter().enumerate().skip(line_index) {
            let start = if index == line_index { open_at } else { 0 };
            if start > line.len() {
                continue;
            }
            for ch in line[start..].chars() {
                span.push(ch);
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return span;
                        }
                    }
                    _ => {}
                }
            }
            span.push('\n');
        }
        span
    }

    fn enclosing_signature(lines: &[&str], call_line: usize) -> String {
        let mut start = call_line;
        while start > 0 && !lines[start].contains("fn ") {
            start -= 1;
        }
        let mut signature = String::new();
        for line in &lines[start..=call_line] {
            signature.push_str(line);
            signature.push('\n');
            if line.contains('{') {
                break;
            }
        }
        signature
    }

    fn closure_budget_is_named(span: &str, signature: &str, in_test: bool) -> bool {
        if span.contains("BUNDLE_WALK_BUDGET") || span.contains("*left") {
            return true;
        }
        let names_budget = span
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .any(|word| word == "budget");
        names_budget && (in_test || signature.contains("budget:"))
    }
}
