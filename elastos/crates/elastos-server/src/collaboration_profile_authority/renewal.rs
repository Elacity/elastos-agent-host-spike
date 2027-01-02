//! Exchanging the key of this Home's own identity. See `identity_renewal` for
//! what a step proves.

use super::*;
use crate::identity_renewal::{
    identity_key_digits, sign_renewal_key_notice, sign_renewal_step, verify_renewal_key_notice,
    RenewalFile, RenewalRefusal, SignedRenewalKeyNotice, MAX_RENEWAL_STEPS,
};

const MAX_RENEWAL_KEY_NOTICE_BYTES: usize = 4 * 1024;

/// What a person can know about the key of their own identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IdentityKeyState {
    pub(crate) profile_did: String,
    /// How often the key was exchanged.
    pub(crate) step: usize,
    /// The person showed once that they kept the file for the next exchange.
    pub(crate) renewal_file_kept: bool,
    pub(crate) can_be_renewed: bool,
    /// What contacts who did not know the renewal file type in. None while the
    /// first key speaks for this identity.
    pub(crate) digits: Option<String>,
}

/// Which renewal file Home should make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenewalFileFor {
    /// For the next exchange, made ahead of time.
    NextRenewal,
    /// For the exchange after the one that is about to happen.
    AfterRenewal,
}

fn renewal_key_notice_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/.AppData/ElastOS/Profile/identity-renewal-key.json")
}

/// Changing who speaks for an identity takes a passkey. A wallet can sign a
/// person in, but its key is in the Recovery Kit that may be stolen.
fn require_own_passkey(
    data_dir: &Path,
    principal_id: &str,
    proof_binding_id: &str,
) -> anyhow::Result<()> {
    if !proof_binding_id.starts_with("proof:passkey:") {
        return Err(RenewalRefusal::new(say!("server.sign_in_with_your_passkey_first")).into());
    }
    require_profile_authority_passkey_binding(data_dir, principal_id, Some(proof_binding_id))
}

fn own_bundle(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<LoadedBundleState> {
    load_bundle_state(data_dir, principal_id, localhost_root)?.ok_or_else(|| {
        RenewalRefusal::new(say!("server.create_your_profile_in_people_first")).into()
    })
}

/// The notice this Home signed for the first renewal file. A notice that is
/// there and cannot be read is an error: it must not look like none.
fn load_renewal_key_notice(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    profile_did: &str,
) -> anyhow::Result<Option<SignedRenewalKeyNotice>> {
    let uri = renewal_key_notice_uri(localhost_root);
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow!("invalid identity renewal root"))?;
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => anyhow::bail!("identity renewal key notice must be a regular file"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", path.display()))
        }
    }
    let bytes = crate::auth::read_protected_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
    )?
    .ok_or_else(|| anyhow!("protected principal root is required for profile authority"))?;
    parse_renewal_key_notice(&bytes, profile_did).map(Some)
}

fn parse_renewal_key_notice(
    bytes: &[u8],
    profile_did: &str,
) -> anyhow::Result<SignedRenewalKeyNotice> {
    if bytes.len() > MAX_RENEWAL_KEY_NOTICE_BYTES {
        anyhow::bail!("identity renewal key notice is too large");
    }
    let notice: SignedRenewalKeyNotice =
        serde_json::from_slice(bytes).context("invalid identity renewal key notice")?;
    if notice.profile_did != profile_did {
        anyhow::bail!("identity renewal key notice belongs to another identity");
    }
    verify_renewal_key_notice(&notice)?;
    Ok(notice)
}

fn write_renewal_key_notice(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    notice: &SignedRenewalKeyNotice,
) -> anyhow::Result<()> {
    let uri = renewal_key_notice_uri(localhost_root);
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow!("invalid identity renewal root"))?;
    prepare_profile_authority_parent_for_write(data_dir, &path)?;
    crate::auth::write_protected_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
        &serde_json::to_vec_pretty(notice)?,
    )
}

/// The renewal key that contacts expect for the next exchange, if one was named.
fn expected_renewal_key(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<Option<String>> {
    let document = profile.document();
    if let Some(last) = document.identity_renewals.last() {
        return Ok(Some(last.statement.next_renewal_key_did.clone()));
    }
    Ok(load_renewal_key_notice(
        data_dir,
        principal_id,
        localhost_root,
        &document.profile_did,
    )?
    .map(|notice| notice.renewal_key_did))
}

pub(crate) fn identity_key_state(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<IdentityKeyState>> {
    let Some(profile) = load_profile_authority(data_dir, principal_id, localhost_root)? else {
        return Ok(None);
    };
    let kept = expected_renewal_key(data_dir, principal_id, localhost_root, &profile)?.is_some();
    let step = profile.identity_step();
    let profile_did = profile.document().profile_did.clone();
    Ok(Some(IdentityKeyState {
        digits: (step > 0)
            .then(|| identity_key_digits(&profile_did, &profile.signed_envelope().signer_did)),
        profile_did,
        step,
        renewal_file_kept: kept,
        can_be_renewed: step < MAX_RENEWAL_STEPS,
    }))
}

/// What Home tells contacts ahead of a renewal: the notice for the first one.
/// After a renewal the signed Profile itself names the next renewal key.
pub(crate) fn renewal_key_notice_to_announce(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<SignedRenewalKeyNotice>> {
    let Some(profile) = load_profile_authority(data_dir, principal_id, localhost_root)? else {
        return Ok(None);
    };
    if profile.identity_step() > 0 {
        return Ok(None);
    }
    load_renewal_key_notice(
        data_dir,
        principal_id,
        localhost_root,
        &profile.document().profile_did,
    )
}

/// Makes a renewal file and gives it to the caller, who hands it to the
/// person. Home keeps nothing of it, and it counts only after the person gave
/// it back (`keep_renewal_file`, `renew_identity_key`).
pub(crate) fn new_renewal_file(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    proof_binding_id: &str,
    purpose: RenewalFileFor,
) -> anyhow::Result<RenewalFile> {
    require_own_passkey(data_dir, principal_id, proof_binding_id)?;
    let profile = own_bundle(data_dir, principal_id, localhost_root)?.verified;
    let step = profile.identity_step();
    if step >= MAX_RENEWAL_STEPS {
        return Err(RenewalRefusal::new(say!(
            "server.this_key_was_exchanged_as_often_as_it_can_be"
        ))
        .into());
    }
    let step = match purpose {
        RenewalFileFor::NextRenewal => {
            refuse_second_renewal_file(data_dir, principal_id, localhost_root, &profile)?;
            step + 1
        }
        RenewalFileFor::AfterRenewal => step + 2,
    };
    RenewalFile::new(&profile.document().profile_did, step as u64)
}

/// Contacts keep the first renewal key they are told: a thief could name a
/// second one just as well as the person.
fn refuse_second_renewal_file(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    if expected_renewal_key(data_dir, principal_id, localhost_root, profile)?.is_some() {
        return Err(
            RenewalRefusal::new(say!("server.you_have_a_renewal_file_already_and_your")).into(),
        );
    }
    Ok(())
}

/// The person gave the new renewal file back, so they have it. From now on
/// Home tells contacts which renewal key belongs to this identity. `confirmed`
/// uses up the person's yes; it is asked last, after every refusal.
pub(crate) fn keep_renewal_file(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    proof_binding_id: &str,
    file: &[u8],
    confirmed: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let _guard = profile_authority_mutation_lock()
        .lock()
        .map_err(|_| anyhow!("profile authority mutation lock poisoned"))?;
    require_own_passkey(data_dir, principal_id, proof_binding_id)?;
    let state = own_bundle(data_dir, principal_id, localhost_root)?;
    let profile_did = &state.verified.document().profile_did;
    let file = RenewalFile::read(file, profile_did, state.verified.identity_step() as u64 + 1)?;
    let key_did = file.key_did()?;
    if expected_renewal_key(data_dir, principal_id, localhost_root, &state.verified)?.as_ref()
        == Some(&key_did)
    {
        return Ok(());
    }
    refuse_second_renewal_file(data_dir, principal_id, localhost_root, &state.verified)?;
    confirmed()?;
    write_renewal_key_notice(
        data_dir,
        principal_id,
        localhost_root,
        &sign_renewal_key_notice(&state.signing_key, &key_did)?,
    )
}

/// What a person brings to an exchange of their key.
pub(crate) struct RenewalFiles<'a> {
    /// The file that was made for this exchange. Without one, contacts have to
    /// confirm the new key themselves.
    pub(crate) this_time: Option<&'a [u8]>,
    /// The file for the exchange after this one, given back by the person.
    pub(crate) next_time: &'a [u8],
}

/// Exchanges the key of this identity. `confirmed` uses up the person's yes; it
/// is asked last, after every refusal. One write makes the new key count;
/// before it nothing has changed.
pub(crate) fn renew_identity_key(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    proof_binding_id: &str,
    files: RenewalFiles<'_>,
    updated_at: u64,
    confirmed: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<VerifiedCollaborationProfileDocument> {
    let _guard = profile_authority_mutation_lock()
        .lock()
        .map_err(|_| anyhow!("profile authority mutation lock poisoned"))?;
    require_own_passkey(data_dir, principal_id, proof_binding_id)?;
    let state = own_bundle(data_dir, principal_id, localhost_root)?;
    let document = state.verified.document();
    let step = state.verified.identity_step() as u64;
    let expected = expected_renewal_key(data_dir, principal_id, localhost_root, &state.verified)?;
    let renewal_file = match files.this_time {
        Some(file) => RenewalFile::read(file, &document.profile_did, step + 1)?,
        None if expected.is_some() => {
            return Err(RenewalRefusal::new(say!(
                "server.choose_your_renewal_file_your_contacts_count"
            ))
            .into())
        }
        None => RenewalFile::new(&document.profile_did, step + 1)?,
    };
    if expected.is_some_and(|expected| renewal_file.key_did().ok() != Some(expected)) {
        return Err(
            RenewalRefusal::new(say!("server.this_is_not_the_renewal_file_that_your")).into(),
        );
    }
    let next_file = RenewalFile::read(files.next_time, &document.profile_did, step + 2)?;
    let device_did = load_existing_device_did(data_dir)?.ok_or_else(|| {
        anyhow!("existing local device DID required before profile authority setup")
    })?;

    let (new_seed, new_key) = crate::auth::new_signing_seed(data_dir, crate::auth::SeedOf::Profile)
        .context("no new key for the Profile")?;
    let identity_renewals = sign_renewal_step(
        &document.profile_did,
        &document.identity_renewals,
        &state.signing_key,
        &renewal_file.signing_key()?,
        &new_key,
        &next_file.key_did()?,
    )?;
    let NextRevision {
        revision,
        updated_at,
        previous_profile_sha256,
    } = next_revision(Some(&state.verified), updated_at)?;
    let (collaboration_endpoint, mut collaboration_signers) = build_collaboration_authority(
        Some(document),
        vec![device_did.clone()],
        vec![device_did.clone()],
        revision,
    )?;
    // A device that is not this one may be the stolen one, so it signs nothing
    // for this identity any more, also not in a scope that a rename keeps.
    for authority in &mut collaboration_signers {
        let before = authority.delegations.len();
        authority
            .delegations
            .retain(|delegation| delegation.signer_did == device_did);
        if authority.delegations.len() != before {
            authority.generation = next_authority_generation(authority.generation, true)?;
        }
    }
    let signed_profile = sign_profile_document(
        &new_key,
        CollaborationProfileDocument {
            schema: COLLABORATION_PROFILE_DOCUMENT_SCHEMA_V1.to_string(),
            profile_did: document.profile_did.clone(),
            collaboration_endpoint,
            collaboration_signers,
            display_name: document.display_name.clone(),
            handle: document.handle.clone(),
            identity_renewals,
            revision,
            previous_profile_sha256,
            updated_at,
        },
    )?;
    confirmed()?;
    // The revisions kept for contacts begin anew: those before were signed
    // with the key that no longer counts.
    let renewed = write_profile_authority_bundle(
        data_dir,
        principal_id,
        localhost_root,
        &new_seed,
        Vec::new(),
        signed_profile,
    )?;
    tell_community_own_key(data_dir, &renewed, true);
    Ok(renewed)
}

/// The thief may post as this person in Community; not on their own Home. The
/// key counts already, so a failure here is no failure of the exchange. This
/// Home does not hear its own posts, so it tells again whenever it looks at its
/// Profiles.
pub(crate) fn tell_community_own_key(
    data_dir: &Path,
    own: &VerifiedCollaborationProfileDocument,
    may_replace: bool,
) {
    let document = own.document();
    if let Err(error) = crate::known_identity_keys::prove(
        data_dir,
        &document.profile_did,
        &document.identity_renewals,
        may_replace,
    ) {
        tracing::warn!("this Home's own new key is not known in Community yet: {error:#}");
    }
}

/// The notice for the Recovery Kit. It holds no secret; the renewal file never
/// goes into a Kit.
pub(crate) fn export_renewal_key_notice_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(profile) = load_profile_authority(data_dir, principal_id, localhost_root)? else {
        return Ok(None);
    };
    load_renewal_key_notice(
        data_dir,
        principal_id,
        localhost_root,
        &profile.document().profile_did,
    )?
    .map(|notice| serde_json::to_value(notice).map_err(anyhow::Error::from))
    .transpose()
}

/// Brings the notice of a Recovery Kit back. The one that is here already
/// stays, because contacts heard of that one first.
pub(crate) fn restore_renewal_key_notice_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    notice: &serde_json::Value,
) -> anyhow::Result<()> {
    let _guard = profile_authority_mutation_lock()
        .lock()
        .map_err(|_| anyhow!("profile authority mutation lock poisoned"))?;
    let profile = own_bundle(data_dir, principal_id, localhost_root)?.verified;
    let profile_did = &profile.document().profile_did;
    let notice = parse_renewal_key_notice(&serde_json::to_vec(notice)?, profile_did)?;
    if load_renewal_key_notice(data_dir, principal_id, localhost_root, profile_did)?.is_some() {
        return Ok(());
    }
    write_renewal_key_notice(data_dir, principal_id, localhost_root, &notice)
}

/// `previous` as the person signs it with `key` after the steps in `renewals`,
/// from the device `endpoint_did`.
#[cfg(test)]
pub(crate) fn renewed_profile_for_test(
    key: &SigningKey,
    previous: &VerifiedCollaborationProfileDocument,
    renewals: &[SignedRenewalStep],
    endpoint_did: &str,
    updated_at: u64,
) -> anyhow::Result<VerifiedCollaborationProfileDocument> {
    let document = previous.document();
    let next = next_revision(Some(previous), updated_at)?;
    let devices = || vec![endpoint_did.to_string()];
    let (collaboration_endpoint, collaboration_signers) =
        build_collaboration_authority(Some(document), devices(), devices(), next.revision)?;
    verify_signed_profile_document(&sign_profile_document(
        key,
        CollaborationProfileDocument {
            collaboration_endpoint,
            collaboration_signers,
            identity_renewals: renewals.to_vec(),
            revision: next.revision,
            previous_profile_sha256: next.previous_profile_sha256,
            updated_at: next.updated_at,
            ..document.clone()
        },
    )?)
}

#[cfg(unix)]
#[cfg(test)]
#[path = "renewal_tests.rs"]
mod renewal_tests;
