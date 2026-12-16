//! `CheckedBundle::cid_replacing` never names a bundle whose manifest file
//! is dropped or replaced: the one manifest check read those bytes, so a
//! replacement that touches `capsule.json` is refused and the one caller's
//! replacement of `_elastos_object.json` still works.

use std::fs;
use std::path::Path;

use elastos_bundle_identity::{
    checked_bundle_within_reported, Budget, CheckedBundle, Refusal, WalkReport, MANIFEST_FILE,
};

const OBJECT_MANIFEST_PATH: &str = "_elastos_object.json";

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for item in fs::read_dir(from).unwrap() {
        let item = item.unwrap();
        let target = to.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            copy_tree(&item.path(), &target);
        } else {
            fs::copy(item.path(), &target).unwrap();
        }
    }
}

/// The checked walk of one folder.
fn checked(path: &Path) -> CheckedBundle {
    let mut report = WalkReport::default();
    checked_bundle_within_reported(path, Budget::UNLIMITED, &mut report).expect("walk")
}

struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The `web-app` fixture copied to a scratch folder, with the object
/// manifest file the one caller replaces added beside its `capsule.json`.
fn scratch_bundle() -> (Scratch, CheckedBundle) {
    let root = std::env::temp_dir().join(format!(
        "elastos-manifest-guard-{}-{}",
        std::process::id(),
        ScratchCounter::next()
    ));
    let _ = fs::remove_dir_all(&root);
    let bundle = root.join("web-app");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../lab/capsule-identity/fixtures/web-app"),
        &bundle,
    );
    fs::write(bundle.join(OBJECT_MANIFEST_PATH), b"{}").unwrap();
    (Scratch(root), checked(&bundle))
}

struct ScratchCounter;

impl ScratchCounter {
    fn next() -> u32 {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNT: AtomicU32 = AtomicU32::new(0);
        COUNT.fetch_add(1, Ordering::SeqCst)
    }
}

#[test]
fn dropping_the_manifest_file_is_refused() {
    let (_scratch, bundle) = scratch_bundle();
    assert_eq!(
        bundle.cid_replacing(MANIFEST_FILE, None),
        Err(Refusal::ManifestReplaced)
    );
    assert_eq!(
        bundle.cid_replacing(MANIFEST_FILE, Some(("sidecar", b"{}".as_slice()))),
        Err(Refusal::ManifestReplaced)
    );
}

#[test]
fn replacing_the_manifest_file_through_an_extra_is_refused() {
    let (_scratch, bundle) = scratch_bundle();
    assert_eq!(
        bundle.cid_replacing(OBJECT_MANIFEST_PATH, Some((MANIFEST_FILE, b"{}"))),
        Err(Refusal::ManifestReplaced)
    );
}

#[test]
fn replacing_the_object_manifest_still_names_the_entries() {
    let (scratch, bundle) = scratch_bundle();
    let replaced = bundle
        .cid_replacing(
            OBJECT_MANIFEST_PATH,
            Some((OBJECT_MANIFEST_PATH, b"{\"v\":2}")),
        )
        .expect("the object manifest is replaced");
    assert_ne!(replaced, bundle.cid());
    // The same swap done in the folder names the entries the replacement
    // named: the manifest file `capsule.json` kept its bytes.
    let swapped = scratch.0.join("swapped");
    copy_tree(&scratch.0.join("web-app"), &swapped);
    fs::write(swapped.join(OBJECT_MANIFEST_PATH), b"{\"v\":2}").unwrap();
    assert_eq!(replaced, checked(&swapped).cid());
}
