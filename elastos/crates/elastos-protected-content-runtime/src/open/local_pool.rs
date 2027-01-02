//! Opens a local viewer session after a direct release of a pool item.

use elastos_protected_content_contracts::{
    PlaybackIsolationTierV1, RuntimeIssuerPolicyV1, SignedRuntimeReleaseOperationV2Direct,
};
use elastos_protected_content_provider_contracts::DecryptViewerContentV1;

use super::*;

#[derive(Debug, Clone, Copy)]
pub struct RuntimeOpenLocalPoolSessionInput<'a> {
    pub buy: &'a RuntimeBuyReceipt,
    pub prepared_recipient: &'a RuntimePreparedRecipient,
    pub operation: &'a SignedRuntimeReleaseOperationV2Direct,
    pub expected_terminal_issuer: TerminalReceiptIssuerKey,
    pub content_key_commitment: Digest32,
    pub content: RuntimeOpenViewerContentV1<'a>,
    pub signed_node_contributions: &'a [SignedNodeContributionV1],
    pub signed_terminal_receipt: &'a SignedTerminalReceiptV1,
    pub now_unix_seconds: u64,
}

/// The checks of [`open_viewer_session`], for a direct release to this
/// Home's confined decrypt provider.
pub async fn open_local_pool_viewer_session(
    decrypt: &dyn RuntimeDecryptProvider,
    input: &RuntimeOpenLocalPoolSessionInput<'_>,
) -> Result<RuntimeViewerSession, RuntimeOpenError> {
    let prepared = input.prepared_recipient;
    let issuer = prepared.runtime_operation_issuer();
    let operation = input
        .operation
        .verify(
            RuntimeIssuerPolicyV1::Expected(issuer),
            input.now_unix_seconds,
        )
        .map_err(|_| RuntimeOpenError::MintSelection)?;
    let rights = operation.rights_request().request();
    let binding = rights.binding();
    let expected_binding = input
        .buy
        .binding_for_session(binding.runtime_session_binding())
        .map_err(|_| RuntimeOpenError::MintSelection)?;
    let recipient = operation
        .local_recipient()
        .ok_or(RuntimeOpenError::MintSelection)?;
    if prepared.binding() != &expected_binding
        || prepared.action() != input.buy.action()
        || prepared.audit_request_id() != operation.audit_request_id().digest()
        || issuer != operation.runtime_operation_issuer()
        || prepared.recipient_public_key() != &recipient.public_key()
        || prepared.recipient_identity() != recipient.identity()
        || recipient.isolation_tier() != PlaybackIsolationTierV1::NativeSandboxed
        || !recipient.attestation_evidence().is_empty()
        || input.now_unix_seconds >= prepared.expires_at()
        || operation.expires_at() > prepared.expires_at()
        || &expected_binding != binding
        || input.buy.action() != rights.action()
    {
        return Err(RuntimeOpenError::MintSelection);
    }
    let content = match input.content {
        RuntimeOpenViewerContentV1::Media {
            media_identity,
            protected_init_segment,
        } => DecryptViewerContentV1::MediaV1 {
            identity: media_identity,
            protected_init_segment,
        },
        RuntimeOpenViewerContentV1::Object {
            object_identity,
            framed_header,
        } => DecryptViewerContentV1::Object {
            identity: object_identity,
            framed_header,
        },
        RuntimeOpenViewerContentV1::MediaDash {
            media_identity_v2,
            protected_init_segments,
        } => DecryptViewerContentV1::DashV2 {
            identity: media_identity_v2,
            protected_init_segments,
        },
    };
    let request = DecryptProviderRequestV1::new_open_local_pool_viewer_session(
        *prepared.prepared_recipient_handle(),
        input.operation,
        input.expected_terminal_issuer,
        input.content_key_commitment,
        content,
        input.signed_node_contributions,
        input.signed_terminal_receipt,
    )?;
    let request_bytes = request
        .to_json_vec()
        .map_err(|_| RuntimeOpenError::DecryptResult)?;
    reject_bearer_playback(&request_bytes)?;
    ValidatedDecryptProviderRequestV1::decode_and_validate_at(
        &request_bytes,
        issuer,
        input.now_unix_seconds,
    )
    .map_err(|_| RuntimeOpenError::DecryptResult)?;
    let response = decrypt
        .open_viewer_session(&request)
        .await
        .map_err(|_| RuntimeOpenError::DecryptResult)?;
    let response_bytes = response
        .to_json_vec()
        .map_err(|_| RuntimeOpenError::DecryptResult)?;
    reject_bearer_playback(&response_bytes)?;
    if response.status() != DecryptProviderResponseStatusV1::ViewerSessionOpened {
        return Err(RuntimeOpenError::DecryptResult);
    }
    let audit_request_id = operation.audit_request_id();
    let response_audit_request_id = response
        .audit_request_id()
        .map_err(|_| RuntimeOpenError::DecryptResult)?;
    if response_audit_request_id != audit_request_id {
        return Err(RuntimeOpenError::DecryptResult);
    }
    let handle = *response
        .viewer_session_handle()
        .map_err(|_| RuntimeOpenError::DecryptResult)?;
    if handle != *prepared.prepared_recipient_handle() {
        return Err(RuntimeOpenError::DecryptResult);
    }
    RuntimeViewerSession::from_persisted_parts(
        audit_request_id.digest(),
        handle,
        binding.encrypted_content().clone(),
        input.buy.action(),
        operation.session_expires_at().min(prepared.expires_at()),
    )
    .map_err(|_| RuntimeOpenError::DecryptResult)
}
