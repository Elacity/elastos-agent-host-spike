//! A pool item whose signed policy is `LocalProviderV1` plays in this Home's
//! confined decrypt provider after a direct release from its pool.

use elastos_protected_content_contracts::{
    ProtectionExecutionPolicyV1, RuntimeIssuerPolicyV1, WalletSignedRightsRequestV2,
};
use elastos_protected_content_runtime::{
    open_local_pool_viewer_session, RuntimeOpenLocalPoolSessionInput,
};

use super::*;
use crate::protected_content_pool_open::local_open::{
    after_approval_failure, local_pool_rights_request, local_pool_rights_request_matches,
    pool_unavailable, release_contributions, sign_local_pool_release, LocalPoolOperationInput,
};
use crate::protected_content_pool_open::{device_issuer_of, PoolOpenPorts, PoolWalletAnswer};

/// Whether the item's verified share lets this Home play it locally.
pub(super) fn plays_locally(listing: &RuntimeCustodyListingRecord) -> bool {
    listing_pool_mint_share(&listing.package)
        .ok()
        .flatten()
        .is_some_and(|share| {
            share.execution_policy() == ProtectionExecutionPolicyV1::LocalProviderV1
        })
}

/// The nodes that may not serve the item. A local item needs no server.
pub(super) fn excluded_servers<'a>(
    listing: &RuntimeCustodyListingRecord,
    own_node_keys: &'a [NodePublicKey],
) -> &'a [NodePublicKey] {
    if plays_locally(listing) {
        &[]
    } else {
        own_node_keys
    }
}

/// Whether a resumed open goes on through the item's pool.
pub(super) fn resumes_through_pool(
    record: &RuntimeCustodyViewerRecord,
    listing: &RuntimeCustodyListingRecord,
) -> bool {
    record.is_pool() || plays_locally(listing)
}

/// The listing of an item this person holds. When it cannot be read, the
/// person is offered Retry and keeps the purchase.
pub(super) fn listing_of_held_item(
    data_dir: &Path,
    mint_id: Digest32,
    purchase: &RuntimeCustodyPurchaseRecord,
) -> anyhow::Result<RuntimeCustodyListingRecord> {
    let listing = load_runtime_custody_listing(data_dir, mint_id)
        .and_then(|listing| listing.ok_or_else(runtime_custody_open_denied));
    match listing {
        Err(error)
            if matches!(
                purchase.progress,
                RuntimeCustodyPurchaseProgress::Complete { .. }
            ) =>
        {
            Err(RuntimeCustodyPoolContentUnavailable::error(&error))
        }
        other => other,
    }
}

/// Fetches and verifies the published content of an open.
pub(super) async fn fetch_open_content(
    data_dir: &Path,
    registry: &ProviderRegistry,
    principal_id: &str,
    mint_id: Digest32,
    cid: &str,
    identity: &RuntimeContentIdentityV1,
) -> anyhow::Result<RuntimeCustodyOpenContent> {
    Ok(match identity {
        RuntimeContentIdentityV1::MediaDash(expected_head) => {
            let (protected_init_segments, leaves) =
                fetch_runtime_custody_open_media_dash(registry, cid, expected_head).await?;
            // Staged once so every segment read takes its proof from verified
            // leaves instead of fetching the manifest again. A staging failure
            // is not fatal: the read falls back to the manifest.
            if let Err(error) = stage_runtime_custody_media_dash_leaves(
                data_dir,
                principal_id,
                mint_id,
                expected_head,
                &leaves,
            ) {
                tracing::warn!(
                    ?error,
                    "runtime custody open: staging the segment leaves failed; reads will fetch the manifest"
                );
            }
            RuntimeCustodyOpenContent::MediaDash {
                media_identity_v2: expected_head.clone(),
                protected_init_segments,
            }
        }
        RuntimeContentIdentityV1::Media(expected_media_identity) => {
            let (media_identity, protected_init) =
                fetch_runtime_custody_open_media(registry, cid, expected_media_identity).await?;
            RuntimeCustodyOpenContent::Media {
                media_identity,
                protected_init,
            }
        }
        RuntimeContentIdentityV1::Object(expected_object_identity) => {
            let framed =
                fetch_runtime_custody_open_object(registry, cid, expected_object_identity).await?;
            let framed_header =
                runtime_custody_object_framed_header(&framed, expected_object_identity)?;
            // Staged once, here, so every chunk read seeks into verified bytes
            // instead of fetching and re-hashing the whole object again. A
            // staging failure is not fatal: the read path falls back to
            // fetching, which is what it always did.
            if let Err(error) =
                stage_runtime_custody_object(data_dir, principal_id, mint_id, &framed)
            {
                tracing::warn!(
                    ?error,
                    "runtime custody open: staging the object failed; reads will fetch"
                );
            }
            // The verified buffer is not held while the viewer session opens.
            drop(framed);
            RuntimeCustodyOpenContent::Object {
                object_identity: expected_object_identity.clone(),
                framed_header,
            }
        }
    })
}

struct LocalPoolOpen<'a> {
    input: RuntimeCustodyPoolOpenInput<'a>,
    decrypt: RuntimeDecryptRegistryAdapter,
    runtime_issuer: RuntimeOperationIssuerKeyV1,
    runtime_did: String,
    now: u64,
}

impl LocalPoolOpen<'_> {
    fn keep(&self, record: &RuntimeCustodyViewerRecord) -> anyhow::Result<()> {
        let input = &self.input;
        persist_runtime_custody_viewer_record(
            input.data_dir,
            input.principal_id,
            input.mint_id,
            record,
        )
    }

    async fn settle(&self, record: RuntimeCustodyViewerRecord) {
        let input = &self.input;
        let _ = fs::remove_file(runtime_viewer_leaves_path(
            input.data_dir,
            input.principal_id,
            input.mint_id,
        ));
        let _ = settle_runtime_custody_viewer_cleanup(
            input.data_dir,
            input.registry.clone(),
            input.listing,
            input.principal_id,
            input.mint_id,
            record,
        )
        .await;
    }

    fn ports(&self, record: &RuntimeCustodyViewerRecord) -> RuntimePoolOpenPorts<'_> {
        let input = &self.input;
        RuntimePoolOpenPorts {
            data_dir: input.data_dir,
            registry: input.registry.clone(),
            principal_id: input.principal_id,
            mint_id: input.mint_id,
            purchase: input.purchase,
            proof_binding_id: input.proof_binding_id,
            session_id: input.session_id,
            grant_id: input.grant_id,
            runtime_session_binding: input.runtime_session_binding,
            draft: input.draft,
            sealed_policy: input.sealed_policy.clone(),
            resolved: &input.resolved,
            own_node_keys: &input.own_node_keys,
            kept_card_tickets: crate::custody_pool_setup::kept_card_tickets(input.data_dir),
            runtime_issuer: self.runtime_issuer,
            record: std::sync::Mutex::new(record.clone()),
            diagnostics: RuntimeCustodyCallDiagnostics::default(),
        }
    }

    fn restore(
        &self,
        record: &RuntimeCustodyViewerRecord,
    ) -> anyhow::Result<(RuntimePreparedRecipient, RuntimeReleaseAuditIdV1, Vec<u8>)> {
        let input = &self.input;
        let pending = record
            .pending_release
            .as_ref()
            .filter(|pending| pending.pool.is_none() && !record.is_pool())
            .ok_or_else(release_unavailable_missing!())?;
        let audit_request_id = RuntimeReleaseAuditIdV1::new(record.audit_request_id()?)
            .map_err(release_unavailable!())?;
        let prepared = RuntimePreparedRecipient::from_persisted_parts(
            audit_request_id.digest(),
            record.viewer_session_handle_bytes()?,
            input
                .buy
                .binding_for_session(input.runtime_session_binding)
                .map_err(release_unavailable!())?,
            input.buy.action(),
            self.runtime_issuer,
            record.expires_at,
            pending.recipient_public_key()?,
            pending.recipient_identity()?,
        )
        .map_err(release_unavailable!())?;
        Ok((prepared, audit_request_id, pending.wallet_request()?))
    }

    async fn new_recipient(
        &self,
    ) -> anyhow::Result<(
        RuntimePreparedRecipient,
        RuntimeReleaseAuditIdV1,
        RuntimeCustodyViewerRecord,
    )> {
        let input = &self.input;
        let now = self.now;
        let audit_request_id = runtime_open_audit_id(input.principal_id, input.mint_id, now);
        let prepared = prepare_recipient(
            &self.decrypt,
            input.buy,
            input.runtime_session_binding,
            audit_request_id,
            self.runtime_issuer,
            now.saturating_sub(OPEN_ISSUED_AT_BACKDATE_SECS),
            now + RUNTIME_CUSTODY_OPEN_APPROVAL_WINDOW_SECS,
        )
        .await
        .map_err(|error| pool_unavailable(format!("{error:?}")))?;
        let kept = RuntimeCustodyViewerRecord::from_open_pending(RuntimeCustodyOpenPendingInput {
            principal_id: input.principal_id,
            profile_did: input.profile_did,
            mint_id: input.mint_id,
            content_id: &input.purchase.content_id,
            runtime_session_binding: input.runtime_session_binding,
            audit_request_id: prepared.audit_request_id(),
            viewer_session_handle: *prepared.prepared_recipient_handle(),
            expires_at: prepared.expires_at(),
            now,
        })
        .and_then(|mut record| {
            record.play_binding.player_pin = input.player_pin.clone();
            self.keep(&record)?;
            Ok(record)
        });
        match kept {
            Ok(record) => Ok((prepared, audit_request_id, record)),
            Err(error) => {
                let _ = cancel_prepared_recipient(&self.decrypt, &prepared).await;
                Err(error)
            }
        }
    }
}

pub(super) async fn open_local_pool_viewer(
    mut input: RuntimeCustodyPoolOpenInput<'_>,
) -> anyhow::Result<Value> {
    let (runtime_issuer, runtime_did) = {
        let device_key = load_runtime_pool_device_signing_key(input.data_dir)?;
        (device_issuer_of(&device_key)?, device_key.did().to_string())
    };
    let share = listing_pool_mint_share(&input.listing.package)?;
    if share.is_none_or(|share| share.pool() != input.resolved.signed.pool()) {
        return Err(crate::protected_content_pool_open::pool_unresolved_error(
            elastos_protected_content_runtime::PoolResolveError::Invalid,
        ));
    }
    let resumed = input.resumed.take();
    let open = LocalPoolOpen {
        decrypt: RuntimeDecryptRegistryAdapter::new(input.registry.clone()),
        input,
        runtime_issuer,
        runtime_did,
        now: viewer_open_now(),
    };
    let (prepared, audit_request_id, mut record, replay) = match resumed {
        Some(record) => match open.restore(&record) {
            Ok((prepared, audit, replay)) => (prepared, audit, record, Some(replay)),
            Err(error) => {
                open.settle(record).await;
                return Err(error);
            }
        },
        None => {
            let (prepared, audit, record) = open.new_recipient().await?;
            (prepared, audit, record, None)
        }
    };
    let asked = Box::pin(ask_wallet(&open, &prepared, &mut record, replay.as_deref())).await;
    let approved = match asked {
        Ok(Ok(approved)) => approved,
        Ok(Err(progress)) => {
            return Err(anyhow::Error::new(progress)
                .context(format!("{}:{}", file!(), line!()))
                .context(RUNTIME_CUSTODY_OPEN_PENDING_MESSAGE));
        }
        Err(error) => {
            open.settle(record).await;
            return Err(error);
        }
    };
    let opened = Box::pin(release_and_open(
        &open,
        &prepared,
        audit_request_id,
        &record,
        approved,
    ))
    .await;
    match opened {
        Ok(response) => Ok(response),
        Err(error) => {
            open.settle(record).await;
            Err(after_approval_failure(error))
        }
    }
}

struct Approved {
    policy_body: RightsPolicyBodyV1,
    policy_identity: RightsPolicyIdentityV1,
    request_bytes: Vec<u8>,
    response_bytes: Vec<u8>,
    signed_rights: WalletSignedRightsRequestV2,
}

async fn ask_wallet(
    open: &LocalPoolOpen<'_>,
    prepared: &RuntimePreparedRecipient,
    record: &mut RuntimeCustodyViewerRecord,
    replay: Option<&[u8]>,
) -> anyhow::Result<Result<Approved, RuntimeCustodyOpenProgress>> {
    let ports = open.ports(record);
    let (policy_body, policy_identity) = ports.rights_policy().await?;
    let chain_id = policy_body.chain_id();
    let expected = |request: &RightsRequestAnyV1| {
        local_pool_rights_request_matches(request, prepared, chain_id)
    };
    let fresh = match replay {
        Some(_) => None,
        None => Some(local_pool_rights_request(prepared, open.now, chain_id)?),
    };
    if let Some(fresh) = fresh.as_ref() {
        if !expected(&RightsRequestAnyV1::V2(fresh.clone())) {
            return Err(pool_unavailable(
                "the direct rights request does not match this open".into(),
            ));
        }
    }
    match ports
        .sign_rights(fresh.as_ref(), replay, &expected, open.now)
        .await?
    {
        PoolWalletAnswer::Signed {
            request_bytes,
            response_bytes,
            signed_rights,
        } => Ok(Ok(Approved {
            policy_body,
            policy_identity,
            request_bytes,
            response_bytes,
            signed_rights: *signed_rights,
        })),
        PoolWalletAnswer::PendingApproval {
            request_bytes,
            approval_request_id,
            external_signer,
            connector_id,
        } => {
            if record.pending_release.is_none() {
                record.pending_release = Some(RuntimeCustodyPendingRelease::new(
                    &request_bytes,
                    &approval_request_id,
                    prepared,
                ));
                record.updated_at = open.now;
                open.keep(record)?;
            }
            Ok(Err(RuntimeCustodyOpenProgress::awaiting_rights_approval(
                external_signer,
                connector_id.as_deref(),
                &approval_request_id,
                record.expires_at,
            )))
        }
    }
}

async fn release_and_open(
    open: &LocalPoolOpen<'_>,
    prepared: &RuntimePreparedRecipient,
    audit_request_id: RuntimeReleaseAuditIdV1,
    record: &RuntimeCustodyViewerRecord,
    approved: Approved,
) -> anyhow::Result<Value> {
    let input = &open.input;
    let rights = approved.signed_rights.request();
    if !local_pool_rights_request_matches(
        &RightsRequestAnyV1::V2(rights.clone()),
        prepared,
        approved.policy_body.chain_id(),
    ) {
        return Err(pool_unavailable(
            "the Wallet signed a rights request other than this open's".into(),
        ));
    }
    // The content comes first, so that fetching it spends none of the
    // release window.
    let content = Box::pin(fetch_open_content(
        input.data_dir,
        input.registry.as_ref(),
        input.principal_id,
        input.mint_id,
        &input.purchase.cid,
        input.draft.content_identity(),
    ))
    .await?;
    let release_now = viewer_decision_now().max(open.now);
    if !custody_release_round_fits(
        release_now,
        rights.issued_at(),
        rights.expires_at(),
        prepared.expires_at(),
        record.expires_at,
    ) {
        anyhow::bail!(RUNTIME_CUSTODY_RELEASE_WINDOW_CLOSED_MESSAGE);
    }
    let operation = sign_local_pool_release(
        &load_runtime_pool_device_signing_key(input.data_dir)?,
        &LocalPoolOperationInput {
            signed_rights: &approved.signed_rights,
            prepared,
            policy_body: &approved.policy_body,
            policy_identity: &approved.policy_identity,
            resolved: &input.resolved,
            audit_request_id,
        },
        release_now,
    )?;
    let authenticated = operation
        .verify(
            RuntimeIssuerPolicyV1::Expected(open.runtime_issuer),
            release_now,
        )
        .map_err(|error| pool_unavailable(format!("the direct release operation: {error:?}")))?;

    let ports = open.ports(record);
    let adapters = ports.epoch_adapters().await?;
    let selected = adapters
        .iter()
        .map(|(key, adapter)| RuntimeSelectedProvider::new(*key, adapter, adapter))
        .collect();
    let coordinator = RuntimeReleaseCoordinator::new(
        runtime_release_journal(input.data_dir),
        open.runtime_issuer,
        selected,
    )
    .map_err(release_unavailable!())?
    .with_response_clock(viewer_decision_now);
    let outcome = Box::pin(coordinator.release(
        &approved.request_bytes,
        &approved.response_bytes,
        RuntimeReleaseOperationAnyV1::V2Direct(operation.clone()),
        release_now,
    ))
    .await
    .map_err(|error| {
        release_unavailable!()(format!(
            "direct release failed: {error:?}{}",
            runtime_custody_reported_by_nodes(&ports.diagnostics)
        ))
    })?;
    let contributions = Box::pin(release_contributions(&ports, outcome, release_now)).await?;
    let receipt = ports.sign_terminal_receipt_v2(
        &authenticated,
        &contributions,
        prepared.recipient_identity(),
        viewer_decision_now().max(release_now),
    )?;
    let expected_terminal_issuer =
        TerminalReceiptIssuerKey::new(*open.runtime_issuer.as_bytes())
            .map_err(|_| anyhow::anyhow!("local Runtime device signing key is invalid"))?;
    let session_now_unix_seconds = release_now.max(viewer_decision_now());
    let session = Box::pin(open_local_pool_viewer_session(
        &open.decrypt,
        &RuntimeOpenLocalPoolSessionInput {
            buy: input.buy,
            prepared_recipient: prepared,
            operation: &operation,
            expected_terminal_issuer,
            content_key_commitment: input.draft.content_key_commitment(),
            content: content.as_open_viewer_content(),
            signed_node_contributions: &contributions,
            signed_terminal_receipt: &receipt,
            now_unix_seconds: session_now_unix_seconds,
        },
    ))
    .await
    .map_err(|error| pool_unavailable(format!("opening the decrypt viewer session: {error:?}")))?;
    let mut active = RuntimeCustodyViewerRecord::from_active_session(
        input.principal_id,
        input.profile_did,
        input.mint_id,
        &input.purchase.content_id,
        input.runtime_session_binding,
        &session,
        open.now,
    )?;
    active.play_binding.player_pin = record.play_binding.player_pin.clone();
    active.play_binding.play_receipt_issuer = Some(open.runtime_did.clone());
    open.keep(&active)?;
    let (mint_id, handle, expires_at) = (
        input.mint_id,
        session.viewer_session_handle(),
        session.expires_at(),
    );
    // The identity that the fetch above verified against the published bytes.
    match &content {
        RuntimeCustodyOpenContent::Media { media_identity, .. } => {
            runtime_custody_viewer_public_response(media_identity, mint_id, handle, expires_at)
        }
        RuntimeCustodyOpenContent::Object {
            object_identity, ..
        } => runtime_custody_viewer_object_public_response(
            object_identity,
            mint_id,
            handle,
            expires_at,
        ),
        RuntimeCustodyOpenContent::MediaDash {
            media_identity_v2, ..
        } => runtime_custody_viewer_media_dash_public_response(
            media_identity_v2,
            mint_id,
            handle,
            expires_at,
        ),
    }
}
