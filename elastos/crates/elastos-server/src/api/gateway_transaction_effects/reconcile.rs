use axum::http::StatusCode;
use serde_json::{json, Value};

use super::super::*;
use super::replacement::observe_external_transaction;
use super::store::{
    bad_gateway_error, load_transaction_effect_store, require_effect_principal,
    save_transaction_effect_store, stamp_effect_updated_at, transaction_authority,
    ExternalFeeRecovery, RuntimeTransactionEffectStore, TransactionAuthorityBinding,
    TransactionEffectState, NONCE_SPENT_RESPONSE_SCHEMA,
};
use super::{
    transaction_chain_data, TRANSACTION_APPROVAL_EXPIRED, TRANSACTION_APPROVAL_HANDOFF_EXPIRED,
    TRANSACTION_APPROVAL_REJECTED, TRANSACTION_EFFECT_CANNOT_LAND,
};

/// How many blocks behind the head an address's payment count is read: far
/// past any ordinary reorg and any source that lags, and near enough that
/// every source still keeps that state.
const USED_NUMBER_DEPTH_BLOCKS: u64 = 64;

pub(in crate::api::gateway) enum ScopedTransactionChainError {
    BrowserInternetForbidden,
    Provider(crate::api::gateway::gateway_wallet::gateway_wallet_send::WalletChainProviderFailure),
}

pub(super) async fn scoped_transaction_chain_provider_call(
    state: &GatewayState,
    authority: &TransactionAuthorityBinding,
    request: Value,
) -> Result<Value, ScopedTransactionChainError> {
    if authority.actor != BROWSER_CAPSULE_ID {
        return crate::api::gateway::gateway_wallet::gateway_wallet_send::wallet_chain_provider_call(state, request)
            .await
            .map_err(ScopedTransactionChainError::Provider);
    }
    let root = gateway_home_token::wallet_principal_root(&state.data_dir, &authority.principal_id)
        .map_err(|_| ScopedTransactionChainError::BrowserInternetForbidden)?;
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
    .map_err(|_| ScopedTransactionChainError::BrowserInternetForbidden)?;
    internet
        .fence
        .scope(
            crate::api::gateway::gateway_wallet::gateway_wallet_send::wallet_chain_provider_call(
                state, request,
            ),
        )
        .await
        .map_err(ScopedTransactionChainError::Provider)
}

async fn check_managed_nonce_spent(
    state: &GatewayState,
    authority: &TransactionAuthorityBinding,
    network: &str,
    from: &str,
    nonce: &str,
    hash: &str,
) -> bool {
    let Ok(answer) = scoped_transaction_chain_provider_call(
        state,
        authority,
        json!({
            "op": "check_protected_content_nonce_spent",
            "network": network,
            "from": from,
            "nonce": nonce,
            "hash": hash,
        }),
    )
    .await
    else {
        return false;
    };
    answer.get("schema").and_then(Value::as_str) == Some(NONCE_SPENT_RESPONSE_SCHEMA)
        && answer.get("network").and_then(Value::as_str) == Some(network)
        && answer
            .get("from")
            .and_then(Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case(from))
        && answer
            .get("nonce")
            .and_then(Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case(nonce))
        && answer
            .get("hash")
            .and_then(Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case(hash))
        && answer.get("spent").and_then(Value::as_bool) == Some(true)
}

async fn tell_wallet(state: &GatewayState, effect: &super::store::RuntimeTransactionEffect) {
    if let Err(error) = super::tell_wallet_number_used(state, effect).await {
        tracing::warn!(%error, "Wallet did not record that a payment is over");
    }
}

fn quantity(value: &Value) -> Option<u64> {
    u64::from_str_radix(value.as_str()?.strip_prefix("0x")?, 16).ok()
}

/// Whether the address used this payment's number, long enough ago that no
/// source can still miss it. Only for payments that Home signed: another
/// wallet may send the same payment again under a new number and hash. A chain
/// that does not answer is a "no".
async fn payment_number_is_used(
    state: &GatewayState,
    effect: &super::store::RuntimeTransactionEffect,
) -> bool {
    let Some(number) = quantity(&effect.intent["nonce"]).filter(|_| !effect.externally_completed())
    else {
        return false;
    };
    let ask = |request| transaction_chain_data(state, &effect.authority, request);
    let head = ask(json!({ "op": "block_number", "network": effect.network })).await;
    let Some(settled) = head
        .ok()
        .and_then(|head| head["block_number"].as_u64())
        .and_then(|head| head.checked_sub(USED_NUMBER_DEPTH_BLOCKS))
    else {
        return false;
    };
    ask(json!({
        "op": "transaction_count",
        "network": effect.network,
        "address": effect.address,
        "block": format!("0x{settled:x}"),
    }))
    .await
    .ok()
    .and_then(|count| quantity(&count["nonce"]))
    .is_some_and(|made| made > number)
}

/// Keep the transaction's sender evidence when a mined receipt becomes available.
pub(super) async fn refresh_external_chain_observation(
    state: &GatewayState,
    effect: &mut super::store::RuntimeTransactionEffect,
) -> Result<(), (StatusCode, String)> {
    if !effect.allows_external_fee_recovery() || effect.has_fee_replacement() {
        return Ok(());
    }
    let Some(stored) = effect.receipt.as_ref() else {
        return Ok(());
    };
    let hash = effect
        .required_wallet_hash()
        .map_err(super::store::internal_error)?;
    // A previous release could save just the receipt, or an incomplete transaction.
    // Repair Runtime evidence even when Wallet has already accepted its projection.
    let mut repaired = None;
    if effect
        .validate_external_transaction_intent(&stored["transaction"], hash)
        .is_err()
    {
        let pending = || {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Chain could not independently determine the prior broadcast outcome".to_string(),
            )
        };
        let answer = transaction_chain_data(
            state,
            &effect.authority,
            json!({ "op": "transaction", "network": effect.network, "hash": hash }),
        )
        .await
        .map_err(|_| pending())?;
        super::store::validate_chain_result(
            &answer,
            &effect.network,
            hash,
            false,
            effect.external_originating_address(),
        )
        .map_err(|_| pending())?;
        effect
            .validate_external_transaction_intent(&answer["transaction"], hash)
            .map_err(|_| pending())?;
        let mut combined = stored.clone();
        combined["transaction"] = answer["transaction"].clone();
        repaired = Some(combined);
    }
    let observation = repaired.as_ref().unwrap_or(stored);
    if observation["receipt"].is_null() {
        if let Ok(answer) = transaction_chain_data(
            state,
            &effect.authority,
            json!({ "op": "receipt", "network": effect.network, "hash": hash }),
        )
        .await
        {
            if managed_receipt_looks_mined(&answer, hash)
                && super::store::validate_chain_result(
                    &answer,
                    &effect.network,
                    hash,
                    false,
                    effect.external_originating_address(),
                )
                .is_ok()
            {
                repaired.get_or_insert_with(|| stored.clone())["receipt"] =
                    answer["receipt"].clone();
            }
        }
    }
    if let Some(combined) = repaired {
        super::store::validate_chain_result(
            &combined,
            &effect.network,
            hash,
            false,
            effect.external_originating_address(),
        )
        .map_err(bad_gateway_error)?;
        effect.receipt = Some(combined);
    }
    Ok(())
}

pub(super) fn managed_receipt_looks_mined(result: &Value, expected_hash: &str) -> bool {
    let Some(receipt) = result.get("receipt").filter(|v| v.is_object()) else {
        return false;
    };
    receipt
        .get("transactionHash")
        .and_then(Value::as_str)
        .is_some_and(|h| h.eq_ignore_ascii_case(expected_hash))
        && receipt.get("blockNumber").and_then(Value::as_str).is_some()
        && matches!(
            receipt.get("status").and_then(Value::as_str),
            Some("0x0" | "0x1")
        )
}

/// Reconcile an unresolved broadcast or indeterminate effect against Chain.
///
/// - For `ExternalConnector`, checks `transaction`: if seen on chain, saves the
///   observation and promotes to `ReceiptConfirmed`. Never rebroadcasts.
/// - For `ManagedSigned`, checks `receipt` then `transaction`. If mined receipt
///   found -> promotes to `ReceiptConfirmed` and clears `signed_transaction`.
///   If absent from chain and `allow_exact_resend`, checks whether the signed
///   nonce was already consumed on finalized chain (`stale_nonce_retired`);
///   otherwise resends the exact persisted `signed_transaction`.
pub(super) async fn reconcile_transaction_effect(
    state: &GatewayState,
    store: &mut RuntimeTransactionEffectStore,
    effect_index: usize,
    allow_exact_resend: bool,
) -> Result<(), (StatusCode, String)> {
    if store.effects[effect_index].stale_nonce_retired {
        // Each look tells Wallet again, so one that did not hear it hears it then.
        tell_wallet(state, &store.effects[effect_index]).await;
        return Err((
            StatusCode::CONFLICT,
            TRANSACTION_EFFECT_CANNOT_LAND.to_string(),
        ));
    }
    let legacy_ack = store.effects[effect_index].legacy_protected_content_acknowledgement();
    let keep_projection = store.effects[effect_index].receipt.is_some() && !legacy_ack;
    let network = store.effects[effect_index].network.clone();
    let expected_hash = store.effects[effect_index]
        .required_wallet_hash()
        .map_err(super::store::internal_error)?
        .to_string();
    tracing::debug!(
        effect_id = %store.effects[effect_index].effect_id,
        state = ?store.effects[effect_index].state,
        transaction_hash = %expected_hash,
        "transaction effect: reconciling against the Chain"
    );
    let external_originating_address = store.effects[effect_index]
        .external_originating_address()
        .map(ToString::to_string);
    let retry = store.effects[effect_index]
        .exact_protected_content_retry()
        .map_err(bad_gateway_error)?;
    // Read before the lookups, so a payment that used its number itself is
    // seen by them. The first look after sending needs none of this.
    let number_used = store.effects[effect_index].state == TransactionEffectState::Indeterminate
        && payment_number_is_used(state, &store.effects[effect_index]).await;
    let lookup_operations: &[&str] = if external_originating_address.is_some() {
        &["transaction"]
    } else {
        &["receipt", "transaction"]
    };
    let mut lookup_errors = Vec::new();
    let mut seen_unmined = false;
    for op in lookup_operations {
        match transaction_chain_data(
            state,
            &store.effects[effect_index].authority,
            json!({
                "op": op,
                "network": network,
                "hash": expected_hash,
            }),
        )
        .await
        {
            Ok(result) => {
                if let Err(err) = super::store::validate_chain_result(
                    &result,
                    &network,
                    &expected_hash,
                    false,
                    external_originating_address.as_deref(),
                ) {
                    if *op == "transaction"
                        && store.effects[effect_index].allows_external_fee_recovery()
                    {
                        continue;
                    }
                    tracing::warn!(
                        effect_id = %store.effects[effect_index].effect_id,
                        op = *op,
                        error = %err,
                        "transaction effect: Chain reconciliation result failed exact validation"
                    );
                    if !keep_projection {
                        let effect = &mut store.effects[effect_index];
                        effect.state = TransactionEffectState::Indeterminate;
                        effect.completion_error = Some(err.to_string());
                        stamp_effect_updated_at(effect);
                        save_transaction_effect_store(state, store)?;
                    }
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        format!("Chain reconciliation result failed exact validation: {err}"),
                    ));
                }
                let found = match *op {
                    "receipt" => result.get("receipt").is_some_and(|value| !value.is_null()),
                    _ => result
                        .get("transaction")
                        .is_some_and(|value| !value.is_null()),
                };
                if found {
                    let effect = &store.effects[effect_index];
                    if *op == "transaction"
                        && effect.allows_external_fee_recovery()
                        && effect
                            .validate_external_transaction_intent(
                                &result["transaction"],
                                &expected_hash,
                            )
                            .is_err()
                    {
                        continue;
                    }
                    if *op == "transaction" && (retry.is_some() || legacy_ack) {
                        seen_unmined = true;
                        continue;
                    }
                    if !keep_projection {
                        let effect = &store.effects[effect_index];
                        let original = if effect.allows_external_fee_recovery()
                            && effect.external_fee_recovery.is_none()
                        {
                            observe_external_transaction(state, effect).await.ok()
                        } else {
                            None
                        };
                        let effect = &mut store.effects[effect_index];
                        if let Some(original) = original {
                            effect.external_fee_recovery = Some(ExternalFeeRecovery {
                                original: Some(original),
                                replacement: None,
                            });
                        }
                        effect.receipt = Some(result);
                        effect.signed_transaction = None;
                        effect.state = TransactionEffectState::ReceiptConfirmed;
                        effect.completion_error = None;
                        stamp_effect_updated_at(effect);
                        save_transaction_effect_store(state, store)?;
                    }
                    return Ok(());
                }
            }
            Err((_, err)) => lookup_errors.push(format!("{op}: {err}")),
        }
    }

    // Check stale nonce for ManagedSigned when absent from chain/mempool: if
    // finalized account nonce > signed tx nonce and receipt is null, the
    // transaction can never land — retire cleanly so Start over is unblocked.
    if external_originating_address.is_none() && !seen_unmined && lookup_errors.is_empty() {
        let from = store.effects[effect_index].address.clone();
        let intent_nonce = store.effects[effect_index]
            .intent
            .get("nonce")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let authority_binding = store.effects[effect_index].authority.clone();
        if let Some(nonce) = intent_nonce {
            if number_used
                || check_managed_nonce_spent(
                    state,
                    &authority_binding,
                    &network,
                    &from,
                    &nonce,
                    &expected_hash,
                )
                .await
            {
                let effect = &mut store.effects[effect_index];
                effect.stale_nonce_retired = true;
                effect.signed_transaction = None;
                effect.state = TransactionEffectState::Indeterminate;
                effect.completion_error = Some(TRANSACTION_EFFECT_CANNOT_LAND.to_string());
                stamp_effect_updated_at(effect);
                save_transaction_effect_store(state, store)?;
                tell_wallet(state, &store.effects[effect_index]).await;
                return Err((
                    StatusCode::CONFLICT,
                    TRANSACTION_EFFECT_CANNOT_LAND.to_string(),
                ));
            }
        }
    }

    // Exact managed resend when the transaction was never accepted or dropped
    // from the mempool and its nonce is still unspent.
    if let Some(signed_transaction) = retry
        .as_ref()
        .filter(|_| allow_exact_resend && !seen_unmined && lookup_errors.is_empty())
    {
        match transaction_chain_data(
            state,
            &store.effects[effect_index].authority,
            json!({
                "op": "broadcast_transaction",
                "network": network,
                "signed_transaction": signed_transaction,
            }),
        )
        .await
        {
            Ok(result) => {
                super::store::validate_chain_result(&result, &network, &expected_hash, true, None)
                    .map_err(bad_gateway_error)?;
            }
            Err((_, error)) => {
                tracing::warn!(
                    transaction_hash = %expected_hash,
                    %error,
                    "Chain did not acknowledge the exact managed transaction on retry"
                );
            }
        }
    }

    let message = if lookup_errors.is_empty() {
        "Chain could not independently determine the prior broadcast outcome".to_string()
    } else {
        format!(
            "Chain reconciliation was unavailable: {}",
            lookup_errors.join("; ")
        )
    };
    if !keep_projection {
        let effect = &mut store.effects[effect_index];
        effect.state = TransactionEffectState::Indeterminate;
        effect.completion_error = Some(message.clone());
        stamp_effect_updated_at(effect);
        save_transaction_effect_store(state, store)?;
    }
    Err((
        StatusCode::SERVICE_UNAVAILABLE,
        if external_originating_address.is_some() {
            format!("{message}; Runtime never rebroadcasts connector transactions")
        } else if retry.is_some() {
            format!("{message}; Resume to check transaction {expected_hash} again. Check the sending account for sufficient network fees")
        } else {
            format!("{message}; Runtime will not rebroadcast this transaction")
        },
    ))
}

pub(in crate::api::gateway) async fn reconcile_legacy_protected_content_purchase(
    state: &GatewayState,
    principal_id: &str,
    effect_id: &str,
) {
    let lock = super::store::transaction_effect_lock(&state.data_dir, principal_id).await;
    let _guard = lock.lock().await;
    let Ok(mut store) = super::store::load_transaction_effect_store(state, principal_id) else {
        return;
    };
    if let Some(index) = store.effects.iter().position(|effect| {
        effect.effect_id == effect_id && effect.legacy_protected_content_acknowledgement()
    }) {
        let _ = reconcile_transaction_effect(state, &mut store, index, true).await;
    }
}

/// Whether no other wallet can have sent this request: it needs none, it ended
/// before that wallet got it, or it is known that this wallet did not send it.
/// A hash that comes after that is the later news. Home copies a request when
/// it is made, so a copy that is still "pending" says nothing about that.
pub(super) fn no_other_wallet_sent_it(approval: &Value) -> bool {
    let ended = matches!(approval["status"].as_str(), Some("expired" | "rejected"));
    approval["connector_id"].is_null()
        || (ended
            && approval["signed_result"].is_null()
            && (approval["approved_at"].is_null() || approval["wallet_outcome"] == "declined"))
}

/// Another wallet got this request, and it is known that nothing was sent.
pub(super) fn known_unsent(approval: &Value) -> bool {
    approval["wallet_outcome"] == "declined" && no_other_wallet_sent_it(approval)
}

pub(super) const ASKED_BEFORE_AND_SENT: &str =
    " It asked for the same before, and that one was sent.";

/// What the person has to know about a payment that a site asked for before, in
/// another window or in this one, and that another wallet got.
pub(super) async fn told_of_earlier(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    earlier: impl Iterator<Item = &super::store::RuntimeTransactionEffect>,
) -> Result<&'static str, (StatusCode, String)> {
    let mut says = "";
    for effect in earlier.filter(|effect| effect.produced_nothing()) {
        let id = &effect.approval_request_id;
        let Some(record) = super::exact_wallet_approval_by_id(state, authority, id).await? else {
            continue;
        };
        if record["approved_at"].is_null() || no_other_wallet_sent_it(&record) {
            continue;
        }
        if !record["signed_result"].is_null() {
            return Ok(ASKED_BEFORE_AND_SENT);
        }
        says = " It asked for the same before, and nobody knows whether that one was sent.";
    }
    Ok(says)
}

/// Looks at the chain for a payment that another wallet got and did not answer.
/// `Some(false)`: the address made no payment with this one's number, nor a
/// later one, so the chain does not have it yet. `Some(true)`: it made one, and
/// that can be this payment or another. `None`: nobody could look. Nothing is
/// ended by it, because the other wallet can still hold its question.
pub(in crate::api::gateway) async fn chain_has_handed_over_payment(
    state: &GatewayState,
    authority: &RuntimeWalletAuthority,
    approval_request_id: &str,
) -> Result<Option<bool>, (StatusCode, String)> {
    let principal_id = authority.verified_context().principal_id();
    let store = load_transaction_effect_store(state, principal_id)?;
    let Some(effect) = store.effects.iter().find(|effect| {
        effect.approval_request_id == approval_request_id && effect.produced_nothing()
    }) else {
        return Ok(None);
    };
    require_effect_principal(effect, authority)?;
    // The person asks in Wallet, so Wallet's own right to look counts here.
    let made = transaction_chain_data(
        state,
        &transaction_authority(authority),
        json!({
            "op": "transaction_count",
            "network": effect.network,
            "address": effect.address,
            "block": "latest",
        }),
    )
    .await
    .ok()
    .and_then(|count| quantity(&count["nonce"]));
    Ok(made
        .zip(quantity(&effect.intent["nonce"]))
        .map(|(made, own)| made > own))
}

pub(super) fn map_approval_closed_message(
    approval: &Value,
    effect: &super::RuntimeTransactionEffect,
) -> (StatusCode, String) {
    let status = approval
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = match status {
        "rejected"
            if !no_other_wallet_sent_it(approval)
                && matches!(
                    effect.protected_content_operation(),
                    Some("protected_content_purchase_approval" | "protected_content_purchase_buy")
                ) =>
        {
            super::TRANSACTION_PURCHASE_OUTCOME_UNKNOWN.to_string()
        }
        "rejected" => TRANSACTION_APPROVAL_REJECTED.to_string(),
        "expired" if super::expired_connector_handoff(approval) => {
            TRANSACTION_APPROVAL_HANDOFF_EXPIRED.to_string()
        }
        "expired" => TRANSACTION_APPROVAL_EXPIRED.to_string(),
        _ => "transaction approval is not completed".to_string(),
    };
    (StatusCode::BAD_REQUEST, message)
}
