//! Which source this program's capsule builder was compiled from.
//!
//! The version string stays the same between commits, so a build receipt also
//! records this digest. The bytes are compiled in: a program reports its own
//! source, not the checkout it happens to run beside.

use sha2::{Digest, Sha256};

macro_rules! sources {
    ($($path:literal,)*) => {
        &[$(($path, include_bytes!(concat!("../../../../../", $path)).as_slice()),)*]
    };
}

// The code that stages, builds, checks and names a bundle, in path order.
// scripts/cc2-cross-os-cid-check.sh reads this list to hash a checkout.
const SOURCES: &[(&str, &[u8])] = sources![
    "elastos/Cargo.lock",
    "elastos/crates/elastos-bundle-identity/src/lib.rs",
    "elastos/crates/elastos-bundle-identity/src/release_folder.rs",
    "elastos/crates/elastos-bundle-identity/src/windows_walk.rs",
    "elastos/crates/elastos-common/src/capsule_manifest_file.rs",
    "elastos/crates/elastos-common/src/manifest.rs",
    "elastos/crates/elastos-common/src/pinned_manifest.rs",
    "elastos/crates/elastos-module-record/src/lib.rs",
    "elastos/crates/elastos-photo/src/exif.rs",
    "elastos/crates/elastos-photo/src/lib.rs",
    "elastos/crates/elastos-photo/src/png.rs",
    "elastos/crates/elastos-photo/src/shrink.rs",
    "elastos/crates/elastos-server/src/build_cmd.rs",
    "elastos/crates/elastos-server/src/build_cmd/c_lang.rs",
    "elastos/crates/elastos-server/src/build_cmd/encode.rs",
    "elastos/crates/elastos-server/src/build_cmd/hermetic.rs",
    "elastos/crates/elastos-server/src/build_cmd/hermetic_vendor.rs",
    "elastos/crates/elastos-server/src/build_cmd/modules.rs",
    "elastos/crates/elastos-server/src/build_cmd/parts.rs",
    "elastos/crates/elastos-server/src/build_cmd/size.rs",
    "elastos/crates/elastos-server/src/build_cmd/source_digest.rs",
    "elastos/crates/elastos-server/src/bundle_admission.rs",
    "elastos/crates/elastos-server/src/bundle_admission/resources.rs",
    "elastos/crates/elastos-server/src/c_apps.rs",
    "elastos/crates/elastos-server/src/component.rs",
    "elastos/crates/elastos-server/src/marketplace_capsule_discovery.rs",
    "elastos/crates/elastos-server/src/marketplace_capsule_publish.rs",
    "elastos/crates/elastos-server/src/stage_cmd.rs",
    "elastos/tools/componentize/src/sign.rs",
];

/// SHA-256 over each file in order: path, NUL, content digest.
pub(super) fn builder_source_sha256() -> String {
    digest(SOURCES)
}

fn digest(sources: &[(&str, &[u8])]) -> String {
    let mut tree = Sha256::new();
    for (path, bytes) in sources {
        tree.update(path.as_bytes());
        tree.update([0]);
        tree.update(Sha256::digest(bytes));
    }
    hex::encode(tree.finalize())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{builder_source_sha256, digest, SOURCES};

    #[test]
    fn builder_source_lists_every_builder_and_bundle_identity_file_once_in_order() {
        let paths: Vec<_> = SOURCES.iter().map(|(path, _)| *path).collect();
        assert!(paths.windows(2).all(|pair| pair[0] < pair[1]), "{paths:?}");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for dir in [
            "elastos/crates/elastos-server/src/build_cmd",
            "elastos/crates/elastos-bundle-identity/src",
        ] {
            for item in std::fs::read_dir(root.join(dir)).unwrap() {
                let name = item.unwrap().file_name().into_string().unwrap();
                if name.ends_with(".rs") {
                    let path = format!("{dir}/{name}");
                    assert!(paths.contains(&&*path), "{path} is not in the digest");
                }
            }
        }
    }

    #[test]
    fn builder_source_digest_changes_with_any_listed_file() {
        let whole = builder_source_sha256();
        assert_eq!(whole.len(), 64);
        for index in 0..SOURCES.len() {
            let mut changed = SOURCES.to_vec();
            let bytes = [changed[index].1, b"\n"].concat();
            changed[index].1 = &bytes;
            assert_ne!(digest(&changed), whole, "{}", SOURCES[index].0);
        }
    }
}
