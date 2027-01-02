//! The person who bought or made something, by their signed Profile.

use super::*;

pub(crate) fn load_runtime_custody_profile_did(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<String> {
    load_runtime_custody_profile(data_dir, principal_id)
        .map(|profile| profile.document().profile_did.clone())
}

/// The person's signed Profile. What they bought is kept under their ID, and a
/// request to open it is signed with the key that speaks for that ID now.
pub(super) fn load_runtime_custody_profile(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument> {
    let localhost_root = crate::auth::principal_stored_localhost_root(Some(data_dir), principal_id)
        .map_err(|_| release_unavailable_missing!()())?;
    crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        principal_id,
        &localhost_root,
    )?
    .ok_or_else(release_unavailable_missing!())
}
