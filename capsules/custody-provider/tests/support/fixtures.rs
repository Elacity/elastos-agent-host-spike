// Shared signed custody fixtures for provider tests.

use super::{
    expires_unix_seconds, issued_unix_seconds, now_unix_seconds,
    PROCESS_TEST_VALID_RELEASE_LIFETIME_SECS,
};
use custody_provider::load_state_from_root;
use ed25519_dalek::{Signer as _, SigningKey};
use elastos_protected_content_contracts::{
    CanonicalContract, ContentAccessIdV1, CustodyApprovedSuitesV1,
    CustodyCommitteeAuthorizationStatementV1, CustodyEpochIssuerKeyV1, CustodyEpochStatementV1,
    CustodyNodeIdentityV1, CustodyNodeProvisioningRecordV1, CustodyPoolFailureDomainIdV1,
    CustodyPoolMemberStateV1, CustodyPoolMemberV1, CustodyPoolOperatorIdV1, CustodyPoolStatementV1,
    Digest32, EncryptedContentIdentityV1, EvmContractAddressV1, EvmFunctionSelectorV1,
    EvmRightsMethodAbiV1, KeyReleaseRequestV1, NodeCustodyPublicKeyV1, NodePublicKey,
    ProtectedContentBindingV1, RecipientKeyAuthorizationStatementV1, RecipientKeyIdentityV1,
    RecipientPublicKeyBytesV1, ReplayNonce16, RightsActionV1, RightsDecisionV1,
    RightsEvaluationEvidenceRequestV1, RightsObservationFinalityV1, RightsPolicyBodyV1,
    RightsRequestV1, RightsSubjectSourceV1, RuntimeCustodyProvisioningIdV1,
    RuntimeCustodyProvisioningStatementV1, RuntimeOperationIssuerKeyV1, RuntimeReleaseAuditIdV1,
    RuntimeReleaseOperationStatementV1, RuntimeSessionBindingV1,
    SignedCustodyCommitteeAuthorizationV1, SignedCustodyEpochV1, SignedCustodyPoolV1,
    SignedNodeRightsDecisionV1, SignedRecipientKeyAuthorizationV1,
    SignedRuntimeCustodyProvisioningV1, SignedRuntimeReleaseOperationV1, ThresholdV1,
    ValidatedCustodyCommitteeV1, WalletAddress, WalletSignedRightsRequestV1,
    CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
};
use elastos_protected_content_custody::{
    provision_custody_envelope, ContentEncryptionKeyV1, NodeCustodySecretKeyV1,
};
use k256::ecdsa::SigningKey as WalletSigningKey;
use sha3::{Digest as _, Keccak256};
use std::path::Path;
use zeroize::Zeroizing;

pub(crate) fn digest(seed: u8) -> Digest32 {
    Digest32::new([seed; 32])
}

pub(crate) fn node_signing_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub(crate) fn node_public_key(seed: u8) -> NodePublicKey {
    NodePublicKey::new(node_signing_key(seed).verifying_key().to_bytes()).unwrap()
}

pub(crate) fn node_custody_secret(seed: u8) -> NodeCustodySecretKeyV1 {
    NodeCustodySecretKeyV1::from_guarded_bytes(Zeroizing::new([seed; 32])).unwrap()
}

pub(crate) fn recipient_public_key(seed: u8) -> RecipientPublicKeyBytesV1 {
    let public = node_custody_secret(seed).public_key().unwrap();
    RecipientPublicKeyBytesV1::new(*public.as_bytes()).unwrap()
}

pub(crate) fn recipient_identity(seed: u8) -> RecipientKeyIdentityV1 {
    recipient_public_key(seed)
        .key_identity(CUSTODY_X_WING_AES256GCM_SUITE_ID_V1)
        .unwrap()
}

pub(crate) fn custody_policy_key() -> SigningKey {
    SigningKey::from_bytes(&[0x71; 32])
}

pub(crate) fn custody_policy_issuer() -> CustodyEpochIssuerKeyV1 {
    CustodyEpochIssuerKeyV1::new(custody_policy_key().verifying_key().to_bytes()).unwrap()
}

pub(crate) fn custody_member(node_seed: u8) -> CustodyPoolMemberV1 {
    custody_member_with(
        node_public_key(node_seed),
        node_custody_secret(node_seed).public_key().unwrap(),
        node_seed,
    )
}

pub(crate) fn custody_member_with(
    node_public_key: NodePublicKey,
    custody_public_key: NodeCustodyPublicKeyV1,
    node_seed: u8,
) -> CustodyPoolMemberV1 {
    CustodyPoolMemberV1::new(
        node_public_key,
        custody_public_key,
        CustodyPoolOperatorIdV1::new([0x80 + node_seed; 32]),
        CustodyPoolFailureDomainIdV1::new([0x90 + node_seed; 32]),
        CustodyApprovedSuitesV1::new(
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
        )
        .unwrap(),
        (issued_unix_seconds(), now_unix_seconds() + 600),
        CustodyPoolMemberStateV1::Active,
    )
    .unwrap()
}

pub(crate) struct ProvisionedProviderNode {
    pub(crate) node_public_key: NodePublicKey,
    pub(crate) custody_public_key: NodeCustodyPublicKeyV1,
    pub(crate) node_signing_key: SigningKey,
}

pub(crate) fn load_provisioned_provider_node(root: &Path) -> ProvisionedProviderNode {
    let loaded = load_state_from_root(root).unwrap();
    ProvisionedProviderNode {
        node_public_key: loaded.node_public_key,
        custody_public_key: loaded.node_custody_secret.public_key().unwrap(),
        node_signing_key: loaded.node_signing_key,
    }
}

pub(crate) fn signed_pool_with_provider(provider: &ProvisionedProviderNode) -> SignedCustodyPoolV1 {
    let key = custody_policy_key();
    let statement = CustodyPoolStatementV1::new(
        custody_policy_issuer(),
        vec![
            custody_member_with(provider.node_public_key, provider.custody_public_key, 1),
            custody_member(2),
            custody_member(3),
        ],
    )
    .unwrap();
    SignedCustodyPoolV1::new(
        statement.clone(),
        key.sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

pub(crate) fn signed_epoch_with_provider(
    provider: &ProvisionedProviderNode,
) -> SignedCustodyEpochV1 {
    let key = custody_policy_key();
    let statement = CustodyEpochStatementV1::new(
        custody_policy_issuer(),
        CustodyApprovedSuitesV1::new(
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
            CUSTODY_X_WING_AES256GCM_SUITE_ID_V1,
        )
        .unwrap(),
        ThresholdV1::new(2, 3).unwrap(),
        vec![
            CustodyNodeIdentityV1::new(
                provider.node_public_key,
                provider.custody_public_key,
                elastos_protected_content_contracts::ShareCoordinateV1::new(1).unwrap(),
            )
            .unwrap(),
            CustodyNodeIdentityV1::new(
                node_public_key(2),
                node_custody_secret(2).public_key().unwrap(),
                elastos_protected_content_contracts::ShareCoordinateV1::new(2).unwrap(),
            )
            .unwrap(),
            CustodyNodeIdentityV1::new(
                node_public_key(3),
                node_custody_secret(3).public_key().unwrap(),
                elastos_protected_content_contracts::ShareCoordinateV1::new(3).unwrap(),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    SignedCustodyEpochV1::new(
        statement.clone(),
        key.sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

pub(crate) fn validated_committee_with_provider(
    provider: &ProvisionedProviderNode,
) -> ValidatedCustodyCommitteeV1 {
    let pool = signed_pool_with_provider(provider);
    let epoch = signed_epoch_with_provider(provider);
    let key = custody_policy_key();
    let statement = CustodyCommitteeAuthorizationStatementV1::new(
        custody_policy_issuer(),
        pool.pool_identity().unwrap(),
        epoch.epoch_identity().unwrap(),
    )
    .unwrap();
    let authorization = SignedCustodyCommitteeAuthorizationV1::new(
        statement.clone(),
        key.sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    elastos_protected_content_contracts::validate_custody_epoch_against_pool_at(
        custody_policy_issuer(),
        authorization.authorization_identity().unwrap(),
        &pool,
        &epoch,
        &authorization,
        now_unix_seconds(),
    )
    .unwrap()
}

pub(crate) fn wallet(seed: u8) -> WalletAddress {
    let key = WalletSigningKey::from_slice(&[seed; 32]).unwrap();
    let encoded = key.verifying_key().to_encoded_point(false);
    let digest = Keccak256::digest(&encoded.as_bytes()[1..]);
    WalletAddress::new(digest[12..].try_into().unwrap())
}

pub(crate) fn policy_body() -> RightsPolicyBodyV1 {
    RightsPolicyBodyV1::new(
        EncryptedContentIdentityV1::new(Digest32::new([0x11; 32]), 4096).unwrap(),
        ContentAccessIdV1::new([0x41; 16]).unwrap(),
        RightsActionV1::View,
        RightsSubjectSourceV1::WalletAddress,
        11155111,
        EvmContractAddressV1::new([0x11; 20]).unwrap(),
        EvmFunctionSelectorV1::new([0x12, 0x34, 0x56, 0x78]).unwrap(),
        EvmRightsMethodAbiV1::HasAccessByContentIdAddressBytes16,
        RightsObservationFinalityV1::finalized(),
    )
    .unwrap()
}

pub(crate) fn signed_rights_request(
    binding: ProtectedContentBindingV1,
    issued_at: u64,
    expires_at: u64,
) -> WalletSignedRightsRequestV1 {
    let request = RightsRequestV1::new(
        binding,
        RightsActionV1::View,
        recipient_identity(0x30),
        issued_at,
        expires_at,
        ReplayNonce16::new([0x55; 16]),
    )
    .unwrap();
    let key = WalletSigningKey::from_slice(&[7; 32]).unwrap();
    let (signature, recovery_id) = key
        .sign_prehash_recoverable(&request.signing_hash().unwrap())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());
    WalletSignedRightsRequestV1::new(request, signature_bytes).unwrap()
}

pub(crate) fn signed_release_operation_with_provider(
    record: &CustodyNodeProvisioningRecordV1,
    provider: &ProvisionedProviderNode,
) -> SignedRuntimeReleaseOperationV1 {
    signed_release_operation_with_runtime_seed_and_epoch(
        record,
        0x42,
        signed_epoch_with_provider(provider),
    )
}

pub(crate) fn signed_release_operation_with_runtime_seed_and_epoch(
    record: &CustodyNodeProvisioningRecordV1,
    runtime_seed: u8,
    epoch: SignedCustodyEpochV1,
) -> SignedRuntimeReleaseOperationV1 {
    signed_release_operation_with_runtime_seed_epoch_and_issued_at(
        record,
        runtime_seed,
        epoch,
        issued_unix_seconds(),
    )
}

pub(crate) fn signed_release_operation_with_runtime_seed_epoch_and_issued_at(
    record: &CustodyNodeProvisioningRecordV1,
    runtime_seed: u8,
    epoch: SignedCustodyEpochV1,
    issued_at: u64,
) -> SignedRuntimeReleaseOperationV1 {
    let runtime_key = node_signing_key(runtime_seed);
    let policy = policy_body();
    let expires_at = issued_at + PROCESS_TEST_VALID_RELEASE_LIFETIME_SECS;
    let binding = ProtectedContentBindingV1::new(
        record.manifest().encrypted_content().clone(),
        record.key_envelope_identity().clone(),
        policy.policy_identity().unwrap(),
        elastos_protected_content_contracts::ProfileIdentityV1::from_public_key_bytes(
            node_signing_key(0x26).verifying_key().to_bytes(),
        )
        .unwrap(),
        wallet(7),
        RuntimeSessionBindingV1::new(digest(0x66)).unwrap(),
    )
    .unwrap();
    let rights = signed_rights_request(binding.clone(), issued_at, expires_at);
    let release = KeyReleaseRequestV1::new(
        binding.clone(),
        rights.request().request_hash().unwrap(),
        RightsActionV1::View,
        rights.request().recipient().clone(),
        issued_at,
        expires_at,
        ReplayNonce16::new([0x66; 16]),
    )
    .unwrap();
    let recipient_key = recipient_public_key(0x30);
    let authorization_statement = RecipientKeyAuthorizationStatementV1::new(
        binding.clone(),
        RightsActionV1::View,
        recipient_key,
        rights.request().recipient().clone(),
        RuntimeOperationIssuerKeyV1::new(runtime_key.verifying_key().to_bytes()).unwrap(),
        issued_at,
        expires_at,
    )
    .unwrap();
    let profile_key = node_signing_key(0x26);
    let authorization = SignedRecipientKeyAuthorizationV1::new(
        authorization_statement.clone(),
        profile_key
            .sign(&authorization_statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    let evidence_request =
        RightsEvaluationEvidenceRequestV1::new(binding, policy.policy_identity().unwrap()).unwrap();
    let statement = RuntimeReleaseOperationStatementV1::new(
        RuntimeOperationIssuerKeyV1::new(runtime_key.verifying_key().to_bytes()).unwrap(),
        rights,
        release,
        recipient_key,
        authorization,
        policy,
        evidence_request,
        epoch,
        RuntimeReleaseAuditIdV1::new(digest(0x91)).unwrap(),
        issued_at,
        expires_at,
    )
    .unwrap();
    SignedRuntimeReleaseOperationV1::new(
        statement.clone(),
        runtime_key
            .sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

pub(crate) fn signed_decision_with_provider(
    operation: &SignedRuntimeReleaseOperationV1,
    provider: &ProvisionedProviderNode,
    decision: RightsDecisionV1,
) -> SignedNodeRightsDecisionV1 {
    signed_decision_with_provider_at(operation, provider, decision, now_unix_seconds())
}

pub(crate) fn signed_decision_with_provider_at(
    operation: &SignedRuntimeReleaseOperationV1,
    provider: &ProvisionedProviderNode,
    decision: RightsDecisionV1,
    signed_at: u64,
) -> SignedNodeRightsDecisionV1 {
    let authenticated = operation
        .verify(operation.statement().runtime_operation_issuer(), signed_at)
        .unwrap();
    let statement = elastos_protected_content_contracts::NodeRightsDecisionStatementV1::new(
        authenticated.release_request_hash(),
        authenticated.rights_request_hash(),
        authenticated.binding().clone(),
        authenticated.action(),
        provider.node_public_key,
        decision,
        digest(0x80),
        authenticated.statement().release_request().issued_at(),
        authenticated.statement().release_request().expires_at(),
    )
    .unwrap();
    SignedNodeRightsDecisionV1::new(
        statement.clone(),
        provider
            .node_signing_key
            .sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

pub(crate) fn signed_provisioning(
    record: &CustodyNodeProvisioningRecordV1,
) -> SignedRuntimeCustodyProvisioningV1 {
    signed_provisioning_with_runtime_seed(record, 0x42)
}

pub(crate) fn signed_provisioning_with_runtime_seed(
    record: &CustodyNodeProvisioningRecordV1,
    runtime_seed: u8,
) -> SignedRuntimeCustodyProvisioningV1 {
    signed_provisioning_valid_between(
        record,
        runtime_seed,
        issued_unix_seconds(),
        expires_unix_seconds(),
    )
}

pub(crate) fn signed_provisioning_valid_between(
    record: &CustodyNodeProvisioningRecordV1,
    runtime_seed: u8,
    issued_unix_seconds: u64,
    expires_unix_seconds: u64,
) -> SignedRuntimeCustodyProvisioningV1 {
    let runtime_key = node_signing_key(runtime_seed);
    let statement = RuntimeCustodyProvisioningStatementV1::new(
        RuntimeOperationIssuerKeyV1::new(runtime_key.verifying_key().to_bytes()).unwrap(),
        record.record_identity().unwrap(),
        RuntimeCustodyProvisioningIdV1::new(digest(0xa5)).unwrap(),
        issued_unix_seconds,
        expires_unix_seconds,
    )
    .unwrap();
    SignedRuntimeCustodyProvisioningV1::new(
        statement.clone(),
        runtime_key
            .sign(&statement.canonical_bytes().unwrap())
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

pub(crate) fn provisioning_record_with_provider(
    provider: &ProvisionedProviderNode,
) -> CustodyNodeProvisioningRecordV1 {
    provisioning_record_with_committee_and_node(
        &validated_committee_with_provider(provider),
        provider.node_public_key,
    )
}

pub(crate) fn provisioning_record_with_committee_and_node(
    committee: &ValidatedCustodyCommitteeV1,
    selected_node: NodePublicKey,
) -> CustodyNodeProvisioningRecordV1 {
    let envelope = provision_custody_envelope(
        EncryptedContentIdentityV1::new(digest(0x11), 4096).unwrap(),
        &ContentEncryptionKeyV1::generate().unwrap(),
        committee,
    )
    .unwrap();
    CustodyNodeProvisioningRecordV1::new(
        envelope.key_envelope_identity().unwrap(),
        envelope.manifest().clone(),
        selected_node,
        envelope
            .stored_share_for_node(selected_node)
            .unwrap()
            .clone(),
    )
    .unwrap()
}
