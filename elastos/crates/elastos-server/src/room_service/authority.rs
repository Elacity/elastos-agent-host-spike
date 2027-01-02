//! Who speaks for a member of a conversation: the signed Profile, its signers
//! and the key that counts for it now.

use super::*;

pub(super) fn load_local_room_signing_authority(
    data_dir: &Path,
    local_profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    object_type: &str,
) -> anyhow::Result<(elastos_identity::DidSigner, String)> {
    let (signing_key, signer_did) =
        crate::collaboration_profile_authority::load_existing_device_signing_key(data_dir)?
            .ok_or_else(|| anyhow::anyhow!("local device signing key is unavailable"))?;
    if !local_profile.authorizes_signer(&signer_did, "chat", object_type) {
        anyhow::bail!("local signed Profile does not authorize the room signer");
    }
    Ok((signing_key, signer_did))
}

pub(super) fn verify_room_authority_profile(
    signed_profile: &crate::collaboration_profile_authority::SignedCollaborationProfileDocument,
    expected_profile_did: &str,
    signer_did: &str,
    object_type: &str,
) -> anyhow::Result<crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument> {
    let verified =
        crate::collaboration_profile_authority::verify_signed_profile_document(signed_profile)?;
    let expected_profile_did = normalize_member_did(expected_profile_did)?;
    if verified.document().profile_did != expected_profile_did {
        anyhow::bail!("room authority Profile does not match the claimed member DID");
    }
    if !verified.authorizes_signer(signer_did, "chat", object_type) {
        anyhow::bail!("room signer is not authorized by the signed Profile");
    }
    Ok(verified)
}

/// Nobody speaks for a member with a key that the member has exchanged.
pub(super) fn require_known_identity_key(
    data_dir: &Path,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::known_identity_keys::admit(data_dir, profile)?,
        "this conversation's member signs with a key that was exchanged"
    );
    Ok(())
}
