//! The direct release of an item whose signed policy lets this Home play it
//! in its own confined decrypt provider.

use elastos_protected_content_contracts::{
    LocalPlaybackRecipientV1, PlaybackIsolationTierV1, RuntimeReleaseOperationStatementV2Direct,
    RuntimeReleaseOperationV2DirectFields, SignedRuntimeReleaseOperationV2Direct,
};
use elastos_protected_content_runtime::RuntimePreparedRecipient;

use super::*;
pub(crate) use super::{after_approval_failure, pool_unavailable, release_contributions};

/// The rights request for exactly this recipient of this Home.
pub(crate) fn local_pool_rights_request(
    prepared: &RuntimePreparedRecipient,
    now: u64,
    chain_id: u64,
) -> anyhow::Result<RightsRequestV2> {
    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    RightsRequestV2::new_direct(
        prepared.binding().clone(),
        prepared.action(),
        prepared.recipient_identity().clone(),
        now.saturating_sub(OPEN_ISSUED_AT_BACKDATE_SECS),
        prepared.expires_at(),
        ReplayNonce16::new(nonce),
        chain_id,
    )
    .map_err(|error| anyhow::anyhow!("the direct rights request is invalid: {error:?}"))
}

/// Whether a rights request is the direct one of this recipient and item.
pub(crate) fn local_pool_rights_request_matches(
    request: &RightsRequestAnyV1,
    prepared: &RuntimePreparedRecipient,
    chain_id: u64,
) -> bool {
    let RightsRequestAnyV1::V2(request) = request else {
        return false;
    };
    request.binding() == prepared.binding()
        && request.action() == prepared.action()
        && request.chain_id() == chain_id
        && request.delivery_key().is_none()
        && request.expires_at() <= prepared.expires_at()
        && request.recipients() == std::slice::from_ref(prepared.recipient_identity())
}

pub(crate) struct LocalPoolOperationInput<'a> {
    pub(crate) signed_rights: &'a WalletSignedRightsRequestV2,
    pub(crate) prepared: &'a RuntimePreparedRecipient,
    pub(crate) policy_body: &'a RightsPolicyBodyV1,
    pub(crate) policy_identity: &'a RightsPolicyIdentityV1,
    pub(crate) resolved: &'a ResolvedPoolV1,
    pub(crate) audit_request_id: RuntimeReleaseAuditIdV1,
}

/// The direct release statement, signed with the device key of this call.
pub(crate) fn sign_local_pool_release(
    device_key: &impl DomainSigner,
    input: &LocalPoolOperationInput<'_>,
    now: u64,
) -> anyhow::Result<SignedRuntimeReleaseOperationV2Direct> {
    let rights = input.signed_rights.request();
    let issued_at = now
        .saturating_sub(POOL_OPERATION_ISSUED_BEHIND_SECS)
        .max(rights.issued_at());
    let expires_at = now
        .saturating_add(POOL_OPERATION_LIFETIME_SECS)
        .min(rights.expires_at())
        .min(input.prepared.expires_at());
    if expires_at <= now.max(issued_at) {
        return Err(PoolOperationExpired.into());
    }
    let recipient = LocalPlaybackRecipientV1::new(
        *input.prepared.recipient_public_key(),
        input.prepared.recipient_identity().clone(),
        PlaybackIsolationTierV1::NativeSandboxed,
        Vec::new(),
    )?;
    let statement =
        RuntimeReleaseOperationStatementV2Direct::new(RuntimeReleaseOperationV2DirectFields {
            runtime_operation_issuer: device_issuer_of(device_key)?,
            rights_request: input.signed_rights.clone(),
            recipient,
            policy_body: input.policy_body.clone(),
            evidence_request: RightsEvaluationEvidenceRequestV1::new(
                rights.binding().clone(),
                input.policy_identity.clone(),
            )?,
            pool_descriptor: input.resolved.signed.clone(),
            audit_request_id: input.audit_request_id,
            issued_at,
            expires_at,
        })?;
    let signature = device_key
        .sign_statement(&statement.canonical_bytes()?)?
        .to_vec();
    Ok(SignedRuntimeReleaseOperationV2Direct::new(
        statement, signature,
    )?)
}
