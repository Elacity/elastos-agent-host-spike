//! Canonical digests and interface lists for modular WIT packages.
//!
//! Each entry pins one independently versioned package under
//! `elastos/wit/packages/`. Callers admit or refuse interfaces by pin id
//! (`"elastos:core@0.1"`) against these compiled-in digests.

use sha2::{Digest, Sha256};

/// One pinned modular WIT package.
#[derive(Debug, Clone, Copy)]
pub struct PinnedWitPackage {
    /// Manifest pin key, for example `"elastos:core@0.1"`.
    pub pin_id: &'static str,
    /// Full WIT package name, for example `"elastos:core@0.1.0"`.
    pub package_name: &'static str,
    /// Interfaces this package may import or export.
    pub interfaces: &'static [&'static str],
    /// Canonical UTF-8 package.wit bytes (LF line endings).
    pub wit_bytes: &'static [u8],
}

/// Registry of modular WIT packages pinned by this Runtime build.
pub static PINNED_WIT_PACKAGES: &[PinnedWitPackage] = &[
    PinnedWitPackage {
        pin_id: "elastos:core@0.1",
        package_name: "elastos:core@0.1.0",
        interfaces: &[
            "types",
            "runtime",
            "identity",
            "capabilities",
            "providers",
            "clock",
            "random",
            "lifecycle",
        ],
        wit_bytes: include_bytes!("../../../wit/packages/core-0.1/package.wit"),
    },
    PinnedWitPackage {
        pin_id: "elastos:ui@0.2",
        package_name: "elastos:ui@0.2.0",
        interfaces: &["ui"],
        wit_bytes: include_bytes!("../../../wit/packages/ui-0.2/package.wit"),
    },
];

/// Lowercase hex SHA-256 of the pinned package bytes for `pin_id`, if known.
pub fn wit_interface_sha256(pin_id: &str) -> Option<String> {
    PINNED_WIT_PACKAGES
        .iter()
        .find(|pkg| pkg.pin_id == pin_id)
        .map(|pkg| hex::encode(Sha256::digest(pkg.wit_bytes)))
}

/// Look up a pinned package row by pin id.
pub fn pinned_wit_package(pin_id: &str) -> Option<&'static PinnedWitPackage> {
    PINNED_WIT_PACKAGES.iter().find(|pkg| pkg.pin_id == pin_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_packages_match_checked_in_wit_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/packages");
        for pkg in PINNED_WIT_PACKAGES {
            let folder = match pkg.pin_id {
                "elastos:core@0.1" => "core-0.1",
                "elastos:ui@0.2" => "ui-0.2",
                other => panic!("unexpected pin id {other}"),
            };
            let path = root.join(folder).join("package.wit");
            let disk =
                std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert_eq!(
                disk.as_slice(),
                pkg.wit_bytes,
                "{} must match include_bytes!",
                path.display()
            );
            assert_eq!(
                wit_interface_sha256(pkg.pin_id).as_deref(),
                Some(hex::encode(Sha256::digest(&disk)).as_str())
            );
        }
        assert!(wit_interface_sha256("elastos:unknown@0.1").is_none());
    }
}
