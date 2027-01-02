use anyhow::{ensure, Context as _};
use axum::http::StatusCode;
use elastos_wallet_contract::{
    ValidatedChainOutcomeV1, VerifiedWalletInvocationContext, WalletProviderOperationV2,
    WalletProviderRequestV2,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::*;

#[path = "gateway_transaction_effects/left_signed.rs"]
mod left_signed;
#[path = "gateway_transaction_effects/reconcile.rs"]
mod reconcile;
#[path = "gateway_transaction_effects/replacement.rs"]
mod replacement;
#[path = "gateway_transaction_effects/store.rs"]
mod store;
#[path = "gateway_transaction_effects/store_validation.rs"]
mod store_validation;

pub(in crate::api::gateway) use left_signed::{signed_payment_end, SignedPaymentEnd};
use reconcile::{
    approval_forgotten, approval_not_listed, closed_unsent, map_approval_closed_message,
    owner_says_not_sent, reason_told_of_earlier, reconcile_transaction_effect,
    refresh_external_chain_observation, sent_after_given_up, site_payment_in_any_window,
    told_of_earlier, ASKED_BEFORE_AND_SENT, NOBODY_KNOWS_OF_THE_ONE_BEFORE,
};
#[cfg(test)]
use store::TRANSACTION_EFFECT_STORE_SCHEMA;
use store::{
    append_transaction_effect_audit, bad_gateway_error, canonical_json, conflict_error,
    find_effect_index, internal_error, load_maybe_sent, load_transaction_effect_store,
    product_chain_outcome, refuse_maybe_sent, remember_sent_site_payments,
    require_effect_authority, require_effect_principal, save_transaction_effect_store,
    sent_site_payments, stamp_effect_updated_at, transaction_authority, transaction_effect_lock,
    valid_bounded_text, valid_effect_id, valid_sha256, validate_authority_binding,
    validate_bounded_object, validate_chain_result, validate_extended_transaction_intent_authority,
    validate_signed_evm_transaction_authority, validate_transaction_hash, validated_chain_outcome,
    RuntimeTransactionEffect, RuntimeTransactionEffectStore, RuntimeTransactionWalletBinding,
    TransactionAuthorityBinding, TransactionEffectState, MAX_TRANSACTION_INTENT_BYTES,
    MAX_TRANSACTION_RECEIPT_BYTES, SENT_SITE_PAYMENTS_RELATIVE_PATHS, TRANSACTION_EFFECT_SCHEMA,
};

pub(in crate::api::gateway) use reconcile::{
    chain_has_handed_over_payment, ensure_exact_runtime_transaction_approval,
    reconcile_legacy_protected_content_purchase, TRANSACTION_APPROVAL_NOT_LISTED,
};
pub(in crate::api::gateway) use replacement::{
    protected_content_fee_replacement, runtime_fee_replacement_effect_id,
    settled_external_fee_replacement,
};
pub(in crate::api::gateway) use store::principal_root_protected_object_inventory;
pub(in crate::api::gateway) use store_validation::{exact_payload_bytes, exact_payload_quantity};
#[cfg(test)]
pub(in crate::api::gateway) use store_validation::{rlp_encode_bytes, rlp_encode_list};

/// A wallet approval that will never complete. Callers that poll for
/// completion match on these to stop waiting, so they are constants rather
/// than literals repeated at each end.
pub(in crate::api::gateway) const TRANSACTION_APPROVAL_REJECTED: &str =
    "transaction approval was rejected";
pub(in crate::api::gateway) const TRANSACTION_APPROVAL_EXPIRED: &str =
    "transaction approval expired";
pub(in crate::api::gateway) const TRANSACTION_APPROVAL_HANDOFF_EXPIRED: &str =
    crate::protected_content_runtime::RUNTIME_CUSTODY_APPROVAL_HANDOFF_EXPIRED_MESSAGE;
pub(in crate::api::gateway) const TRANSACTION_PURCHASE_OUTCOME_UNKNOWN: &str =
    "the dispatched purchase request has no external wallet outcome";
/// Home signed the payment, and it can never be made: the address used its
/// number for another payment, and the chain does not know this one.
pub(in crate::api::gateway) const TRANSACTION_EFFECT_CANNOT_LAND: &str =
    elastos_wallet_contract::TRANSACTION_NUMBER_USED_REASON;

/// Whether a purchase whose request closed with these words is over. The next
/// one has an id of its own, and Wallet says there what is known of this one.
pub(in crate::api::gateway) fn ends_a_purchase(message: &str) -> bool {
    [
        TRANSACTION_APPROVAL_REJECTED,
        TRANSACTION_APPROVAL_EXPIRED,
        elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON,
    ]
    .contains(&message)
}

/// Home signed a payment of Send and stopped before it began to send it.
const TRANSACTION_NOT_SENT: &str = elastos_wallet_contract::TRANSACTION_NOT_SENT_REASON;

const SITE_PAYMENT_MAYBE_SENT: &str = say!("server.this_payment_may_already_have_been_sent_check");
const WALLET_PAYMENT_MAYBE_SENT: &str =
    say!("server.this_payment_may_already_have_been_sent_check_2");

pub(super) fn expired_connector_handoff(approval: &Value) -> bool {
    approval.get("status").and_then(Value::as_str) == Some("expired")
        && approval
            .get("connector_id")
            .and_then(Value::as_str)
            .is_some()
        && approval
            .get("approved_at")
            .is_some_and(|value| !value.is_null())
}

pub(in crate::api::gateway) const NATIVE_TRANSACTION_SOURCE: &str = "native_wallet";
pub(in crate::api::gateway) const BROWSER_TRANSACTION_SOURCE: &str = "browser_wallet";

#[derive(Debug, Clone)]
pub(in crate::api::gateway) struct RuntimeTransactionRequest {
    pub(in crate::api::gateway) source: &'static str,
    pub(in crate::api::gateway) effect_id: String,
    pub(in crate::api::gateway) request_sha256: String,
    pub(in crate::api::gateway) account_id: String,
    pub(in crate::api::gateway) address: String,
    pub(in crate::api::gateway) chain_namespace: String,
    pub(in crate::api::gateway) network: String,
    pub(in crate::api::gateway) to: String,
    pub(in crate::api::gateway) value: String,
    pub(in crate::api::gateway) data: String,
    pub(in crate::api::gateway) approval_reason: String,
    pub(in crate::api::gateway) metadata: Value,
}

#[derive(Debug, Clone)]
pub(in crate::api::gateway) struct RuntimeTransactionApproval {
    pub(in crate::api::gateway) effect_id: String,
    pub(in crate::api::gateway) approval_request: Value,
}

pub(in crate::api::gateway) struct RuntimeManagedTransactionApproval<'a> {
    pub(in crate::api::gateway) context: &'a HomeLaunchTokenContext,
    pub(in crate::api::gateway) reason: &'a str,
    pub(in crate::api::gateway) capsule_id: &'static str,
}

pub(in crate::api::gateway) enum RuntimeTransactionLookup<'a> {
    EffectId(&'a str),
    ApprovalId(&'a str),
}

#[derive(Debug, Clone)]
pub(in crate::api::gateway) struct RuntimeTransactionCompletion {
    pub(in crate::api::gateway) effect_id: String,
    pub(in crate::api::gateway) approval_request_id: String,
    pub(in crate::api::gateway) transaction_hash: String,
    pub(in crate::api::gateway) approval_request: Value,
    pub(in crate::api::gateway) validated_chain_outcome: Option<ValidatedChainOutcomeV1>,
    pub(in crate::api::gateway) signed_result: Option<Value>,
    pub(in crate::api::gateway) receipt: Option<Value>,
    pub(in crate::api::gateway) completion_pending: bool,
    pub(in crate::api::gateway) completion_error: Option<String>,
    pub(in crate::api::gateway) already_confirmed: bool,
    pub(in crate::api::gateway) externally_completed: bool,
}

pub(in crate::api::gateway) fn runtime_transaction_request_sha256(
    value: &Value,
) -> anyhow::Result<String> {
    let canonical = canonical_json(value.clone());
    let bytes = serde_json::to_vec(&canonical)?;
    if bytes.len() > MAX_TRANSACTION_INTENT_BYTES {
        anyhow::bail!("transaction request exceeds its bounded size");
    }
    Ok(hex::encode(Sha256::digest(bytes)))
}

pub(in crate::api::gateway) fn runtime_transaction_effect_id(
    source: &str,
    authority: &RuntimeWalletAuthority,
    stable_binding: &Value,
) -> anyhow::Result<String> {
    if !matches!(
        source,
        NATIVE_TRANSACTION_SOURCE | BROWSER_TRANSACTION_SOURCE
    ) {
        anyhow::bail!("unsupported transaction effect source");
    }
    let authority = transaction_authority(authority);
    let digest = runtime_transaction_request_sha256(&json!({
        "domain": "elastos.runtime.transaction-effect/v1",
        "source": source,
        "authority": authority,
        "stable_binding": stable_binding,
    }))?;
    Ok(format!("transaction-effect:sha256:{digest}"))
}

pub(in crate::api::gateway) fn exact_runtime_transaction_effect_id(
    source: &str,
    principal_id: &str,
    request_sha256: &str,
    request_binding: &Value,
) -> anyhow::Result<String> {
    if !matches!(
        source,
        NATIVE_TRANSACTION_SOURCE | BROWSER_TRANSACTION_SOURCE
    ) {
        anyhow::bail!("unsupported transaction effect source");
    }
    if !valid_bounded_text(principal_id, 256) || !valid_sha256(request_sha256) {
        anyhow::bail!("invalid exact transaction effect binding");
    }
    let digest = runtime_transaction_request_sha256(&json!({
        "domain": "elastos.runtime.exact-transaction-effect/v1",
        "source": source,
        "principal_id": principal_id,
        "request_sha256": request_sha256,
        "request_binding": request_binding,
    }))?;
    Ok(format!("transaction-effect:sha256:{digest}"))
}

fn bind_transaction_intent_runtime_context(
    intent: &mut Value,
    request: &RuntimeTransactionRequest,
    authority: &RuntimeWalletAuthority,
    include_metadata: bool,
) -> anyhow::Result<()> {
    let Some(intent_object) = intent.as_object_mut() else {
        anyhow::bail!("transaction intent must be a JSON object");
    };
    if include_metadata {
        if let Some(metadata) = request.metadata.as_object() {
            for (key, value) in metadata {
                intent_object.insert(key.clone(), value.clone());
            }
        }
    }
    intent_object.insert(
        "principal_id".to_string(),
        json!(authority.verified_context().principal_id()),
    );
    intent_object.insert(
        "session_id".to_string(),
        json!(authority.verified_context().session_id()),
    );
    intent_object.insert("effect_id".to_string(), json!(request.effect_id.as_str()));
    intent_object.insert("source".to_string(), json!(request.source));
    intent_object.insert(
        "request_sha256".to_string(),
        json!(request.request_sha256.as_str()),
    );
    intent_object.insert("account_id".to_string(), json!(request.account_id.as_str()));
    intent_object.insert(
        "chain_namespace".to_string(),
        json!(request.chain_namespace.as_str()),
    );
    intent_object.insert(
        "proof_binding_id".to_string(),
        json!(authority.verified_context().proof_binding_id()),
    );
    intent_object.insert(
        "grant_id".to_string(),
        json!(authority.verified_context().grant_id()),
    );
    intent_object.insert(
        "launch_id".to_string(),
        json!(authority.verified_context().launch_id()),
    );
    intent_object.insert(
        "requested_by_actor".to_string(),
        json!(authority.verified_context().actor()),
    );
    intent_object
        .entry("method".to_string())
        .or_insert_with(|| {
            json!(if request.source == NATIVE_TRANSACTION_SOURCE {
                "wallet_send"
            } else {
                "eth_sendTransaction"
            })
        });
    Ok(())
}

fn rebind_prepared_exact_effect(
    effect: &mut RuntimeTransactionEffect,
    authority: &RuntimeWalletAuthority,
    request: &RuntimeTransactionRequest,
) -> anyhow::Result<()> {
    effect.authority = transaction_authority(authority);
    bind_transaction_intent_runtime_context(&mut effect.intent, request, authority, false)?;
    effect.wallet_request_sha256 = wallet_operation_request_sha256(
        authority,
        &effect.approval_request_id,
        transaction_approval_operation(effect),
    )?;
    stamp_effect_updated_at(effect);
    effect.validate(authority.verified_context().principal_id())
}

async fn exact_wallet_approval_by_id(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    approval_request_id: &str,
) -> Result<Option<Value>, (StatusCode, String)> {
    let data = runtime_wallet_data(
        state,
        authority,
        WalletProviderOperationV2::ListApprovals {
            include_resolved: true,
        },
    )
    .await
    .map_err(wallet_unavailable)?;
    let approvals = data
        .get("approval_requests")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Wallet approval store returned an invalid approvals list".to_string(),
            )
        })?;
    let mut matched = None;
    for approval in approvals {
        if !approval.is_object() {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Wallet approval store returned a malformed approval entry".to_string(),
            ));
        }
        if approval.get("request_id").and_then(Value::as_str) == Some(approval_request_id) {
            if matched.is_some() {
                return Err((
                    StatusCode::CONFLICT,
                    "Wallet approval store returned duplicate exact approval identities"
                        .to_string(),
                ));
            }
            matched = Some(approval.clone());
        }
    }
    Ok(matched)
}

/// What became of one raised transaction, for a caller deciding whether the
/// attempt behind it may be forgotten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::api::gateway) enum RuntimeTransactionEffectProgress {
    /// The Wallet approval is out and unanswered.
    AwaitingApproval,
    /// The approval expired or was declined, and nothing was signed or sent.
    ClosedWithoutSignature,
    /// Local handoff authority ended, or the owner says that it was not sent;
    /// the external wallet may have sent it.
    HandoffExpired,
    /// Its time is over and Wallet let go of it; it may have been sent.
    Forgotten,
    /// Signed or sent, or approved in the Wallet; a transaction may exist.
    Signed,
    /// The transaction has a receipt.
    Mined,
    /// The exact creator mint reverted in a finalized block.
    FinalizedCreatorRevert,
    /// The signed managed nonce was already spent on finalized chain without landing this tx.
    StaleNonceRetired,
    /// Not completed, and the approval went to this external connector, which
    /// signs and broadcasts outside the Wallet. Without that wallet's own no,
    /// nothing the Wallet says about it proves nothing was sent.
    InConnector(String),
    /// The store or the Wallet holds no record of it. Never read as closed.
    Unknown,
}

/// Read what the effect store and the Wallet say about one effect.
///
/// A closed approval requires a store with no signature and a Wallet that
/// reports expiry or decline. A finalized revert or stale-nonce retirement
/// uses its own recorded verdict. Everything uncertain may still land.
pub(in crate::api::gateway) async fn runtime_transaction_effect_progress(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
) -> Result<RuntimeTransactionEffectProgress, (StatusCode, String)> {
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let store = load_transaction_effect_store(state, principal_id)?;
    let Some(effect) = store
        .effects
        .iter()
        .find(|effect| effect.effect_id == effect_id)
    else {
        return Ok(RuntimeTransactionEffectProgress::Unknown);
    };
    if effect.finalized_creator_revert {
        return Ok(RuntimeTransactionEffectProgress::FinalizedCreatorRevert);
    }
    if effect.stale_nonce_retired {
        return Ok(RuntimeTransactionEffectProgress::StaleNonceRetired);
    }
    if effect.has_fee_replacement()
        || effect.receipt.as_ref().is_some_and(|receipt| {
            !effect.allows_external_fee_recovery()
                || effect
                    .product_transaction()
                    .is_ok_and(|(hash, _)| reconcile::managed_receipt_looks_mined(receipt, hash))
        })
    {
        return Ok(RuntimeTransactionEffectProgress::Mined);
    }
    if !effect.produced_nothing() {
        return Ok(RuntimeTransactionEffectProgress::Signed);
    }
    let now = now_ts();
    let approval =
        exact_wallet_approval_by_id(state, authority, &effect.approval_request_id).await?;
    if approval.is_none() && effect.out_of_time(now) {
        return Ok(RuntimeTransactionEffectProgress::Forgotten);
    }
    if (approval.as_ref())
        .is_some_and(|record| expired_connector_handoff(record) || owner_says_not_sent(record))
    {
        return Ok(RuntimeTransactionEffectProgress::HandoffExpired);
    }
    let connector = approval
        .as_ref()
        .and_then(|approval| approval.get("connector_id"))
        .and_then(Value::as_str)
        .filter(|connector| !connector.is_empty());
    let status = approval
        .as_ref()
        .and_then(|approval| approval.get("status"))
        .and_then(Value::as_str);
    Ok(match (status, connector) {
        _ if approval.as_ref().is_some_and(closed_unsent) => {
            RuntimeTransactionEffectProgress::ClosedWithoutSignature
        }
        _ if approval.as_ref().is_some_and(sent_after_given_up) => {
            RuntimeTransactionEffectProgress::Signed
        }
        (Some("pending" | "approved" | "expired" | "rejected"), Some(connector)) => {
            RuntimeTransactionEffectProgress::InConnector(connector.to_string())
        }
        (Some("expired" | "rejected"), None) => {
            RuntimeTransactionEffectProgress::ClosedWithoutSignature
        }
        (Some("pending"), None) => RuntimeTransactionEffectProgress::AwaitingApproval,
        (Some(_), _) => RuntimeTransactionEffectProgress::Signed,
        (None, _) => RuntimeTransactionEffectProgress::Unknown,
    })
}

/// Record the chain provider's corroborated finality verdict for a reverted
/// creator mint so Start over unlocks cleanly while keeping audit/receipt history.
pub(in crate::api::gateway) async fn record_finalized_creator_revert(
    state: &GatewayState,
    principal_id: &str,
    effect_id: &str,
    hash: &str,
) -> anyhow::Result<()> {
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let mut store = load_transaction_effect_store(state, principal_id)
        .map_err(|(_, message)| anyhow::anyhow!(message))?;
    let effect = store
        .effects
        .iter_mut()
        .find(|effect| effect.effect_id == effect_id)
        .ok_or_else(|| anyhow::anyhow!("creator mint effect is unavailable"))?;
    anyhow::ensure!(
        effect.is_creator_mint()
            && effect.receipt.is_some()
            && effect.required_wallet_hash()?.eq_ignore_ascii_case(hash),
        "finalized revert does not match the original creator mint effect"
    );
    effect.finalized_creator_revert = true;
    save_transaction_effect_store(state, &store).map_err(|(_, message)| anyhow::anyhow!(message))
}

/// A purchase in Marketplace names an item, or the app whose pass is bought.
fn names_what_is_bought(request: &Value) -> bool {
    let named = |field| request.pointer(field).is_some_and(Value::is_string);
    named("/metadata/asset_uri") || named("/metadata/app")
}

/// Close an exact managed purchase approval whose offer changed. Wallet
/// serializes rejection and signing, and commits the first operation before
/// responding. An unsigned managed request can also expire before rejection.
pub(in crate::api::gateway) async fn close_unsigned_market_purchase_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    stage: &crate::protected_content_runtime::RuntimeCustodyPurchaseStageRecord,
) -> Result<bool, (StatusCode, String)> {
    let caller = authority.verified_context();
    let principal_id = caller.principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let store = load_transaction_effect_store(state, principal_id)?;
    let Some(effect) = store.effects.iter().find(|effect| {
        effect.effect_id == stage.effect_id
            && effect.approval_request_id == stage.approval_request_id
            && effect.request_sha256 == stage.request_sha256
    }) else {
        return Ok(false);
    };
    let operation = match stage.stage.as_str() {
        "approval" => "protected_content_purchase_approval",
        "buy" => "protected_content_purchase_buy",
        _ => return Ok(false),
    };
    if !effect.produced_nothing()
        || effect.authority.actor != caller.actor()
        || effect.authority.session_id != caller.session_id()
        || effect
            .request_binding
            .pointer("/metadata/product_operation")
            .and_then(Value::as_str)
            != Some(operation)
        || !names_what_is_bought(&effect.request_binding)
    {
        return Ok(false);
    }
    let Some(approval) =
        exact_wallet_approval_by_id(state, authority, &effect.approval_request_id).await?
    else {
        return Ok(false);
    };
    let is_unsigned_managed = |approval: &Value| {
        approval.get("connector_id").is_none_or(Value::is_null)
            && approval.get("approved_at").is_none_or(Value::is_null)
            && approval.get("signed_result").is_none_or(Value::is_null)
            && approval.get("proof_type").and_then(Value::as_str) == Some("managed_evm")
    };
    validate_approval_snapshot(effect, authority, &approval)?;
    if !is_unsigned_managed(&approval) {
        return Ok(false);
    }
    match approval.get("status").and_then(Value::as_str) {
        Some("rejected" | "expired") => return Ok(true),
        Some("pending") => {}
        _ => return Ok(false),
    }
    let answer = runtime_wallet_data(
        state,
        authority,
        WalletProviderOperationV2::RejectApproval {
            request_id: effect.approval_request_id.clone(),
            reason: "The Marketplace offer changed before approval".to_string(),
        },
    )
    .await;
    let rejected = match answer {
        Ok(data) => data.get("approval_request").cloned(),
        Err(_) => {
            exact_wallet_approval_by_id(state, authority, &effect.approval_request_id).await?
        }
    };
    let Some(rejected) = rejected else {
        return Ok(false);
    };
    validate_approval_snapshot(effect, authority, &rejected)?;
    Ok(matches!(
        rejected.get("status").and_then(Value::as_str),
        Some("rejected" | "expired")
    ) && is_unsigned_managed(&rejected))
}

pub(in crate::api::gateway) async fn runtime_transaction_effect_approval_lapsed(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
) -> Result<bool, (StatusCode, String)> {
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let store = load_transaction_effect_store(state, principal_id)?;
    let Some(effect) = store
        .effects
        .iter()
        .find(|effect| effect.effect_id == effect_id)
    else {
        return Ok(false);
    };
    if !effect.produced_nothing() {
        return Ok(false);
    }
    let approval =
        exact_wallet_approval_by_id(state, authority, &effect.approval_request_id).await?;
    Ok(approval
        .as_ref()
        .filter(|approval| !expired_connector_handoff(approval))
        .and_then(|approval| approval.get("status"))
        .and_then(Value::as_str)
        == Some("expired"))
}

/// Asks Wallet for one publication. `set_aside` has the earlier ones of its file.
pub(in crate::api::gateway) async fn ensure_exact_publication_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request: RuntimeTransactionRequest,
    set_aside: &[crate::protected_content_runtime::SetAsidePublication],
) -> Result<RuntimeTransactionApproval, (StatusCode, String)> {
    validate_transaction_request(authority, &request)?;
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let mut store = load_transaction_effect_store(state, principal_id)?;
    let request_binding = transaction_request_binding(&request);
    let authority_binding = transaction_authority(authority);
    let expected_effect_id = exact_runtime_transaction_effect_id(
        request.source,
        principal_id,
        &request.request_sha256,
        &request_binding,
    )
    .map_err(internal_error)?;
    if request.effect_id != expected_effect_id {
        return Err((
            StatusCode::CONFLICT,
            "exact Runtime transaction effect identity does not match the verified principal and request binding".to_string(),
        ));
    }
    let expected_approval_request_id = wallet_request_id(&request.effect_id, "approval");
    let now = now_ts();

    let existing_effect = if let Some(index) = store
        .effects
        .iter()
        .position(|effect| effect.effect_id == request.effect_id)
    {
        let effect = &store.effects[index];
        if effect.approval_request_id != expected_approval_request_id
            || effect.source != request.source
            || effect.authority.principal_id != authority_binding.principal_id
            || effect.request_sha256 != request.request_sha256
            || effect.request_binding != request_binding
            || effect.account_id != request.account_id
            || !effect.address.eq_ignore_ascii_case(&request.address)
            || effect.chain_namespace != request.chain_namespace
            || effect.network != request.network
        {
            return Err((
                StatusCode::CONFLICT,
                "exact Runtime transaction effect identity was reused with substituted bindings"
                    .to_string(),
            ));
        }
        true
    } else {
        refuse_maybe_sent(
            state,
            principal_id,
            &request.effect_id,
            crate::protected_content_runtime::RUNTIME_CUSTODY_MAYBE_SENT_MESSAGE,
        )?;
        let approval_reason =
            reason_told_of_earlier(state, authority, &store, &request, set_aside).await?;
        let mut intent = prepare_chain_transaction(state, &request, authority).await?;
        bind_transaction_intent_runtime_context(&mut intent, &request, authority, true)
            .map_err(internal_error)?;
        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id: request.effect_id.clone(),
            source: request.source.to_string(),
            authority: authority_binding,
            request_sha256: request.request_sha256.clone(),
            request_binding,
            approval_request_id: expected_approval_request_id.clone(),
            wallet_request_sha256: String::new(),
            approval_expires_at: now.saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS),
            approval_reason,
            account_id: request.account_id.clone(),
            address: request.address.clone(),
            chain_namespace: request.chain_namespace.clone(),
            network: request.network.clone(),
            intent,
            state: TransactionEffectState::Prepared,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now,
            updated_at: now,
        };
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            authority,
            &effect.approval_request_id,
            transaction_approval_operation(&effect),
        )
        .map_err(internal_error)?;
        effect.validate(principal_id).map_err(internal_error)?;
        make_room(state, authority, &mut store, None).await?;
        if store
            .effects
            .iter()
            .any(|effect| effect.approval_request_id == expected_approval_request_id)
        {
            return Err((
                StatusCode::CONFLICT,
                "exact Runtime transaction approval identity was reused with substituted bindings"
                    .to_string(),
            ));
        }
        store.effects.push(effect);
        save_transaction_effect_store(state, &store)?;
        false
    };
    let effect_index = store
        .effects
        .iter()
        .position(|effect| effect.effect_id == request.effect_id)
        .ok_or_else(|| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "exact Runtime transaction effect disappeared during approval recovery".to_string(),
            )
        })?;

    let approval = if existing_effect {
        let effect = &store.effects[effect_index];
        let held =
            exact_wallet_approval_by_id(state, authority, &effect.approval_request_id).await?;
        // Asking again under this id could pay twice, so only a new request goes on.
        if held.is_none() && effect.out_of_time(now) {
            return Err(approval_forgotten());
        }
        ensure_requested_transaction_audit(state, &mut store, effect_index)?;
        match held {
            Some(approval) => {
                let effect = &store.effects[effect_index];
                validate_approval_snapshot(effect, authority, &approval)?;
                let lapsed = approval.get("status").and_then(Value::as_str) == Some("expired");
                if effect.produced_nothing() && expired_connector_handoff(&approval) {
                    return Err((
                        StatusCode::CONFLICT,
                        TRANSACTION_APPROVAL_HANDOFF_EXPIRED.to_string(),
                    ));
                }
                if lapsed && effect.produced_nothing() {
                    if transaction_authority(authority) != effect.authority {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            TRANSACTION_APPROVAL_EXPIRED.to_string(),
                        ));
                    }
                    let effect = &mut store.effects[effect_index];
                    effect.approval_expires_at =
                        now_ts().saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS);
                    effect.approval_snapshot = None;
                    effect.state = TransactionEffectState::Prepared;
                    rebind_prepared_exact_effect(effect, authority, &request)
                        .map_err(internal_error)?;
                    save_transaction_effect_store(state, &store)?;
                    ensure_effect_wallet_approval(state, authority, &mut store, effect_index)
                        .await?
                } else {
                    let effect = &mut store.effects[effect_index];
                    effect.approval_snapshot = Some(approval.clone());
                    if effect.state == TransactionEffectState::Prepared {
                        effect.state = TransactionEffectState::ApprovalPending;
                    }
                    stamp_effect_updated_at(effect);
                    save_transaction_effect_store(state, &store)?;
                    approval
                }
            }
            None => {
                let effect = &mut store.effects[effect_index];
                if effect.approval_snapshot.is_some() || effect.approval_expires_at <= now_ts() {
                    return Err(approval_not_listed());
                }
                if effect.state != TransactionEffectState::Prepared {
                    return Err((
                        StatusCode::CONFLICT,
                        "exact Runtime transaction approval cannot be recreated after durable progression beyond the prepared state"
                            .to_string(),
                    ));
                }
                rebind_prepared_exact_effect(effect, authority, &request)
                    .map_err(internal_error)?;
                save_transaction_effect_store(state, &store)?;
                ensure_effect_wallet_approval(state, authority, &mut store, effect_index).await?
            }
        }
    } else {
        ensure_effect_wallet_approval(state, authority, &mut store, effect_index).await?
    };
    Ok(RuntimeTransactionApproval {
        effect_id: request.effect_id,
        approval_request: approval,
    })
}

pub(in crate::api::gateway) async fn ensure_runtime_transaction_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request: RuntimeTransactionRequest,
) -> Result<RuntimeTransactionApproval, (StatusCode, String)> {
    ensure_runtime_transaction_approval_shown(state, authority, request, None).await
}

/// `shown` is the prepared payment that the person already saw. Nothing is
/// prepared again then, so its fee and number are the ones that are signed.
pub(in crate::api::gateway) async fn ensure_runtime_transaction_approval_shown(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request: RuntimeTransactionRequest,
    shown: Option<Value>,
) -> Result<RuntimeTransactionApproval, (StatusCode, String)> {
    validate_transaction_request(authority, &request)?;
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let mut store = load_transaction_effect_store(state, principal_id)?;
    let request = site_attempt(state, authority, &store, request).await?;
    let request_binding = transaction_request_binding(&request);
    let authority_binding = transaction_authority(authority);
    let now = now_ts();

    let effect_index = if let Some(index) = store
        .effects
        .iter()
        .position(|effect| effect.effect_id == request.effect_id)
    {
        let effect = &store.effects[index];
        if effect.source != request.source
            || effect.authority != authority_binding
            || effect.request_sha256 != request.request_sha256
            || effect.request_binding != request_binding
            || effect.account_id != request.account_id
            || !effect.address.eq_ignore_ascii_case(&request.address)
            || effect.chain_namespace != request.chain_namespace
            || effect.network != request.network
        {
            return Err((
                StatusCode::CONFLICT,
                "transaction effect identity was reused with substituted bindings".to_string(),
            ));
        }
        index
    } else {
        let (asked, refusal) = if request.source == BROWSER_TRANSACTION_SOURCE {
            let asked = site_payment_id(&authority_binding, &request.request_sha256);
            (asked.map_err(internal_error)?, SITE_PAYMENT_MAYBE_SENT)
        } else {
            (request.effect_id.clone(), WALLET_PAYMENT_MAYBE_SENT)
        };
        refuse_maybe_sent(state, principal_id, &asked, refusal)?;
        make_room(state, authority, &mut store, Some(&request)).await?;
        let mut intent = match shown {
            Some(intent) => {
                validate_prepared_transaction(&intent, &request)?;
                intent
            }
            None => prepare_chain_transaction(state, &request, authority).await?,
        };
        bind_transaction_intent_runtime_context(&mut intent, &request, authority, true)
            .map_err(internal_error)?;
        let approval_request_id = wallet_request_id(&request.effect_id, "approval");
        let mut effect = RuntimeTransactionEffect {
            schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
            effect_id: request.effect_id.clone(),
            source: request.source.to_string(),
            authority: authority_binding,
            request_sha256: request.request_sha256.clone(),
            request_binding,
            approval_request_id,
            wallet_request_sha256: String::new(),
            approval_expires_at: now.saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS),
            approval_reason: request.approval_reason.clone(),
            account_id: request.account_id.clone(),
            address: request.address.clone(),
            chain_namespace: request.chain_namespace.clone(),
            network: request.network.clone(),
            intent,
            state: TransactionEffectState::Prepared,
            approval_snapshot: None,
            signed_transaction: None,
            wallet_binding: None,
            wallet_transaction_hash: None,
            signed_result: None,
            receipt: None,
            external_fee_recovery: None,
            requested_audit_completed: false,
            projection_completed: false,
            completion_audit_completed: false,
            completion_error: None,
            finalized_creator_revert: false,
            stale_nonce_retired: false,
            created_at: now,
            updated_at: now,
        };
        let approval_operation = transaction_approval_operation(&effect);
        effect.wallet_request_sha256 = wallet_operation_request_sha256(
            authority,
            &effect.approval_request_id,
            approval_operation,
        )
        .map_err(internal_error)?;
        effect.validate(principal_id).map_err(internal_error)?;
        store.effects.push(effect);
        save_transaction_effect_store(state, &store)?;
        store.effects.len() - 1
    };

    let approval =
        ensure_effect_wallet_approval(state, authority, &mut store, effect_index).await?;
    Ok(RuntimeTransactionApproval {
        effect_id: request.effect_id,
        approval_request: approval,
    })
}

/// The attempt that a site's payment belongs to. A page that asks for the same
/// payment again gets the one that is still open, also when it is signed and
/// not sent yet. When that one was rejected, ran out of time, was sent or can
/// never be made, or left the list, Wallet asks the person anew under the new
/// id that every ask brings, and says when the same payment was sent before.
async fn site_attempt(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    store: &RuntimeTransactionEffectStore,
    mut request: RuntimeTransactionRequest,
) -> Result<RuntimeTransactionRequest, (StatusCode, String)> {
    if request.source != BROWSER_TRANSACTION_SOURCE {
        return Ok(request);
    }
    let asking = transaction_authority(authority);
    let same = |effect: &RuntimeTransactionEffect| {
        effect.source == request.source && effect.request_sha256 == request.request_sha256
    };
    let mut attempts = store.effects.iter().rev().filter(|effect| same(effect));
    if let Some(last) = attempts.find(|effect| effect.authority == asking) {
        let ended = if last.produced_nothing() {
            match exact_wallet_approval_by_id(state, authority, &last.approval_request_id).await? {
                // Another wallet may have sent a request that it does not answer.
                // The owner's word lets the site ask anew, and Wallet says there
                // that nobody knows.
                Some(record) => closed_unsent(&record) || owner_says_not_sent(&record),
                // Wallet let go of what another wallet may have sent, so it would
                // take the same request as a new one. Without a copy, one that is still
                // in time may never have reached Wallet, and is asked again as it is.
                None if last.copy_may_be_sent()
                    && (last.approval_snapshot.is_some() || last.answer_ended(now_ts())) =>
                {
                    return Err((StatusCode::CONFLICT, SITE_PAYMENT_MAYBE_SENT.to_string()));
                }
                // Wallet keeps every request that is open or signed.
                None => last.ended_unsent(now_ts(), None),
            }
        } else {
            last.finished()
        };
        if !ended {
            request.effect_id = last.effect_id.clone();
            request.approval_reason = last.approval_reason.clone();
            return Ok(request);
        }
    }
    let [first, second] = SENT_SITE_PAYMENTS_RELATIVE_PATHS;
    let kept_in = |file| {
        sent_site_payments(state, &store.principal_id, file)
            .map(|all| all.contains(&request.request_sha256))
    };
    let earlier = store.effects.iter().filter(|effect| same(effect));
    let mut says = told_of_earlier(state, authority, earlier).await?;
    if says != ASKED_BEFORE_AND_SENT && (kept_in(first)? || kept_in(second)?) {
        says = ASKED_BEFORE_AND_SENT;
    }
    if says.is_empty()
        && load_maybe_sent(state, &store.principal_id)?
            .contains(&site_payment_in_any_window(&request.request_sha256))
    {
        says = NOBODY_KNOWS_OF_THE_ONE_BEFORE;
    }
    request.approval_reason += says;
    Ok(request)
}

/// What a site asked for in one window. Every ask has an id of its own, so this
/// is how Home knows a payment again that it noted as maybe sent.
fn site_payment_id(
    authority: &TransactionAuthorityBinding,
    request_sha256: &str,
) -> anyhow::Result<String> {
    let digest = runtime_transaction_request_sha256(&json!({
        "domain": "elastos.runtime.site-payment/v1",
        "authority": authority,
        "request_sha256": request_sha256,
    }))?;
    Ok(format!("site-payment:sha256:{digest}"))
}

pub(in crate::api::gateway) async fn resume_runtime_native_transaction_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
    step_up_id: &str,
    request_sha256: &str,
) -> Result<RuntimeTransactionApproval, (StatusCode, String)> {
    if !valid_bounded_text(step_up_id, 256) || !valid_sha256(request_sha256) {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid recovered transaction step-up identity".to_string(),
        ));
    }
    let stable_binding = json!({
        "step_up_id": step_up_id,
        "request_sha256": request_sha256,
    });
    let expected_effect_id =
        runtime_transaction_effect_id(NATIVE_TRANSACTION_SOURCE, authority, &stable_binding)
            .map_err(internal_error)?;
    if expected_effect_id != effect_id {
        return Err((
            StatusCode::CONFLICT,
            "recovered transaction step-up identity does not match its effect".to_string(),
        ));
    }

    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let mut store = load_transaction_effect_store(state, principal_id)?;
    let found = store
        .effects
        .iter()
        .position(|effect| effect.effect_id == effect_id);
    if found.is_none() {
        refuse_maybe_sent(state, principal_id, effect_id, WALLET_PAYMENT_MAYBE_SENT)?;
    }
    let effect_index = found.ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            "recovered transaction step-up has no durable Runtime effect".to_string(),
        )
    })?;
    let effect = &store.effects[effect_index];
    if effect.source != NATIVE_TRANSACTION_SOURCE
        || effect.authority != transaction_authority(authority)
        || effect.request_sha256 != request_sha256
    {
        return Err((
            StatusCode::CONFLICT,
            "recovered transaction step-up does not match the durable Runtime effect".to_string(),
        ));
    }
    ensure_requested_transaction_audit(state, &mut store, effect_index)?;
    let approval = match store.effects[effect_index].approval_snapshot.clone() {
        Some(approval) => approval,
        None => ensure_effect_wallet_approval(state, authority, &mut store, effect_index).await?,
    };
    Ok(RuntimeTransactionApproval {
        effect_id: effect_id.to_string(),
        approval_request: approval,
    })
}

/// Makes room for one more payment. Once places run short, Wallet's own record
/// says which requests ended, wherever that was done, which of them another
/// wallet got, and which it no longer holds.
async fn make_room(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    store: &mut RuntimeTransactionEffectStore,
    asked: Option<&RuntimeTransactionRequest>,
) -> Result<(), (StatusCode, String)> {
    let launch_id = authority.verified_context().launch_id();
    let now = now_ts();
    let mut sent = Vec::new();
    let mut room = |store: &mut RuntimeTransactionEffectStore, held: Option<&[Value]>| {
        asked.map_or(Ok(()), |request| store.admit_site(request, launch_id))?;
        store
            .prepare_capacity(now, held, &mut sent)
            .map_err(conflict_error)
    };
    let Err(refusal) = room(store, None) else {
        return remember_sent_site_payments(state, &store.principal_id, sent);
    };
    let include_resolved = true;
    let list = WalletProviderOperationV2::ListApprovals { include_resolved };
    let list = runtime_wallet_data(state, authority, list).await;
    let list = list.unwrap_or_default();
    let Some(held) = list["approval_requests"].as_array() else {
        return Err(refusal);
    };
    let ended = |record: &&Value| record["status"] == "rejected" || record["status"] == "expired";
    for record in held.iter().filter(ended) {
        let mut effects = store.effects.iter_mut();
        if let Some(effect) =
            effects.find(|effect| validate_approval_snapshot(effect, authority, record).is_ok())
        {
            effect.approval_snapshot = Some(record.clone());
        }
    }
    room(store, Some(held))?;
    remember_sent_site_payments(state, &store.principal_id, sent)
}

async fn ensure_effect_wallet_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    store: &mut RuntimeTransactionEffectStore,
    effect_index: usize,
) -> Result<Value, (StatusCode, String)> {
    ensure_requested_transaction_audit(state, store, effect_index)?;
    let effect = store.effects[effect_index].clone();
    let approval_data = runtime_wallet_data_with_request_id(
        state,
        authority,
        effect.approval_request_id.clone(),
        transaction_approval_operation(&effect),
    )
    .await
    .map_err(wallet_unavailable)?;
    let approval = approval_data
        .get("approval_request")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "wallet-provider returned an invalid transaction approval".to_string(),
            )
        })?;
    validate_approval_snapshot(&effect, authority, &approval)?;
    let effect = &mut store.effects[effect_index];
    effect.approval_snapshot = Some(approval.clone());
    if effect.state == TransactionEffectState::Prepared {
        effect.state = TransactionEffectState::ApprovalPending;
    }
    stamp_effect_updated_at(effect);
    save_transaction_effect_store(state, store)?;
    Ok(approval)
}

fn ensure_requested_transaction_audit(
    state: &GatewayState,
    store: &mut RuntimeTransactionEffectStore,
    effect_index: usize,
) -> Result<(), (StatusCode, String)> {
    if store.effects[effect_index].requested_audit_completed {
        return Ok(());
    }
    // Check principal-root write permission before mutating persisted auth/audit
    // state (e.g., a child Runtime reading a parent plaintext v1 store must fail
    // closed without appending audit events).
    save_transaction_effect_store(state, store)?;
    append_transaction_effect_audit(state, &store.effects[effect_index], "requested", None)
        .map_err(|err| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("transaction requested audit unavailable: {err}"),
            )
        })?;
    let effect = &mut store.effects[effect_index];
    effect.requested_audit_completed = true;
    stamp_effect_updated_at(effect);
    save_transaction_effect_store(state, store)
}

pub(in crate::api::gateway) async fn complete_runtime_transaction_effect(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    lookup: RuntimeTransactionLookup<'_>,
    exact_approved_request: Option<&RuntimeTransactionRequest>,
    managed_approval: Option<RuntimeManagedTransactionApproval<'_>>,
) -> Result<RuntimeTransactionCompletion, (StatusCode, String)> {
    let approval_resume = match (&lookup, exact_approved_request) {
        (RuntimeTransactionLookup::ApprovalId(approval_request_id), Some(request)) => {
            validate_transaction_request(authority, request)?;
            Some((*approval_request_id, request))
        }
        (RuntimeTransactionLookup::EffectId(_), Some(_)) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "exact approved-request recovery requires approval-id lookup".to_string(),
            ));
        }
        (_, None) => None,
    };
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let mut store = load_transaction_effect_store(state, principal_id)?;
    let effect_index = if let Some((approval_request_id, request)) = approval_resume {
        approved_request_effect_index(&store, approval_request_id, request)?
    } else {
        match find_effect_index(&store, &lookup) {
            Some(index) => index,
            None => match lookup {
                RuntimeTransactionLookup::ApprovalId(request_id) => {
                    create_browser_effect_from_approval(state, authority, &mut store, request_id)
                        .await?
                }
                RuntimeTransactionLookup::EffectId(_) => {
                    return Err((
                        StatusCode::NOT_FOUND,
                        "Runtime transaction effect not found".to_string(),
                    ));
                }
            },
        }
    };
    if approval_resume.is_some() {
        require_effect_principal(&store.effects[effect_index], authority)?;
    } else {
        require_effect_authority(&store.effects[effect_index], authority)?;
    }
    if store.effects[effect_index].stale_nonce_retired {
        return Err((
            StatusCode::CONFLICT,
            TRANSACTION_EFFECT_CANNOT_LAND.to_string(),
        ));
    }
    ensure_requested_transaction_audit(state, &mut store, effect_index)?;
    let already_confirmed = store.effects[effect_index].has_confirmed_chain_outcome();

    if !store.effects[effect_index].has_confirmed_chain_outcome()
        && matches!(
            store.effects[effect_index].state,
            TransactionEffectState::BroadcastInFlight | TransactionEffectState::Indeterminate
        )
    {
        reconcile_transaction_effect(state, &mut store, effect_index, true).await?;
    }

    if !store.effects[effect_index].has_confirmed_chain_outcome() {
        let approval = if let Some(managed) = managed_approval.as_ref() {
            match approve_managed_wallet_request(
                state,
                &state.data_dir,
                managed.context,
                authority,
                &store.effects[effect_index].approval_request_id,
                managed.reason,
                managed.capsule_id,
            )
            .await
            {
                Ok(outcome) => outcome.approval_request.ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Wallet signing response is missing approval state".to_string(),
                    )
                })?,
                Err(err) if err.is::<WalletLockedError>() => return Err(wallet_locked_conflict()),
                Err(approve_err) => wallet_approval(
                    state,
                    authority,
                    &store.effects[effect_index].approval_request_id,
                )
                .await
                .map_err(|err| {
                    if err.0 == StatusCode::CONFLICT {
                        return err;
                    }
                    (
                        err.0,
                        format!("{approve_err}; Wallet status recovery failed: {}", err.1),
                    )
                })?,
            }
        } else {
            wallet_approval(
                state,
                authority,
                &store.effects[effect_index].approval_request_id,
            )
            .await?
        };
        validate_approval_snapshot(&store.effects[effect_index], authority, &approval)?;
        // What Home's own purchase or publication paid for belongs to the person,
        // also when they gave the request up first. A site keeps its rejection.
        let sent = store.effects[effect_index].pays_for_protected_content()
            && sent_after_given_up(&approval);
        if approval.get("status").and_then(Value::as_str) != Some("completed") && !sent {
            return Err(map_approval_closed_message(
                &approval,
                &store.effects[effect_index],
            ));
        }
        // Wallet was told so, and Home stopped before this left its list.
        if approval["rejection_reason"] == TRANSACTION_NOT_SENT {
            return Err((StatusCode::CONFLICT, TRANSACTION_NOT_SENT.to_string()));
        }
        let signed_result = approval
            .get("signed_result")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "completed Wallet approval is missing signed result".to_string(),
                )
            })?;
        validate_signed_result_binding(&store.effects[effect_index], &approval, &signed_result)?;
        if let Some(external_hash) = signed_result
            .get("transaction_hash")
            .and_then(Value::as_str)
            .filter(|_| signed_result.get("signed_transaction").is_none())
        {
            validate_transaction_hash(external_hash).map_err(bad_gateway_error)?;
            let normalized_hash = external_hash.to_ascii_lowercase();
            if store
                .hash_used_by_other_effect(&normalized_hash, &store.effects[effect_index].effect_id)
            {
                return Err((
                    StatusCode::CONFLICT,
                    say!("server.this_transaction_hash_belongs_to_another").to_string(),
                ));
            }
            let connector_id = required_value_str(&approval, "connector_id")?.to_string();
            let effect = &mut store.effects[effect_index];
            effect.approval_snapshot = Some(approval);
            effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ExternalConnector {
                connector_id,
                originating_address: effect.address.clone(),
            });
            effect.wallet_transaction_hash = Some(normalized_hash);
            effect.signed_result = Some(signed_result);
            effect.state = TransactionEffectState::BroadcastInFlight;
            effect.completion_error = None;
            stamp_effect_updated_at(effect);
            save_transaction_effect_store(state, &store)?;
            reconcile_transaction_effect(state, &mut store, effect_index, true).await?;
        } else {
            let signed_transaction = signed_result
                .get("signed_transaction")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "completed Wallet approval is missing signed transaction".to_string(),
                    )
                })?;
            let wallet_hash = signed_result
                .get("transaction_hash")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "completed Wallet approval is missing Wallet-computed transaction hash"
                            .to_string(),
                    )
                })?;
            validate_transaction_hash(wallet_hash).map_err(bad_gateway_error)?;
            let exact = validate_signed_evm_transaction_authority(
                &store.effects[effect_index],
                signed_transaction,
            )
            .map_err(bad_gateway_error)?;
            if !wallet_hash.eq_ignore_ascii_case(&exact.transaction_hash) {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "Wallet transaction hash does not match the exact signed transaction"
                        .to_string(),
                ));
            }
            let normalized_hash = exact.transaction_hash.to_ascii_lowercase();
            if store
                .hash_used_by_other_effect(&normalized_hash, &store.effects[effect_index].effect_id)
            {
                return Err((
                    StatusCode::CONFLICT,
                    say!("server.this_transaction_hash_belongs_to_another").to_string(),
                ));
            }
            let effect = &mut store.effects[effect_index];
            effect.approval_snapshot = Some(approval);
            effect.signed_transaction = Some(exact.canonical);
            effect.wallet_binding = Some(RuntimeTransactionWalletBinding::ManagedSigned {
                signed_transaction_sha256: exact.sha256,
            });
            effect.wallet_transaction_hash = Some(normalized_hash);
            effect.signed_result = Some(signed_result);
            effect.state = TransactionEffectState::Signed;
            effect.completion_error = None;
            stamp_effect_updated_at(effect);
            save_transaction_effect_store(state, &store)?;

            let signed_transaction = store.effects[effect_index]
                .signed_transaction
                .clone()
                .expect("validated signed transaction");
            let network = store.effects[effect_index].network.clone();
            let expected_hash = store.effects[effect_index]
                .required_wallet_hash()
                .map_err(internal_error)?
                .to_string();
            let retry = store.effects[effect_index]
                .exact_protected_content_retry()
                .map_err(bad_gateway_error)?
                .is_some();
            // Retain `signed_transaction` across BroadcastInFlight so refused or
            // dropped protected-content transactions can be cleanly resent until
            // confirmed or retired by a spent nonce.
            if !retry {
                store.effects[effect_index].signed_transaction = None;
            }
            store.effects[effect_index].state = TransactionEffectState::BroadcastInFlight;
            stamp_effect_updated_at(&mut store.effects[effect_index]);
            save_transaction_effect_store(state, &store)?;
            let receipt = transaction_chain_data(
                state,
                &store.effects[effect_index].authority,
                json!({
                    "op": "broadcast_transaction",
                    "network": network,
                    "signed_transaction": signed_transaction,
                }),
            )
            .await?;
            if let Err(err) = validate_chain_result(&receipt, &network, &expected_hash, true, None)
            {
                let effect = &mut store.effects[effect_index];
                effect.state = TransactionEffectState::Indeterminate;
                effect.completion_error = Some(err.to_string());
                stamp_effect_updated_at(effect);
                save_transaction_effect_store(state, &store)?;
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Chain broadcast result failed exact validation: {err}"),
                ));
            }
            if retry && !reconcile::managed_receipt_looks_mined(&receipt, &expected_hash) {
                reconcile_transaction_effect(state, &mut store, effect_index, false).await?;
            } else {
                let effect = &mut store.effects[effect_index];
                effect.receipt = Some(receipt);
                effect.signed_transaction = None;
                effect.state = TransactionEffectState::ReceiptConfirmed;
                effect.completion_error = None;
                stamp_effect_updated_at(effect);
                save_transaction_effect_store(state, &store)?;
            }
        }
    }

    if store.effects[effect_index].legacy_protected_content_acknowledgement() {
        reconcile_transaction_effect(state, &mut store, effect_index, true).await?;
    }
    refresh_external_chain_observation(state, &mut store.effects[effect_index]).await?;

    if !store.effects[effect_index].projection_completed
        || !store.effects[effect_index].completion_audit_completed
    {
        // Prove the v2 principal-root store is writable before mutating Wallet
        // projection or auth audit state (e.g., readable legacy v1 store on a
        // protected root must fail closed with no side effects).
        save_transaction_effect_store(state, &store)?;
    }

    finish_transaction_completion(state, authority, &mut store, effect_index).await;
    let effect = &store.effects[effect_index];
    let product_outcome = product_chain_outcome(effect).ok();
    let completion = RuntimeTransactionCompletion {
        effect_id: effect.effect_id.clone(),
        approval_request_id: effect.approval_request_id.clone(),
        transaction_hash: match product_outcome.as_ref() {
            Some(outcome) => outcome.transaction_hash.clone(),
            None => effect
                .required_wallet_hash()
                .map_err(internal_error)?
                .to_string(),
        },
        approval_request: effect
            .approval_snapshot
            .clone()
            .unwrap_or_else(|| json!({})),
        receipt: product_outcome
            .as_ref()
            .map(|outcome| outcome.chain_observation.clone()),
        validated_chain_outcome: product_outcome,
        signed_result: effect.signed_result.clone(),
        completion_pending: effect.state != TransactionEffectState::Complete,
        completion_error: effect.completion_error.clone(),
        already_confirmed,
        externally_completed: effect.externally_completed(),
    };
    if let Err(err) = save_transaction_effect_store(state, &store) {
        tracing::warn!(
            effect_id = %completion.effect_id,
            error = %err.1,
            "transaction completion state remains retryable after persisted Chain receipt"
        );
    }
    Ok(completion)
}

async fn project_wallet_transaction_outcome(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect: &RuntimeTransactionEffect,
    mut outcome: ValidatedChainOutcomeV1,
) -> anyhow::Result<Value> {
    if effect.allows_external_fee_recovery() && !effect.has_fee_replacement() {
        let approval = exact_wallet_approval_by_id(state, authority, &effect.approval_request_id)
            .await
            .map_err(|(_, message)| anyhow::anyhow!(message))?;
        if let Some(recorded) = approval
            .as_ref()
            .and_then(|approval| approval.get("validated_chain_outcome"))
            .filter(|value| !value.is_null())
        {
            // Wallet may have persisted the first projection before Runtime saw its reply.
            // Replay the accepted observation and timestamp. Runtime keeps its later mined receipt.
            let stored: ValidatedChainOutcomeV1 = serde_json::from_value(recorded.clone())?;
            stored.validate()?;
            validate_chain_result(
                &stored.chain_observation,
                &effect.network,
                &outcome.transaction_hash,
                false,
                effect.external_originating_address(),
            )?;
            // Old projections may omit payment fields that Runtime has since read from Chain.
            // Require every field Wallet did record to agree with that same approved transaction.
            let mut transaction = stored.chain_observation["transaction"].clone();
            anyhow::ensure!(
                transaction.is_object(),
                "Wallet's original transaction is missing"
            );
            for field in ["to", "value", "input", "type", "chainId", "v"] {
                if transaction.get(field).is_none() {
                    transaction[field] = outcome.chain_observation["transaction"][field].clone();
                }
            }
            effect.validate_external_transaction_intent(&transaction, &outcome.transaction_hash)?;
            outcome.chain_observation = stored.chain_observation.clone();
            outcome.confirmed_at = stored.confirmed_at;
            anyhow::ensure!(
                outcome == stored,
                "Wallet's recorded chain outcome differs from the approved transaction"
            );
        }
    }
    runtime_wallet_data_with_request_id(
        state,
        authority,
        wallet_request_id(&effect.effect_id, "chain-outcome"),
        WalletProviderOperationV2::AttachValidatedChainOutcome { outcome },
    )
    .await
}

async fn finish_transaction_completion(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    store: &mut RuntimeTransactionEffectStore,
    effect_index: usize,
) {
    let mut errors = Vec::new();
    if !store.effects[effect_index].projection_completed {
        let effect = store.effects[effect_index].clone();
        let outcome = match validated_chain_outcome(&effect) {
            Ok(outcome) => Some(outcome),
            Err(err) => {
                errors.push(err.to_string());
                store.effects[effect_index].state = TransactionEffectState::CompletionPending;
                store.effects[effect_index].completion_error = Some(errors.join("; "));
                None
            }
        };
        if let Some(outcome) = outcome {
            let projection_authority = match original_wallet_authority(state, &effect) {
                Ok(authority) => authority,
                Err(err) => {
                    errors.push(format!(
                        "Wallet outcome projection pending: persisted effect authority is unusable: {err:#}"
                    ));
                    store.effects[effect_index].state = TransactionEffectState::CompletionPending;
                    store.effects[effect_index].completion_error = Some(errors.join("; "));
                    return;
                }
            };
            if transaction_authority(authority) != effect.authority {
                tracing::debug!(
                    effect_id = %effect.effect_id,
                    "transaction effect: projecting the Chain outcome under the effect's original authority (caller holds a newer launch)"
                );
            }
            match project_wallet_transaction_outcome(state, &projection_authority, &effect, outcome)
                .await
            {
                Ok(data) => {
                    store.effects[effect_index].projection_completed = true;
                    if let Some(approval) = data
                        .get("approval_request")
                        .filter(|value| value.is_object())
                        .cloned()
                    {
                        store.effects[effect_index].approval_snapshot = Some(approval);
                    }
                }
                Err(err) => errors.push(format!("Wallet outcome projection pending: {err}")),
            }
        }
    }
    if !store.effects[effect_index].completion_audit_completed {
        let audit_hash = store.effects[effect_index]
            .product_transaction()
            .ok()
            .map(|(hash, _)| hash.to_string())
            .or_else(|| store.effects[effect_index].wallet_transaction_hash.clone());
        match append_transaction_effect_audit(
            state,
            &store.effects[effect_index],
            "completed",
            audit_hash.as_deref(),
        ) {
            Ok(()) => store.effects[effect_index].completion_audit_completed = true,
            Err(err) => errors.push(format!("transaction audit pending: {err}")),
        }
    }
    let effect = &mut store.effects[effect_index];
    stamp_effect_updated_at(effect);
    if effect.requested_audit_completed
        && effect.projection_completed
        && effect.completion_audit_completed
    {
        effect.state = TransactionEffectState::Complete;
        effect.completion_error = None;
    } else {
        effect.state = TransactionEffectState::CompletionPending;
        effect.completion_error = Some(errors.join("; "));
    }
}

/// The Wallet binds what it records about a payment to the approval's ORIGINAL
/// authority (the launch that raised it). After a Runtime restart the completing
/// caller holds a fresh launch, so project under the effect's persisted binding,
/// never the caller's -- the effect already proved it belongs to this principal.
fn original_wallet_authority(
    state: &GatewayState,
    effect: &RuntimeTransactionEffect,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let context = VerifiedWalletInvocationContext::new(
        effect.authority.principal_id.clone(),
        effect.authority.session_id.clone(),
        effect.authority.proof_binding_id.clone(),
        effect.authority.grant_id.clone(),
        effect.authority.actor.clone(),
        effect.authority.launch_id.clone(),
    )?;
    RuntimeWalletAuthority::from_persisted_transaction_authority(&state.data_dir, context)
}

async fn tell_wallet_number_used(
    state: &GatewayState,
    effect: &RuntimeTransactionEffect,
) -> anyhow::Result<()> {
    tell_wallet_payment_is_over(state, effect, TRANSACTION_EFFECT_CANNOT_LAND).await
}

/// Tells Wallet that this signed payment is over, so that its record waits for
/// no outcome and takes none of the places for open requests.
async fn tell_wallet_payment_is_over(
    state: &GatewayState,
    effect: &RuntimeTransactionEffect,
    why: &str,
) -> anyhow::Result<()> {
    let authority = original_wallet_authority(state, effect)?;
    let over = WalletProviderOperationV2::RejectApproval {
        request_id: effect.approval_request_id.clone(),
        reason: why.to_string(),
    };
    runtime_wallet_data(state, &authority, over).await?;
    Ok(())
}

async fn create_browser_effect_from_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    store: &mut RuntimeTransactionEffectStore,
    request_id: &str,
) -> Result<usize, (StatusCode, String)> {
    let approval = wallet_approval(state, authority, request_id).await?;
    let actor = approval_actor(&approval);
    if actor != Some(BROWSER_CAPSULE_ID)
        || approval.get("principal_id").and_then(Value::as_str)
            != Some(authority.verified_context().principal_id())
        || approval.get("intent").and_then(Value::as_str) != Some("transaction_intent")
    {
        return Err((
            StatusCode::NOT_FOUND,
            "browser wallet transaction approval not found".to_string(),
        ));
    }
    let account_id = required_value_str(&approval, "account_id")?;
    let address = required_value_str(&approval, "address")?;
    let chain_namespace = required_value_str(&approval, "chain_namespace")?;
    let network = wallet_chain_namespace_network(chain_namespace).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            say!("server.browser_transaction_approval_uses_an").to_string(),
        )
    })?;
    let intent = approval
        .get("payload")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.browser_transaction_approval_is_missing_its").to_string(),
            )
        })?;
    let stable = json!({
        "approval_request_id": request_id,
        "payload_hash": approval.get("payload_hash"),
    });
    let effect_id = runtime_transaction_effect_id(BROWSER_TRANSACTION_SOURCE, authority, &stable)
        .map_err(internal_error)?;
    let request_sha256 = runtime_transaction_request_sha256(&stable).map_err(internal_error)?;
    let now = now_ts();
    let effect = RuntimeTransactionEffect {
        schema: TRANSACTION_EFFECT_SCHEMA.to_string(),
        effect_id,
        source: BROWSER_TRANSACTION_SOURCE.to_string(),
        authority: transaction_authority(authority),
        request_sha256,
        request_binding: stable,
        approval_request_id: request_id.to_string(),
        wallet_request_sha256: required_value_str(&approval, "wallet_request_sha256")?.to_string(),
        approval_expires_at: approval
            .get("expires_at")
            .and_then(Value::as_u64)
            .unwrap_or(now),
        approval_reason: approval
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or(say!("server.browser_transaction_approval"))
            .to_string(),
        account_id: account_id.to_string(),
        address: address.to_string(),
        chain_namespace: chain_namespace.to_string(),
        network: network.to_string(),
        intent,
        state: TransactionEffectState::ApprovalPending,
        approval_snapshot: Some(approval),
        signed_transaction: None,
        wallet_binding: None,
        wallet_transaction_hash: None,
        signed_result: None,
        receipt: None,
        external_fee_recovery: None,
        requested_audit_completed: false,
        projection_completed: false,
        completion_audit_completed: false,
        completion_error: None,
        finalized_creator_revert: false,
        stale_nonce_retired: false,
        created_at: now,
        updated_at: now,
    };
    let expected_wallet_request_sha256 = wallet_operation_request_sha256(
        authority,
        &effect.approval_request_id,
        transaction_approval_operation(&effect),
    )
    .map_err(internal_error)?;
    if effect.wallet_request_sha256 != expected_wallet_request_sha256 {
        return Err((
            StatusCode::CONFLICT,
            "Browser Wallet approval has a stale or substituted operation binding".to_string(),
        ));
    }
    make_room(state, authority, store, None).await?;
    store.effects.push(effect);
    save_transaction_effect_store(state, store)?;
    Ok(store.effects.len() - 1)
}

async fn wallet_approval(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    request_id: &str,
) -> Result<Value, (StatusCode, String)> {
    let data = runtime_wallet_data(
        state,
        authority,
        WalletProviderOperationV2::ListApprovals {
            include_resolved: true,
        },
    )
    .await
    .map_err(wallet_unavailable)?;
    data.get("approval_requests")
        .and_then(Value::as_array)
        .and_then(|approvals| {
            approvals.iter().find(|approval| {
                approval.get("request_id").and_then(Value::as_str) == Some(request_id)
            })
        })
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "Wallet transaction approval not found".to_string(),
            )
        })
}

async fn transaction_chain_data(
    state: &GatewayState,
    authority: &TransactionAuthorityBinding,
    request: Value,
) -> Result<Value, (StatusCode, String)> {
    if authority.actor != BROWSER_CAPSULE_ID {
        return wallet_chain_provider_data(state, request).await;
    }
    let root =
        super::gateway_home_token::wallet_principal_root(&state.data_dir, &authority.principal_id)
            .map_err(|err| (StatusCode::FORBIDDEN, err.to_string()))?;
    let context = HomeLaunchTokenContext::resolved(
        root,
        authority.session_id.clone(),
        authority.proof_binding_id.clone(),
        authority.grant_id.clone(),
    );
    let internet = gateway_browser_internet::effect(
        state,
        &context,
        &authority.actor,
        &authority.launch_id,
        false,
    )
    .await
    .map_err(|_| {
        (
            StatusCode::FORBIDDEN,
            "Browser needs permission for web access".into(),
        )
    })?;
    internet
        .fence
        .scope(wallet_chain_provider_data(state, request))
        .await
}

pub(super) async fn prepare_chain_transaction(
    state: &GatewayState,
    request: &RuntimeTransactionRequest,
    authority: &RuntimeWalletAuthority,
) -> Result<Value, (StatusCode, String)> {
    prepare_chain_transaction_with(state, request, authority, false)
        .await
        .map(|(intent, _)| intent)
}

/// The prepared payment and, when asked, what the address can pay with. That
/// second part is no part of what is shown and signed.
pub(super) async fn prepare_chain_transaction_with(
    state: &GatewayState,
    request: &RuntimeTransactionRequest,
    authority: &RuntimeWalletAuthority,
    with_funds: bool,
) -> Result<(Value, Option<Value>), (StatusCode, String)> {
    let mut question = json!({
        "op": "prepare_transaction",
        "network": request.network,
        "from": request.address,
        "to": request.to,
        "value": request.value,
        "data": request.data,
    });
    if with_funds {
        question["with_funds"] = json!(true);
    }
    let mut intent =
        transaction_chain_data(state, &transaction_authority(authority), question).await?;
    let funds = intent
        .as_object_mut()
        .and_then(|intent| intent.remove("funds"));
    validate_prepared_transaction(&intent, request)?;
    Ok((intent, funds))
}

/// The prepared payment is exactly the one that was asked for.
fn validate_prepared_transaction(
    intent: &Value,
    request: &RuntimeTransactionRequest,
) -> Result<(), (StatusCode, String)> {
    let expected_chain_id = request
        .chain_namespace
        .strip_prefix("eip155:")
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "transaction request has an invalid EVM namespace".to_string(),
            )
        })?;
    if intent.get("schema").and_then(Value::as_str)
        != Some("elastos.chain.unsigned_transaction_intent/v1")
        || intent.get("transaction_type").and_then(Value::as_str) != Some("eip155_legacy")
        || intent
            .get("network")
            .and_then(|network| network.get("id"))
            .and_then(Value::as_str)
            != Some(request.network.as_str())
        || intent
            .get("network")
            .and_then(|network| network.get("chain_id"))
            .and_then(Value::as_u64)
            != Some(expected_chain_id)
        || intent.get("chain_id").and_then(Value::as_u64) != Some(expected_chain_id)
        || !intent
            .get("from")
            .and_then(Value::as_str)
            .is_some_and(|from| from.eq_ignore_ascii_case(&request.address))
        || !intent
            .get("to")
            .and_then(Value::as_str)
            .is_some_and(|to| to.eq_ignore_ascii_case(&request.to))
        || intent.get("value").and_then(Value::as_str) != Some(request.value.as_str())
        || intent.get("data").and_then(Value::as_str) != Some(request.data.as_str())
        || intent
            .get("requires_wallet_approval")
            .and_then(Value::as_bool)
            != Some(true)
        || intent.get("wallet_intent").and_then(Value::as_str) != Some("transaction_intent")
    {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Chain transaction intent failed exact request validation".to_string(),
        ));
    }
    validate_bounded_object(
        "Chain transaction intent",
        intent,
        MAX_TRANSACTION_INTENT_BYTES,
    )
    .map_err(bad_gateway_error)?;
    for field in ["nonce", "gas_price", "gas_limit", "value"] {
        exact_payload_quantity(intent, field).map_err(bad_gateway_error)?;
    }
    let to = exact_payload_bytes(intent, "to").map_err(bad_gateway_error)?;
    if to.len() != 20 {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Chain transaction intent has an invalid EVM destination".to_string(),
        ));
    }
    exact_payload_bytes(intent, "data").map_err(bad_gateway_error)?;
    Ok(())
}

fn validate_transaction_request(
    authority: &RuntimeWalletAuthority,
    request: &RuntimeTransactionRequest,
) -> Result<(), (StatusCode, String)> {
    if !matches!(
        request.source,
        NATIVE_TRANSACTION_SOURCE | BROWSER_TRANSACTION_SOURCE
    ) || !valid_effect_id(&request.effect_id)
        || !valid_sha256(&request.request_sha256)
        || !valid_bounded_text(&request.account_id, 256)
        || !valid_bounded_text(&request.address, 256)
        || !valid_bounded_text(&request.chain_namespace, 64)
        || !valid_bounded_text(&request.network, 128)
        || !valid_bounded_text(&request.approval_reason, 2048)
        || wallet_chain_namespace_network(&request.chain_namespace)
            != Some(request.network.as_str())
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid Runtime transaction effect request".to_string(),
        ));
    }
    validate_wallet_evm_address(&request.address, "from")?;
    validate_wallet_evm_address(&request.to, "to")?;
    validate_bounded_object(
        "transaction metadata",
        &request.metadata,
        MAX_TRANSACTION_INTENT_BYTES,
    )
    .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?;
    validate_authority_binding(&transaction_authority(authority)).map_err(internal_error)
}

pub(in crate::api::gateway) fn transaction_request_binding(
    request: &RuntimeTransactionRequest,
) -> Value {
    canonical_json(json!({
        "source": request.source,
        "account_id": request.account_id,
        "address": request.address.to_ascii_lowercase(),
        "chain_namespace": request.chain_namespace,
        "network": request.network,
        "to": request.to.to_ascii_lowercase(),
        "value": request.value,
        "data": request.data,
        "approval_reason": request.approval_reason,
        "metadata": request.metadata,
    }))
}

/// Whether Runtime itself prepared exactly this request, for `source`.
pub(in crate::api::gateway) fn wallet_display_transaction_bound(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    record: &Value,
    source: &str,
) -> bool {
    let Ok(store) =
        load_transaction_effect_store(state, authority.verified_context().principal_id())
    else {
        return false;
    };
    store.effects.iter().any(|effect| {
        effect.source == source && validate_approval_snapshot(effect, authority, record).is_ok()
    })
}

/// Whether Home began to send this payment. A list that cannot be read says
/// nothing about it, so that counts as begun.
pub(in crate::api::gateway) fn sending_began(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
) -> bool {
    load_transaction_effect_store(state, authority.verified_context().principal_id()).map_or(
        true,
        |store| {
            store.effects.iter().any(|effect| {
                effect.effect_id == effect_id
                    && effect.wallet_transaction_hash.is_some()
                    && effect.state != TransactionEffectState::Signed
            })
        },
    )
}

/// What Send answers for a payment that may have been sent.
pub(in crate::api::gateway) fn unconfirmed_send(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    effect_id: &str,
) -> Value {
    let store =
        load_transaction_effect_store(state, authority.verified_context().principal_id()).ok();
    let effect = store
        .iter()
        .flat_map(|store| &store.effects)
        .find(|effect| effect.effect_id == effect_id);
    json!({
        "schema": "elastos.wallet.send-transaction-result/v1",
        "request_id": effect.map(|effect| &effect.approval_request_id),
        "transaction_hash": effect.and_then(|effect| effect.wallet_transaction_hash.as_ref()),
        "approval_request": effect.and_then(|effect| effect.approval_snapshot.as_ref()),
        "receipt": null,
        "completion_status": "unknown",
    })
}

/// As many payments as Activity shows, so one look at it ends soon.
const ACTIVITY_QUESTIONS: usize = 12;

/// Asks the chain once more about the payments that Home signed for this person
/// and could not confirm, the newest first, and keeps what it says. Nothing is
/// signed or sent. The person counts here and not the launch: Wallet gets a new
/// launch each time it opens.
pub(in crate::api::gateway) async fn ask_about_unconfirmed_payments(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
) -> Result<(), (StatusCode, String)> {
    let principal_id = authority.verified_context().principal_id();
    let lock = transaction_effect_lock(&state.data_dir, principal_id).await;
    let mut waiting = {
        let _guard = lock.lock().await;
        load_transaction_effect_store(state, principal_id)?.effects
    };
    waiting.sort_by_key(|effect| std::cmp::Reverse(effect.created_at));
    if let Err((_, error)) = left_signed::end_payments_left_signed(state, authority, &waiting).await
    {
        tracing::warn!(%error, "Home did not see which signed payments were never sent");
    }
    waiting.retain(RuntimeTransactionEffect::unconfirmed);
    for asked in waiting.iter().take(ACTIVITY_QUESTIONS) {
        // One at a time, so that a new payment need not wait for them all.
        let _guard = lock.lock().await;
        let mut store = load_transaction_effect_store(state, principal_id)?;
        let Some(index) = store
            .effects
            .iter()
            .position(|effect| effect.effect_id == asked.effect_id && effect.unconfirmed())
        else {
            continue;
        };
        require_effect_principal(&store.effects[index], authority)?;
        if reconcile_transaction_effect(state, &mut store, index, false)
            .await
            .is_ok()
        {
            finish_transaction_completion(state, authority, &mut store, index).await;
            save_transaction_effect_store(state, &store)?;
        }
    }
    Ok(())
}

fn validate_approval_snapshot(
    effect: &RuntimeTransactionEffect,
    authority: &RuntimeWalletAuthority,
    approval: &Value,
) -> Result<(), (StatusCode, String)> {
    let expected_resource = format!("elastos://chain/{}/broadcast_transaction", effect.network);
    if approval.get("schema").and_then(Value::as_str) != Some("elastos.wallet.approval_request/v1")
        || approval.get("request_id").and_then(Value::as_str)
            != Some(effect.approval_request_id.as_str())
        || approval
            .get("wallet_request_sha256")
            .and_then(Value::as_str)
            != Some(effect.wallet_request_sha256.as_str())
        || approval.get("principal_id").and_then(Value::as_str)
            != Some(authority.verified_context().principal_id())
        || approval.get("session_id").and_then(Value::as_str)
            != Some(effect.authority.session_id.as_str())
        || approval.get("launch_id").and_then(Value::as_str)
            != Some(effect.authority.launch_id.as_str())
        || approval.get("account_id").and_then(Value::as_str) != Some(effect.account_id.as_str())
        || approval.get("chain_namespace").and_then(Value::as_str)
            != Some(effect.chain_namespace.as_str())
        || !approval
            .get("address")
            .and_then(Value::as_str)
            .is_some_and(|address| address.eq_ignore_ascii_case(&effect.address))
        || approval.get("intent").and_then(Value::as_str) != Some("transaction_intent")
        || approval_actor(approval) != Some(effect.authority.actor.as_str())
        || approval.get("resource").and_then(Value::as_str) != Some(expected_resource.as_str())
        || approval.get("reason").and_then(Value::as_str) != Some(effect.approval_reason.as_str())
        || approval.get("payload") != Some(&effect.intent)
        || approval.get("expires_at").and_then(Value::as_u64) != Some(effect.approval_expires_at)
    {
        return Err((
            StatusCode::CONFLICT,
            "Wallet transaction approval failed exact Runtime binding validation".to_string(),
        ));
    }
    if !approval
        .get("authority_binding")
        .and_then(Value::as_str)
        .is_some_and(|value| valid_bounded_text(value, 128))
    {
        return Err((
            StatusCode::CONFLICT,
            "Wallet transaction approval is missing its authority binding".to_string(),
        ));
    }
    if let Some(existing) = effect.approval_snapshot.as_ref() {
        for field in [
            "schema",
            "request_id",
            "wallet_request_sha256",
            "authority_binding",
            "kind",
            "principal_id",
            "account_id",
            "proof_binding_id",
            "chain_namespace",
            "address",
            "proof_type",
            "connector_id",
            "intent",
            "session_id",
            "launch_id",
            "requested_by_actor",
            "capsule_id",
            "resource",
            "reason",
            "payload",
            "payload_hash",
            "created_at",
            "expires_at",
        ] {
            if existing.get(field) != approval.get(field) {
                return Err((
                    StatusCode::CONFLICT,
                    format!("Wallet transaction approval changed immutable field {field}"),
                ));
            }
        }
    }
    validate_bounded_object(
        "Wallet transaction approval",
        approval,
        MAX_TRANSACTION_RECEIPT_BYTES,
    )
    .map_err(bad_gateway_error)
}

fn transaction_approval_operation(effect: &RuntimeTransactionEffect) -> WalletProviderOperationV2 {
    WalletProviderOperationV2::RequestApproval {
        account_id: effect.account_id.clone(),
        chain_namespace: effect.chain_namespace.clone(),
        intent: "transaction_intent".to_string(),
        resource: format!("elastos://chain/{}/broadcast_transaction", effect.network),
        reason: effect.approval_reason.clone(),
        payload: effect.intent.clone(),
        expires_at: effect.approval_expires_at,
    }
}

fn validate_signed_result_binding(
    effect: &RuntimeTransactionEffect,
    approval: &Value,
    signed_result: &Value,
) -> Result<(), (StatusCode, String)> {
    let has_signed_transaction = signed_result.get("signed_transaction").is_some();
    let expected_schema = if has_signed_transaction {
        "elastos.wallet.signed-transaction-result/v1"
    } else {
        "elastos.wallet.external-transaction-result/v1"
    };
    if signed_result.get("schema").and_then(Value::as_str) != Some(expected_schema)
        || signed_result.get("request_id").and_then(Value::as_str)
            != Some(effect.approval_request_id.as_str())
        || signed_result.get("method").and_then(Value::as_str) != Some("eth_sendTransaction")
        || signed_result.get("chain_namespace").and_then(Value::as_str)
            != Some(effect.chain_namespace.as_str())
        || !signed_result
            .get("signer")
            .and_then(Value::as_str)
            .is_some_and(|signer| signer.eq_ignore_ascii_case(&effect.address))
        || signed_result.get("payload_hash") != approval.get("payload_hash")
    {
        return Err((
            StatusCode::CONFLICT,
            "Wallet signed transaction result failed exact approval binding".to_string(),
        ));
    }
    validate_bounded_object(
        "Wallet signed transaction result",
        signed_result,
        MAX_TRANSACTION_RECEIPT_BYTES,
    )
    .map_err(bad_gateway_error)
}

fn wallet_operation_request_sha256(
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    operation: WalletProviderOperationV2,
) -> anyhow::Result<String> {
    Ok(
        WalletProviderRequestV2::new(authority.verified_context(), request_id, 1, 2, operation)
            .map_err(|err| anyhow::anyhow!(err.to_string()))?
            .request_sha256,
    )
}

pub(super) struct CheckedTxReview {
    pub(super) view: Value,
    // Commits to the full pending snapshot, including the launch and account proof.
    pub(super) binding: String,
    effect: RuntimeTransactionEffect,
}

pub(super) async fn checked_tx_review(
    state: &GatewayState,
    auth: &RuntimeWalletAuthority,
    id: &str,
) -> anyhow::Result<CheckedTxReview> {
    use WalletProviderOperationV2::ListApprovals;
    let c = auth.verified_context();
    let error = |(_, e): (_, String)| anyhow::anyhow!(e);
    let store = load_transaction_effect_store(state, c.principal_id()).map_err(error)?;
    // Store validation rejects duplicate approval IDs.
    let mut effects = store.effects.into_iter();
    let found = effects.find(|e| e.approval_request_id == id);
    let e = found.context("Missing effect")?;
    let r = e.approval_snapshot.as_ref().context("Missing snapshot")?;
    let p = &e.intent;
    validate_extended_transaction_intent_authority(&e)?;
    validate_approval_snapshot(&e, auth, r).map_err(error)?;
    let chain = p["chain_id"].as_u64().context("Missing chain")?;
    let from = p["from"].as_str().context("Missing signer")?;
    let op = transaction_approval_operation(&e);
    let hash = format!("0x{:x}", Sha256::digest(serde_json::to_vec(p)?));
    let original = &e.authority;
    ensure!(
        e.state == TransactionEffectState::ApprovalPending
            && e.chain_namespace == format!("eip155:{chain}")
            && from.eq_ignore_ascii_case(&e.address)
            && original.session_id == c.session_id()
            && original.grant_id == c.grant_id()
            && c.proof_binding_id().is_some()
            && original.proof_binding_id.as_deref() == c.proof_binding_id()
            && p["effect_id"] == e.effect_id
            && r["payload_hash"] == hash
            && r["connector_id"] == WALLET_METAMASK_CAPSULE_ID
            && r["status"] == "pending"
            && matches!(r["proof_type"].as_str(), Some("siwe" | "siwe_erc1271"))
            && r["proof_binding_id"].is_string()
            && wallet_operation_request_sha256(auth, id, op)? == e.wallet_request_sha256,
        "Transaction changed"
    );
    let binding = hex::encode(Sha256::digest(serde_json::to_vec(r)?));
    let pending = ListApprovals {
        include_resolved: false,
    };
    let list = runtime_wallet_data(state, auth, pending).await?;
    let rows = list["approval_requests"].as_array().context("No list")?;
    let matches = rows.iter().filter(|v| v["request_id"] == id);
    if !matches.eq([r]) {
        // Only the connector can retire a verified consent when Wallet changes the record.
        if c.actor() == WALLET_METAMASK_CAPSULE_ID {
            take_tx_consent(consent_key(&state.data_dir, auth, id), &binding);
        }
        anyhow::bail!("Approval changed");
    }

    check_tx_account(state, auth, &e, r).await?;
    let tx = checked_tx_fields(p, chain, None)?;
    let view = json!({"request_id":id,"payload_hash":hash,"expires_at":e.approval_expires_at,
        "requesting_app":original.actor,"transaction":tx});
    Ok(CheckedTxReview {
        view,
        binding,
        effect: e,
    })
}

impl CheckedTxReview {
    pub(super) async fn verify_handoff(
        self,
        state: &GatewayState,
        auth: &RuntimeWalletAuthority,
        reply: &Value,
    ) -> anyhow::Result<()> {
        // A purchase poll may already have saved the approved row. Compare the
        // reply to the pending snapshot that authorized this specific handoff.
        let e = &self.effect;
        let approved = &reply["approval_request"];
        validate_approval_snapshot(e, auth, approved)
            .map_err(|(_, error)| anyhow::anyhow!(error))?;
        let h = &reply["handoff"];
        let chain = e.intent["chain_id"].as_u64().context("Missing chain")?;
        ensure!(
            approved["status"] == "approved"
                && h["intent"] == "transaction_intent"
                && h["signer"] == approved["address"]
                && h["payload_hash"] == self.view["payload_hash"]
                && h["transaction"]["chainId"] == format!("0x{chain:x}"),
            "Handoff changed"
        );
        check_tx_account(state, auth, e, approved).await?;
        checked_tx_fields(&e.intent, chain, Some(&h["transaction"]))?;
        Ok(())
    }
}

async fn check_tx_account(
    state: &GatewayState,
    auth: &RuntimeWalletAuthority,
    e: &RuntimeTransactionEffect,
    r: &Value,
) -> anyhow::Result<()> {
    use WalletProviderOperationV2::ListAccounts;
    let live = ListAccounts {
        include_revoked: false,
    };
    let list = runtime_wallet_data(state, auth, live).await?;
    let links = list["accounts"].as_array().context("No accounts")?;
    let mut linked = links.iter().filter(|a| a["account_id"] == e.account_id);
    let a = linked.next().context("Missing account")?;
    let namespace = a["chain_namespace"].as_str().context("Missing chain")?;
    let owner = ["principal_id", "address", "connector_id"];
    let proof = ["proof_binding_id", "proof_type"];
    ensure!(
        linked.next().is_none()
            && a["revoked_at"].is_null()
            && namespace.starts_with("eip155:")
            && owner.into_iter().chain(proof).all(|k| a[k] == r[k])
            && e.approval_expires_at > now_ts(),
        "Account or approval changed"
    );
    Ok(())
}

pub(super) fn checked_tx_fields(
    p: &Value,
    chain: u64,
    handoff: Option<&Value>,
) -> anyhow::Result<Value> {
    let mut tx = json!({"chain_id":chain});
    let gas = [("gas", "gas_limit"), ("gasPrice", "gas_price")];
    let direct = ["from", "to", "data", "nonce", "value"];
    for (key, field) in gas.into_iter().chain(direct.map(|k| (k, k))) {
        let decode = match key {
            "from" | "to" | "data" => exact_payload_bytes,
            _ => exact_payload_quantity,
        };
        let bytes = decode(p, field)?;
        if matches!(key, "from" | "to") {
            ensure!(bytes.len() == 20, "Invalid address");
        }
        if let Some(transaction) = handoff {
            let sent = decode(transaction, key)?;
            ensure!(bytes == sent, "Changed {key}");
        }
        tx[field] = p[field].clone();
    }
    Ok(tx)
}

/// Drops every sent payment, as a list does that runs out of places.
#[cfg(test)]
pub(in crate::api::gateway) fn drop_sent_payments_for_test(
    state: &GatewayState,
    principal_id: &str,
) {
    let mut store = load_transaction_effect_store(state, principal_id).unwrap();
    let (sent, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut store.effects)
        .into_iter()
        .partition(|effect| effect.state == TransactionEffectState::Complete);
    assert_eq!(sent.len(), 1, "one payment was sent");
    store.maybe_sent = sent.into_iter().map(|effect| effect.effect_id).collect();
    store.effects = kept;
    save_transaction_effect_store(state, &store).unwrap();
}

/// The time of every payment is over. `copied`: Home noted what Wallet answered
/// when it asked. Without that it stopped, or got no answer.
#[cfg(test)]
pub(in crate::api::gateway) fn let_payments_run_out_for_test(
    state: &GatewayState,
    principal_id: &str,
    copied: bool,
) {
    let mut store = load_transaction_effect_store(state, principal_id).unwrap();
    for effect in store.effects.iter_mut() {
        assert!(effect.requested_audit_completed && effect.approval_snapshot.is_some());
        effect.approval_expires_at = now_ts() - 1;
        if !copied {
            effect.approval_snapshot = None;
            effect.state = TransactionEffectState::Prepared;
        }
    }
    save_transaction_effect_store(state, &store).unwrap();
}

#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) fn transaction_effect_store_for_test(
    state: &GatewayState,
    principal_id: &str,
) -> Value {
    serde_json::to_value(
        load_transaction_effect_store(state, principal_id)
            .expect("load Runtime transaction effect store for test"),
    )
    .expect("encode Runtime transaction effect store for test")
}

/// Replaces the payments in the list, so a test need not make them all.
#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) fn put_transaction_effects_for_test(
    state: &GatewayState,
    principal_id: &str,
    effects: Vec<Value>,
) {
    let mut store = RuntimeTransactionEffectStore::empty(principal_id);
    store.effects = serde_json::from_value(Value::Array(effects)).unwrap();
    save_transaction_effect_store(state, &store).unwrap();
}

/// What a settled transaction effect still says about itself: the wallet's
/// validated outcome, and the transaction it actually sent.
pub(in crate::api::gateway) struct SettledTransactionEffectV1 {
    pub(in crate::api::gateway) outcome: ValidatedChainOutcomeV1,
    pub(in crate::api::gateway) effect_id: String,
    pub(in crate::api::gateway) approval_request_id: String,
    pub(in crate::api::gateway) request_sha256: String,
    pub(in crate::api::gateway) chain_namespace: String,
    pub(in crate::api::gateway) network: String,
    pub(in crate::api::gateway) to: String,
    pub(in crate::api::gateway) value: String,
    pub(in crate::api::gateway) data: String,
}

pub(in crate::api::gateway) fn settled_transaction_effect(
    state: &GatewayState,
    principal_id: &str,
    approval_request_id: &str,
) -> Option<SettledTransactionEffectV1> {
    let store = load_transaction_effect_store(state, principal_id).ok()?;
    let index = find_effect_index(
        &store,
        &RuntimeTransactionLookup::ApprovalId(approval_request_id),
    )?;
    let effect = store.effects.get(index)?;
    let outcome = product_chain_outcome(effect).ok()?;
    let intent_string = |field: &str| {
        effect
            .intent
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Some(SettledTransactionEffectV1 {
        outcome,
        effect_id: effect.effect_id.clone(),
        approval_request_id: effect.approval_request_id.clone(),
        request_sha256: effect.request_sha256.clone(),
        chain_namespace: effect.chain_namespace.clone(),
        network: effect.network.clone(),
        to: intent_string("to")?,
        value: intent_string("value")?,
        data: intent_string("data")?,
    })
}

/// Whether this principal's Runtime ever raised the Wallet approval
/// `approval_request_id` names, also when that payment left the list since. A
/// store that cannot be read answers `true`: the request may be out with the
/// person, and nothing may treat it as never raised.
pub(in crate::api::gateway) fn runtime_transaction_approval_raised(
    state: &GatewayState,
    principal_id: &str,
    approval_request_id: &str,
) -> bool {
    let raised = load_transaction_effect_store(state, principal_id).and_then(|store| {
        let asked = RuntimeTransactionLookup::ApprovalId(approval_request_id);
        Ok(find_effect_index(&store, &asked).is_some()
            || load_maybe_sent(state, principal_id)?
                .iter()
                .any(|id| wallet_request_id(id, "approval") == approval_request_id))
    });
    match raised {
        Ok(raised) => raised,
        Err((_, error)) => {
            tracing::debug!(%error, "transaction effects unreadable; the approval may be raised");
            true
        }
    }
}

fn approved_request_effect_index(
    store: &RuntimeTransactionEffectStore,
    approval_request_id: &str,
    request: &RuntimeTransactionRequest,
) -> Result<usize, (StatusCode, String)> {
    let Some(index) = store
        .effects
        .iter()
        .position(|effect| effect.approval_request_id == approval_request_id)
    else {
        return Err((
            StatusCode::NOT_FOUND,
            "approved Runtime transaction effect not found".to_string(),
        ));
    };
    let effect = &store.effects[index];
    if effect.approval_snapshot.is_none() {
        return Err((
            StatusCode::CONFLICT,
            "approved Runtime transaction effect is missing its durable approval snapshot"
                .to_string(),
        ));
    }
    let expected_request_binding = transaction_request_binding(request);
    if effect.source != request.source
        || effect.request_sha256 != request.request_sha256
        || effect.request_binding != expected_request_binding
        || effect.account_id != request.account_id
        || !effect.address.eq_ignore_ascii_case(&request.address)
        || effect.chain_namespace != request.chain_namespace
        || effect.network != request.network
    {
        return Err((
            StatusCode::CONFLICT,
            "approved Runtime transaction recovery binding mismatch".to_string(),
        ));
    }
    Ok(index)
}

pub(in crate::api::gateway) fn wallet_request_id(effect_id: &str, phase: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"elastos.runtime.transaction-wallet-request/v1");
    digest.update([0]);
    digest.update(effect_id.as_bytes());
    digest.update([0]);
    digest.update(phase.as_bytes());
    let encoded = hex::encode(digest.finalize());
    format!("wallet-request:{}", &encoded[..32])
}

fn approval_actor(value: &Value) -> Option<&str> {
    value
        .get("requested_by_actor")
        .or_else(|| value.get("capsule_id"))
        .and_then(Value::as_str)
}

fn required_value_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, (StatusCode, String)> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("Wallet transaction approval is missing {field}"),
            )
        })
}

fn wallet_unavailable(err: anyhow::Error) -> (StatusCode, String) {
    if err.is::<WalletLockedError>() {
        return wallet_locked_conflict();
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        format!("wallet-provider unavailable: {err}"),
    )
}

#[cfg(test)]
#[path = "gateway_transaction_effects/tests.rs"]
mod tests;

/// R8c evidence rows for the transaction effect store. The load goes through
/// `complete_runtime_transaction_effect` (line 984). The store is then loaded
/// and saved by the private functions the wallet routes call, with the id the
/// verified authority carries, as lines 601-603 and 699 do.
#[cfg(unix)]
#[cfg(test)]
mod r8c_child_rows {
    #[cfg(unix)]
    use super::super::gateway_home_token::{
        issue_home_launch_token_for_auth_grant,
        require_home_launch_token_value_from_expected_did_for_test as verify,
    };
    #[cfg(unix)]
    use super::super::r3_stored_root_tests::verified_parent_device_context;
    use super::store::TRANSACTION_EFFECT_STORE_RELATIVE_PATH;
    use super::*;

    async fn load_and_save(
        dir: &std::path::Path,
        authority: &RuntimeWalletAuthority,
        root: &str,
    ) -> Result<(), String> {
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(OnceLock::new()),
            cache_dir: dir.to_path_buf(),
            data_dir: dir.to_path_buf(),
        };
        let lookup = RuntimeTransactionLookup::EffectId("r8c-unknown-effect");
        let mut refused = Vec::new();
        match complete_runtime_transaction_effect(&state, authority, lookup, None, None).await {
            Err((StatusCode::NOT_FOUND, _)) => {}
            Err((status, text)) => refused.push(format!("load by the route: {status} {text}")),
            Ok(_) => refused.push("an unknown effect completed".to_string()),
        }
        let id = authority.verified_context().principal_id();
        let store = load_transaction_effect_store(&state, id);
        if let Err((status, text)) = &store {
            refused.push(format!("load: {status} {text}"));
        }
        let store = store.unwrap_or_else(|_| RuntimeTransactionEffectStore::empty(id));
        if let Err((status, text)) = save_transaction_effect_store(&state, &store) {
            refused.push(format!("save: {status} {text}"));
        }
        if !refused.is_empty() {
            return Err(refused.join("; "));
        }
        let uri = format!("{root}/{TRANSACTION_EFFECT_STORE_RELATIVE_PATH}");
        if !rooted_localhost_fs_path(dir, &uri).is_some_and(|path| path.is_file()) {
            return Err(format!("no effect store at {uri}"));
        }
        let roots = std::fs::read_dir(dir.join("Users")).unwrap().count();
        if roots != 1 {
            return Err(format!("{roots} roots hold files, expected one"));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "R8c: refused for a parent-signed device on a child Runtime"]
    async fn r8c_child_transaction_effects_load_and_save_under_the_parent_root() {
        let dir = tempfile::tempdir().unwrap();
        let (context, parent_root, _, token) =
            verified_parent_device_context(dir.path(), WALLET_CAPSULE_ID);
        let parent_did = context.principal_id().trim_start_matches("device:");
        // The parent's own auth store is gone with the helper; it held no record.
        let parent_store = tempfile::tempdir().unwrap();
        let apps = [WALLET_CAPSULE_ID];
        let required = verify(
            dir.path(),
            &token,
            &apps,
            parent_did.into(),
            parent_store.path(),
        );
        let authority = runtime_wallet_authority(dir.path(), &required.unwrap()).unwrap();
        assert_eq!(authority.root().localhost_root(), parent_root);
        let outcome = load_and_save(dir.path(), &authority, &parent_root).await;
        assert_eq!(outcome, Ok(()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r8c_control_transaction_effects_load_and_save_under_the_stored_persons_root() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let record =
            crate::auth::store_test_human_principal(dir.path(), "person:local:r8c-wallet-control");
        let now = now_ts();
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:r8c-wallet-control".to_string(),
            session_id: "auth:r8c-wallet-control".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 600,
            apps: vec![WALLET_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let token =
            issue_home_launch_token_for_auth_grant(dir.path(), WALLET_CAPSULE_ID, &grant).unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let required = verify(dir.path(), &token, &[WALLET_CAPSULE_ID], did, dir.path());
        let authority = runtime_wallet_authority(dir.path(), &required.unwrap()).unwrap();
        let outcome = load_and_save(dir.path(), &authority, &record.localhost_root).await;
        assert_eq!(outcome, Ok(()));
    }
}

/// R8d evidence row for the transaction effect store, for a parent passkey
/// person on a child Runtime. The wallet authority is built as the Wallet
/// send route builds it: a token whose actor is the Wallet capsule, then
/// `runtime_wallet_authority` (gateway_wallet_send.rs:10-15). The store is
/// loaded through `complete_runtime_transaction_effect` with an effect id
/// that does not exist, which is not a call the send route makes; then it is
/// loaded and saved by the private functions the wallet routes reach, with
/// the id the verified authority carries. The save is one level below the
/// routes. Its control is the R8c control row above.
#[cfg(test)]
mod r8d_passkey_rows {
    #[cfg(unix)]
    use super::super::gateway_tests::r8d_passkey_rows::{passkey_person, PERSON, ROOT};
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn r8d_child_transaction_effects_load_and_save_under_the_passkey_persons_root() {
        let person = passkey_person(WALLET_CAPSULE_ID);
        let child = person.child.path();
        let authority = runtime_wallet_authority(child, &person.required).unwrap();
        assert_eq!(authority.root().localhost_root(), ROOT);
        assert_eq!(authority.verified_context().principal_id(), PERSON);
        let state = person.child_state();
        // Load. The store's location is resolved in the parent's auth state
        // (`wallet_principal_root`). No store file exists, so the load returns
        // an empty store before any storage check, and the lookup finds no
        // such effect.
        let lookup = RuntimeTransactionLookup::EffectId("r8d-unknown-effect");
        let by_route =
            complete_runtime_transaction_effect(&state, &authority, lookup, None, None).await;
        assert_eq!(
            by_route.err(),
            Some((
                StatusCode::NOT_FOUND,
                "Runtime transaction effect not found".to_string()
            ))
        );
        let store = load_transaction_effect_store(&state, PERSON).unwrap();
        assert_eq!(store.principal_id, PERSON);
        assert!(store.effects.is_empty());
        // The loads made nothing on the child: the store's folder is not there.
        person.assert_child_holds_only(&[]);
        // Save. The location resolves the same way; the write then checks the
        // id against the child's own auth state, which stores no record.
        let saved = save_transaction_effect_store(&state, &store);
        assert_eq!(
            saved,
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to persist Runtime transaction effects: principal has no stored \
                 record; its kind cannot be chosen"
                    .to_string()
            ))
        );
        // The refused save made the store's folder under the person's root on
        // the child and wrote no file into it.
        person
            .assert_child_holds_only(&["Users/ecee74316e460e2874b8b6d0/.AppData/ElastOS/Runtime/"]);
    }
}

#[cfg(test)]
#[path = "gateway_tests/cs_child_saves/transaction_rows.rs"]
mod cs_rows;
