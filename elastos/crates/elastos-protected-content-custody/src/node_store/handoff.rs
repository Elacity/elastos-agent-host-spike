//! Delayed acceptance of a sealed delivery of either handoff version.

use super::*;

impl PoolShareBinding {
    /// Binds the stored share to the KID, origin and execution policy.
    pub(super) fn bind(&self, share: NodeLocalStoredShareV1) -> NodeLocalStoredShareV1 {
        share
            .bound_to(self.content_access_id, self.rights_origin)
            .with_execution_policy(self.execution_policy)
    }
}

impl NodeLocalShareStoreV1 {
    /// The full encoded share file charge when Runtime plans a handoff write.
    pub fn handoff_any_storage_bytes(
        handoff: &SignedPoolMintHandoffAnyV1,
    ) -> Result<u64, crate::CustodyError> {
        let record_bytes = canonical_record_bytes(handoff.record())?.len();
        let provisioning_bytes =
            canonical_signed_provisioning_bytes(handoff.original_provisioning())?.len();
        let proof_bytes = handoff.canonical_bytes()?.len();
        let total = POOL_STORE_HEADER_BYTES
            + STORE_DIGEST_BYTES
            + record_bytes
            + provisioning_bytes
            + proof_bytes;
        if total > MAX_STORE_FILE_BYTES {
            return Err(NodeLocalShareStoreErrorV1::Unavailable.into());
        }
        Ok(total as u64)
    }

    /// Accept a sealed delivery after Runtime has admitted the authenticated
    /// holder, current consent, descriptor/epoch, final listing and host quota.
    /// The independent handoff authorizes delayed acceptance; its original
    /// short-lived provisioning is checked at its original issuance only.
    #[cfg(test)]
    pub fn provision_handoff_share_classified(
        &self,
        handoff: &elastos_protected_content_contracts::SignedPoolMintHandoffV1,
        node_custody_secret: &NodeCustodySecretKeyV1,
        now: u64,
    ) -> Result<PoolProvisionedNodeShareV1, NodeShareProvisionErrorV1> {
        let handoff_any = SignedPoolMintHandoffAnyV1::from(handoff.clone());
        self.provision_handoff_any_share_classified(&handoff_any, node_custody_secret, now)
    }

    /// Accept a sealed delivery of either handoff version.
    pub fn provision_handoff_any_share_classified(
        &self,
        handoff: &SignedPoolMintHandoffAnyV1,
        node_custody_secret: &NodeCustodySecretKeyV1,
        now: u64,
    ) -> Result<PoolProvisionedNodeShareV1, NodeShareProvisionErrorV1> {
        let prepare = || {
            handoff
                .verify_at(now)
                .map_err(|_| crate::CustodyError::BindingMismatch("pool_mint_handoff"))?;
            let bytes = handoff.canonical_bytes()?;
            if bytes.len() > MAX_REMOTE_SHARE_ADMISSION_BYTES_V1 {
                return Err(NodeLocalShareStoreErrorV1::Unavailable.into());
            }
            let share = handoff.mint_share_any();
            let binding = mint_share_binding(&share, handoff.record())?;
            let mut prepared = self.prepare_node_share(
                handoff.record(),
                handoff.original_provisioning(),
                binding.minter,
                node_custody_secret,
                handoff.original_provisioning().statement().issued_at(),
            )?;
            prepared.entry.accepted_at = now;
            prepared.receipt = receipt_for(
                prepared.entry.slot_hash,
                prepared.receipt.record_identity(),
                prepared.receipt.provisioning_id(),
                prepared.receipt.provisioning_operation_hash(),
                self.node_public_key,
                now,
            );
            Ok(self.bind_pool_slot(prepared, binding, ShareAuthority::Handoff(bytes)))
        };
        let prepared = prepare().map_err(NodeShareProvisionErrorV1::RefusedBeforeWrite)?;
        self.commit_pool_share(prepared, node_custody_secret)
    }
}
