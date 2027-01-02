//! Common types and utilities for ElastOS

#[macro_use]
mod words_en;

pub mod access_proof;
pub mod access_witness;
pub mod bounded_line;
pub mod browser_protocol;
#[cfg(unix)]
pub mod browser_vm_seed;
#[cfg(windows)]
pub mod browser_vm_seed {
    /// Windows has no admitted local Browser VM image. Keep the wire type
    /// available so callers can refuse image preparation before launch.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct BrowserVmSeedIdentity {
        _unsupported: (),
    }
}
pub mod capsule_manifest_file;
pub mod chat_protocol;
mod cid_form;
pub mod collaboration_protocol;
pub mod command_set;
mod did_shape;
pub mod document_model;
pub mod durable_file;
pub mod elf_needed;
mod error;
#[cfg(target_os = "macos")]
pub mod first_check;
mod free_space;
#[cfg(target_os = "linux")]
pub mod handed_socket;
pub mod held_child;
pub mod held_path;
pub mod host_memory;
pub mod local_engine;
pub mod localhost;
mod manifest;
pub mod outside_service;
pub mod owned_copy;
#[cfg(unix)]
pub mod owned_removal;
mod pinned_manifest;
#[cfg(unix)]
pub mod process_identity;
#[cfg(unix)]
pub mod process_lifetime;
pub mod program_copy;
#[cfg(any(test, feature = "test-programs"))]
#[path = "../tests/fixtures/program_dir.rs"]
mod program_dir;
#[cfg(any(test, feature = "test-programs"))]
pub use program_dir::ProgramDir;
pub mod public_ip;
pub mod wit_pins;
pub mod words;
#[cfg(unix)]
#[rustfmt::skip]
pub mod resolv;
#[cfg(feature = "test-fixtures")]
pub mod test_fixtures;
#[cfg(feature = "test-fixtures")]
#[path = "../tests/fixtures/test_process.rs"]
pub mod test_process;
pub mod timestamp;
mod types;
pub mod worker_load;

pub use access_proof::{AccessProof, AccessProofChallenge, AccessProofError};
pub use cid_form::cid_form;
pub use did_shape::{parse_did_shape, DidShape, DidShapeError, MAX_DID_LEN};
pub use error::{ElastosError, Result};
pub use free_space::{require_free_space, NotEnoughFreeSpace, FREE_SPACE_RESERVE_BYTES};
pub use manifest::{
    bus_v1_deprecation_notice, elastos_bus_v1_wit_sha256, enforce_bus_v1_sunset_for_today,
    validate_bus_v1_sunset, validate_bus_v1_sunset_for_today, validate_model_content_path,
    AccessPolicy, AffordanceApprovalMode, AffordanceAuditMode, AffordanceRisk, AgentDeclaration,
    AgentKind, AskAction, AuthorityBound, CapsuleAffordanceDescriptor, CapsuleExecution,
    CapsuleInterfaceDescriptor, CapsuleManifest, CapsuleProjection, CapsuleRequirement,
    CapsuleRole, CapsuleRuntimeAbi, CapsuleType, CapsuleWindowPolicy, ManifestAsk, MicroVmConfig,
    ModelContentMetadata, Permissions, ProviderAuthority, ProviderCapabilitySchema, ProviderRight,
    RequirementKind, ResourceLimits, APPROVED_RIGHT_IDS, BUS_V1_REMOVAL_DATE,
    ELASTOS_BUS_V1_CONTRACT, ELASTOS_BUS_V1_WORLD, MAX_MODEL_TOKENS, SCHEMA_V1,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use manifest::{with_system_time_override, with_utc_ymd_override};
pub use pinned_manifest::{
    PinnedManifest, PinnedManifestError, PIN_FORM_INVALID, REQUIREMENT_DUPLICATE,
};
use sha2::{Digest, Sha256};
pub use timestamp::{SecureTimestamp, CLOCK_SKEW_TOLERANCE_SECS};
pub use types::{CapsuleId, CapsuleStatus};
#[cfg(any(test, feature = "test-hooks"))]
pub use wit_pins::{
    app_interfaces, earlier_interfaces, name_app_interfaces, name_app_interfaces_in,
};
pub use wit_pins::{
    earlier_wit_interface_sha256, form_of, named_interfaces, pinned_wit_package,
    wit_interface_sha256, EarlierPackage, Form, PinnedWitPackage, ACCESS_PACKAGE_WITHOUT_ITEM,
    ACCESS_WIT_PIN, HOME_VIEW_PIN, MADE_FOR_A_TEST_VERSION, PINNED_WIT_PACKAGES,
};

/// Largest single file moved whole through memory: one ipfs-provider whole
/// read, one Carrier `content_fetch` download (release components, binaries and
/// update files) and one whole-content Carrier provider answer. It equals the
/// release download ceiling that installed Runtimes already apply, so a holder
/// serves every file a client accepts. The largest published file on these
/// paths is elastos-x86_64-linux (115,118,616 bytes in 0.8.0-alpha.24); release
/// input admission refuses any larger than this. Callers that serve less, such
/// as the gateway, pass their own smaller limit.
pub const MAX_WHOLE_CONTENT_BYTES: usize = 200 * 1024 * 1024;

/// Largest rootfs, kernel, or initrd in a signed Browser VM image.
/// The release signer admits this size, the installer installs it, and
/// launch accepts it. A unit test keeps the signer's decimal equal to it.
pub const MAX_SIGNED_BROWSER_VM_FILE_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Starts every refusal of content past a whole read's limit. The IPFS
/// provider writes it; Runtime recognises it to report a typed "too large".
pub const WHOLE_CONTENT_TOO_LARGE: &str = "content exceeds the whole-content limit";

/// The whole answer for a read of shared content that was cut off before its
/// end. The IPFS provider writes it; Runtime reads once more where it can.
pub const SHARED_READ_CUT_OFF: &str = say!("common.home_stopped_reading_the_shared_file");

/// Convert a Runtime principal/profile label into the non-reversible Browser
/// profile key used for profile-disk names and guest boot args.
pub fn browser_profile_key_from_value(value: &str) -> Option<String> {
    let raw = value.trim();
    if raw.is_empty() {
        return None;
    }
    Some(format!(
        "profile-{}",
        hex::encode(Sha256::digest(raw.as_bytes()))
    ))
}

pub fn is_safe_browser_profile_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod browser_profile_tests {
    use super::*;

    #[test]
    fn browser_profile_key_is_safe_and_stable() {
        assert_eq!(
            browser_profile_key_from_value("did:elastos:alice").as_deref(),
            Some("profile-99bb2b58175e1e062cd2fb6b1b00feec63d169f520dd0a8cfe7230517cfc43e4")
        );
        assert_eq!(
            browser_profile_key_from_value("/tmp/runtime/profile-a").as_deref(),
            Some("profile-e53af130f0beb4a2a8e376df656ce8b91a15006345f62fddff4d29f1599adf09")
        );
        assert_ne!(
            browser_profile_key_from_value("/tmp/runtime/profile-a"),
            browser_profile_key_from_value("profile-a")
        );
        assert_eq!(browser_profile_key_from_value(" \n "), None);
        assert!(is_safe_browser_profile_key("profile-a_1.ext4"));
        assert!(!is_safe_browser_profile_key("../profile"));
    }
}

#[cfg(test)]
mod signed_browser_vm_file_bound_tests {
    use super::MAX_SIGNED_BROWSER_VM_FILE_BYTES;

    #[test]
    fn release_signer_uses_the_signed_browser_vm_file_bound() {
        let signer = include_str!("../../../../scripts/release-signer.py");
        let assignment =
            format!("MAX_SIGNED_BROWSER_VM_FILE_BYTES = {MAX_SIGNED_BROWSER_VM_FILE_BYTES}\n");
        assert!(
            signer.contains(&assignment),
            "release-signer.py must assign {assignment}"
        );
        assert_eq!(
            signer
                .matches("<= MAX_SIGNED_BROWSER_VM_FILE_BYTES")
                .count(),
            2
        );
        assert_eq!(signer.matches("64 * 1024**3").count(), 0);
        let package = include_str!("../../../../scripts/package-browser-vm-image.py");
        assert!(
            package.contains("MAX_ARCHIVE_SIZE = 64 * 1024 * 1024 * 1024\n"),
            "package-browser-vm-image.py must keep the signed Browser VM file bound"
        );
        let platform = include_str!("../../../../scripts/release-platform-input.py");
        assert!(
            platform.contains("member.size > 64 * 1024**3"),
            "release-platform-input.py must keep the signed Browser VM file bound"
        );
    }
}
